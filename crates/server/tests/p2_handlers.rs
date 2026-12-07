//! The handlers of `commands.submit`, `events.list` and `holds.*` through
//! the router, with a database.

use std::sync::Arc;

use axum::body::Body;
use bembel_contract::Registry;
use bembel_core::event::EventType;
use bembel_core::{
    BranchId, BranchSel, ChangeSetId, CommandResult, Config, Problem, SpaceName, SubjectKind,
};
use bembel_engine::{AllowAll as EngineAllowAll, Engine, PackRegistry, word_commands};
use bembel_rules::NoRules;
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, router};
use bembel_store::state::{self, BranchRow};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const RACK: &str = "
word: kind
name: lab/rack
description: A rack.
fields:
  height: {type: integer}
pools:
  front: {min: 1, max: height}
";

const DEVICE: &str = "
word: kind
name: lab/device
description: A device.
fields:
  name: {type: string, required: true}
  rack: {type: ref, target: lab/rack}
  position: {type: integer, pool: 'rack#front'}
";

struct Setup {
    state: AppState,
    person: bembel_core::Actor,
    branch: BranchId,
    change_set: Uuid,
    rack: String,
}

async fn setup(pool: PgPool) -> Setup {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "lab").await;
    let space = db::space(&mut conn, "lab", &team, &[]).await;
    let person = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let engine = Engine::new(pool.clone(), Config::default(), PackRegistry::default())
        .with_access(Arc::new(EngineAllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(3)));
    let name: SpaceName = "lab".parse().unwrap();
    let rack = engine
        .write(&person, &name, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                for yaml in [RACK, DEVICE] {
                    let word = fixtures::declaration(yaml).name().clone();
                    let seq = cx
                        .emit(EventType::WordChanged, None, Some(&word), json!({}))
                        .await?;
                    word_commands::put_word(cx, fixtures::word(yaml, seq)).await?;
                }
                Ok(())
            })
        })
        .await;
    rack.unwrap();
    // A rack on main, written as a service would.
    let service = db::session(db::subject(&mut conn, SubjectKind::Service, "importer", None).await);
    sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
        .bind(space.id)
        .bind(json!({"direct_main": [{"service": "importer", "kinds": ["lab/rack"]}]}))
        .execute(&mut *conn)
        .await
        .unwrap();
    let batch = serde_json::from_value(json!({"commands": [
        {"op": "record.create", "kind": "lab/rack", "set": {"lab/rack.height": 10}}
    ]}))
    .unwrap();
    let made = engine
        .submit(&service, &name, &BranchSel::Main, batch)
        .await
        .unwrap();
    let rack = made.events[0].subject.clone().unwrap();

    let change_set = Uuid::new_v4();
    sqlx::query("INSERT INTO change_set (id, title, author) VALUES ($1, 'test', $2)")
        .bind(change_set)
        .bind(person.subject.uuid())
        .execute(&mut *conn)
        .await
        .unwrap();
    let id = Uuid::new_v4();
    let last = made.head;
    state::insert_branch(
        &mut conn,
        &BranchRow {
            id,
            space: space.id,
            name: "work".into(),
            is_main: false,
            author: Some(person.subject.uuid()),
            acts_for: None,
            change_set: Some(change_set),
            visibility: "space".into(),
            state: "open".into(),
            opened_seq: last,
            joined_seq: None,
            head_seq: last,
            head_at: None,
        },
    )
    .await
    .unwrap();
    let state = AppState {
        engine,
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(person.clone())),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    Setup {
        state,
        person,
        branch: BranchId::from_uuid(id),
        change_set,
        rack,
    }
}

