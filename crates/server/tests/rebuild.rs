//! `spaces.rebuild` over HTTP: a long-running operation whose result is
//! the rebuild report.

use std::sync::Arc;

use axum::body::Body;
use bembel_contract::Registry;
use bembel_core::Config;
use bembel_engine::{Engine, PackRegistry};
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, router};
use bembel_store::MIGRATOR;
use bembel_testkit::db;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

async fn state(pool: &PgPool) -> AppState {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let engine = Engine::new(pool.clone(), Config::default(), PackRegistry::default())
        .with_access(Arc::new(bembel_engine::AllowAll))
        .with_clock(Arc::new(bembel_testkit::FakeClock::default()));
    AppState {
        engine,
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(db::loose_session())),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    }
}

/// Starts a rebuild of `cfg` and waits for its result.
async fn rebuild(state: &AppState, pool: &PgPool, key: &str) -> Value {
    let request = Request::post("/v1/spaces/cfg/rebuild")
        .header("idempotency-key", key)
        .body(Body::empty())
        .unwrap();
    let response = router(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let answer: Value = serde_json::from_slice(&body).unwrap();
    let id: bembel_core::id::OperationId = answer["id"].as_str().unwrap().parse().unwrap();
    for _ in 0..100 {
        let (state, result): (String, Option<Value>) =
            sqlx::query_as("SELECT state, result FROM operation WHERE id = $1")
                .bind(id.uuid())
                .fetch_one(pool)
                .await
                .unwrap();
        if state == "done" {
            return result.unwrap();
        }
        assert_ne!(state, "failed");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the rebuild does not end");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_rebuild_reports_equal_state_and_each_difference(pool: PgPool) {
    let state = state(&pool).await;
    let report = rebuild(&state, &pool, &format!("{:032x}", 1)).await;
    assert_eq!(report["space"], "cfg");
    assert_eq!(report["equal"], true);
    assert_eq!(report["differences"], json!([]));

    // A word row without an event is a difference.
    sqlx::query(
        "INSERT INTO word (space, branch, name, wtype, release, revision, state, body, seq) \
         SELECT b.space, b.id, 'infra/extra', 'kind', 1, 1, 'active', '{}', 0 \
         FROM branch b JOIN space s ON s.id = b.space WHERE s.name = 'cfg' AND b.is_main",
    )
    .execute(&pool)
    .await
    .unwrap();
    let report = rebuild(&state, &pool, &format!("{:032x}", 2)).await;
    assert_eq!(report["equal"], false);
    assert_eq!(report["difference_count"], 1);
    assert_eq!(report["differences"][0]["table"], "word");
    assert_eq!(report["differences"][0]["key"], "infra/extra");
}
