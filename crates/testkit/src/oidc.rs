//! A fake OIDC issuer for login and JWT tests. It serves discovery, JWKS,
//! the authorization, token, device and end-session endpoints on
//! `127.0.0.1`. See `design/testing#contract-tests`.
//!
//! - `/authorize` logs in the current user at once and redirects back.
//! - The token endpoint checks the client secret and PKCE `S256`.
//! - A device code waits until [`FakeIssuer::approve`], or until
//!   [`FakeIssuer::auto_approve`] is on. The device grant needs PKCE
//!   `S256`, as Keycloak does for a client with a PKCE method.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use jsonwebtoken::jwk::{Jwk, JwkSet, KeyAlgorithm};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::Deserialize;
use serde_json::{Value, json};

/// The client of the server in the fake issuer.
pub const CLIENT_ID: &str = "bembel";
pub const CLIENT_SECRET: &str = "fake-client-secret";

/// A person of the fake issuer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeUser {
    pub sub: String,
    pub username: String,
    pub groups: Vec<String>,
}

impl FakeUser {
    pub fn new(sub: &str, username: &str, groups: &[&str]) -> Self {
        Self {
            sub: sub.into(),
            username: username.into(),
            groups: groups.iter().map(|g| (*g).to_owned()).collect(),
        }
    }
}

struct Key {
    kid: String,
    encoding: EncodingKey,
    jwk: Jwk,
}

impl Key {
    /// An Ed25519 key from a seed.
    fn new(seed: u8, kid: &str) -> Self {
        // PKCS#8 v1 of an Ed25519 private key: a fixed header and the seed.
        let mut der = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        der.extend([seed; 32]);
        let encoding = EncodingKey::from_ed_der(&der);
        let mut jwk = Jwk::from_encoding_key(&encoding, Algorithm::EdDSA).expect("jwk");
        jwk.common.key_id = Some(kid.to_owned());
        jwk.common.key_algorithm = Some(KeyAlgorithm::EdDSA);
        Self {
            kid: kid.to_owned(),
            encoding,
            jwk,
        }
    }
}

struct CodeGrant {
    redirect_uri: String,
    nonce: Option<String>,
    challenge: Option<String>,
    sub: String,
}

struct DeviceGrant {
    user_code: String,
    approved: Option<String>,
    challenge: String,
}

struct Shared {
    url: String,
    keys: Mutex<Vec<Key>>,
    user: Mutex<FakeUser>,
    users: Mutex<HashMap<String, FakeUser>>,
    codes: Mutex<HashMap<String, CodeGrant>>,
    devices: Mutex<HashMap<String, DeviceGrant>>,
    refresh: Mutex<HashMap<String, String>>,
    auto_approve: AtomicBool,
    counter: AtomicU64,
    /// Seconds since the epoch; `None` is the system time.
    now: Mutex<Option<i64>>,
}

impl Shared {
    fn next(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.counter.fetch_add(1, Ordering::Relaxed))
    }

    fn now(&self) -> i64 {
        self.now
            .lock()
            .expect("now")
            .unwrap_or_else(|| bembel_core::Timestamp::now().as_second())
    }

    fn sign(&self, claims: &Value) -> String {
        let keys = self.keys.lock().expect("keys");
        let key = keys.last().expect("a key");
        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = Some(key.kid.clone());
        jsonwebtoken::encode(&header, claims, &key.encoding).expect("sign")
    }

    fn user(&self, sub: &str) -> FakeUser {
        self.users
            .lock()
            .expect("users")
            .get(sub)
            .cloned()
            .unwrap_or_else(|| self.user.lock().expect("user").clone())
    }

    /// The tokens for a user: an ID token, an access token and a refresh
    /// token.
    fn tokens(&self, sub: &str, nonce: Option<&str>) -> Value {
        let user = self.user(sub);
        let now = self.now();
        let mut claims = json!({
            "iss": self.url, "sub": user.sub, "aud": CLIENT_ID, "azp": CLIENT_ID,
            "iat": now, "exp": now + 300,
            "preferred_username": user.username, "groups": user.groups,
        });
        if let Some(nonce) = nonce {
            claims["nonce"] = json!(nonce);
        }
        let refresh = self.next("refresh");
        self.refresh
            .lock()
            .expect("refresh")
            .insert(refresh.clone(), user.sub.clone());
        json!({
            "access_token": self.sign(&claims),
            "id_token": self.sign(&claims),
            "refresh_token": refresh,
            "token_type": "Bearer",
            "expires_in": 300,
        })
    }
}

