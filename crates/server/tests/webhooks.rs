//! Webhooks against a database and a receiver on a local address: the
//! operations, the access rules, signed deliveries, retries, the dead
//! delivery, the resume, redeliveries, the read rights of the owner and
//! the lease of the sender.

mod p6_common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bembel_core::event::EventType;
use bembel_core::time::SignedDuration;
use bembel_core::{Actor, BranchSel, SpaceName, Timestamp};
use bembel_engine::{Engine, PackRegistry};
use bembel_outbound::{Outbound, Policy};
use bembel_server::auth::session::Kind;
use bembel_server::webhooks::sender::{self, ATTEMPTS, DELAYS};
use bembel_server::workers::lease::{self, TTL};
use bembel_server::{AppState, NoUi};
use bembel_store::sqlx::{self, PgPool};
use bembel_testkit::{FakeClock, db};
use hmac::{Hmac, KeyInit, Mac};
use http::Method;
use p6_common::{Cred, call, conn, get, person, post as post_call, session};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio_util::sync::CancellationToken;

/// What the receiver got: the headers and the body of each call.
#[derive(Clone, Default)]
struct Inbox {
    calls: Arc<Mutex<Vec<(HeaderMap, String)>>>,
    /// The status of the next answers.
    status: Arc<Mutex<u16>>,
}

impl Inbox {
    fn calls(&self) -> Vec<(HeaderMap, String)> {
        self.calls.lock().unwrap().clone()
    }

    fn answer(&self, status: u16) {
        *self.status.lock().unwrap() = status;
    }
}

async fn receive(State(inbox): State<Inbox>, headers: HeaderMap, body: String) -> StatusCode {
    inbox.calls.lock().unwrap().push((headers, body));
    StatusCode::from_u16(*inbox.status.lock().unwrap()).unwrap()
}

/// A receiver on a local port. It answers `204` until a test changes it.
async fn receiver() -> (String, Inbox) {
    let inbox = Inbox::default();
    inbox.answer(204);
    let app = Router::new()
        .route("/hook", post(receive))
        .with_state(inbox.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://127.0.0.1:{}/hook", addr.port()), inbox)
}

/// The client of the tests: it lets the local receiver through.
fn client() -> Outbound {
    Outbound::new(
        Policy::default().permit_for_tests(["127.0.0.0/8".parse().unwrap()]),
        None,
    )
}

struct Setup {
    state: AppState,
    clock: Arc<FakeClock>,
    admin: Cred,
    cfg: SpaceName,
}

async fn setup(pool: PgPool) -> Setup {
    let mut config = p6_common::config(None);
    // A file per test: a write of the same file in a parallel test can
    // meet a read of the sender.
    let label = format!("webhook-key-{}", uuid::Uuid::new_v4());
    config.webhooks.secret_key_file = p6_common::secret_file(&label, "a webhook key");
    let clock = Arc::new(FakeClock::at(Timestamp::now()));
    let engine = Engine::new(pool, config, PackRegistry::default()).with_clock(clock.clone());
    let state = AppState::new(engine, Arc::new(NoUi));
    let mut c = conn(&state).await;
    let team = db::team(&mut c, "infra").await;
    db::space(&mut c, "cfg", &team, &[]).await;
    db::space(&mut c, "net", &team, &[]).await;
    let admin = person(&mut c, "ada").await;
    db::join_team(&mut c, admin, &team).await;
    drop(c);
    let admin = session(&state, admin, Kind::Cli).await;
    Setup {
        state,
        clock,
        admin,
        cfg: "cfg".parse().unwrap(),
    }
}

/// Appends one event on main of the space.
async fn event(state: &AppState, space: &SpaceName, etype: EventType) -> i64 {
    let actor = Actor::system(state.engine.ids.ulid(), "call_test");
    state
        .engine
        .write(&actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async move {
                cx.emit(etype, None, None, json!({"target": "cluster-facts"}))
                    .await
            })
        })
        .await
        .expect("event")
}

