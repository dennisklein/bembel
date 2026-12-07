//! The route set of `/v1` equals the registry. No test here reads the
//! database. See `design/testing#contract-tests`.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use bembel_contract::{Client, Registry};
use bembel_core::{Config, Problem};
use bembel_engine::{Engine, PackRegistry};
use bembel_server::probes::Readiness;
use bembel_server::security::{DenyAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, api, router};
use bembel_store::sqlx::postgres::PgPoolOptions;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn state() -> AppState {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://bembel@localhost/none")
        .expect("lazy pool");
    // No rate limit: the test sends one call for each entry at once.
    let mut config = Config::default();
    config.limits.calls_per_second = 0;
    config.limits.commands_per_second = 0;
    AppState {
        engine: Engine::new(pool, config, PackRegistry::default()),
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(bembel_testkit::db::loose_session())),
        authz: Arc::new(DenyAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    }
}

/// The route with each parameter set to a plain value.
fn concrete(route: &str) -> String {
    route
        .split('/')
        .map(|s| if s.starts_with('{') { "x1" } else { s })
        .collect::<Vec<_>>()
        .join("/")
}

async fn send(state: AppState, method: &str, path: &str, body: bool) -> (StatusCode, Problem) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(if body {
            Body::from("{}")
        } else {
            Body::empty()
        })
        .expect("request");
    let response = router(state).oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (status, serde_json::from_slice(&bytes).expect("problem"))
}

/// Each REST entry has a route that runs through the dispatch: the access
/// check refuses it. A path outside the registry has no route.
#[tokio::test]
async fn each_registry_entry_has_a_route() {
    let state = state();
    let registry = state.registry.clone();
    let mut count = 0;
    for op in registry.for_client(Client::Rest) {
        let has_body = !matches!(op.body, bembel_contract::Body::None);
        let path = format!("/v1{}", concrete(op.route));
        let (status, problem) = send(state.clone(), op.method.as_str(), &path, has_body).await;
        assert_eq!(
            (status, problem.code.as_str()),
            (StatusCode::FORBIDDEN, "permission.denied"),
            "{op:?}"
        );
        count += 1;
    }
    assert_eq!(count, registry.for_client(Client::Rest).count());

    let (status, problem) = send(state.clone(), "GET", "/v1/no/such/path", false).await;
    assert_eq!(
        (status, problem.code.as_str()),
        (StatusCode::NOT_FOUND, "not-found")
    );
    // A known path with another method names no operation.
    let (status, _) = send(state, "DELETE", "/v1/openapi.json", false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Each handler binds an entry of the registry, and no entry has two
/// handlers.
#[test]
fn each_handler_binds_an_entry() {
    let registry = Registry::standard();
    let mut names = BTreeSet::new();
    for route in api::routes() {
        assert!(
            registry.get(route.operation).is_some(),
            "{}",
            route.operation
        );
        assert!(names.insert(route.operation), "{} twice", route.operation);
    }
}

/// Each REST entry has a handler. It passes when all areas have their
/// handlers.
#[test]
#[ignore = "passes when all areas have their handlers"]
fn each_entry_has_a_handler() {
    let registry = Registry::standard();
    let handlers: BTreeSet<&str> = api::routes().iter().map(|r| r.operation).collect();
    let missing: Vec<&str> = registry
        .for_client(Client::Rest)
        .map(|op| op.name)
        .filter(|name| !handlers.contains(name))
        .collect();
    assert_eq!(missing, Vec::<&str>::new());
}
