//! The login paths below `/auth`: the authorization code flow with PKCE for
//! the browser, the device grant for the CLI, and the logout.
//! See `design/access#login`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use bembel_core::dto::access::{CliSession, DeviceError, DevicePoll, DeviceStart, LogoutAnswer};
use bembel_core::id::{CallId, from_uuid};
use bembel_core::time::SignedDuration;
use bembel_core::{Code, Problem, SubjectId, SubjectKind, Timestamp};
use bembel_store::DbResultExt;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::oidc::{self, Provider, TokenAnswer, TokenResult};
use super::secret::{self, Sealer};
use super::session::{self, Kind, OidcTokens};
use super::standard::{SESSION_COOKIE, cookie};
use super::store;
use crate::audit;
use crate::state::AppState;

/// The cookie of the login state between `/auth/login` and
/// `/auth/callback`.
pub const LOGIN_COOKIE: &str = "bembel_login";
/// The life of the login state.
const LOGIN_LIFE: SignedDuration = SignedDuration::from_mins(10);
/// The OIDC scopes of a login.
const SCOPES: &str = "openid profile";
/// The grant type of RFC 8628.
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// What the login cookie keeps.
#[derive(Debug, Serialize, Deserialize)]
struct LoginState {
    state: String,
    nonce: String,
    verifier: String,
    return_to: String,
    exp: Timestamp,
}

/// What the device code handle keeps.
#[derive(Debug, Serialize, Deserialize)]
struct DeviceState {
    device_code: String,
    /// The PKCE verifier of the grant. A provider can require PKCE for the
    /// device grant, as for the code flow (Keycloak does).
    verifier: String,
    exp: Timestamp,
}

/// The query of `/auth/login`.
#[derive(Debug, Default, Deserialize)]
pub struct LoginQuery {
    /// A path of the UI to return to after the login.
    #[serde(default)]
    pub return_to: Option<String>,
}

/// The query of `/auth/callback`.
#[derive(Debug, Default, Deserialize)]
pub struct CallbackQuery {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// A failed login path: a problem document.
pub struct Failed(Problem, &'static str);

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        let call_id = CallId::from(bembel_core::Ulid::generate()).to_string();
        crate::problem::response(self.0, self.1, &call_id)
    }
}

pub type Answer = Result<Response, Failed>;

/// A path inside the UI: it starts with one `/` and holds no `\`, no
/// control character and no white space. Browsers drop tabs and line
/// breaks from a URL, so `/<TAB>/host` would go to `//host`. Others become
/// `/`.
pub fn safe_return(path: Option<&str>) -> String {
    match path {
        Some(p)
            if p.starts_with('/')
                && !p.starts_with("//")
                && !p.contains('\\')
                && !p.chars().any(|c| c.is_control() || c.is_whitespace()) =>
        {
            p.to_owned()
        }
        _ => "/".to_owned(),
    }
}

fn provider(state: &AppState, at: &'static str) -> Result<Arc<Provider>, Failed> {
    let auth = &state.config().auth;
    if auth.issuer.is_empty() {
        return Err(Failed(
            Problem::new(Code::ServerUnavailable).detail("no OIDC issuer is configured"),
            at,
        ));
    }
    Ok(Provider::get(&auth.issuer, &auth.discovery_url))
}

fn sealer(state: &AppState) -> Arc<Sealer> {
    Sealer::for_file(&state.config().auth.session_key_file)
}

fn client_secret(state: &AppState) -> String {
    bembel_core::config::read_secret(&state.config().auth.client_secret_file).unwrap_or_default()
}

fn redirect_uri(state: &AppState) -> String {
    format!(
        "{}/auth/callback",
        state.config().public_url.trim_end_matches('/')
    )
}

fn unavailable(error: impl std::fmt::Display, at: &'static str) -> Failed {
    tracing::warn!(%error, "the OIDC provider fails");
    Failed(
        Problem::new(Code::ServerUnavailable)
            .detail("the OIDC provider does not answer")
            .with("retry_after", 5),
        at,
    )
}

fn refused(detail: &str, at: &'static str) -> Failed {
    Failed(Problem::new(Code::AuthInvalidToken).detail(detail), at)
}

