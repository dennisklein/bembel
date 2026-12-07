//! Shared parts of the access tests: a server state with the standard
//! authenticators, seeds and calls through the router.

#![allow(dead_code)]

use std::sync::Arc;

use axum::body::Body;
use bembel_core::access::TokenKind;
use bembel_core::time::SignedDuration;
use bembel_core::{Config, SubjectId, SubjectKind};
use bembel_engine::{Engine, PackRegistry};
use bembel_server::auth::secret::{self, Sealer};
use bembel_server::auth::session::{self, Kind, OidcTokens};
use bembel_server::auth::standard::{CSRF_HEADER, SESSION_COOKIE};
use bembel_server::{AppState, NoUi, router};
use bembel_store::Conn;
use bembel_store::sqlx::{self, PgPool};
use bembel_testkit::db;
use http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

pub const PUBLIC_URL: &str = "https://bembel.example.org";

/// A file with this text in the temporary directory. Its name is unique
/// to the process and the label.
pub fn secret_file(label: &str, text: &str) -> String {
    let path = std::env::temp_dir().join(format!("p6-{}-{label}", std::process::id()));
    std::fs::write(&path, text).expect("secret file");
    path.to_string_lossy().into_owned()
}

/// A configuration for tests. With an issuer, the login paths use it.
pub fn config(issuer: Option<&str>) -> Config {
    let mut config = Config {
        public_url: PUBLIC_URL.into(),
        ..Config::default()
    };
    if let Some(issuer) = issuer {
        config.auth.issuer = issuer.into();
        config.auth.allow_http_issuer = true;
    }
    config.auth.client_secret_file =
        secret_file("client-secret", bembel_testkit::oidc::CLIENT_SECRET);
    config.auth.session_key_file = secret_file("session-key", "a key for tests");
    config
}

/// The state of the binary over the test database.
pub fn state(pool: PgPool, config: Config) -> AppState {
    AppState::new(
        Engine::new(pool, config, PackRegistry::default()),
        Arc::new(NoUi),
    )
}

/// The credential of a call.
#[derive(Debug, Clone)]
pub enum Cred {
    Anonymous,
    Bearer(String),
    /// A CLI session: the cookie only.
    Cli(String),
    /// A browser session: the cookie, the CSRF value and `Origin`.
    Browser {
        secret: String,
        csrf: String,
    },
}

#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Reply {
    /// The `code` of a problem answer.
    pub fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }
}

pub fn request(method: Method, path: &str, cred: &Cred, body: Option<&Value>) -> Request<Body> {
    let write = method != Method::GET;
    let mut builder = Request::builder().method(method).uri(path);
    if write {
        // Each write has a key of its own: the same key gives the stored answer.
        builder = builder.header("idempotency-key", Uuid::new_v4().to_string());
    }
    match cred {
        Cred::Anonymous => {}
        Cred::Bearer(token) => {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        Cred::Cli(secret) => {
            builder = builder.header(header::COOKIE, format!("{SESSION_COOKIE}={secret}"));
        }
        Cred::Browser { secret, csrf } => {
            builder = builder
                .header(header::COOKIE, format!("{SESSION_COOKIE}={secret}"))
                .header(CSRF_HEADER, csrf)
                .header(header::ORIGIN, PUBLIC_URL);
        }
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(value).expect("json"))
        }
        None => Body::empty(),
    };
    builder.body(body).expect("request")
}

pub async fn send(state: &AppState, request: Request<Body>) -> Reply {
    let response = router(state.clone())
        .oneshot(request)
        .await
        .expect("response");
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Reply {
        status: parts.status,
        headers: parts.headers,
        body,
    }
}

pub async fn call(
    state: &AppState,
    method: Method,
    path: &str,
    cred: &Cred,
    body: Option<Value>,
) -> Reply {
    send(state, request(method, path, cred, body.as_ref())).await
}

pub async fn get(state: &AppState, path: &str, cred: &Cred) -> Reply {
    call(state, Method::GET, path, cred, None).await
}

pub async fn post(state: &AppState, path: &str, cred: &Cred, body: Value) -> Reply {
    call(state, Method::POST, path, cred, Some(body)).await
}

pub async fn conn(state: &AppState) -> bembel_store::sqlx::pool::PoolConnection<sqlx::Postgres> {
    state.pool().acquire().await.expect("conn")
}

/// A person that logged in just now: a personal token needs a recent
/// login.
pub async fn person(conn: &mut Conn, handle: &str) -> SubjectId {
    let id = db::subject(conn, SubjectKind::Person, handle, None).await;
    sqlx::query(
        "UPDATE subject SET last_login = now(), issuer = 'test', external_id = $2 WHERE id = $1",
    )
    .bind(id.uuid())
    .bind(format!("sub-{handle}"))
    .execute(conn)
    .await
    .expect("last login");
    id
}

/// A service with its row in `service`.
pub async fn service(conn: &mut Conn, handle: &str, space: i16) -> SubjectId {
    let id = db::subject(conn, SubjectKind::Service, handle, None).await;
    sqlx::query("INSERT INTO service (subject, space) VALUES ($1, $2)")
        .bind(id.uuid())
        .bind(space)
        .execute(conn)
        .await
        .expect("service");
    id
}

/// Opens a session of a person.
pub async fn session(state: &AppState, person: SubjectId, kind: Kind) -> Cred {
    let mut conn = conn(state).await;
    let opened = session::open(
        &mut conn,
        &state.engine,
        &Sealer::new(b"tests"),
        person.uuid(),
        kind,
        &OidcTokens::default(),
    )
    .await
    .expect("session");
    match kind {
        Kind::Cli => Cred::Cli(opened.secret),
        Kind::Browser => Cred::Browser {
            secret: opened.secret,
            csrf: opened.csrf,
        },
    }
}

/// Stores a token and returns its secret and id.
pub async fn mint(
    conn: &mut Conn,
    subject: SubjectId,
    kind: TokenKind,
    scopes: &[&str],
    spaces: Option<&[i16]>,
    life: SignedDuration,
) -> (String, Uuid) {
    let token = secret::new_token(kind);
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO token (id, subject, kind, hash, scopes, spaces, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))",
    )
    .bind(id)
    .bind(subject.uuid())
    .bind(kind.as_str())
    .bind(secret::hash(&token))
    .bind(scopes)
    .bind(spaces)
    .bind(life.as_secs_f64())
    .execute(conn)
    .await
    .expect("token");
    (token, id)
}

/// The count of rows of an audit table with these values.
pub async fn audit_rows(conn: &mut Conn, table: &str, operation: &str, outcome: &str) -> i64 {
    let sql = match table {
        "audit" => "SELECT count(*) FROM audit WHERE operation = $1 AND outcome = $2",
        _ => "SELECT count(*) FROM audit_access WHERE operation = $1 AND outcome = $2",
    };
    sqlx::query_scalar(sql)
        .bind(operation)
        .bind(outcome)
        .fetch_one(conn)
        .await
        .expect("audit count")
}