/// Creates a webhook through the API and points it at the receiver.
async fn hook(s: &Setup, url: &str, body: Value) -> (String, String) {
    let reply = post_call(&s.state, "/v1/webhooks", &s.admin, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let id = reply.body["id"].as_str().unwrap().to_owned();
    let secret = reply.body["secret"].as_str().unwrap().to_owned();
    // The API takes only https; the receiver of the test is plain http.
    sqlx::query("UPDATE webhook SET url = $1")
        .bind(url)
        .execute(s.state.pool())
        .await
        .unwrap();
    (id, secret)
}

async fn run(s: &Setup) -> usize {
    sender::run(&s.state, &client(), &CancellationToken::new())
        .await
        .expect("a run")
}

fn verify(secret: &str, headers: &HeaderMap, body: &str) -> bool {
    let id = headers["webhook-id"].to_str().unwrap();
    let ts = headers["webhook-timestamp"].to_str().unwrap();
    let key = STANDARD
        .decode(secret.strip_prefix("whsec_").unwrap())
        .unwrap();
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&key).unwrap();
    mac.update(format!("{id}.{ts}.{body}").as_bytes());
    let want = format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()));
    headers["webhook-signature"]
        .to_str()
        .unwrap()
        .split(' ')
        .any(|sig| sig == want)
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_delivery_is_signed_and_moves_the_cursor(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    let before = event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    let (id, secret) = hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    assert!(secret.starts_with("whsec_"));
    // A new webhook sends only new events.
    assert_eq!(run(&s).await, 0);
    let seq = event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    assert!(seq > before);
    assert_eq!(run(&s).await, 1);
    let calls = inbox.calls();
    assert_eq!(calls.len(), 1);
    let (headers, body) = &calls[0];
    assert_eq!(headers["webhook-id"], format!("dc1/cfg/{seq}").as_str());
    assert_eq!(headers["content-type"], "application/json");
    assert!(verify(&secret, headers, body));
    assert!(headers.get("x-bembel-signature").is_none());
    let event: Value = serde_json::from_str(body).unwrap();
    assert_eq!(event["type"], "bembel.export.built");
    assert_eq!(event["bembelseq"], seq);
    // The cursor moved: nothing more goes out.
    assert_eq!(run(&s).await, 0);
    let log = get(&s.state, &format!("/v1/webhooks/{id}/deliveries"), &s.admin).await;
    assert_eq!(log.status, StatusCode::OK, "{}", log.body);
    assert_eq!(log.body["items"][0]["state"], "delivered");
    assert_eq!(log.body["items"][0]["attempts"][0]["status"], 204);
    assert_eq!(log.body["items"][0]["event"], format!("dc1/cfg/{seq}"));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn type_filters_pass_other_events(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"],
               "types": ["branch.*"], "signature": "body-hmac"}),
    )
    .await;
    let built = event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    let joined = event(&s.state, &s.cfg, EventType::BranchJoined).await;
    assert_eq!(run(&s).await, 1);
    let calls = inbox.calls();
    assert_eq!(calls.len(), 1);
    let (headers, body) = &calls[0];
    assert_eq!(headers["webhook-id"], format!("dc1/cfg/{joined}").as_str());
    let digest = headers["x-bembel-hmac-sha256"].to_str().unwrap();
    assert_eq!(
        headers["x-bembel-signature"].to_str().unwrap(),
        format!("sha256={digest}")
    );
    assert!(body.contains("bembel.branch.joined"));
    let after: i64 = sqlx::query_scalar("SELECT after FROM webhook_space")
        .fetch_one(s.state.pool())
        .await
        .unwrap();
    assert!(after >= joined && joined > built);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn nine_failed_attempts_disable_the_webhook_and_enabling_resumes(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    inbox.answer(500);
    let (id, _) = hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    let seq = event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    assert_eq!(run(&s).await, 1);
    // The next attempt waits 5 s.
    assert_eq!(run(&s).await, 0);
    assert_eq!(inbox.calls().len(), 1);
    for (i, wait) in DELAYS.iter().enumerate() {
        s.clock.advance(SignedDuration::from_secs(*wait));
        run(&s).await;
        assert_eq!(inbox.calls().len(), i + 2);
    }
    assert_eq!(inbox.calls().len(), ATTEMPTS as usize);
    // The session of the setup ends in the 33 hours of the attempts: the
    // calls of the API go at the time of the database again.
    s.clock.set(Timestamp::now());
    let admin = s.admin.clone();
    // Each attempt sent the same event id and the same body.
    let calls = inbox.calls();
    assert!(calls.iter().all(|(h, b)| {
        h["webhook-id"] == format!("dc1/cfg/{seq}").as_str() && *b == calls[0].1
    }));
    let got = get(&s.state, "/v1/webhooks", &admin).await;
    assert_eq!(got.body["items"][0]["enabled"], false);
    let reason = got.body["items"][0]["disabled_reason"].as_str().unwrap();
    assert!(reason.contains("9 attempts"), "{reason}");
    let disabled: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE type = 'webhook.disabled'")
            .fetch_one(s.state.pool())
            .await
            .unwrap();
    assert_eq!(disabled, 1);
    // A disabled webhook sends nothing, also not new events.
    event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    assert_eq!(run(&s).await, 0);
    // Enabling resumes at the dead delivery, with a new set of attempts.
    inbox.answer(200);
    let reply = call(
        &s.state,
        Method::PATCH,
        &format!("/v1/webhooks/{id}"),
        &admin,
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["enabled"], true);
    run(&s).await;
    let calls = inbox.calls();
    assert_eq!(
        calls[ATTEMPTS as usize].0["webhook-id"],
        format!("dc1/cfg/{seq}").as_str()
    );
    // Then the event after it; webhook.disabled came before it.
    assert!(calls.len() >= ATTEMPTS as usize + 2);
    let log = get(&s.state, &format!("/v1/webhooks/{id}/deliveries"), &admin).await;
    let states: Vec<&str> = log.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["state"].as_str().unwrap())
        .collect();
    assert!(states.iter().all(|s| *s == "delivered"), "{states:?}");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_deny_list_counts_as_a_failed_attempt(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    let (id, _) = hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    // The standard client denies the loopback receiver.
    let standard = bembel_server::metrics::outbound_client(s.state.config());
    sender::run(&s.state, &standard, &CancellationToken::new())
        .await
        .unwrap();
    assert!(inbox.calls().is_empty());
    let log = get(&s.state, &format!("/v1/webhooks/{id}/deliveries"), &s.admin).await;
    let error = log.body["items"][0]["attempts"][0]["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("denied"), "{error}");
    assert_eq!(log.body["items"][0]["state"], "pending");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn redeliver_sends_the_same_event_again(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    let (id, _) = hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    run(&s).await;
    let log = get(&s.state, &format!("/v1/webhooks/{id}/deliveries"), &s.admin).await;
    let first = log.body["items"][0]["id"].as_str().unwrap().to_owned();
    let reply = post_call(
        &s.state,
        &format!("/v1/webhooks/{id}/deliveries/{first}/redeliver"),
        &s.admin,
        json!({}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["manual"], true);
    assert_eq!(reply.body["state"], "pending");
    run(&s).await;
    let calls = inbox.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0["webhook-id"], calls[1].0["webhook-id"]);
    assert_eq!(calls[0].1, calls[1].1);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_owner_needs_read_rights(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    // The owner leaves the owner team of the space.
    sqlx::query("DELETE FROM subject_team")
        .execute(s.state.pool())
        .await
        .unwrap();
    bembel_server::access::invalidate();
    event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    run(&s).await;
    assert!(inbox.calls().is_empty());
    let (enabled, reason): (bool, Option<String>) =
        sqlx::query_as("SELECT enabled, disabled_reason FROM webhook")
            .fetch_one(s.state.pool())
            .await
            .unwrap();
    assert!(!enabled);
    assert!(reason.unwrap().contains("cannot read the space cfg"));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_sender_without_its_lease_writes_nothing(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    let pool = s.state.pool().clone();
    let old = lease::take(&pool, "replica-a", "webhook-sender", TTL)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE job_lease SET expires_at = now() WHERE name = 'webhook-sender'")
        .execute(&pool)
        .await
        .unwrap();
    lease::take(&pool, "replica-b", "webhook-sender", TTL)
        .await
        .unwrap()
        .unwrap();
    let client = client();
    let stop = CancellationToken::new();
    let _ = lease::fenced(old, sender::run(&s.state, &client, &stop)).await;
    // The attempt went out, but its record rolled back: the next holder
    // sends the event again, and the receiver drops it by webhook-id.
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM webhook_delivery")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    assert!(inbox.calls().len() <= 1);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_operations_keep_to_the_admins_of_all_spaces(pool: PgPool) {
    let s = setup(pool).await;
    let mut c = conn(&s.state).await;
    let viewer = person(&mut c, "vic").await;
    let cfg: i16 = sqlx::query_scalar("SELECT id FROM space WHERE name = 'cfg'")
        .fetch_one(&mut *c)
        .await
        .unwrap();
    db::grant(&mut c, viewer, "viewer", Some(cfg)).await;
    let stranger = person(&mut c, "sam").await;
    drop(c);
    let viewer = session(&s.state, viewer, Kind::Cli).await;
    let stranger = session(&s.state, stranger, Kind::Cli).await;

    let bad = post_call(
        &s.state,
        "/v1/webhooks",
        &s.admin,
        json!({"url": "http://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    let bad = post_call(
        &s.state,
        "/v1/webhooks",
        &s.admin,
        json!({"url": "https://169.254.169.254/x", "spaces": ["cfg"]}),
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    let bad = post_call(
        &s.state,
        "/v1/webhooks",
        &s.admin,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"], "types": ["nope"]}),
    )
    .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    let denied = post_call(
        &s.state,
        "/v1/webhooks",
        &viewer,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);

    let made = post_call(
        &s.state,
        "/v1/webhooks",
        &s.admin,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg", "net"]}),
    )
    .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let id = made.body["id"].as_str().unwrap();
    let path = format!("/v1/webhooks/{id}");
    // The list and the answers never show the secret again.
    let list = get(&s.state, "/v1/webhooks", &s.admin).await;
    assert_eq!(list.body["items"].as_array().unwrap().len(), 1);
    assert!(list.body["items"][0].get("secret").is_none());
    assert_eq!(
        get(&s.state, "/v1/webhooks?space=net", &s.admin).await.body["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        get(&s.state, "/v1/webhooks", &viewer).await.body["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // A reader of a space gets 403; a stranger gets 404.
    let reply = call(&s.state, Method::DELETE, &path, &viewer, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let reply = call(&s.state, Method::DELETE, &path, &stranger, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let reply = post_call(
        &s.state,
        &format!("{path}/rotate-secret"),
        &stranger,
        json!({}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    let rotated = post_call(
        &s.state,
        &format!("{path}/rotate-secret"),
        &s.admin,
        json!({}),
    )
    .await;
    assert_eq!(rotated.status, StatusCode::OK, "{}", rotated.body);
    assert_ne!(rotated.body["secret"], made.body["secret"]);
    let after = get(&s.state, "/v1/webhooks", &s.admin).await;
    assert_eq!(
        after.body["items"][0]["old_secret_until"],
        rotated.body["old_secret_until"]
    );

    let reply = call(&s.state, Method::DELETE, &path, &s.admin, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let mut c = conn(&s.state).await;
    let audited = p6_common::audit_rows(&mut c, "audit", "webhooks.create", "ok").await;
    assert_eq!(audited, 1);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn without_a_key_file_there_are_no_webhooks(pool: PgPool) {
    let s = setup(pool).await;
    let mut config = (*s.state.engine.config).clone();
    config.webhooks.secret_key_file = String::new();
    let engine = Engine::new(s.state.pool().clone(), config, PackRegistry::default());
    let state = AppState::new(engine, Arc::new(NoUi));
    let reply = post_call(
        &state,
        "/v1/webhooks",
        &s.admin,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_new_url_from_another_admin_changes_the_owner(pool: PgPool) {
    let s = setup(pool).await;
    let (url, inbox) = receiver().await;
    inbox.answer(500);
    let (id, _) = hook(
        &s,
        &url,
        json!({"url": "https://hooks.example.org/x", "spaces": ["cfg"]}),
    )
    .await;
    let seq = event(&s.state, &s.cfg, EventType::ExportBuilt).await;
    run(&s).await;
    assert_eq!(inbox.calls().len(), 1);
    let mut c = conn(&s.state).await;
    let bea = person(&mut c, "bea").await;
    let team: uuid::Uuid = sqlx::query_scalar("SELECT id FROM team WHERE handle = 'infra'")
        .fetch_one(&mut *c)
        .await
        .unwrap();
    sqlx::query("INSERT INTO subject_team (subject, team) VALUES ($1, $2)")
        .bind(bea.uuid())
        .bind(team)
        .execute(&mut *c)
        .await
        .unwrap();
    drop(c);
    bembel_server::access::invalidate();
    let bea_cred = session(&s.state, bea, Kind::Cli).await;
    let reply = call(
        &s.state,
        Method::PATCH,
        &format!("/v1/webhooks/{id}"),
        &bea_cred,
        Some(json!({"url": "https://hooks.example.org/y"})),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["owner"], bea.to_string());
    // The open delivery went: the event goes again, read with the rights
    // of the new owner.
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM webhook_delivery")
        .fetch_one(s.state.pool())
        .await
        .unwrap();
    assert_eq!(open, 0);
    sqlx::query("UPDATE webhook SET url = $1")
        .bind(&url)
        .execute(s.state.pool())
        .await
        .unwrap();
    inbox.answer(204);
    assert_eq!(run(&s).await, 1);
    let calls = inbox.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].0["webhook-id"], format!("dc1/cfg/{seq}").as_str());
}
