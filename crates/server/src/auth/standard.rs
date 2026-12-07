//! The authenticator of the binary: session cookie, `bmb_*` tokens, JWTs of
//! trusted issuers and the data collector token.
//! See `design/access#authenticators`.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::OriginalUri;
use bembel_contract::{Auth, Operation};
use bembel_core::id::from_uuid;
use bembel_core::time::{SignedDuration, days};
use bembel_core::{
    Actor, AuthKind, Code, Origin, Problem, Result, Scope, SpaceName, SubjectId, SubjectKind,
    ThingId, TokenKind,
};
use bembel_engine::Engine;
use bembel_store::DbResultExt;
use http::request::Parts;
use http::{HeaderMap, Method};

use super::oidc::Provider;
use super::secret::{self, Sealer};
use super::{session, store, trusted};
use crate::access::rules::needs_join_approve;
use crate::security::{Authenticator, Refusal};

/// The cookie of a browser or CLI session.
pub const SESSION_COOKIE: &str = "bembel_session";
/// The header of the CSRF value on session writes.
pub const CSRF_HEADER: &str = "x-bembel-csrf";
/// The header of the data collector token.
pub const COLLECTOR_HEADER: &str = "x-data-collector-token";
/// The header that names the client of a change.
pub const ORIGIN_HEADER: &str = "bembel-origin";

/// The shortest time between two `last_used_at` writes of one token.
const TOKEN_TOUCH: SignedDuration = SignedDuration::from_secs(60);

/// The standard authenticator.
pub struct Standard {
    pub engine: Engine,
    pub sealer: Arc<Sealer>,
}

impl Standard {
    pub fn new(engine: &Engine) -> Self {
        Self {
            sealer: Sealer::for_file(&engine.config.auth.session_key_file),
            engine: engine.clone(),
        }
    }

    fn provider(&self) -> Option<Arc<Provider>> {
        let auth = &self.engine.config.auth;
        (!auth.issuer.is_empty()).then(|| Provider::get(&auth.issuer, &auth.discovery_url))
    }
}

