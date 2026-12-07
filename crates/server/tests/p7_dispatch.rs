//! The dispatch with test entries: idempotency keys, rate, body and time
//! limits, `202` operations, call headers and `openapi.get`.
//! See `design/contract#conventions` and `design/contract#idempotency`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body as HttpBody;
use bembel_contract::{
    Access, Body, Client, Header, Idempotency, Method, Operation, Registry, Response, schema_of,
};
use bembel_core::access::{Actor, SubjectId, SubjectKind};
use bembel_core::{Code, Config, Problem, Ulid};
use bembel_engine::{Engine, PackRegistry};
use bembel_server::api::operations;
use bembel_server::call::{Answer, Call, Route, route};
use bembel_server::dispatch::etag;
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, dispatch, limits};
use bembel_store::sqlx::PgPool;
use http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct EchoBody {
    text: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct EchoAnswer {
    count: usize,
    text: String,
}

const fn post(name: &'static str, route: &'static str) -> Operation {
    Operation {
        body: Body::Json(schema_of::<EchoBody>),
        headers: &[Header::IdempotencyKey],
        idempotency: Idempotency::Required,
        clients: Client::ALL,
        summary: "A test entry.",
        ..Operation::new(
            name,
            Method::Post,
            route,
            Access::Own("test"),
            Response::Json(200, schema_of::<EchoAnswer>),
        )
    }
}

fn entries() -> Vec<Operation> {
    let ping = Operation {
        summary: "A test read.",
        ..Operation::new(
            "tests.ping",
            Method::Get,
            "/ping",
            Access::Own("test"),
            Response::Empty(204),
        )
    };
    let tagged = Operation {
        headers: &[Header::IfNoneMatch],
        summary: "A test read with a tag.",
        ..Operation::new(
            "tests.tagged",
            Method::Get,
            "/tagged",
            Access::Own("test"),
            Response::Json(200, schema_of::<EchoBody>),
        )
    };
    let commands = Operation {
        headers: &[],
        idempotency: Idempotency::None,
        ..post("commands.submit", "/commands")
    };
    let slow = Operation {
        timeout: Duration::from_millis(200),
        headers: &[],
        idempotency: Idempotency::None,
        ..post("tests.slow", "/slow")
    };
    let upload = Operation {
        body: Body::Stream("application/octet-stream"),
        headers: &[],
        idempotency: Idempotency::None,
        ..post("tests.upload", "/upload")
    };
    let long = Operation {
        headers: &[],
        idempotency: Idempotency::None,
        response: Response::Json(202, schema_of::<Value>),
        ..post("tests.long", "/long")
    };
    let mut all = vec![
        post("tests.echo", "/echo"),
        ping,
        tagged,
        commands,
        slow,
        upload,
        long,
    ];
    all.extend(bembel_contract::ops::operations::operations());
    all
}

/// The handlers of the test entries. `tests.echo` counts its runs; the
/// text `hold` waits for `release`; the text `fail` gives `409`.
fn handlers(count: Arc<AtomicUsize>, release: Arc<Notify>) -> Vec<Route> {
    let echo = move |call: Call| {
        let (count, release) = (count.clone(), release.clone());
        async move {
            let body: EchoBody = call.json()?;
            match body.text.as_str() {
                "hold" => release.notified().await,
                "fail" => return Err(Problem::new(Code::KeyTaken)),
                _ => {}
            }
            let count = count.fetch_add(1, Ordering::SeqCst) + 1;
            Answer::json(&EchoAnswer {
                count,
                text: body.text,
            })
        }
    };
    let mut routes = vec![
        route("tests.echo", echo.clone()),
        route("commands.submit", echo),
        route("tests.ping", |_| async { Ok(Answer::no_content()) }),
        route("tests.tagged", |call: Call| async move {
            let current = etag::tag(7);
            if let Some(answer) = etag::if_none_match(&call, &current) {
                return Ok(answer);
            }
            let body = EchoBody { text: "v7".into() };
            Ok(etag::with_tag(Answer::json(&body)?, &current))
        }),
        route("tests.slow", |_| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Ok(Answer::no_content())
        }),
        route("tests.upload", |mut call: Call| async move {
            let limit = call.state.config().limits.collector_body_bytes;
            let body = call.stream.take().expect("stream");
            let bytes = body
                .collect()
                .await
                .map_err(|e| limits::body_error(&e, limit))?
                .to_bytes();
            Answer::json(&json!({"bytes": bytes.len()}))
        }),
        route("tests.long", |call: Call| async move {
            operations::spawn(&call, None, |progress| async move {
                progress.set(json!({"done": 1, "total": 2})).await?;
                Ok(json!({"branch": "br_01JF3Z7T5K8M2Q9W4X6Y1B0C3D"}))
            })
            .await
        }),
    ];
    routes.extend(operations::routes());
    routes
}