/// A running fake issuer. It stops when the value drops.
pub struct FakeIssuer {
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeIssuer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeIssuer {
    /// Starts an issuer on a free port of `127.0.0.1` with the user
    /// `alice` in the group `bembel-admins`.
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let user = FakeUser::new("sub-alice", "alice", &["bembel-admins"]);
        let shared = Arc::new(Shared {
            url,
            keys: Mutex::new(vec![Key::new(7, "key-1")]),
            users: Mutex::new(HashMap::from([(user.sub.clone(), user.clone())])),
            user: Mutex::new(user),
            codes: Mutex::default(),
            devices: Mutex::default(),
            refresh: Mutex::default(),
            auto_approve: AtomicBool::new(false),
            counter: AtomicU64::new(1),
            now: Mutex::new(None),
        });
        let app = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .route("/device", post(device))
            .route("/logout", get(|| async { "logged out" }))
            .with_state(shared.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { shared, task }
    }

    /// The issuer URL: `http://127.0.0.1:<port>`.
    pub fn url(&self) -> &str {
        &self.shared.url
    }

    /// The user that logs in next. A user keeps its groups for refreshes.
    pub fn set_user(&self, user: FakeUser) {
        self.shared
            .users
            .lock()
            .expect("users")
            .insert(user.sub.clone(), user.clone());
        *self.shared.user.lock().expect("user") = user;
    }

    /// The time of new tokens, for servers with a fake clock.
    pub fn set_now(&self, seconds: i64) {
        *self.shared.now.lock().expect("now") = Some(seconds);
    }

    /// Approves each new device code for the current user at once.
    pub fn auto_approve(&self, on: bool) {
        self.shared.auto_approve.store(on, Ordering::Relaxed);
    }

    /// Approves the device code with this user code for the current user.
    pub fn approve(&self, user_code: &str) -> bool {
        let sub = self.shared.user.lock().expect("user").sub.clone();
        let mut devices = self.shared.devices.lock().expect("devices");
        let mut found = false;
        for grant in devices.values_mut() {
            if grant.user_code == user_code {
                grant.approved = Some(sub.clone());
                found = true;
            }
        }
        found
    }

    /// A JWT of this issuer with the claims as given, signed with the
    /// current key.
    pub fn sign(&self, claims: &Value) -> String {
        self.shared.sign(claims)
    }

    /// A JWT for a workload: `sub` and `aud`, valid 5 minutes from the time
    /// of the issuer.
    pub fn workload_jwt(&self, sub: &str, aud: &str) -> String {
        let now = self.shared.now();
        self.sign(&json!({"iss": self.url(), "sub": sub, "aud": aud, "iat": now, "exp": now + 300}))
    }
}

async fn discovery(State(shared): State<Arc<Shared>>) -> Json<Value> {
    let url = &shared.url;
    Json(json!({
        "issuer": url,
        "authorization_endpoint": format!("{url}/authorize"),
        "token_endpoint": format!("{url}/token"),
        "jwks_uri": format!("{url}/jwks"),
        "device_authorization_endpoint": format!("{url}/device"),
        "end_session_endpoint": format!("{url}/logout"),
        "id_token_signing_alg_values_supported": ["EdDSA"],
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
    }))
}

async fn jwks(State(shared): State<Arc<Shared>>) -> Json<JwkSet> {
    let keys = shared.keys.lock().expect("keys");
    Json(JwkSet {
        keys: keys.iter().map(|k| k.jwk.clone()).collect(),
    })
}

#[derive(Debug, Deserialize)]
struct AuthorizeQuery {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    code_challenge: Option<String>,
    #[serde(default)]
    code_challenge_method: Option<String>,
}

async fn authorize(
    State(shared): State<Arc<Shared>>,
    Query(query): Query<AuthorizeQuery>,
) -> Response {
    if query.client_id != CLIENT_ID || query.response_type != "code" {
        return (StatusCode::BAD_REQUEST, "unknown client or response type").into_response();
    }
    if query.code_challenge.is_some() && query.code_challenge_method.as_deref() != Some("S256") {
        return (StatusCode::BAD_REQUEST, "only S256").into_response();
    }
    let code = shared.next("code");
    let sub = shared.user.lock().expect("user").sub.clone();
    shared.codes.lock().expect("codes").insert(
        code.clone(),
        CodeGrant {
            redirect_uri: query.redirect_uri.clone(),
            nonce: query.nonce,
            challenge: query.code_challenge,
            sub,
        },
    );
    let mut target = reqwest::Url::parse(&query.redirect_uri).expect("redirect uri");
    target.query_pairs_mut().append_pair("code", &code);
    if let Some(state) = query.state {
        target.query_pairs_mut().append_pair("state", &state);
    }
    Redirect::to(target.as_str()).into_response()
}

fn refusal(error: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": error}))).into_response()
}

/// `BASE64URL(SHA256(text))` for PKCE.
fn pkce(text: &str) -> String {
    let provider = jsonwebtoken::crypto::CryptoProvider::try_get_default().expect("crypto");
    let digest = (provider.key_utils.compute_digest)(
        text.as_bytes(),
        jsonwebtoken::jwk::ThumbprintHash::SHA256,
    )
    .expect("digest");
    base64url(&digest)
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

async fn token(
    State(shared): State<Arc<Shared>>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let field = |name: &str| form.get(name).map(String::as_str).unwrap_or_default();
    if field("client_id") != CLIENT_ID || field("client_secret") != CLIENT_SECRET {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_client"})),
        )
            .into_response();
    }
    match field("grant_type") {
        "authorization_code" => {
            let Some(grant) = shared.codes.lock().expect("codes").remove(field("code")) else {
                return refusal("invalid_grant");
            };
            if grant.redirect_uri != field("redirect_uri") {
                return refusal("invalid_grant");
            }
            if let Some(challenge) = &grant.challenge
                && pkce(field("code_verifier")) != *challenge
            {
                return refusal("invalid_grant");
            }
            Json(shared.tokens(&grant.sub, grant.nonce.as_deref())).into_response()
        }
        "refresh_token" => {
            let sub = shared
                .refresh
                .lock()
                .expect("refresh")
                .get(field("refresh_token"))
                .cloned();
            match sub {
                Some(sub) => Json(shared.tokens(&sub, None)).into_response(),
                None => refusal("invalid_grant"),
            }
        }
        "urn:ietf:params:oauth:grant-type:device_code" => {
            let mut devices = shared.devices.lock().expect("devices");
            let Some(grant) = devices.get(field("device_code")) else {
                return refusal("expired_token");
            };
            if pkce(field("code_verifier")) != grant.challenge {
                return refusal("invalid_grant");
            }
            match grant.approved.clone() {
                None => refusal("authorization_pending"),
                Some(sub) => {
                    devices.remove(field("device_code"));
                    drop(devices);
                    Json(shared.tokens(&sub, None)).into_response()
                }
            }
        }
        _ => refusal("unsupported_grant_type"),
    }
}

async fn device(
    State(shared): State<Arc<Shared>>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if form.get("client_id").map(String::as_str) != Some(CLIENT_ID) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_client"})),
        )
            .into_response();
    }
    let challenge = match (
        form.get("code_challenge"),
        form.get("code_challenge_method").map(String::as_str),
    ) {
        (Some(challenge), Some("S256")) => challenge.clone(),
        _ => return refusal("invalid_request"),
    };
    let device_code = shared.next("device");
    let n = shared.counter.fetch_add(1, Ordering::Relaxed);
    let user_code = format!("BMBL-{n:04}");
    let approved = shared
        .auto_approve
        .load(Ordering::Relaxed)
        .then(|| shared.user.lock().expect("user").sub.clone());
    shared.devices.lock().expect("devices").insert(
        device_code.clone(),
        DeviceGrant {
            user_code: user_code.clone(),
            approved,
            challenge,
        },
    );
    let url = &shared.url;
    Json(json!({
        "device_code": device_code,
        "user_code": user_code,
        "verification_uri": format!("{url}/device/verify"),
        "verification_uri_complete": format!("{url}/device/verify?user_code={user_code}"),
        "expires_in": 600,
        "interval": 1,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_of_rfc_7636() {
        assert_eq!(
            pkce("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
    }

    #[tokio::test]
    async fn discovery_and_keys() {
        let issuer = FakeIssuer::start().await;
        let client = reqwest::Client::new();
        let doc: Value = client
            .get(format!("{}/.well-known/openid-configuration", issuer.url()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(doc["issuer"], issuer.url());
        let keys: JwkSet = client
            .get(format!("{}/jwks", issuer.url()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let jwt = issuer.workload_jwt("system:serviceaccount:ci:runner", "bembel");
        let header = jsonwebtoken::decode_header(&jwt).unwrap();
        let jwk = keys.find(header.kid.as_deref().unwrap()).unwrap();
        let key = jsonwebtoken::DecodingKey::from_jwk(jwk).unwrap();
        let mut validation = jsonwebtoken::Validation::new(Algorithm::EdDSA);
        validation.set_audience(&["bembel"]);
        let data = jsonwebtoken::decode::<Value>(&jwt, &key, &validation).unwrap();
        assert_eq!(data.claims["sub"], "system:serviceaccount:ci:runner");
    }
}
