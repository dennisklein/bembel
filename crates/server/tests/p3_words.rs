//! The word and space operations through the router, with a database.
//! The JSON Schema of the fixture words is a snapshot.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::body::Body;
use bembel_contract::{Client, Registry};
use bembel_core::command::WordPut;
use bembel_core::{Actor, BranchSel, Command, Config, SpaceName, SubjectKind};
use bembel_engine::{Engine, PackRegistry, word_commands};
use bembel_rules::NoRules;
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, router};
use bembel_store::MIGRATOR;
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const OPS: &[&str] = &[
    "words.list",
    "words.get",
    "words.use",
    "words.schema",
    "words.search",
    "declarations.check",
    "spaces.list",
    "spaces.get",
    "spaces.create",
    "spaces.update",
];

struct Fixture {
    state: AppState,
    engine: Engine,
    actor: Actor,
}

async fn fixture(pool: &PgPool) -> Fixture {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "config").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let engine = Engine::new(pool.clone(), Config::default(), PackRegistry::default())
        .with_access(Arc::new(bembel_engine::AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(7)));
    let state = AppState {
        engine: engine.clone(),
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(actor.clone())),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    let f = Fixture {
        state,
        engine,
        actor,
    };
    for yaml in [
        fixtures::ROLE,
        fixtures::GROUP,
        fixtures::HOST,
        fixtures::PATCHING,
    ] {
        put(&f, yaml).await;
    }
    f
}

async fn put(f: &Fixture, yaml: &str) {
    let command = Command::WordPut(WordPut {
        declaration: fixtures::declaration(yaml),
    });
    let cfg: SpaceName = "cfg".parse().unwrap();
    f.engine
        .write(&f.actor, &cfg, &BranchSel::Main, false, |cx| {
            Box::pin(async { word_commands::apply(cx, 0, &command).await })
        })
        .await
        .unwrap();
}

async fn send(f: &Fixture, request: Request<Body>) -> (StatusCode, http::HeaderMap, Value) {
    let response = router(f.state.clone()).oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (parts.status, parts.headers, value)
}

fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}

/// A JSON call with a key of its own: the same key gives the stored answer.
fn json_call(method: &str, path: &str, body: Value) -> Request<Body> {
    static KEYS: AtomicU32 = AtomicU32::new(1);
    let key = format!("p3-key-{:04}", KEYS.fetch_add(1, Ordering::Relaxed));
    Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("idempotency-key", key)
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[test]
fn the_entries_are_sound() {
    let registry = Registry::standard();
    let faults: Vec<String> = registry
        .faults()
        .into_iter()
        .filter(|f| OPS.iter().any(|op| f.starts_with(&format!("{op}:"))))
        .collect();
    assert!(faults.is_empty(), "{faults:?}");
    let tools: Vec<String> = registry
        .for_client(Client::Mcp)
        .map(|op| op.tool_name())
        .filter(|t| t.starts_with("words_") || t.starts_with("declarations_"))
        .collect();
    assert_eq!(
        tools,
        [
            "words_get",
            "words_use",
            "words_search",
            "declarations_check"
        ]
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_schema_of_the_fixture_words(pool: PgPool) {
    let f = fixture(&pool).await;
    let (status, headers, schema) = send(&f, get("/v1/spaces/cfg/schema")).await;
    assert_eq!(status, StatusCode::OK);
    // 4 words versions; the last word event has seq 4.
    let etag = headers["etag"].to_str().unwrap().to_owned();
    assert_eq!(etag, "\"4-4\"");
    insta::assert_json_snapshot!("cfg_schema", schema);

    // The same tag gives 304; another tag gives the schema.
    let cached = Request::get("/v1/spaces/cfg/schema")
        .header("if-none-match", &etag)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&f, cached).await;
    assert_eq!((status, body), (StatusCode::NOT_MODIFIED, Value::Null));
    assert_eq!(headers["etag"], etag.as_str());
    let stale = Request::get("/v1/spaces/cfg/schema")
        .header("if-none-match", "\"3-3\"")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f, stale).await.0, StatusCode::OK);

    // A word change gives a new tag.
    put(
        &f,
        "
word: list
name: config/site
description: Sites.
values: [north, south]
",
    )
    .await;
    let again = Request::get("/v1/spaces/cfg/schema")
        .header("if-none-match", &etag)
        .body(Body::empty())
        .unwrap();
    let (status, headers, schema) = send(&f, again).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["etag"], "\"5-5\"");
    assert_eq!(
        schema["$defs"]["config/site"]["enum"],
        json!(["north", "south"])
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_word_operations(pool: PgPool) {
    let f = fixture(&pool).await;
    let (status, _, page) = send(&f, get("/v1/spaces/cfg/words?type=kind&page_size=1")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["items"][0]["name"], "config/group");
    assert!(page["next_page_token"].is_string());
    let (status, ..) = send(&f, get("/v1/spaces/cfg/words?colour=red")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, word) = send(&f, get("/v1/spaces/cfg/words/config/host")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (word["name"].as_str(), word["state"].as_str()),
        (Some("config/host"), Some("active"))
    );
    let (status, ..) = send(&f, get("/v1/spaces/cfg/words/config/Host")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, usage) = send(&f, get("/v1/spaces/cfg/words/config/role/use")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (usage["records"].as_u64(), usage["applicable"].as_u64()),
        (Some(0), Some(0))
    );

    let (status, _, hits) = send(
        &f,
        json_call("POST", "/v1/words/search", json!({"q": "patch"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hits["items"][0]["name"], "config/patching");
    assert_eq!(hits["items"][0]["pin"], "cfg:config/patching@1");

    let check = json!({"space": "cfg", "declaration": {"word": "list", "name": "config/os",
        "description": "Operating systems.", "values": ["linux", "linux"]}});
    let (status, _, report) = send(&f, json_call("POST", "/v1/declarations/check", check)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["ok"], false);
    assert_eq!(report["cost"], 0);
    assert_eq!(report["errors"][0]["code"], "validation.failed");
    assert!(
        report["errors"][0]["pointer"]
            .as_str()
            .unwrap()
            .starts_with("/values")
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_space_operations(pool: PgPool) {
    let f = fixture(&pool).await;
    let create = json!({"name": "lab", "title": "Lab", "owner_team": "config"});
    let (status, _, space) = send(&f, json_call("POST", "/v1/spaces", create.clone())).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        (space["name"].as_str(), space["kind"].as_str()),
        (Some("lab"), Some("native"))
    );
    let (status, _, problem) = send(&f, json_call("POST", "/v1/spaces", create)).await;
    assert_eq!(
        (status, problem["code"].as_str()),
        (StatusCode::CONFLICT, Some("key.taken"))
    );

    let (status, _, page) = send(&f, get("/v1/spaces")).await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert_eq!(names, ["cfg", "lab"]);

    let patch = json!({"title": "The lab", "settings": {"join_policy": "four-eyes"}});
    let (status, _, space) = send(&f, json_call("PATCH", "/v1/spaces/lab", patch)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(space["title"], "The lab");
    assert_eq!(space["settings"]["join_policy"], "four-eyes");
    assert_eq!(space["settings"]["languages"], json!(["en"]));
    let (status, ..) = send(
        &f,
        json_call("PATCH", "/v1/spaces/lab", json!({"title": null})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _, space) = send(&f, get("/v1/spaces/lab")).await;
    assert_eq!(
        (status, space["title"].as_str()),
        (StatusCode::OK, Some("The lab"))
    );
    let (status, ..) = send(&f, get("/v1/spaces/none")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
