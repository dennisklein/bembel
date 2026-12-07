//! The branch, join and change set handlers over the router, with the
//! database.

use std::sync::Arc;

use axum::body::Body;
use bembel_contract::Registry;
use bembel_core::{Actor, Config, SubjectKind};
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

fn state(pool: &PgPool, actor: Actor) -> AppState {
    AppState {
        engine: Engine::new(pool.clone(), Config::default(), PackRegistry::default())
            .with_access(Arc::new(bembel_engine::AllowAll)),
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(actor)),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    }
}

async fn send(
    state: &AppState,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if body.is_some() {
        request = request
            .header("content-type", "application/json")
            .header("idempotency-key", format!("key-{method}-{path}"));
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let response = router(state.clone())
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_branch_joins_over_rest(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let ada = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let app = state(&pool, ada.clone());

    let (status, branch) = send(
        &app,
        "POST",
        "/v1/spaces/cfg/branches",
        Some(json!({"name": "dns/fix-1"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{branch}");
    let base = format!("/v1/spaces/cfg/branches/{}", branch["id"].as_str().unwrap());

    let (status, listed) = send(&app, "GET", "/v1/spaces/cfg/branches?author=me", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    let (status, _) = send(
        &app,
        "POST",
        &format!("{base}/evidence"),
        Some(json!({"title": "Run", "media": "text/plain", "body": "ok"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, review) = send(
        &app,
        "POST",
        &format!("{base}/request-review"),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        (status, review["state"].as_str()),
        (StatusCode::OK, Some("review"))
    );
    let (status, forecast) = send(&app, "POST", &format!("{base}/forecast"), None).await;
    assert_eq!(status, StatusCode::OK, "{forecast}");
    let hash = forecast["hash"].as_str().unwrap().to_owned();

    // An agent never approves.
    let agent = db::subject(&mut conn, SubjectKind::Agent, "bot", Some(ada.subject)).await;
    let mut bot = db::session(agent);
    bot.acts_for = Some(ada.subject);
    let (status, problem) = send(
        &state(&pool, bot),
        "POST",
        &format!("{base}/approve"),
        Some(json!({"forecast_hash": hash})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");

    let (status, approval) = send(
        &app,
        "POST",
        &format!("{base}/approve"),
        Some(json!({"forecast_hash": hash})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{approval}");
    let (status, joined) = send(
        &app,
        "POST",
        &format!("{base}/join"),
        Some(json!({"forecast_hash": hash})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{joined}");
    assert!(joined["last_seq"].as_i64().unwrap() >= joined["first_seq"].as_i64().unwrap());
    let (_, got) = send(&app, "GET", &base, None).await;
    assert_eq!(got["state"], "joined");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_change_set_opens_and_stops_over_rest(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    db::space(&mut conn, "net", &team, &[]).await;
    let ada = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let app = state(&pool, ada);

    let (status, set) = send(
        &app,
        "POST",
        "/v1/change-sets",
        Some(json!({"title": "Rack 12", "spaces": ["cfg"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{set}");
    assert_eq!(set["state"], "open");
    let base = format!("/v1/change-sets/{}", set["id"].as_str().unwrap());
    let (status, branch) = send(
        &app,
        "POST",
        &format!("{base}/branches"),
        Some(json!({"space": "net"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{branch}");
    assert_eq!(branch["change_set"], set["id"]);
    let (status, got) = send(&app, "GET", &base, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(got["branches"].as_array().unwrap().len(), 2);
    let (status, page) = send(&app, "GET", "/v1/change-sets?state=open", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let (status, stopped) = send(
        &app,
        "POST",
        &format!("{base}/stop"),
        Some(json!({"reason": "no"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["state"], "stopped");
}
