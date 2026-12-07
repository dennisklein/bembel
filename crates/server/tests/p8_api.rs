//! The read operations through the router: query strings, entity tags,
//! the collector body limit and the write paths of observations.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::body::Body;
use bembel_contract::Registry;
use bembel_core::event::EventType;
use bembel_core::{BranchSel, Config, Problem, SpaceName};
use bembel_engine::pack::{RecordChange, RecordState};
use bembel_engine::{AllowAll as EngineAllowAll, Engine, PackRegistry, project, word_commands};
use bembel_rules::NoRules;
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, router};
use bembel_store::sqlx::postgres::PgPoolOptions;
use bembel_store::state::{self, RecordRow, ThingRow};
use bembel_testkit::{SeededIds, db, fixtures};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

fn state_of(engine: Engine, actor: bembel_core::Actor) -> AppState {
    AppState {
        engine,
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(actor)),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    }
}

async fn call(state: AppState, request: Request<Body>) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let response = router(state).oneshot(request).await.expect("response");
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes().to_vec();
    (parts.status, parts.headers, bytes)
}

fn collector(body: Vec<u8>) -> Request<Body> {
    Request::post("/v1/integrations/chef/data-collector")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .expect("request")
}

#[tokio::test]
async fn the_collector_takes_at_most_its_limit() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://bembel@localhost/none")
        .expect("lazy pool");
    let engine = Engine::new(pool, Config::default(), PackRegistry::default());
    let state = state_of(engine, db::loose_session());
    let limit = Config::default().limits.collector_body_bytes;
    assert_eq!(limit, 16 * 1024 * 1024);

    // A run start message padded to the limit: read, parsed, dropped.
    let head = br#"{"message_type": "run_start", "pad": ""#;
    let tail = br#""}"#;
    let mut body = head.to_vec();
    body.resize(limit - tail.len(), b'x');
    body.extend_from_slice(tail);
    assert_eq!(body.len(), limit);
    let (status, ..) = call(state.clone(), collector(body.clone())).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    body.insert(head.len(), b'x');
    assert_eq!(body.len(), limit + 1);
    let (status, _, bytes) = call(state, collector(body)).await;
    let problem: Problem = serde_json::from_slice(&bytes).expect("problem");
    assert_eq!(
        (status, problem.code.as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload.too-large")
    );
}

/// An engine on the test database with the space `cfg`, the fixture words
/// and one host with the key `fqdn`.
async fn landscape(pool: PgPool) -> (AppState, String) {
    let mut conn = pool.acquire().await.unwrap();
    bembel_store::partitions::ensure(&mut conn).await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let person = db::subject(&mut conn, bembel_core::SubjectKind::Person, "ada", None).await;
    let actor = db::session(person);
    let engine = Engine::new(pool.clone(), Config::default(), PackRegistry::default())
        .with_access(Arc::new(EngineAllowAll))
        .with_rules(Arc::new(NoRules))
        .with_ids(Arc::new(SeededIds::new(3)));
    let cfg: SpaceName = "cfg".parse().unwrap();
    let observed = "
word: aspect
name: config/facts
description: Facts of a host.
applies_to: [config/host]
fields:
  kernel: {type: string, mode: observed, sources: [ansible]}
";
    let id = engine
        .write(&actor, &cfg, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                for yaml in [fixtures::HOST, fixtures::GROUP, fixtures::ROLE, observed] {
                    let seq = cx
                        .emit(EventType::WordChanged, None, None, json!({}))
                        .await?;
                    word_commands::put_word(cx, fixtures::word(yaml, seq)).await?;
                }
                let kind = cx
                    .words
                    .get(&"config/host".parse().unwrap())
                    .cloned()
                    .unwrap();
                let id = cx
                    .engine
                    .thing_id(&cx.space_name, &kind.name, cx.engine.ids.ulid())?;
                let seq = cx
                    .emit(EventType::RecordCreated, Some(&id), None, json!({}))
                    .await?;
                state::insert_thing(
                    cx.conn,
                    &ThingRow {
                        ulid: id.uuid(),
                        id_text: id.to_string(),
                        home_space: cx.space.id,
                        kind: kind.name.to_string(),
                        state: "active".into(),
                        branch: None,
                        merged_into: None,
                    },
                )
                .await
                .unwrap();
                let after = RecordState {
                    values: serde_json::from_value(
                        json!({"config/host.fqdn": "cn-017.example.org", "config/host.cores": 8}),
                    )
                    .unwrap(),
                    ..RecordState::default()
                };
                let row = RecordRow {
                    space: cx.space.id,
                    branch: cx.branch.id,
                    thing: id.uuid(),
                    is_home: true,
                    vals: serde_json::to_value(&after.values).unwrap(),
                    estimates: Vec::new(),
                    sketch: false,
                    lc_state: None,
                    deleted: false,
                    base: None,
                    base_seq: None,
                    seq,
                };
                let change = RecordChange {
                    id: &id,
                    kind: &kind,
                    before: None,
                    after: Some(&after),
                };
                project::put_record(cx, &change, &row).await?;
                Ok(id)
            })
        })
        .await
        .unwrap();
    (state_of(engine, actor), id.ulid.to_string())
}