/// A cookie of the server: `HttpOnly`, `Secure`, `SameSite=Lax`.
fn set_cookie(name: &str, value: &str, path: &str, max_age: i64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{name}={value}; Path={path}; Max-Age={max_age}; HttpOnly; Secure; SameSite=Lax"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// `GET /auth/login`: starts the authorization code flow with PKCE.
pub async fn login(State(state): State<AppState>, Query(query): Query<LoginQuery>) -> Answer {
    const AT: &str = "/auth/login";
    let provider = provider(&state, AT)?;
    let discovery = provider.discovery().await.map_err(|e| unavailable(e, AT))?;
    let now = state.engine.clock.now();
    let login = LoginState {
        state: secret::random_text(),
        nonce: secret::random_text(),
        verifier: secret::random_text(),
        return_to: safe_return(query.return_to.as_deref()),
        exp: now + LOGIN_LIFE,
    };
    let mut url =
        url::Url::parse(&discovery.authorization_endpoint).map_err(|e| unavailable(e, AT))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &state.config().auth.client_id)
        .append_pair("redirect_uri", &redirect_uri(&state))
        .append_pair("scope", SCOPES)
        .append_pair("state", &login.state)
        .append_pair("nonce", &login.nonce)
        .append_pair("code_challenge", &secret::pkce_challenge(&login.verifier))
        .append_pair("code_challenge_method", "S256");
    let sealed = sealer(&state).seal_json("login", &login);
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::LOCATION,
        HeaderValue::from_str(url.as_str()).map_err(|e| unavailable(e, AT))?,
    );
    headers.insert(
        header::SET_COOKIE,
        set_cookie(LOGIN_COOKIE, &sealed, "/auth", LOGIN_LIFE.as_secs()),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// `GET /auth/callback`: ends the flow and opens a browser session.
pub async fn callback(
    State(state): State<AppState>,
    Query(query): Query<CallbackQuery>,
    headers: HeaderMap,
) -> Answer {
    const AT: &str = "/auth/callback";
    if let Some(error) = query.error {
        return Err(refused(
            &format!("the provider refused the login: {error}"),
            AT,
        ));
    }
    let login: LoginState = cookie(&headers, LOGIN_COOKIE)
        .and_then(|text| sealer(&state).open_json("login", text))
        .ok_or_else(|| refused("no login state; start at /auth/login", AT))?;
    let now = state.engine.clock.now();
    if login.exp <= now || !secret::same(query.state.as_deref().unwrap_or_default(), &login.state) {
        return Err(refused("the login state does not match", AT));
    }
    let code = query.code.ok_or_else(|| refused("no code", AT))?;
    let provider = provider(&state, AT)?;
    let auth = &state.config().auth;
    let (client_secret, redirect) = (client_secret(&state), redirect_uri(&state));
    let answer = provider
        .token(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("client_id", &auth.client_id),
            ("client_secret", &client_secret),
            ("code_verifier", &login.verifier),
        ])
        .await
        .map_err(|e| unavailable(e, AT))?;
    let tokens = match answer {
        TokenResult::Tokens(tokens) => tokens,
        TokenResult::Refused(refusal) => {
            return Err(refused(
                &format!("the code is refused: {}", refusal.error),
                AT,
            ));
        }
    };
    let (person, claims) = sign_in(&state, &provider, &tokens, Kind::Browser)
        .await
        .map_err(|p| Failed(p, AT))?;
    if claims["nonce"].as_str() != Some(login.nonce.as_str()) {
        return Err(refused("the nonce does not match", AT));
    }
    let mut conn = state
        .pool()
        .acquire()
        .await
        .db()
        .map_err(|p| Failed(p, AT))?;
    let opened = session::open(
        &mut conn,
        &state.engine,
        &sealer(&state),
        person.id,
        Kind::Browser,
        &kept(&tokens),
    )
    .await
    .map_err(|p| Failed(p, AT))?;
    drop(conn);
    audit::access_row(
        &state,
        &audit::AccessRow {
            actor: person.id,
            origin: "ui",
            operation: "auth.login",
            outcome: "ok",
            detail: json!({"client": "browser"}),
        },
    )
    .await;

    let mut response = StatusCode::SEE_OTHER.into_response();
    let out = response.headers_mut();
    out.insert(
        header::LOCATION,
        HeaderValue::from_str(&login.return_to).unwrap_or(HeaderValue::from_static("/")),
    );
    out.append(
        header::SET_COOKIE,
        set_cookie(
            SESSION_COOKIE,
            &opened.secret,
            "/",
            session::TOTAL.as_secs(),
        ),
    );
    out.append(header::SET_COOKIE, set_cookie(LOGIN_COOKIE, "", "/auth", 0));
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// The OIDC tokens that a session keeps.
fn kept(tokens: &TokenAnswer) -> OidcTokens {
    OidcTokens {
        id_token: tokens.id_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
    }
}

/// Checks the ID token, finds or creates the person, sets the teams from
/// the groups claim and notes the login. A disabled person gets `403`.
async fn sign_in(
    state: &AppState,
    provider: &Provider,
    tokens: &TokenAnswer,
    kind: Kind,
) -> Result<(store::PersonRow, Value), Problem> {
    let auth = &state.config().auth;
    let now = state.engine.clock.now();
    let id_token = tokens
        .id_token
        .as_deref()
        .ok_or_else(|| Problem::new(Code::AuthInvalidToken).detail("no id_token"))?;
    let claims = provider
        .verify(id_token, &auth.client_id, now)
        .await
        .map_err(|e| {
            tracing::info!(error = %e, "an ID token fails the check");
            Problem::new(Code::AuthInvalidToken).detail("the ID token fails the check")
        })?;
    let sub = claims["sub"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Problem::new(Code::AuthInvalidToken).detail("no sub"))?;
    let username = claims["preferred_username"].as_str().unwrap_or(sub);
    let groups = oidc::groups(&claims, &auth.groups_claim);
    let mut conn = state.pool().acquire().await.db()?;
    let new_id = bembel_core::id::to_uuid(state.engine.ids.ulid());
    let person = store::login_person(&mut conn, new_id, &auth.issuer, sub, username, now)
        .await
        .db()?;
    if person.disabled {
        drop(conn);
        audit::access_row(
            state,
            &audit::AccessRow {
                actor: person.id,
                origin: if kind == Kind::Browser { "ui" } else { "cli" },
                operation: "auth.login",
                outcome: "denied",
                detail: json!({"reason": "disabled"}),
            },
        )
        .await;
        return Err(Problem::new(Code::PermissionDenied).detail("the person is disabled"));
    }
    store::set_teams(&mut conn, person.id, &groups).await.db()?;
    store::notify_access(&mut conn, Some(person.id))
        .await
        .db()?;
    crate::access::invalidate();
    Ok((person, claims))
}

/// `POST /auth/login/device`: starts a device grant for the CLI. The
/// server is the client at the provider; the CLI holds no client secret.
pub async fn device_start(State(state): State<AppState>) -> Answer {
    const AT: &str = "/auth/login/device";
    let provider = provider(&state, AT)?;
    let auth = &state.config().auth;
    let client_secret = client_secret(&state);
    let verifier = secret::random_text();
    let body = provider
        .device(&[
            ("client_id", &auth.client_id),
            ("client_secret", &client_secret),
            ("scope", SCOPES),
            ("code_challenge", &secret::pkce_challenge(&verifier)),
            ("code_challenge_method", "S256"),
        ])
        .await
        .map_err(|e| unavailable(e, AT))?;
    let text = |name: &str| body[name].as_str().map(str::to_owned);
    let device_code = text("device_code").ok_or_else(|| unavailable("no device_code", AT))?;
    let expires_in = body["expires_in"].as_u64().unwrap_or(600);
    let now = state.engine.clock.now();
    let handle = sealer(&state).seal_json(
        "device",
        &DeviceState {
            device_code,
            verifier,
            exp: now + SignedDuration::from_secs(expires_in as i64),
        },
    );
    let start = DeviceStart {
        device_code: handle,
        user_code: text("user_code").unwrap_or_default(),
        verification_uri: text("verification_uri")
            .or_else(|| text("verification_url"))
            .unwrap_or_default(),
        verification_uri_complete: text("verification_uri_complete"),
        expires_in,
        interval: body["interval"].as_u64().unwrap_or(5),
    };
    Ok(Json(start).into_response())
}

fn device_error(error: &str, description: Option<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(DeviceError {
            error: error.to_owned(),
            error_description: description,
        }),
    )
        .into_response()
}