async fn call(state: &AppState, request: Request<Body>) -> (StatusCode, Value) {
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

fn post(path: &str, key: Option<&str>, body: Value) -> Request<Body> {
    let mut request = Request::post(path).header("content-type", "application/json");
    if let Some(key) = key {
        request = request.header("idempotency-key", key);
    }
    request.body(Body::from(body.to_string())).unwrap()
}

fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn commands_submit_through_the_router(pool: PgPool) {
    let s = setup(pool).await;
    let path = format!("/v1/spaces/lab/branches/{}/commands", s.branch);
    let batch = json!({"commands": [
        {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}},
        {"op": "pool.allocate", "pool": format!("{}#front", s.rack), "holder": "$0", "size": 2}
    ]});

    let (status, problem) = call(&s.state, post(&path, None, batch.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "request.invalid");
    let (status, _) = call(&s.state, post(&path, Some("short"), batch.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let mut dry = batch.clone();
    dry["dry_run"] = json!(true);
    let (status, result) = call(&s.state, post(&path, None, dry)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["events"].as_array().unwrap().len(), 2);

    let (status, result) = call(&s.state, post(&path, Some("key-00000001"), batch)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["events"][1]["type"], "bembel.pool.allocated");
    assert_eq!(
        result["events"][1]["data"]["span"],
        json!({"from": 1, "to": 2})
    );
    assert_eq!(result["head"], result["events"][1]["bembelseq"]);

    let null = json!({"commands": [{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": null}}]});
    let (status, problem) = call(&s.state, post(&path, Some("key-00000002"), null)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let problem: Problem = serde_json::from_value(problem).unwrap();
    assert_eq!(problem.extra["command_index"], 0);

    let (status, problem) = call(
        &s.state,
        post(
            "/v1/spaces/lab/branches/main/commands",
            Some("key-00000003"),
            json!({"commands": [{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "b"}}]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(problem["code"], "permission.denied");

    let (status, list) = call(&s.state, get("/v1/spaces/lab/events?after=0&types=pool.*")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(list["next_after"], result["head"]);
    let (status, _) = call(&s.state, get("/v1/spaces/lab/events?colour=red")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&s.state, get("/v1/spaces/none/events")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn holds_through_the_router(pool: PgPool) {
    let s = setup(pool).await;
    let cs = ChangeSetId::from_uuid(s.change_set).to_string();
    let (status, hold) = call(
        &s.state,
        post(
            "/v1/spaces/lab/holds",
            Some("key-00000010"),
            json!({"pool": format!("{}#front", s.rack), "size": 3, "change_set": cs}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{hold}");
    assert_eq!(hold["span"], json!({"from": 1, "to": 3}));
    assert_eq!(hold["state"], "active");
    let id = hold["id"].as_str().unwrap().to_owned();

    let (status, page) = call(
        &s.state,
        get(&format!("/v1/spaces/lab/holds?change_set={cs}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["items"][0]["id"], id);
    let (status, _) = call(&s.state, get("/v1/spaces/lab/holds?state=lost")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, extended) = call(
        &s.state,
        post(
            &format!("/v1/spaces/lab/holds/{id}/extend"),
            Some("key-00000011"),
            json!({"expires_at": "2030-02-01T00:00:00Z"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{extended}");
    assert_eq!(extended["expires_at"], "2030-02-01T00:00:00Z");

    let path = format!("/v1/spaces/lab/branches/{}/commands", s.branch);
    let (status, result) = call(
        &s.state,
        post(
            &path,
            Some("key-00000012"),
            json!({"commands": [
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}},
                {"op": "pool.allocate", "pool": format!("{}#front", s.rack), "holder": "$0", "size": 1, "hold": id}
            ]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result["events"][1]["data"]["span"],
        json!({"from": 1, "to": 1})
    );

    let (status, released) = call(
        &s.state,
        post(
            &format!("/v1/spaces/lab/holds/{id}/release"),
            Some("key-00000013"),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{released}");
    assert_eq!(released["state"], "released");
    let (status, problem) = call(
        &s.state,
        post(
            "/v1/spaces/lab/holds/hold_01JF3Z7T5K8M2Q9W4X6Y1B0C3D/release",
            Some("key-00000014"),
            Value::Null,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
}

/// Claims a key for a `commands.submit` call on the branch of the setup,
/// as the dispatch does.
async fn claim(s: &Setup, key: &str, body: &Value) -> (String, bembel_server::idempotency::Claim) {
    use bembel_server::idempotency::{self, Begin};
    let path = format!("/v1/spaces/lab/branches/{}/commands", s.branch);
    let operation = *s.state.registry.get("commands.submit").unwrap();
    let mut headers = http::HeaderMap::new();
    headers.insert("idempotency-key", key.parse().unwrap());
    let print = idempotency::fingerprint(&operation, &path, None, &headers, Some(body), None);
    match idempotency::begin(&s.state, &s.person, &operation, key, &print)
        .await
        .unwrap()
    {
        Begin::Run(claim) => (path, claim),
        Begin::Replay(_) => panic!("the key is new"),
    }
}

async fn device_events(s: &Setup) -> i64 {
    let mut conn = s.state.pool().acquire().await.unwrap();
    sqlx::query_scalar("SELECT count(*) FROM event WHERE type = 'record.created' AND branch = $1")
        .bind(s.branch.uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_retry_after_a_crash_replays_the_answer(pool: PgPool) {
    use bembel_server::idempotency::AnswerHook;
    use bembel_server::{Answer, idempotency};
    let s = setup(pool).await;
    let body = json!({"commands": [
        {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}}
    ]});
    let (path, claim) = claim(&s, "key-crash-001", &body).await;

    // The call commits through the engine; the replica stops before the
    // dispatch ends the call.
    let hook = Arc::new(AnswerHook::new(claim.key(), Answer::json::<CommandResult>));
    let batch = serde_json::from_value(body.clone()).unwrap();
    let (lab, sel): (SpaceName, _) = ("lab".parse().unwrap(), BranchSel::Id(s.branch));
    let work = s.state.engine.submit(&s.person, &lab, &sel, batch);
    let first = bembel_engine::with_commit_hook(hook, work).await.unwrap();
    std::mem::forget(claim);
    assert_eq!(device_events(&s).await, 1);

    // Long after the time limit of the call, the retry gets the stored
    // answer and the batch does not run again.
    sqlx::query("UPDATE idempotency_key SET created_at = now() - interval '1 hour'")
        .execute(s.state.pool())
        .await
        .unwrap();
    let response = router(s.state.clone())
        .oneshot(post(&path, Some("key-crash-001"), body.clone()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[idempotency::IDEMPOTENT_REPLAYED], "true");
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let replayed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(replayed, serde_json::to_value(&first).unwrap());
    assert_eq!(device_events(&s).await, 1);

    // A normal keyed call stores its answer in the write transaction too.
    let (status, done) = call(&s.state, post(&path, Some("key-crash-002"), body.clone())).await;
    assert_eq!(status, StatusCode::OK);
    let (status, again) = call(&s.state, post(&path, Some("key-crash-002"), body)).await;
    assert_eq!((status, &again), (StatusCode::OK, &done));
    assert_eq!(device_events(&s).await, 2);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_lost_claim_rolls_the_write_back(pool: PgPool) {
    use bembel_core::Code;
    use bembel_server::Answer;
    use bembel_server::idempotency::AnswerHook;
    let s = setup(pool).await;
    let body = json!({"commands": [
        {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}}
    ]});
    let (_, claim) = claim(&s, "key-lost-0001", &body).await;
    // Another call takes the key over: the claim has a new time.
    sqlx::query("UPDATE idempotency_key SET created_at = now() - interval '1 hour'")
        .execute(s.state.pool())
        .await
        .unwrap();
    let hook = Arc::new(AnswerHook::new(claim.key(), Answer::json::<CommandResult>));
    let batch = serde_json::from_value(body).unwrap();
    let (lab, sel): (SpaceName, _) = ("lab".parse().unwrap(), BranchSel::Id(s.branch));
    let work = s.state.engine.submit(&s.person, &lab, &sel, batch);
    let problem = bembel_engine::with_commit_hook(hook, work)
        .await
        .unwrap_err();
    assert!(problem.is(Code::IdempotencyInProgress), "{problem}");
    assert_eq!(device_events(&s).await, 0);
    drop(claim);
}
