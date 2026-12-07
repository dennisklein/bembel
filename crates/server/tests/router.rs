//! The router with stand-ins for authentication and access. No test here
//! reads the database: the pool connects on first use.

use std::sync::Arc;

use axum::body::Body;
use bembel_contract::Registry;
use bembel_core::{Config, Problem};
use bembel_engine::{Engine, PackRegistry};
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, DenyAll, FixedActor, NoAudit, NoAuth};
use bembel_server::{AppState, NoUi, router};
use bembel_store::sqlx::postgres::PgPoolOptions;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn state() -> AppState {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://bembel@localhost/none")
        .expect("lazy pool");
    AppState {
        engine: Engine::new(pool, Config::default(), PackRegistry::default()),
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(bembel_testkit::db::loose_session())),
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

fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).expect("request")
}

fn submit(body: &str) -> Request<Body> {
    Request::post("/v1/spaces/cfg/branches/main/commands")
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .expect("request")
}

#[tokio::test]
async fn probes() {
    let state = state();
    let (status, _, body) = call(state.clone(), get("/livez")).await;
    assert_eq!(
        (status, body.as_slice()),
        (StatusCode::OK, b"ok\n".as_slice())
    );

    let (status, ..) = call(state.clone(), get("/readyz")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    state.ready.set_schema_ok(true);
    let (status, ..) = call(state.clone(), get("/readyz")).await;
    assert_eq!(status, StatusCode::OK);
    state.ready.drain();
    let (status, ..) = call(state, get("/readyz")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn an_operation_runs_through_the_dispatch() {
    // A dry run needs no key, so the call reaches the handler.
    let empty = r#"{"commands": [], "dry_run": true}"#;
    let (status, headers, body) = call(state(), submit(empty)).await;
    let problem: Problem = serde_json::from_slice(&body).expect("problem");
    // The dispatch adds the call data to the problem of the engine.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(headers["content-type"], "application/problem+json");
    assert_eq!(
        problem.instance.as_deref(),
        Some("/v1/spaces/cfg/branches/main/commands")
    );
    assert_eq!(
        problem.call_id.as_deref(),
        headers["x-call-id"].to_str().ok()
    );
    assert!(
        headers["bembel-actor"]
            .to_str()
            .expect("text")
            .starts_with("person:")
    );
}

#[tokio::test]
async fn bad_input_is_a_problem() {
    let (status, _, body) = call(state(), submit("{")).await;
    let problem: Problem = serde_json::from_slice(&body).expect("problem");
    assert_eq!(
        (status, problem.code.as_str()),
        (StatusCode::BAD_REQUEST, "request.invalid")
    );

    let (status, ..) = call(state(), submit(r#"{"commands": 7, "dry_run": true}"#)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let bad_path = Request::post("/v1/spaces/NO/branches/main/commands")
        .body(Body::from(r#"{"commands": [], "dry_run": true}"#))
        .expect("request");
    let (status, ..) = call(state(), bad_path).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, body) = call(state(), get("/v1/nothing")).await;
    let problem: Problem = serde_json::from_slice(&body).expect("problem");
    assert_eq!(
        (status, problem.code.as_str()),
        (StatusCode::NOT_FOUND, "not-found")
    );
}

#[tokio::test]
async fn no_call_without_credentials_or_permission() {
    let anonymous = AppState {
        auth: Arc::new(NoAuth),
        ..state()
    };
    let (status, headers, _) = call(anonymous, submit(r#"{"commands": []}"#)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("bembel-actor").is_none());

    let denied = AppState {
        authz: Arc::new(DenyAll),
        ..state()
    };
    let (status, ..) = call(denied, submit(r#"{"commands": []}"#)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_ui_paths_answer_without_ui_files() {
    let (status, headers, body) = call(state(), get("/spaces/cfg")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["content-type"]
            .to_str()
            .expect("text")
            .starts_with("text/html")
    );
    assert!(String::from_utf8_lossy(&body).contains("no UI files"));
    let (status, ..) = call(state(), get("/assets/app.js")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn answers_have_the_security_headers() {
    // The UI: no frames (no clickjacking), no inline script, no sniffing.
    for path in ["/", "/spaces/cfg", "/assets/app.js"] {
        let (_, headers, _) = call(state(), get(path)).await;
        let csp = headers["content-security-policy"].to_str().expect("text");
        assert_eq!(
            csp,
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'; \
             form-action 'self'",
            "{path}"
        );
        assert_eq!(headers["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(headers["referrer-policy"], "same-origin", "{path}");
    }
    // The API and the probes: no sniffing.
    for path in ["/livez", "/v1/nothing"] {
        let (_, headers, _) = call(state(), get(path)).await;
        assert_eq!(headers["x-content-type-options"], "nosniff", "{path}");
    }
}
