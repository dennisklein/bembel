//! The metrics of commands, joins, rule evaluations, observed values and
//! dependencies, read from the `/metrics` output. The metrics are global to
//! the process, so this file holds one test.

use std::sync::Arc;

use axum::body::Body;
use bembel_core::event::EventType;
use bembel_core::{BranchSel, Config, SpaceName, SubjectKind};
use bembel_engine::{AllowAll as EngineAllowAll, Engine, PackRegistry, word_commands};
use bembel_server::security::{AllowAll, FixedActor};
use bembel_server::{AppState, NoUi, metrics, probes, router};
use bembel_testkit::db;
use bembel_testkit::fixtures;
use bembel_testkit::oidc::FakeIssuer;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const FACTS: &str = "
word: aspect
name: config/facts
description: Facts of a host.
applies_to: [config/host]
fields:
  kernel: {type: string, mode: observed, sources: [ansible]}
";

const NEEDS_ROLE: &str = "
word: rule
name: config/needs-role
description: A host has a role.
on: config/host
check: has(self.host.role)
level: warning
message: 'Host {host.fqdn} has no role.'
";

/// The space `cfg` with the fixture words, a rule and an observed field,
/// and a state with the meter of the binary.
async fn landscape(pool: PgPool, config: Config) -> AppState {
    let mut conn = pool.acquire().await.unwrap();
    bembel_store::partitions::ensure(&mut conn).await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let person = db::subject(&mut conn, SubjectKind::Person, "ada", None).await;
    let actor = db::session(person);
    let mut state = AppState::new(
        Engine::new(pool, config, PackRegistry::default()),
        Arc::new(NoUi),
    );
    state.engine = state.engine.clone().with_access(Arc::new(EngineAllowAll));
    state.auth = Arc::new(FixedActor(actor.clone()));
    state.authz = Arc::new(AllowAll);
    let cfg: SpaceName = "cfg".parse().unwrap();
    let words = [
        fixtures::HOST,
        fixtures::GROUP,
        fixtures::ROLE,
        FACTS,
        NEEDS_ROLE,
    ];
    state
        .engine
        .write(&actor, &cfg, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                for yaml in words {
                    let seq = cx
                        .emit(EventType::WordChanged, None, None, json!({}))
                        .await?;
                    word_commands::put_word(cx, fixtures::word(yaml, seq)).await?;
                }
                Ok(())
            })
        })
        .await
        .unwrap();
    state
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
            .header("idempotency-key", uuid::Uuid::new_v4().to_string());
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let response = router(state.clone())
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// The `/metrics` output of the metrics port.
async fn scrape() -> String {
    let response = metrics::router()
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The value of one series, or `None` when the output has no such line.
fn value(text: &str, series: &str) -> Option<f64> {
    text.lines()
        .find_map(|line| line.strip_prefix(series)?.strip_prefix(' '))
        .map(|v| v.parse().unwrap())
}

fn host(fqdn: &str, role: Option<&str>) -> Value {
    let mut set = json!({"config/host.fqdn": fqdn});
    if let Some(role) = role {
        set["config/host.role"] = json!(role);
    }
    json!({"op": "record.create", "kind": "config/host", "set": set})
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn engine_events_and_checks_show_in_the_metrics(pool: PgPool) {
    let state = landscape(pool.clone(), Config::default()).await;
    // A metric without a series is not in the output.
    let text = scrape().await;
    assert!(!text.contains("bembel_commands_total{"), "{text}");

    // Commands: two in one batch, a dry run and a batch that fails.
    let (status, branch) = send(
        &state,
        "POST",
        "/v1/spaces/cfg/branches",
        Some(json!({"name": "hosts"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{branch}");
    let base = format!("/v1/spaces/cfg/branches/{}", branch["id"].as_str().unwrap());
    let commands = format!("{base}/commands");
    let batch = json!({"commands": [
        host("cn-001.example.org", Some("login")),
        host("cn-002.example.org", Some("compute")),
    ]});
    let (status, answer) = send(&state, "POST", &commands, Some(batch)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let thing = answer["events"][0]["subject"].clone();
    assert!(thing.is_string(), "{answer}");
    let dry = json!({"commands": [host("cn-003.example.org", None)], "dry_run": true});
    let (status, answer) = send(&state, "POST", &commands, Some(dry)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let bad = json!({"commands": [host("NOT A NAME", None)]});
    let (status, answer) = send(&state, "POST", &commands, Some(bad)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");

    let text = scrape().await;
    let series = |result: &str| {
        format!(r#"bembel_commands_total{{op="record.create",result="{result}",space="cfg"}}"#)
    };
    assert_eq!(value(&text, &series("ok")), Some(2.0));
    assert_eq!(value(&text, &series("dry_run")), Some(1.0));
    assert_eq!(value(&text, &series("failed")), Some(1.0));
    // The rule holds for the hosts with a role and fails in the dry run.
    let findings = value(&text, r#"bembel_rule_evaluations_total{result="finding"}"#);
    assert!(findings.is_some_and(|n| n >= 1.0), "{text}");
    let passes = value(&text, r#"bembel_rule_evaluations_total{result="pass"}"#);
    assert!(passes.is_some_and(|n| n >= 2.0), "{text}");

    // A join, then a join with a stale forecast hash.
    let (status, forecast) = send(&state, "POST", &format!("{base}/forecast"), None).await;
    assert_eq!(status, StatusCode::OK, "{forecast}");
    let hash = json!({"forecast_hash": forecast["hash"]});
    let (status, answer) = send(
        &state,
        "POST",
        &format!("{base}/request-review"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = send(
        &state,
        "POST",
        &format!("{base}/approve"),
        Some(hash.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = send(&state, "POST", &format!("{base}/join"), Some(hash.clone())).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, other) = send(
        &state,
        "POST",
        "/v1/spaces/cfg/branches",
        Some(json!({"name": "other"})),
    )
    .await;
    let join = format!(
        "/v1/spaces/cfg/branches/{}/join",
        other["id"].as_str().unwrap()
    );
    let (status, answer) = send(&state, "POST", &join, Some(hash)).await;
    assert!(status.is_client_error(), "{status}: {answer}");

    // Observed values: one accepted, one rejected.
    let batch = json!({"source": "ansible", "items": [
        {"thing": thing, "field": "config/facts.kernel", "value": "6.1.0",
         "as_of": "2026-01-01T00:00:00Z"},
        {"thing": thing, "field": "config/host.cores", "value": 4,
         "as_of": "2026-01-01T00:00:00Z"}
    ]});
    let (status, answer) = send(&state, "POST", "/v1/spaces/cfg/observations", Some(batch)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["accepted"], json!(1), "{answer}");

    let text = scrape().await;
    assert_eq!(
        value(&text, r#"bembel_joins_total{result="ok",space="cfg"}"#),
        Some(1.0)
    );
    assert_eq!(
        value(&text, r#"bembel_joins_total{result="failed",space="cfg"}"#),
        Some(1.0)
    );
    assert_eq!(
        value(&text, r#"bembel_join_duration_seconds_count{space="cfg"}"#),
        Some(2.0)
    );
    let observed = |result: &str| {
        format!(r#"bembel_observations_total{{result="{result}",source="ansible",space="cfg"}}"#)
    };
    assert_eq!(value(&text, &observed("accepted")), Some(1.0));
    assert_eq!(value(&text, &observed("rejected")), Some(1.0));

    // The database check and the OIDC check set the gauge.
    probes::check_schema(&state).await.unwrap();
    let issuer = FakeIssuer::start().await;
    let mut config = Config::default();
    config.auth.issuer = issuer.url().to_owned();
    let with_oidc = AppState::new(
        Engine::new(pool.clone(), config, PackRegistry::default()),
        Arc::new(NoUi),
    );
    probes::check_oidc(&with_oidc).await.unwrap();
    let text = scrape().await;
    let up = |dependency: &str| format!(r#"bembel_dependency_up{{dependency="{dependency}"}}"#);
    assert_eq!(value(&text, &up("database")), Some(1.0));
    assert_eq!(value(&text, &up("oidc")), Some(1.0));

    drop(issuer);
    let mut config = Config::default();
    config.auth.issuer = "http://127.0.0.1:9".into();
    let gone = AppState::new(
        Engine::new(pool, config, PackRegistry::default()),
        Arc::new(NoUi),
    );
    assert!(probes::check_oidc(&gone).await.is_err());
    assert_eq!(value(&scrape().await, &up("oidc")), Some(0.0));
}