struct Harness {
    state: AppState,
    app: Router,
    count: Arc<AtomicUsize>,
    release: Arc<Notify>,
}

/// A new id for each call.
fn ulid() -> Ulid {
    static COUNT: AtomicU64 = AtomicU64::new(1);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    Ulid::from_parts(1_893_456_000_000 + n, u128::from(n) << 32 | 0x5eed)
}

fn person() -> Actor {
    bembel_testkit::db::session(SubjectId::new(SubjectKind::Person, ulid()))
}

fn harness(pool: PgPool, config: Config, actor: Actor) -> Harness {
    let state = AppState {
        engine: Engine::new(pool, config, PackRegistry::default()),
        registry: Arc::new(Registry::of(entries())),
        auth: Arc::new(FixedActor(actor)),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    let count = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let routes = handlers(count.clone(), release.clone());
    let app = Router::new()
        .nest("/v1", dispatch::v1(&state, routes))
        .with_state(state.clone());
    Harness {
        state,
        app,
        count,
        release,
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or("")
    }
}

async fn send(app: &Router, request: Request<HttpBody>) -> Reply {
    let response = app.clone().oneshot(request).await.expect("response");
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn echo(key: Option<&str>, body: Value) -> Request<HttpBody> {
    let mut request = Request::post("/v1/echo").header("content-type", "application/json");
    if let Some(key) = key {
        request = request.header("idempotency-key", key);
    }
    request
        .body(HttpBody::from(body.to_string()))
        .expect("request")
}

async fn key_rows(pool: &PgPool, key: &str) -> i64 {
    bembel_store::sqlx::query_scalar("SELECT count(*) FROM idempotency_key WHERE key = $1")
        .bind(key)
        .fetch_one(pool)
        .await
        .expect("count")
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_retry_with_the_same_key_gives_the_first_answer(pool: PgPool) {
    let h = harness(pool.clone(), Config::default(), person());
    let first = send(&h.app, echo(Some("key-00000001"), json!({"text": "a"}))).await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.body, json!({"count": 1, "text": "a"}));
    assert!(first.headers.get("idempotent-replayed").is_none());

    // The same key and body: the stored answer, no second run.
    let again = send(&h.app, echo(Some("key-00000001"), json!({"text": "a"}))).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.body, first.body);
    assert_eq!(again.headers["idempotent-replayed"], "true");
    assert_eq!(h.count.load(Ordering::SeqCst), 1);

    // Key order and spaces of the body do not count.
    let spaced = Request::post("/v1/echo")
        .header("content-type", "application/json")
        .header("idempotency-key", "key-00000001")
        .body(HttpBody::from("{ \"text\" : \"a\" }"))
        .expect("request");
    assert_eq!(send(&h.app, spaced).await.body, first.body);

    // The same key with another body.
    let other = send(&h.app, echo(Some("key-00000001"), json!({"text": "b"}))).await;
    assert_eq!(other.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(other.code(), "idempotency.mismatch");

    // Keys are per subject: another person runs the call again.
    let stranger = harness(pool.clone(), Config::default(), person());
    let theirs = send(
        &stranger.app,
        echo(Some("key-00000001"), json!({"text": "b"})),
    )
    .await;
    assert_eq!(theirs.body, json!({"count": 1, "text": "b"}));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn key_rules(pool: PgPool) {
    let h = harness(pool.clone(), Config::default(), person());
    let missing = send(&h.app, echo(None, json!({"text": "a"}))).await;
    assert_eq!(
        (missing.status, missing.code()),
        (StatusCode::BAD_REQUEST, "request.invalid")
    );
    let short = send(&h.app, echo(Some("short"), json!({"text": "a"}))).await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST);

    // A dry run needs no key and stores nothing.
    let dry = send(&h.app, echo(None, json!({"text": "a", "dry_run": true}))).await;
    assert_eq!(dry.status, StatusCode::OK);
    let dry = send(
        &h.app,
        echo(Some("key-dry-0001"), json!({"text": "a", "dry_run": true})),
    )
    .await;
    assert_eq!(dry.status, StatusCode::OK);
    assert_eq!(key_rows(&pool, "key-dry-0001").await, 0);

    // A failed call stores nothing: a retry runs again.
    for _ in 0..2 {
        let failed = send(&h.app, echo(Some("key-fail-001"), json!({"text": "fail"}))).await;
        assert_eq!(failed.code(), "key.taken");
        assert!(failed.headers.get("idempotent-replayed").is_none());
    }
    assert_eq!(key_rows(&pool, "key-fail-001").await, 0);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_retry_while_the_first_call_runs_gives_409(pool: PgPool) {
    let h = harness(pool.clone(), Config::default(), person());
    let app = h.app.clone();
    let first = tokio::spawn(async move {
        send(&app, echo(Some("key-hold-001"), json!({"text": "hold"}))).await
    });
    while key_rows(&pool, "key-hold-001").await == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let started = std::time::Instant::now();
    let busy = send(&h.app, echo(Some("key-hold-001"), json!({"text": "hold"}))).await;
    assert!(
        started.elapsed() >= Duration::from_secs(4),
        "the retry waits"
    );
    assert_eq!(
        (busy.status, busy.code()),
        (StatusCode::CONFLICT, "idempotency.in-progress")
    );
    assert_eq!(busy.headers["retry-after"], "1");

    h.release.notify_one();
    let first = first.await.expect("first call");
    assert_eq!(first.status, StatusCode::OK);
    let replay = send(&h.app, echo(Some("key-hold-001"), json!({"text": "hold"}))).await;
    assert_eq!(replay.body, first.body);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn too_many_calls_give_429(pool: PgPool) {
    let mut config = Config::default();
    config.limits.calls_per_second = 3;
    config.limits.commands_per_second = 1;
    let h = harness(pool.clone(), config, person());
    let ping = || {
        Request::get("/v1/ping")
            .body(HttpBody::empty())
            .expect("request")
    };
    for _ in 0..3 {
        assert_eq!(send(&h.app, ping()).await.status, StatusCode::NO_CONTENT);
    }
    let refused = send(&h.app, ping()).await;
    assert_eq!(
        (refused.status, refused.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate.limited")
    );
    assert_eq!(refused.headers["retry-after"], "1");

    // Command calls have their own, lower limit.
    let mut config = Config::default();
    config.limits.commands_per_second = 1;
    let h = harness(pool, config, person());
    let submit = || {
        Request::post("/v1/commands")
            .header("content-type", "application/json")
            .body(HttpBody::from(r#"{"text": "a"}"#))
            .expect("request")
    };
    assert_eq!(send(&h.app, submit()).await.status, StatusCode::OK);
    let refused = send(&h.app, submit()).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(send(&h.app, ping()).await.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn large_bodies_give_413(pool: PgPool) {
    let mut config = Config::default();
    config.limits.body_bytes = 64;
    config.limits.collector_body_bytes = 64;
    let h = harness(pool, config, person());

    let big = send(
        &h.app,
        echo(Some("key-big-0001"), json!({"text": "x".repeat(100)})),
    )
    .await;
    assert_eq!(
        (big.status, big.code()),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload.too-large")
    );
    let fits = send(&h.app, echo(Some("key-fit-0001"), json!({"text": "x"}))).await;
    assert_eq!(fits.status, StatusCode::OK);

    // A stream with a length over the limit fails before the handler.
    let upload = |body: HttpBody| {
        Request::post("/v1/upload")
            .header("content-type", "application/octet-stream")
            .body(body)
            .expect("request")
    };
    let stated = Request::post("/v1/upload")
        .header("content-length", "65")
        .body(HttpBody::from(vec![b'x'; 65]))
        .expect("request");
    assert_eq!(
        send(&h.app, stated).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // A stream without a length fails while the handler reads it.
    let chunks = futures::stream::iter(vec![
        Ok::<_, std::io::Error>(bytes::Bytes::from(vec![b'x'; 40])),
        Ok(bytes::Bytes::from(vec![b'x'; 40])),
    ]);
    let streamed = send(&h.app, upload(HttpBody::from_stream(chunks))).await;
    assert_eq!(
        (streamed.status, streamed.code()),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload.too-large")
    );
    let small = send(&h.app, upload(HttpBody::from(vec![b'x'; 64]))).await;
    assert_eq!(small.body, json!({"bytes": 64}));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_call_ends_at_its_time_limit(pool: PgPool) {
    let h = harness(pool, Config::default(), person());
    let request = Request::post("/v1/slow")
        .header("content-type", "application/json")
        .body(HttpBody::from(r#"{"text": "a"}"#))
        .expect("request");
    let started = std::time::Instant::now();
    let reply = send(&h.app, request).await;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        (reply.status, reply.code()),
        (StatusCode::SERVICE_UNAVAILABLE, "server.unavailable")
    );
    assert_eq!(reply.headers["retry-after"], "1");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn long_work_answers_202_and_operations_get_reads_it(pool: PgPool) {
    let owner = person();
    let h = harness(pool.clone(), Config::default(), owner);
    let request = Request::post("/v1/long")
        .header("content-type", "application/json")
        .body(HttpBody::from(r#"{"text": "a"}"#))
        .expect("request");
    let accepted = send(&h.app, request).await;
    assert_eq!(accepted.status, StatusCode::ACCEPTED);
    let location = accepted.headers["location"]
        .to_str()
        .expect("text")
        .to_owned();
    let id = accepted.body["id"].as_str().expect("id").to_owned();
    assert_eq!(location, format!("/v1/operations/{id}"));
    assert_eq!(accepted.body["state"], "pending");

    let get = || {
        Request::get(&location)
            .body(HttpBody::empty())
            .expect("request")
    };
    let mut status = send(&h.app, get()).await;
    for _ in 0..100 {
        if status.body["state"] == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        status = send(&h.app, get()).await;
    }
    assert_eq!(status.status, StatusCode::OK);
    assert_eq!(
        status.body,
        json!({"id": id, "state": "done", "progress": {"done": 1, "total": 2},
               "result": {"branch": "br_01JF3Z7T5K8M2Q9W4X6Y1B0C3D"}, "problem": null})
    );

    // Another subject cannot read it; an unknown id is not found.
    let other = harness(pool, Config::default(), person());
    assert_eq!(send(&other.app, get()).await.status, StatusCode::NOT_FOUND);
    let unknown = Request::get(format!("/v1/operations/op_{}", ulid()))
        .body(HttpBody::empty())
        .expect("request");
    assert_eq!(send(&h.app, unknown).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn call_headers(pool: PgPool) {
    let actor = person();
    let h = harness(pool, Config::default(), actor.clone());
    let request = Request::get("/v1/ping")
        .header(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        )
        .header("bembel-origin", "cli")
        .body(HttpBody::empty())
        .expect("request");
    let reply = send(&h.app, request).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert!(
        reply.headers["x-call-id"]
            .to_str()
            .expect("text")
            .starts_with("call_")
    );
    assert_eq!(reply.headers["bembel-actor"], actor.subject.to_string());

    let bad = Request::get("/v1/ping")
        .header("bembel-origin", "browser")
        .body(HttpBody::empty())
        .expect("request");
    let reply = send(&h.app, bad).await;
    assert_eq!(
        (reply.status, reply.code()),
        (StatusCode::BAD_REQUEST, "request.invalid")
    );
    assert!(reply.headers.get("x-call-id").is_some());
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_known_tag_gives_304_with_the_tag(pool: PgPool) {
    let h = harness(pool, Config::default(), person());
    let first = send(
        &h.app,
        Request::get("/v1/tagged")
            .body(HttpBody::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.headers["etag"], "\"7\"");
    let again = Request::get("/v1/tagged")
        .header("if-none-match", "W/\"7\"")
        .body(HttpBody::empty())
        .expect("request");
    let response = h.app.clone().oneshot(again).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(response.headers()["etag"], "\"7\"");
    assert!(response.headers().get("content-type").is_none());
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    assert!(bytes.is_empty());
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_openapi_document_is_served(pool: PgPool) {
    let h = harness(pool, Config::default(), person());
    let reply = send(
        &h.app,
        Request::get("/v1/openapi.json")
            .body(HttpBody::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["openapi"], "3.1.0");
    assert_eq!(
        reply.body["paths"]["/echo"]["post"]["operationId"],
        "tests.echo"
    );
    assert_eq!(
        reply.body,
        bembel_contract::openapi::document(&h.state.registry)
    );
}