/// `POST /auth/login/device/token`: one poll of the CLI. The answer is a
/// CLI session, or an RFC 8628 error.
pub async fn device_token(State(state): State<AppState>, Json(poll): Json<DevicePoll>) -> Answer {
    const AT: &str = "/auth/login/device/token";
    let Some(device) = sealer(&state).open_json::<DeviceState>("device", &poll.device_code) else {
        return Ok(device_error(
            "invalid_grant",
            Some("unknown device code".into()),
        ));
    };
    let now = state.engine.clock.now();
    if device.exp <= now {
        return Ok(device_error("expired_token", None));
    }
    let provider = provider(&state, AT)?;
    let auth = &state.config().auth;
    let client_secret = client_secret(&state);
    let answer = provider
        .token(&[
            ("grant_type", DEVICE_GRANT),
            ("device_code", &device.device_code),
            ("client_id", &auth.client_id),
            ("client_secret", &client_secret),
            ("code_verifier", &device.verifier),
        ])
        .await
        .map_err(|e| unavailable(e, AT))?;
    let tokens = match answer {
        TokenResult::Tokens(tokens) => tokens,
        TokenResult::Refused(refusal) => {
            return Ok(device_error(&refusal.error, refusal.error_description));
        }
    };
    let (person, _) = sign_in(&state, &provider, &tokens, Kind::Cli)
        .await
        .map_err(|p| Failed(p, AT))?;
    let mut conn = state
        .pool()
        .acquire()
        .await
        .db()
        .map_err(|p| Failed(p, AT))?;
    let opened = session::open(
        &mut conn,
        &state.engine,
        &sealer(&state),
        person.id,
        Kind::Cli,
        &kept(&tokens),
    )
    .await
    .map_err(|p| Failed(p, AT))?;
    drop(conn);
    audit::access_row(
        &state,
        &audit::AccessRow {
            actor: person.id,
            origin: "cli",
            operation: "auth.login",
            outcome: "ok",
            detail: json!({"client": "cli"}),
        },
    )
    .await;
    Ok(Json(CliSession {
        session: opened.secret,
        csrf: opened.csrf,
        subject: SubjectId::new(SubjectKind::Person, from_uuid(person.id)),
        handle: person.handle,
        idle_end: opened.idle_end,
        total_end: opened.total_end,
    })
    .into_response())
}

