//! `/mcp` over HTTP: `initialize`, `tools/list` and `tools/call` through
//! the dispatch. See `design/contract#mcp`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use bembel_contract::{
    Access, Body, Client, Header, Idempotency, Method, Operation, Registry, Response, schema_of,
};
use bembel_core::access::{AuthKind, Origin, Scope, SubjectId, SubjectKind, TokenKind};
use bembel_core::{Actor, Code, Config, Problem, Ulid};
use bembel_engine::{Engine, PackRegistry};
use bembel_server::call::{Answer, Call, route};
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, dispatch, mcp};
use bembel_store::sqlx::PgPool;
use reqwest::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct EchoBody {
    /// The text to give back.
    text: String,
}

fn entries() -> Vec<Operation> {
    let echo = Operation {
        body: Body::Json(schema_of::<EchoBody>),
        headers: &[Header::IdempotencyKey],
        idempotency: Idempotency::Required,
        clients: Client::ALL,
        summary: "Give the text back.",
        ..Operation::new(
            "tests.echo",
            Method::Post,
            "/echo",
            Access::Own("test"),
            Response::Json(200, schema_of::<EchoBody>),
        )
    };
    let people = Operation {
        agents: false,
        summary: "Only for people.",
        ..Operation {
            name: "tests.people",
            route: "/people",
            ..echo
        }
    };
    let rest = Operation {
        clients: &[Client::Rest],
        ..Operation {
            name: "tests.rest",
            route: "/rest",
            ..echo
        }
    };
    vec![echo, people, rest]
}

/// A new id for each call.
fn ulid() -> Ulid {
    static COUNT: AtomicU64 = AtomicU64::new(1);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    Ulid::from_parts(1_893_456_000_000 + n, u128::from(n) << 32 | 0x3c9)
}

fn agent() -> Actor {
    Actor {
        subject: SubjectId::new(SubjectKind::Agent, ulid()),
        acts_for: Some(SubjectId::new(SubjectKind::Person, ulid())),
        auth: AuthKind::Token(TokenKind::Agent),
        origin: Origin::Mcp,
        scopes: [Scope::Read, Scope::Write].into_iter().collect(),
        spaces: None,
        record: None,
        call_id: "call_test".into(),
    }
}

/// Starts a server on a free local port and gives its base URL.
async fn serve(pool: PgPool, actor: Actor) -> String {
    let state = AppState {
        engine: Engine::new(pool, Config::default(), PackRegistry::default()),
        registry: Arc::new(Registry::of(entries())),
        auth: Arc::new(FixedActor(actor)),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    let echo = |call: Call| async move {
        let body: EchoBody = call.json()?;
        if body.text == "taken" {
            return Err(Problem::new(Code::KeyTaken).detail("the text is taken"));
        }
        Answer::json(&body)
    };
    let routes = vec![
        route("tests.echo", echo),
        route("tests.people", echo),
        route("tests.rest", echo),
    ];
    let app = Router::new()
        .nest("/v1", dispatch::v1(&state, routes.clone()))
        .nest("/mcp", mcp::service(Arc::new(routes)))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{addr}")
}

/// Sends one JSON-RPC message to `/mcp`.
async fn rpc(base: &str, origin: Option<&str>, message: Value) -> (StatusCode, Value) {
    let mut request = reqwest::Client::new()
        .post(format!("{base}/mcp"))
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18")
        .json(&message);
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    let response = request.send().await.expect("response");
    let status = response.status();
    let text = response.text().await.expect("text");
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn call(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn initialize_and_list_tools(pool: PgPool) {
    let base = serve(pool, agent()).await;
    let init = call(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "test", "version": "1.0.0"}}),
    );
    let (status, answer) = rpc(&base, None, init).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["result"]["serverInfo"]["name"], "bembel");
    assert!(answer["result"]["capabilities"]["tools"].is_object());
    assert!(answer["result"]["instructions"].is_string());

    // Stateless: each request stands alone, no session id.
    let (status, answer) = rpc(&base, None, call(2, "tools/list", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let tools = answer["result"]["tools"].as_array().expect("tools");
    let names: BTreeSet<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names, BTreeSet::from(["tests_echo"]));
    let echo = &tools[0];
    assert_eq!(echo["inputSchema"]["required"], json!(["text"]));
    assert!(echo["inputSchema"]["properties"]["idempotency_key"].is_object());
    assert_eq!(echo["outputSchema"]["type"], "object");
    assert_eq!(echo["annotations"]["readOnlyHint"], false);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_tool_call_runs_the_operation(pool: PgPool) {
    let base = serve(pool.clone(), agent()).await;
    let params = json!({"name": "tests_echo", "arguments": {"text": "a"}});
    let (status, answer) = rpc(&base, None, call(3, "tools/call", params)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    assert_eq!(result["structuredContent"], json!({"text": "a"}));
    let text = result["content"][0]["text"].as_str().expect("text block");
    assert_eq!(
        serde_json::from_str::<Value>(text).expect("JSON"),
        json!({"text": "a"})
    );

    // The call made its own idempotency key.
    let keys: i64 = bembel_store::sqlx::query_scalar(
        "SELECT count(*) FROM idempotency_key WHERE key LIKE 'mcp-%'",
    )
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(keys, 1);

    // A problem is a result with `isError`.
    let params = json!({"name": "tests_echo", "arguments": {"text": "taken"}});
    let (_, answer) = rpc(&base, None, call(4, "tools/call", params)).await;
    let result = &answer["result"];
    assert_eq!(result["isError"], true, "{answer}");
    assert_eq!(result["structuredContent"]["code"], "key.taken");
    assert_eq!(result["structuredContent"]["status"], 409);

    // A bad input is a problem too.
    let params = json!({"name": "tests_echo", "arguments": {"text": "a", "other": 1}});
    let (_, answer) = rpc(&base, None, call(5, "tools/call", params)).await;
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    assert_eq!(
        answer["result"]["structuredContent"]["code"],
        "request.invalid"
    );

    // An entry that is not a tool is not callable.
    for name in ["tests_people", "tests_rest", "no_such_tool"] {
        let params = json!({"name": name, "arguments": {"text": "a"}});
        let (_, answer) = rpc(&base, None, call(6, "tools/call", params)).await;
        assert!(answer["error"].is_object(), "{name}: {answer}");
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn mcp_takes_only_agents_from_the_own_origin(pool: PgPool) {
    let base = serve(pool.clone(), agent()).await;
    let list = || call(7, "tools/list", json!({}));
    let (status, answer) = rpc(&base, Some("https://bembel.example.org"), list()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = rpc(&base, Some("https://other.example.org"), list()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(answer["code"], "permission.denied");

    let person = bembel_testkit::db::session(SubjectId::new(SubjectKind::Person, ulid()));
    let base = serve(pool, person).await;
    let (status, answer) = rpc(&base, None, list()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer["code"], "auth.invalid-token");
}
