//! Server-side sessions of the browser and the CLI. See `design/access#login`.

use bembel_core::id::from_uuid;
use bembel_core::time::SignedDuration;
use bembel_core::{
    Actor, AuthKind, Code, Origin, Problem, Result, Scope, SubjectId, SubjectKind, Timestamp,
};
use bembel_engine::Engine;
use bembel_store::{Conn, DbResultExt};
use http::request::Parts;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::oidc::{self, Provider, TokenResult};
use super::secret::{self, Sealer};
use super::standard::Standard;
use super::store;
use crate::security::Refusal;

/// A session ends after this idle time.
pub const IDLE: SignedDuration = SignedDuration::from_hours(8);
/// A session ends after this time in total.
pub const TOTAL: SignedDuration = SignedDuration::from_hours(24);
/// A session reads the groups claim again after this time.
pub const GROUPS_REFRESH: SignedDuration = SignedDuration::from_mins(5);
/// The shortest time between two writes of `last_seen_at`.
const TOUCH: SignedDuration = SignedDuration::from_secs(60);

/// The purpose of the sealed OIDC tokens of a session.
pub const SEALED_TOKENS: &str = "session-tokens";

/// The OIDC tokens that a session keeps, sealed with AES-256-GCM.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OidcTokens {
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

/// The kind of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Browser,
    Cli,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Browser => "browser",
            Kind::Cli => "cli",
        }
    }
}

/// A new session, with its secret. The secret is the cookie value.
#[derive(Debug, Clone)]
pub struct Opened {
    pub id: Uuid,
    pub secret: String,
    pub csrf: String,
    pub idle_end: Timestamp,
    pub total_end: Timestamp,
}

/// Opens a session for a person.
pub async fn open(
    conn: &mut Conn,
    engine: &Engine,
    sealer: &Sealer,
    person: Uuid,
    kind: Kind,
    tokens: &OidcTokens,
) -> Result<Opened> {
    let now = engine.clock.now();
    let secret = secret::random_text();
    let csrf = secret::random_text();
    let sealed = sealer.seal(
        SEALED_TOKENS,
        &serde_json::to_vec(tokens).unwrap_or_default(),
    );
    let opened = Opened {
        id: bembel_core::id::to_uuid(engine.ids.ulid()),
        secret,
        csrf,
        idle_end: now + IDLE,
        total_end: now + TOTAL,
    };
    store::create_session(
        conn,
        &store::NewSession {
            id: opened.id,
            hash: &secret::hash(&opened.secret),
            subject: person,
            kind: kind.as_str(),
            csrf: &opened.csrf,
            oidc_tokens: Some(&sealed),
            now,
            idle_end: opened.idle_end,
            total_end: opened.total_end,
        },
    )
    .await
    .db()?;
    Ok(opened)
}

/// The actor of a session cookie. A browser write needs the CSRF value and
/// the `Origin` of `public_url`; its refusal carries the actor.
pub(super) async fn actor(
    standard: &Standard,
    conn: &mut Conn,
    parts: &Parts,
    secret: &str,
    now: Timestamp,
) -> std::result::Result<Actor, Refusal> {
    let invalid = |detail: &str| Problem::new(Code::AuthInvalidToken).detail(detail);
    let row = store::session_by_hash(conn, &secret::hash(secret))
        .await
        .db()?
        .ok_or_else(|| invalid("unknown session"))?;
    if row.idle_end.min(row.total_end) <= now {
        return Err(invalid("the session ended").into());
    }
    if row.subject_disabled || row.subject_kind != "person" {
        return Err(invalid("the person is disabled").into());
    }
    let kind = if row.kind == "browser" {
        AuthKind::BrowserSession
    } else {
        AuthKind::CliSession
    };
    let actor = Actor {
        subject: SubjectId::new(SubjectKind::Person, from_uuid(row.subject)),
        acts_for: None,
        auth: kind,
        origin: Origin::Ui,
        scopes: Scope::ALL.iter().copied().collect(),
        spaces: None,
        record: None,
        call_id: String::new(),
    };
    if kind == AuthKind::BrowserSession
        && let Err(problem) = standard.write_check(parts, &row.csrf)
    {
        return Err(Refusal {
            problem,
            actor: Some(actor),
        });
    }
    if row.last_seen_at + TOUCH < now {
        store::touch_session(conn, row.id, now, now + IDLE)
            .await
            .db()?;
    }
    if row.groups_at + GROUPS_REFRESH <= now
        && let (Some(provider), Some(sealed)) = (standard.oidc(), row.oidc_tokens.clone())
    {
        let engine = standard.engine.clone();
        let tokens = standard
            .sealer()
            .open(SEALED_TOKENS, &sealed)
            .and_then(|plain| serde_json::from_slice::<OidcTokens>(&plain).ok());
        let sealer = standard.sealer.clone();
        let (id, person, groups_at) = (row.id, row.subject, row.groups_at);
        tokio::spawn(async move {
            if let Err(error) =
                refresh_groups(&engine, &provider, &sealer, id, person, groups_at, tokens).await
            {
                tracing::warn!(%error, "the groups refresh of a session fails");
            }
        });
    }
    Ok(actor)
}

/// Reads the groups claim again with the refresh token and sets the teams
/// of the person. Only one replica runs it for one session at a time.
async fn refresh_groups(
    engine: &Engine,
    provider: &Provider,
    sealer: &Sealer,
    session: Uuid,
    person: Uuid,
    groups_at: Timestamp,
    tokens: Option<OidcTokens>,
) -> std::result::Result<(), String> {
    let now = engine.clock.now();
    let mut conn = engine.pool.acquire().await.map_err(|e| e.to_string())?;
    let claimed = sqlx::query("UPDATE session SET groups_at = $3 WHERE id = $1 AND groups_at = $2")
        .bind(session)
        .bind(groups_at)
        .bind(now)
        .execute(&mut *conn)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
    if claimed == 0 {
        return Ok(());
    }
    let Some(refresh) = tokens.and_then(|t| t.refresh_token) else {
        return Ok(());
    };
    let auth = &engine.config.auth;
    let client_secret =
        bembel_core::config::read_secret(&auth.client_secret_file).unwrap_or_default();
    let answer = provider
        .token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &auth.client_id),
            ("client_secret", &client_secret),
        ])
        .await
        .map_err(|e| e.to_string())?;
    let TokenResult::Tokens(answer) = answer else {
        return Err("the provider refuses the refresh token".into());
    };
    let id_token = answer
        .id_token
        .clone()
        .ok_or("no id_token in the refresh answer")?;
    let claims = provider
        .verify(&id_token, &auth.client_id, now)
        .await
        .map_err(|e| e.to_string())?;
    let groups = oidc::groups(&claims, &auth.groups_claim);
    store::set_teams(&mut conn, person, &groups)
        .await
        .map_err(|e| e.to_string())?;
    let kept = OidcTokens {
        id_token: Some(id_token),
        refresh_token: answer.refresh_token.or(Some(refresh)),
    };
    let sealed = sealer.seal(
        SEALED_TOKENS,
        &serde_json::to_vec(&kept).unwrap_or_default(),
    );
    store::refresh_session(&mut conn, session, Some(&sealed), now)
        .await
        .map_err(|e| e.to_string())?;
    store::notify_access(&mut conn, Some(person))
        .await
        .map_err(|e| e.to_string())?;
    crate::access::invalidate();
    Ok(())
}
