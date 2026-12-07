//! The finding, task and profile operations through the router.

use std::sync::Arc;

use axum::body::Body;
use bembel_contract::Registry;
use bembel_core::id::{Ulid, WordName};
use bembel_core::record::{Finding, Task, TaskState};
use bembel_core::{Actor, BranchSel, Code, Config, Page, Problem, SpaceName, SubjectKind};
use bembel_engine::tasks::{self, NewTask};
use bembel_engine::{Engine, PackRegistry, word_commands};
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, router};
use bembel_store::MIGRATOR;
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde::de::DeserializeOwned;
use sqlx::PgPool;
use tower::ServiceExt;

const READY: &str = "
word: profile
name: config/ready
description: A host that is ready.
applies_to: [config/host]
requires: [config/host.role]
";

struct Setup {
    state: AppState,
    engine: Engine,
    space_id: i16,
    team_id: uuid::Uuid,
}

async fn setup(pool: PgPool) -> Setup {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let space = db::space(&mut conn, "cfg", &team, &[]).await;
    let actor: Actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let engine = Engine::new(pool, Config::default(), PackRegistry::default())
        .with_access(Arc::new(bembel_engine::AllowAll))
        .with_clock(Arc::new(FakeClock::default()));
    let mut words = fixtures::config_words();
    words.push(fixtures::word(READY, 1));
    let name: SpaceName = "cfg".parse().unwrap();
    engine
        .write(&actor, &name, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                for word in words.clone() {
                    word_commands::put_word(cx, word).await?;
                }
                Ok(())
            })
        })
        .await
        .unwrap();
    let state = AppState {
        engine: engine.clone(),
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(actor)),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    Setup {
        state,
        engine,
        space_id: space.id,
        team_id: team.id,
    }
}

async fn call(state: &AppState, request: Request<Body>) -> (StatusCode, Vec<u8>) {
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, bytes.to_vec())
}

async fn get<T: DeserializeOwned>(state: &AppState, path: &str) -> (StatusCode, T) {
    let request = Request::get(path).body(Body::empty()).unwrap();
    let (status, body) = call(state, request).await;
    let value = serde_json::from_slice(&body)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&body)));
    (status, value)
}

async fn close(state: &AppState, task: &str, key: &str, body: &str) -> (StatusCode, Vec<u8>) {
    let request = Request::post(format!("/v1/spaces/cfg/tasks/{task}/close"))
        .header("content-type", "application/json")
        .header("idempotency-key", key)
        .body(Body::from(body.to_owned()))
        .unwrap();
    call(state, request).await
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn findings_list_answers_a_page(pool: PgPool) {
    let s = setup(pool).await;
    let (status, page): (_, Page<Finding>) = get(&s.state, "/v1/spaces/cfg/findings").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.items.is_empty() && page.next_page_token.is_none());

    let (status, _): (_, Page<Finding>) = get(
        &s.state,
        "/v1/spaces/cfg/findings?branch=main&level=stop&page_size=5",
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, problem): (_, Problem) =
        get(&s.state, "/v1/spaces/cfg/findings?level=fatal").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem:?}");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn tasks_list_and_close(pool: PgPool) {
    let s = setup(pool.clone()).await;
    let mut conn = pool.acquire().await.unwrap();
    let task = NewTask {
        space: s.space_id,
        thing: None,
        cause: "drift",
        owner_team: s.team_id,
        title: "The kernel drifts.",
        dedupe: "drift:a",
        due: None,
    };
    let id = tasks::open(&mut conn, &SeededIds::new(5), &task)
        .await
        .unwrap()
        .unwrap();

    let (status, page): (_, Page<Task>) =
        get(&s.state, "/v1/spaces/cfg/tasks?state=open&team=infra").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, id);

    let (status, body) = close(
        &s.state,
        &id.to_string(),
        "key-00000001",
        r#"{"state": "done"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let closed: Task = serde_json::from_slice(&body).unwrap();
    assert_eq!(closed.state, TaskState::Done);

    let (status, _) = close(
        &s.state,
        &id.to_string(),
        "key-00000002",
        r#"{"state": "done"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::GONE);
    let (status, _) = close(
        &s.state,
        &id.to_string(),
        "key-00000003",
        r#"{"state": "late"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, page): (_, Page<Task>) = get(&s.state, "/v1/spaces/cfg/tasks?state=open").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.items.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn profile_gap_reads_the_path(pool: PgPool) {
    let s = setup(pool).await;
    let space: SpaceName = "cfg".parse().unwrap();
    let kind: WordName = "config/host".parse().unwrap();
    let thing = s
        .engine
        .thing_id(&space, &kind, Ulid::from_parts(1_700_000_000_000, 1))
        .unwrap();
    let thing = thing.to_string().replace('/', "%2F");

    let path = format!("/v1/spaces/cfg/records/{thing}/profiles/config%2Fready");
    let (status, problem): (_, Problem) = get(&s.state, &path).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{problem:?}");
    assert!(problem.is(Code::NotFound), "{problem:?}");

    let path = format!("/v1/spaces/cfg/records/{thing}/profiles/config%2Fnone?context=main");
    let (status, problem): (_, Problem) = get(&s.state, &path).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem:?}");
    assert!(problem.is(Code::WordUnknown), "{problem:?}");
}