fn json_request(method: &str, path: &str, body: Value) -> Request<Body> {
    static KEYS: AtomicU32 = AtomicU32::new(0);
    let key = format!("key-{:08}", KEYS.fetch_add(1, Ordering::Relaxed));
    Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", key)
        .body(Body::from(body.to_string()))
        .expect("request")
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn records_and_observations_through_the_router(pool: PgPool) {
    let (state, ulid) = landscape(pool).await;
    let path = format!("/v1/spaces/cfg/records/{ulid}?fields=host.fqdn&fields=config%2Fhost.cores");
    let (status, _, body) = call(
        state.clone(),
        Request::get(&path).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let record: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        record["fields"],
        json!({"host.fqdn": "cn-017.example.org", "config/host.cores": 8})
    );
    assert_eq!(record["allowed"][0], json!("record.update"));

    let (status, ..) = call(
        state.clone(),
        Request::get(format!("/v1/spaces/cfg/records/{ulid}?colour=red"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let batch = json!({"source": "ansible", "items": [
        {"thing": record["id"], "field": "config/facts.kernel", "value": "5.14.0",
         "as_of": "2026-01-01T00:00:00Z"},
        {"thing": record["id"], "field": "config/host.cores", "value": 4,
         "as_of": "2026-01-01T00:00:00Z"}
    ]});
    let (status, _, body) = call(
        state.clone(),
        json_request("POST", "/v1/spaces/cfg/observations", batch),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let result: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["accepted"], json!(1));
    assert_eq!(result["rejected"][0]["index"], json!(1));

    let (status, _, body) = call(
        state.clone(),
        Request::get(format!(
            "/v1/spaces/cfg/records/{ulid}/observations?source=ansible"
        ))
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(list["latest"][0]["value"], json!("5.14.0"));

    let (status, _, body) = call(
        state.clone(),
        Request::get("/v1/search?q=cn-017")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let hits: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(hits["items"].as_array().map(Vec::len), Some(1));

    // `things.get` lists the spaces that hold a record of the thing.
    let (status, _, body) = call(
        state,
        Request::get(format!("/v1/things/{ulid}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let thing: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(thing["home_space"], json!("cfg"));
    assert_eq!(thing["spaces"], json!(["cfg"]));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn screens_carry_entity_tags(pool: PgPool) {
    let (state, _) = landscape(pool).await;
    let decl = json!({"screen": "fleet", "title": "Fleet", "panels": [
        {"id": "hosts", "view": "table", "of": "cfg:config/host@1", "columns": ["host.fqdn"]}
    ]});
    let put = |tag: Option<&str>| {
        let mut request = json_request("PUT", "/v1/screens/fleet", decl.clone());
        if let Some(tag) = tag {
            request
                .headers_mut()
                .insert("if-match", http::HeaderValue::from_str(tag).unwrap());
        }
        request
    };
    let (status, headers, body) = call(state.clone(), put(None)).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers["etag"], "\"1\"");
    let (status, headers, _) = call(state.clone(), put(Some("\"1\""))).await;
    assert_eq!(
        (status, &headers["etag"]),
        (StatusCode::OK, &http::HeaderValue::from_static("\"2\""))
    );
    let (status, _, body) = call(state.clone(), put(Some("\"1\""))).await;
    let problem: Problem = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(problem.extra["current_etag"], json!("\"2\""));

    let (status, headers, _) = call(
        state.clone(),
        Request::get("/v1/screens/fleet")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, &headers["etag"]),
        (StatusCode::OK, &http::HeaderValue::from_static("\"2\""))
    );

    let request = json!({"title": "Free units", "wish": "A view of free units.", "case": "Row B."});
    let (status, _, body) = call(state, json_request("POST", "/v1/requests", request)).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
}

/// A keyed request with a fixed key.
fn keyed(method: &str, path: &str, key: &str, body: Value) -> Request<Body> {
    let mut request = json_request(method, path, body);
    let key = http::HeaderValue::from_str(key).unwrap();
    request.headers_mut().insert("idempotency-key", key);
    request
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn requests_store_the_answer_in_the_write(pool: PgPool) {
    let (state, _) = landscape(pool.clone()).await;
    let mut conn = pool.acquire().await.unwrap();
    db::answer_in_write(&mut conn, &["request", "request_vote"]).await;
    let count = || async {
        let mut conn = pool.acquire().await.unwrap();
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM request")
            .fetch_one(&mut *conn)
            .await
            .unwrap()
    };
    let wish = json!({"title": "Free units", "wish": "A view of free units.", "case": "Row B."});

    // Without the space `landscape` the request has its own transaction.
    let create = || keyed("POST", "/v1/requests", "key-request-01", wish.clone());
    let (status, _, first) = call(state.clone(), create()).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&first)
    );
    let (status, headers, again) = call(state.clone(), create()).await;
    assert_eq!(
        (status, json_of(&again)),
        (StatusCode::CREATED, json_of(&first))
    );
    assert_eq!(headers["idempotent-replayed"], "true");
    assert_eq!(count().await, 1);

    // With it, the request and its event go in a write of the engine.
    let team = db::team(&mut conn, "landscape").await;
    db::space(&mut conn, "landscape", &team, &[]).await;
    let request = keyed("POST", "/v1/requests", "key-request-02", wish.clone());
    let (status, _, body) = call(state.clone(), request).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(count().await, 2);
    let id = json_of(&first)["id"].as_str().unwrap().to_owned();

    let vote = || {
        let path = format!("/v1/requests/{id}/vote");
        keyed("POST", &path, "key-request-03", json!({"note": "Me too."}))
    };
    let (status, _, first) = call(state.clone(), vote()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&first)
    );
    let (status, headers, again) = call(state.clone(), vote()).await;
    assert_eq!((status, json_of(&again)), (StatusCode::OK, json_of(&first)));
    assert_eq!(headers["idempotent-replayed"], "true");

    let update = || {
        let path = format!("/v1/requests/{id}");
        keyed(
            "PATCH",
            &path,
            "key-request-04",
            json!({"state": "accepted"}),
        )
    };
    let (status, _, first) = call(state.clone(), update()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&first)
    );
    assert_eq!(json_of(&first)["state"], "accepted");
    let (status, headers, again) = call(state, update()).await;
    assert_eq!((status, json_of(&again)), (StatusCode::OK, json_of(&first)));
    assert_eq!(headers["idempotent-replayed"], "true");
}
