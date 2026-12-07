//! `bembel <group> <verb>` against a running server: answers, exit codes
//! and one scenario over REST, CLI and MCP.
//! See `design/contract#cli` and `design/testing#contract-tests`.

use std::process::Output;
use std::sync::Arc;
use std::time::Duration;

use bembel_contract::Registry;
use bembel_core::access::{AuthKind, Origin, Scope, SubjectId, SubjectKind, TokenKind};
use bembel_core::{Actor, Config, Ulid};
use bembel_engine::{Engine, PackRegistry};
use bembel_server::probes::Readiness;
use bembel_server::security::{
    AllowAll, Authenticator, Authorizer, DenyAll, FixedActor, NoAudit, NoAuth,
};
use bembel_server::{AppState, NoUi};
use bembel_testkit::scenario::{Runner, Scenario};
use serde_json::Value;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

const BEMBEL: &str = env!("CARGO_BIN_EXE_bembel");

/// A free local port. Another process can take it before the server
/// does, but that is rare.
fn free_port() -> u16 {
    let socket = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    socket.local_addr().expect("address").port()
}

/// A running server. It stops when it is dropped.
struct Server {
    url: String,
    stop: CancellationToken,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn start(pool: &PgPool, auth: Arc<dyn Authenticator>, authz: Arc<dyn Authorizer>) -> Server {
    let port = free_port();
    let config = Config {
        listen: format!("127.0.0.1:{port}"),
        metrics_listen: format!("127.0.0.1:{}", free_port()),
        ..Config::default()
    };
    let state = AppState {
        engine: Engine::new(pool.clone(), config, PackRegistry::default()),
        registry: Arc::new(Registry::standard()),
        auth,
        authz,
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    let stop = CancellationToken::new();
    tokio::spawn(bembel_server::serve::serve(state, stop.clone()));
    let url = format!("http://127.0.0.1:{port}");
    for _ in 0..100 {
        if reqwest::get(format!("{url}/livez")).await.is_ok() {
            return Server { url, stop };
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the server does not start");
}

fn person() -> Actor {
    bembel_testkit::db::session(SubjectId::new(
        SubjectKind::Person,
        Ulid::from_parts(1_893_456_000_000, 11),
    ))
}

fn agent() -> Actor {
    Actor {
        subject: SubjectId::new(SubjectKind::Agent, Ulid::from_parts(1_893_456_000_000, 12)),
        acts_for: Some(person().subject),
        auth: AuthKind::Token(TokenKind::Agent),
        origin: Origin::Mcp,
        scopes: [Scope::Read, Scope::Write].into_iter().collect(),
        spaces: None,
        record: None,
        call_id: "call_test".into(),
    }
}

async fn bembel(args: &[&str]) -> Output {
    tokio::process::Command::new(BEMBEL)
        .args(args)
        .env_remove("BEMBEL_URL")
        .env_remove("BEMBEL_TOKEN")
        .env_remove("BEMBEL_CONFIG")
        // No session of `bembel login` on this machine takes part.
        .env("BEMBEL_CONFIG_DIR", "/nonexistent/bembel")
        .output()
        .await
        .expect("run bembel")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn calls_and_exit_codes(pool: PgPool) {
    let server = start(&pool, Arc::new(FixedActor(person())), Arc::new(AllowAll)).await;
    let url = server.url.as_str();

    // 0: the answer goes to stdout, JSON when stdout is no terminal.
    let output = bembel(&["openapi", "get", "--url", url]).await;
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let document: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(document["openapi"], "3.1.0");
    let output = bembel(&["openapi", "get", "--url", url, "-o", "yaml"]).await;
    let text = String::from_utf8_lossy(&output.stdout);
    let document: Value = bembel_core::yaml::from_str(&text).expect("YAML");
    assert_eq!(document["openapi"], "3.1.0");

    // 5: no such object.
    let op = format!("op_{}", Ulid::from_parts(1_893_456_000_000, 99));
    let output = bembel(&["operations", "get", "--op", &op, "--url", url]).await;
    assert_eq!(output.status.code(), Some(5), "{}", stderr(&output));
    assert!(stderr(&output).contains("not-found"));

    // 2: a usage error, before any call.
    let output = bembel(&["operations", "get", "--url", url]).await;
    assert_eq!(output.status.code(), Some(2));
    let output = bembel(&["operations", "get", "--op", &op]).await;
    assert_eq!(output.status.code(), Some(2), "no URL");
    let output = bembel(&[
        "commands",
        "submit",
        "--space",
        "cfg",
        "--branch",
        "main",
        "--commands",
        "{no json",
        "--url",
        url,
    ])
    .await;
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));

    // 1: the server fails, or there is no server.
    let output = bembel(&[
        "commands",
        "submit",
        "--space",
        "cfg",
        "--branch",
        "main",
        "--commands",
        r#"{"op": "record.delete"}"#,
        "--dry-run",
        "--url",
        url,
    ])
    .await;
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let closed = format!("http://127.0.0.1:{}", free_port());
    let output = bembel(&["openapi", "get", "--url", &closed]).await;
    assert_eq!(output.status.code(), Some(1));

    // 3: no valid credential. 4: no permission.
    let refused = start(&pool, Arc::new(NoAuth), Arc::new(AllowAll)).await;
    let output = bembel(&[
        "openapi",
        "get",
        "--url",
        &refused.url,
        "--token",
        "bmb_pat_x",
    ])
    .await;
    assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
    let denied = start(&pool, Arc::new(FixedActor(person())), Arc::new(DenyAll)).await;
    let output = bembel(&["openapi", "get", "--url", &denied.url]).await;
    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
}

const SCENARIO: &str = r#"
name: one contract over REST, CLI and MCP
vars:
  op: op_01JF3Z7T5K8M2Q9W4X6Y1B0C3D
steps:
  - name: the document over REST
    rest: {method: GET, path: /v1/openapi.json}
    expect:
      status: 200
      headers: {content-type: application/json}
      body: {openapi: 3.1.0, info: {title: "<any>"}}
    save: {title: /info/title}
  - name: the document over the CLI
    cli: [openapi, get, -o, json]
    expect: {exit: 0, body: {openapi: 3.1.0}}
  - name: an unknown operation over REST
    rest: {method: GET, path: "/v1/operations/${op}"}
    expect: {status: 404, code: not-found}
  - name: an unknown operation over the CLI
    cli: [operations, get, --op, "${op}"]
    expect: {exit: 5, code: not-found}
  - name: the tools
    mcp: {method: tools/list}
    expect: {body: {tools: "<any>"}}
  - name: no such tool
    mcp: {tool: no_such_tool, arguments: {}}
    expect: {is_error: true}
"#;

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn one_scenario_over_rest_cli_and_mcp(pool: PgPool) {
    let server = start(&pool, Arc::new(FixedActor(agent())), Arc::new(AllowAll)).await;
    let scenario = Scenario::from_yaml(SCENARIO).expect("scenario");
    let answers = Runner::new(&server.url)
        .token("bmb_agt_test")
        .cli(BEMBEL)
        .run(&scenario)
        .await
        .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(answers.len(), 6);
    let tools = answers[4].body["tools"].as_array().expect("tools");
    assert!(tools.iter().any(|t| t["name"] == "commands_submit"));
}