/// `POST /auth/logout`: deletes the session and gives the end-session URL
/// of the provider. A browser session needs its CSRF value.
pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Answer {
    const AT: &str = "/auth/logout";
    let Some(secret) = cookie(&headers, SESSION_COOKIE) else {
        return Err(Failed(Problem::new(Code::AuthRequired), AT));
    };
    let hash = secret::hash(secret);
    let mut conn = state
        .pool()
        .acquire()
        .await
        .db()
        .map_err(|p| Failed(p, AT))?;
    let row = store::session_by_hash(&mut conn, &hash)
        .await
        .db()
        .map_err(|p| Failed(p, AT))?
        .ok_or_else(|| refused("unknown session", AT))?;
    if row.kind == "browser" {
        let sent = headers
            .get(super::standard::CSRF_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if !secret::same(sent, &row.csrf) {
            return Err(Failed(
                Problem::new(Code::PermissionDenied).detail("the CSRF value is missing or wrong"),
                AT,
            ));
        }
    }
    store::delete_session(&mut conn, &hash)
        .await
        .db()
        .map_err(|p| Failed(p, AT))?;
    drop(conn);
    audit::access_row(
        &state,
        &audit::AccessRow {
            actor: row.subject,
            origin: if row.kind == "browser" { "ui" } else { "cli" },
            operation: "auth.logout",
            outcome: "ok",
            detail: json!({"client": row.kind}),
        },
    )
    .await;
    let end_session_url = end_session(&state, &row).await;
    let mut response = Json(LogoutAnswer { end_session_url }).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, set_cookie(SESSION_COOKIE, "", "/", 0));
    Ok(response)
}

/// The end-session URL of the provider with the ID token as hint.
async fn end_session(state: &AppState, row: &store::SessionAuth) -> Option<String> {
    let auth = &state.config().auth;
    if auth.issuer.is_empty() {
        return None;
    }
    let provider = Provider::get(&auth.issuer, &auth.discovery_url);
    let endpoint = provider.discovery().await.ok()?.end_session_endpoint?;
    let mut url = url::Url::parse(&endpoint).ok()?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("client_id", &auth.client_id);
        query.append_pair(
            "post_logout_redirect_uri",
            &format!("{}/", state.config().public_url.trim_end_matches('/')),
        );
        let hint = row
            .oidc_tokens
            .as_deref()
            .and_then(|sealed| sealer(state).open(session::SEALED_TOKENS, sealed))
            .and_then(|plain| serde_json::from_slice::<OidcTokens>(&plain).ok())
            .and_then(|t| t.id_token);
        if let Some(hint) = hint {
            query.append_pair("id_token_hint", &hint);
        }
    }
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_paths_stay_inside() {
        assert_eq!(safe_return(Some("/spaces/net")), "/spaces/net");
        assert_eq!(safe_return(Some("//evil.example.org")), "/");
        assert_eq!(safe_return(Some("https://evil.example.org")), "/");
        assert_eq!(safe_return(Some("/\\evil")), "/");
        assert_eq!(safe_return(None), "/");
        // Browsers drop these from a URL: the path would name another host.
        for bad in [
            "/\t/evil.example.org",
            "/\n/evil.example.org",
            "/\r/evil.example.org",
            "/ /evil.example.org",
            "/\u{0}/evil.example.org",
            "/\u{3000}/evil.example.org",
        ] {
            assert_eq!(safe_return(Some(bad)), "/", "{bad:?}");
        }
        assert_eq!(
            safe_return(Some("/spaces/net/records?q=a%20b")),
            "/spaces/net/records?q=a%20b"
        );
    }
}