/// The credential of a call.
enum Credential<'a> {
    Bearer(&'a str),
    Collector(&'a str),
    Session(&'a str),
}

/// The value of one cookie.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v.trim())
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(http::header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn invalid(detail: &str) -> Problem {
    Problem::new(Code::AuthInvalidToken).detail(detail)
}

/// The entry `auth` value of an authentication kind.
fn auth_of(kind: AuthKind) -> Auth {
    match kind {
        AuthKind::BrowserSession | AuthKind::CliSession | AuthKind::System => Auth::Session,
        AuthKind::Token(TokenKind::Personal) => Auth::Personal,
        AuthKind::Token(TokenKind::Service) => Auth::Service,
        AuthKind::Token(TokenKind::Agent) => Auth::Agent,
        AuthKind::Jwt => Auth::Jwt,
    }
}

/// The origin of a call: the header `Bembel-Origin`, checked against the
/// kind of the credential. Only a browser session says `ui`; only an agent
/// token says `mcp`; nobody says `chat` or `system` by header.
pub fn origin_of(kind: AuthKind, value: Option<&str>) -> Result<Origin> {
    let Some(value) = value else {
        return Ok(default_origin(kind));
    };
    let origin: Origin = value
        .parse()
        .map_err(|_| Problem::invalid_request(format!("Bembel-Origin: {value:?} is no origin")))?;
    let fits = matches!(
        (&origin, kind),
        (Origin::Ui, AuthKind::BrowserSession)
            | (Origin::Mcp, AuthKind::Token(TokenKind::Agent))
            | (
                Origin::Cli,
                AuthKind::CliSession
                    | AuthKind::Token(TokenKind::Personal | TokenKind::Service)
                    | AuthKind::Jwt,
            )
            | (
                Origin::Adapter(_),
                AuthKind::Token(TokenKind::Personal | TokenKind::Service) | AuthKind::Jwt,
            )
    );
    if fits {
        Ok(origin)
    } else {
        Err(Problem::invalid_request(format!(
            "Bembel-Origin: {origin} does not fit the credential"
        )))
    }
}

/// The origin of a call without the header `Bembel-Origin`.
fn default_origin(kind: AuthKind) -> Origin {
    match kind {
        AuthKind::BrowserSession => Origin::Ui,
        AuthKind::Token(TokenKind::Agent) => Origin::Mcp,
        AuthKind::System => Origin::System,
        _ => Origin::Cli,
    }
}

/// The origin of `public_url`, as a browser sends it in `Origin`.
pub fn public_origin(public_url: &str) -> Option<String> {
    url::Url::parse(public_url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
}

fn is_write(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

#[async_trait]
impl Authenticator for Standard {
    async fn authenticate(
        &self,
        parts: &Parts,
        operation: &Operation,
        call_id: &str,
    ) -> std::result::Result<Actor, Refusal> {
        let headers = &parts.headers;
        let full_path = parts
            .extensions
            .get::<OriginalUri>()
            .map_or_else(|| parts.uri.path().to_owned(), |u| u.path().to_owned());
        let on_mcp = full_path == "/mcp" || full_path.starts_with("/mcp/");

        let credential = if let Some(token) = bearer(headers) {
            Credential::Bearer(token)
        } else if let (Some(token), true) = (
            header(headers, COLLECTOR_HEADER),
            operation.auth.contains(&Auth::Collector),
        ) {
            Credential::Collector(token)
        } else if let (Some(secret), false) = (cookie(headers, SESSION_COOKIE), on_mcp) {
            Credential::Session(secret)
        } else {
            return Err(Problem::new(Code::AuthRequired).into());
        };

        let mut conn = self.engine.pool.acquire().await.db()?;
        let now = self.engine.clock.now();
        let (mut actor, entry_auth) = match credential {
            Credential::Bearer(token) if TokenKind::of_token(token).is_some() => {
                let actor = self.token_actor(&mut conn, token, now).await?;
                let auth = auth_of(actor.auth);
                (actor, auth)
            }
            Credential::Bearer(jwt) => {
                let actor = trusted::actor(&self.engine, &mut conn, jwt, now).await?;
                (actor, Auth::Jwt)
            }
            Credential::Collector(token) => {
                let actor = self.token_actor(&mut conn, token, now).await?;
                if actor.auth != AuthKind::Token(TokenKind::Service) {
                    return Err(invalid("the data collector token must be a service token").into());
                }
                (actor, Auth::Collector)
            }
            Credential::Session(secret) => {
                let actor = match session::actor(self, &mut conn, parts, secret, now).await {
                    Ok(actor) => actor,
                    Err(mut refusal) => {
                        if let Some(actor) = &mut refusal.actor {
                            actor.origin = default_origin(actor.auth);
                            actor.call_id = call_id.to_owned();
                        }
                        return Err(refusal);
                    }
                };
                (actor, Auth::Session)
            }
        };
        drop(conn);

        // From here on the subject is known: a refusal carries the actor,
        // so that the audit log records it. A bad `Bembel-Origin` comes
        // last; the actor of a refusal has the origin of its credential.
        let origin = origin_of(actor.auth, header(headers, ORIGIN_HEADER));
        actor.origin = origin
            .clone()
            .unwrap_or_else(|_| default_origin(actor.auth));
        actor.call_id = call_id.to_owned();
        if let Err(problem) = self.entry_check(headers, operation, on_mcp, &actor, entry_auth) {
            return Err(Refusal {
                problem,
                actor: Some(actor),
            });
        }
        origin?;
        Ok(actor)
    }
}

impl Standard {
    /// Refuses a known subject: a credential other than an agent token or
    /// a foreign `Origin` on `/mcp`, or a credential that the entry does
    /// not take.
    fn entry_check(
        &self,
        headers: &HeaderMap,
        operation: &Operation,
        on_mcp: bool,
        actor: &Actor,
        entry_auth: Auth,
    ) -> Result<()> {
        if on_mcp && actor.auth != AuthKind::Token(TokenKind::Agent) {
            return Err(Problem::new(Code::PermissionDenied).detail("/mcp takes only agent tokens"));
        }
        if on_mcp
            && let (Some(origin), Some(public)) = (
                header(headers, http::header::ORIGIN.as_str()),
                public_origin(&self.engine.config.public_url),
            )
            && origin != public
        {
            return Err(Problem::new(Code::PermissionDenied).detail("the Origin header is foreign"));
        }
        if !operation.auth.contains(&entry_auth) {
            return Err(if operation.session_only() {
                if needs_join_approve(&operation.access) && actor.kind() != SubjectKind::Person {
                    Problem::new(Code::JoinApproverKind)
                } else {
                    Problem::new(Code::AuthSessionRequired)
                }
            } else {
                Problem::new(Code::PermissionDenied)
                    .detail(format!("{} does not take this credential", operation.name))
            });
        }
        Ok(())
    }

    /// The actor of a `bmb_*` token. Revocation works at once: each call
    /// reads the row.
    async fn token_actor(
        &self,
        conn: &mut bembel_store::Conn,
        token: &str,
        now: bembel_core::Timestamp,
    ) -> Result<Actor> {
        let row = store::token_by_hash(conn, &secret::hash(token))
            .await
            .db()?
            .ok_or_else(|| invalid("unknown token"))?;
        let kind: TokenKind = row.kind.parse().map_err(Problem::internal)?;
        if TokenKind::of_token(token) != Some(kind) {
            return Err(invalid("the prefix does not fit the token"));
        }
        if row.revoked_at.is_some() {
            return Err(invalid("the token is revoked"));
        }
        if row.expires_at <= now {
            return Err(invalid("the token expired"));
        }
        if row.subject_disabled {
            return Err(invalid("the subject is disabled"));
        }
        // A record-bound token works only while its thing is live and its
        // record on main is in a state of node tokens.
        if row.record.is_some() {
            if row.record_state.as_deref() != Some("active") {
                return Err(invalid("the record of the token is not live"));
            }
            if !store::node_token_state(row.record_lc_state.as_deref()) {
                return Err(invalid(
                    "the record of the token is not provisioning, active or in maintenance",
                ));
            }
        }
        if matches!(kind, TokenKind::Personal | TokenKind::Agent) {
            if row.person_disabled != Some(false) {
                return Err(invalid("the person is disabled"));
            }
            let max_idle = SignedDuration::try_from(self.engine.config.auth.person_token_max_idle)
                .unwrap_or(days(30));
            if row.person_last_login.is_none_or(|at| at + max_idle < now) {
                return Err(invalid("the person did not log in for too long"));
            }
        }
        let subject_kind: SubjectKind = row.subject_kind.parse().map_err(Problem::internal)?;
        let fits = match kind {
            TokenKind::Personal => subject_kind == SubjectKind::Person,
            TokenKind::Service => subject_kind == SubjectKind::Service,
            TokenKind::Agent => subject_kind == SubjectKind::Agent,
        };
        if !fits {
            tracing::error!(token = %row.id, "the token kind does not fit its subject");
            return Err(invalid("the token kind does not fit its subject"));
        }
        if row.last_used_at.is_none_or(|at| at + TOKEN_TOUCH < now) {
            store::token_used(conn, row.id, now).await.db()?;
        }
        let scopes: BTreeSet<Scope> = row
            .scopes
            .iter()
            .filter_map(|s| s.parse().ok())
            .filter(|s: &Scope| !s.session_only())
            .collect();
        let spaces = match &row.spaces {
            Some(names) => Some(
                names
                    .iter()
                    .map(|n| n.parse::<SpaceName>())
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(Problem::internal)?,
            ),
            None => None,
        };
        let record = match &row.record {
            Some(text) => Some(text.parse::<ThingId>().map_err(Problem::internal)?),
            None => None,
        };
        Ok(Actor {
            subject: SubjectId::new(subject_kind, from_uuid(row.subject)),
            acts_for: row
                .acts_for
                .map(|p| SubjectId::new(SubjectKind::Person, from_uuid(p))),
            auth: AuthKind::Token(kind),
            origin: Origin::Cli,
            scopes,
            spaces,
            record,
            call_id: String::new(),
        })
    }

    pub(crate) fn sealer(&self) -> &Sealer {
        &self.sealer
    }

    pub(crate) fn oidc(&self) -> Option<Arc<Provider>> {
        self.provider()
    }

    pub(crate) fn write_check(&self, parts: &Parts, csrf: &str) -> Result<()> {
        if !is_write(&parts.method) {
            return Ok(());
        }
        let sent = header(&parts.headers, CSRF_HEADER).unwrap_or_default();
        if !secret::same(sent, csrf) {
            return Err(
                Problem::new(Code::PermissionDenied).detail("the CSRF value is missing or wrong")
            );
        }
        let origin = header(&parts.headers, http::header::ORIGIN.as_str());
        let public = public_origin(&self.engine.config.public_url);
        match (origin, public) {
            (Some(origin), Some(public)) if origin == public => Ok(()),
            _ => Err(Problem::new(Code::PermissionDenied)
                .detail("the Origin header is missing or foreign")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_contract::{Access, From};
    use bembel_core::Permission;

    #[test]
    fn origins_fit_the_credential() {
        let ok = |kind, value| origin_of(kind, value).is_ok();
        assert_eq!(
            origin_of(AuthKind::BrowserSession, None).unwrap(),
            Origin::Ui
        );
        assert_eq!(
            origin_of(AuthKind::Token(TokenKind::Agent), None).unwrap(),
            Origin::Mcp
        );
        assert!(ok(AuthKind::BrowserSession, Some("ui")));
        assert!(!ok(AuthKind::BrowserSession, Some("cli")));
        assert!(!ok(AuthKind::Token(TokenKind::Personal), Some("ui")));
        assert!(ok(AuthKind::Token(TokenKind::Service), Some("adapter:fnt")));
        assert!(!ok(AuthKind::Token(TokenKind::Agent), Some("adapter:fnt")));
        assert!(!ok(AuthKind::Token(TokenKind::Agent), Some("chat")));
        assert!(!ok(AuthKind::CliSession, Some("system")));
        assert!(!ok(AuthKind::Jwt, Some("nonsense")));
    }

    #[test]
    fn cookies_and_join_rules() {
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::COOKIE,
            "a=1; bembel_session=s3cret ; b=2".parse().unwrap(),
        );
        assert_eq!(cookie(&headers, SESSION_COOKIE), Some("s3cret"));
        assert_eq!(cookie(&headers, "c"), None);
        assert!(needs_join_approve(&Access::Space(
            Permission::JoinApprove,
            From::Path
        )));
        assert!(!needs_join_approve(&Access::Own("screen")));
        assert_eq!(
            public_origin("https://bembel.example.org/ui").as_deref(),
            Some("https://bembel.example.org")
        );
    }
}
