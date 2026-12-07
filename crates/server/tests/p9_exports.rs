//! The `exports.*` handlers against a database: targets, builds, bundles
//! with `If-None-Match`, served serials, reports, pins.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use bembel_adapters::build::{self, Mode};
use bembel_adapters::bundle::{self, Signer};
use bembel_adapters::exports;
use bembel_adapters::query::StoredQuery;
use bembel_contract::Registry;
use bembel_core::dto::exports::{BuildState, Manifest, Target};
use bembel_core::{Config, Result};
use bembel_engine::export::{
    DnsData, DnsModel, DnsRecord, DnsZone, ExportModel, ExportRequest, ExportSource,
};
use bembel_engine::{Engine, Pack, PackRegistry};
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi, router};
use bembel_store::{Conn, MIGRATOR};
use bembel_testkit::db;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

/// A source that serves the zone of the test.
struct Source(Arc<Mutex<DnsModel>>);

#[async_trait]
impl ExportSource for Source {
    fn target_kinds(&self) -> &'static [&'static str] {
        &["bind"]
    }

    async fn model(&self, _conn: &mut Conn, _request: &ExportRequest<'_>) -> Result<ExportModel> {
        Ok(ExportModel::Dns(self.0.lock().unwrap().clone()))
    }
}

struct TestPack(Arc<Mutex<DnsModel>>);

#[async_trait]
impl Pack for TestPack {
    fn name(&self) -> &'static str {
        "network"
    }

    fn team(&self) -> &'static str {
        "network"
    }

    fn export_sources(&self) -> Vec<Arc<dyn ExportSource>> {
        vec![Arc::new(Source(self.0.clone()))]
    }
}

fn zone(txt: &str) -> DnsModel {
    let record = |name: &str, data| DnsRecord {
        name: name.into(),
        ttl: None,
        data,
    };
    DnsModel {
        zones: vec![DnsZone {
            thing: "dc1/net:zone/01JF3Z7T5K8M2Q9W4X6Y1B0C3A".parse().unwrap(),
            name: "example.org".into(),
            view: "default".into(),
            ttl: 3600,
            primary: "ns1.example.org".into(),
            mailbox: "hostmaster.example.org".into(),
            refresh: 3600,
            retry: 900,
            expire: 604800,
            minimum: 300,
            records: vec![
                record("@", DnsData::Ns("ns1.example.org".into())),
                record("ns1", DnsData::A("192.0.2.53".parse().unwrap())),
                record("www", DnsData::Txt(txt.into())),
            ],
        }],
        skipped: Vec::new(),
    }
}

/// The PKCS #8 PEM of the test key.
fn key_pem() -> String {
    use base64::Engine as _;
    let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
    der.extend([7u8; 32]);
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\n")
}

struct Setup {
    state: AppState,
    model: Arc<Mutex<DnsModel>>,
}

async fn setup(pool: PgPool) -> Setup {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "network").await;
    db::space(&mut conn, "net", &team, &["network"]).await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let dir = std::env::temp_dir().join(format!("p9-exports-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("export.pem");
    std::fs::write(&key, key_pem()).unwrap();
    let mut config = Config {
        instance: "dc1".into(),
        ..Config::default()
    };
    config.exports.signing_key_file = key.display().to_string();
    config.exports.key_id = "export-1".into();
    let model = Arc::new(Mutex::new(zone("v1")));
    let packs = PackRegistry::new(vec![Arc::new(TestPack(model.clone()))]);
    let engine = Engine::new(pool, config, packs)
        .with_access(Arc::new(bembel_engine::AllowAll))
        .with_rules(Arc::new(bembel_rules::NoRules))
        .with_clock(Arc::new(bembel_testkit::FakeClock::default()));
    let state = AppState {
        engine,
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(db::loose_session())),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    Setup { state, model }
}

struct Reply {
    status: StatusCode,
    headers: http::HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

async fn send(state: &AppState, request: Request<Body>) -> Reply {
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes().to_vec(),
    }
}

fn key() -> String {
    format!("{:032x}", rand_key())
}

fn rand_key() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    u128::from(N.fetch_add(1, Ordering::Relaxed))
}

fn put(path: &str, body: Value, if_match: Option<&str>) -> Request<Body> {
    let mut request = Request::put(format!("/v1{path}"))
        .header("content-type", "application/json")
        .header("idempotency-key", key());
    if let Some(tag) = if_match {
        request = request.header("if-match", tag);
    }
    request.body(Body::from(body.to_string())).unwrap()
}

fn post(path: &str, body: Value) -> Request<Body> {
    Request::post(format!("/v1{path}"))
        .header("content-type", "application/json")
        .header("idempotency-key", key())
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get(path: &str, if_none_match: Option<&str>) -> Request<Body> {
    let mut request = Request::get(format!("/v1{path}"));
    if let Some(tag) = if_none_match {
        request = request.header("if-none-match", tag);
    }
    request.body(Body::empty()).unwrap()
}

fn delete(path: &str) -> Request<Body> {
    Request::delete(format!("/v1{path}"))
        .body(Body::empty())
        .unwrap()
}

const TARGET: &str = "/spaces/net/exports/dns-primary";

async fn manual_build(state: &AppState) -> bembel_core::dto::exports::BuildOutcome {
    let engine = state.engine.clone();
    let signer = exports::signer(&engine.config).unwrap();
    build::run(
        &engine,
        &StoredQuery,
        &signer,
        &"net".parse().unwrap(),
        &"dns-primary".parse().unwrap(),
        Mode::Manual,
    )
    .await
    .unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_target_is_declared_with_if_match(pool: PgPool) {
    let setup = setup(pool).await;
    let state = &setup.state;

    // A new target answers 200, as the registry says.
    let reply = send(state, put(TARGET, json!({"kind": "bind"}), None)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.json());
    assert_eq!(reply.headers["etag"], "\"1\"");

    // A change needs the ETag. The 412 names the current one.
    let changed = json!({"kind": "bind", "settings": {"base_dir": "/srv/bind/current"}});
    let reply = send(state, put(TARGET, changed.clone(), None)).await;
    assert_eq!(reply.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(reply.json()["current_etag"], "\"1\"");
    let reply = send(state, put(TARGET, changed.clone(), Some("\"7\""))).await;
    assert_eq!(reply.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(reply.json()["current_etag"], "\"1\"");
    let reply = send(state, put(TARGET, changed, Some("\"1\""))).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.json());
    assert_eq!(reply.json()["revision"], 2);

    // Bad declarations.
    let bad = [
        json!({"kind": "git", "query": "hosts@1", "root": "facts/", "path": "x.yaml"}),
        json!({"kind": "bind", "query": "hosts@1"}),
        json!({"kind": "kea-dhcp4"}),
        json!({"kind": "bind", "settings": {"tsig_secret": "x"}}),
        json!({"kind": "bind", "reads": ["phy"]}),
        json!({"kind": "bind", "credential": "nope"}),
        json!({"kind": "bind", "export": "other"}),
        // A base_dir that would end the quoted string of named.conf.
        json!({"kind": "bind", "settings": {"base_dir": "/var/lib/bind\"; allow-update { any; }; #"}}),
        json!({"kind": "bind", "settings": {"base_dir": "relative/dir"}}),
        json!({"kind": "bind", "settings": {"base_dir": 7}}),
    ];
    for body in bad {
        let reply = send(state, put("/spaces/net/exports/bad", body.clone(), None)).await;
        assert_eq!(
            reply.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body} {}",
            reply.json()
        );
    }
    let reply = send(
        state,
        put("/spaces/net/exports/facts", json!({"kind": "git", "query": "hosts@3", "root": "facts/hosts/", "path": "{host.fqdn}.yaml", "reads": ["cfg"]}), None),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.json());

    let reply = send(state, get("/spaces/net/exports", None)).await;
    let names: Vec<String> = reply.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["dns-primary", "facts"]);

    let reply = send(state, delete("/spaces/net/exports/facts")).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let reply = send(state, delete("/spaces/net/exports/facts")).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_build_is_served_reported_and_pinned(pool: PgPool) {
    let setup = setup(pool.clone()).await;
    let state = &setup.state;
    // `exports.put` and `exports.pin` store their answers in the write.
    db::answer_in_write(&mut pool.acquire().await.unwrap(), &["export_target"]).await;
    let reply = send(state, put(TARGET, json!({"kind": "bind"}), None)).await;
    assert_eq!(reply.status, StatusCode::OK);

    // No build yet.
    let reply = send(state, get(&format!("{TARGET}/bundle"), None)).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    let first = manual_build(state).await;
    assert_eq!(first.state, Some(BuildState::Built));
    let first_id = first.build.unwrap();
    // The same content makes no new build.
    let again = manual_build(state).await;
    assert_eq!(again.build, None);

    let reply = send(state, get(&format!("{TARGET}/bundle"), None)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.headers["content-type"], "application/x-tar");
    let etag = reply.headers["etag"].to_str().unwrap().to_owned();
    assert_eq!(etag, bundle::etag(&first_id));
    let parts = bundle::untar(&reply.body).unwrap();
    let manifest: Manifest = serde_json::from_slice(&parts[bundle::MANIFEST]).unwrap();
    assert_eq!(manifest.generation, 1);
    assert_eq!(manifest.serials["default/example.org"], 2030010100);
    let signer = Signer::load(
        std::path::Path::new(&state.engine.config.exports.signing_key_file),
        "export-1",
    )
    .unwrap();
    // Ed25519 signatures are deterministic: the same key gives the same bytes.
    assert_eq!(
        signer.sign(&parts[bundle::MANIFEST]),
        parts[bundle::SIGNATURE]
    );
    let files = bundle::untar(&parts[bundle::BUNDLE]).unwrap();
    assert!(String::from_utf8_lossy(&files["zones/default/example.org.zone"]).contains("\"v1\""));

    // If-None-Match with the current build: 304. The pull notes the
    // generation and the served serial of the puller.
    let reply = send(
        state,
        get(
            &format!("{TARGET}/bundle?generation=7&serials=default/example.org:2030010150"),
            Some(&etag),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_MODIFIED);
    let reply = send(state, get(&format!("{TARGET}/bundle?serials=bad"), None)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

    // A report of the puller.
    let report = json!({"build": first_id, "result": "ok",
                        "detail": {"serials": {"default/example.org": manifest.serials["default/example.org"]}}});
    let reply = send(state, post(&format!("{TARGET}/reports"), report)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json());
    let unknown = json!({"build": "build_01JF5B2X9Q8M2Q9W4X6Y1B0C3D", "result": "ok"});
    let reply = send(state, post(&format!("{TARGET}/reports"), unknown)).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);

    // A change: the next build is above the seen generation and serial.
    *setup.model.lock().unwrap() = zone("v2");
    let second = manual_build(state).await;
    let second_id = second.build.unwrap();
    let reply = send(state, get(&format!("{TARGET}/bundle"), Some(&etag))).await;
    assert_eq!(reply.status, StatusCode::OK);
    let parts = bundle::untar(&reply.body).unwrap();
    let manifest: Manifest = serde_json::from_slice(&parts[bundle::MANIFEST]).unwrap();
    assert_eq!(manifest.build, second_id);
    assert_eq!(manifest.generation, 8);
    assert_eq!(manifest.serials["default/example.org"], 2030010151);

    // The builds with their deployments, newest first, in pages.
    let reply = send(state, get(&format!("{TARGET}/builds?page_size=1"), None)).await;
    let page = reply.json();
    assert_eq!(page["items"][0]["id"], json!(second_id));
    let token = page["next_page_token"].as_str().unwrap().to_owned();
    let reply = send(
        state,
        get(
            &format!("{TARGET}/builds?page_size=1&page_token={token}"),
            None,
        ),
    )
    .await;
    let page = reply.json();
    assert_eq!(page["items"][0]["id"], json!(first_id));
    assert_eq!(page["items"][0]["deployments"][0]["result"], "ok");
    assert_eq!(page["next_page_token"], Value::Null);

    // A pin serves the content of the first build with a higher serial.
    let reply = send(
        state,
        put(
            &format!("{TARGET}/pin"),
            json!({"build": first_id, "reason": "v2 breaks the resolvers"}),
            None,
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.json());
    let target: Target = serde_json::from_value(reply.json()).unwrap();
    assert_eq!(target.pin.as_ref().unwrap().build, first_id);
    assert_eq!(target.generation, 9);
    let reply = send(state, get(&format!("{TARGET}/bundle"), None)).await;
    let parts = bundle::untar(&reply.body).unwrap();
    let manifest: Manifest = serde_json::from_slice(&parts[bundle::MANIFEST]).unwrap();
    assert_eq!(manifest.serials["default/example.org"], 2030010152);
    let files = bundle::untar(&parts[bundle::BUNDLE]).unwrap();
    assert!(String::from_utf8_lossy(&files["zones/default/example.org.zone"]).contains("\"v1\""));

    // A pinned target makes no build until the unpin.
    *setup.model.lock().unwrap() = zone("v3");
    let pinned = manual_build(state).await;
    assert_eq!(pinned.build, None);
    assert_eq!(pinned.report.errors[0].code, "export.pinned");
    let reply = send(state, delete(&format!("{TARGET}/pin"))).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.json().get("pin").is_none());
    let after = manual_build(state).await;
    assert_eq!(after.state, Some(BuildState::Built));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_build_operation_runs_in_the_background(pool: PgPool) {
    let setup = setup(pool.clone()).await;
    let state = &setup.state;
    // The `202` answer goes in the transaction of the operation row.
    db::answer_in_write(&mut pool.acquire().await.unwrap(), &["operation"]).await;
    send(state, put(TARGET, json!({"kind": "bind"}), None)).await;
    let reply = send(state, post(&format!("{TARGET}/build"), json!(null))).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.json());
    let location = reply.headers["location"].to_str().unwrap().to_owned();
    let op = reply.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(location, format!("/v1/operations/{op}"));
    let id: bembel_core::id::OperationId = op.parse().unwrap();
    let mut state_of = String::new();
    for _ in 0..100 {
        let row: (String, Option<Value>) =
            sqlx::query_as("SELECT state, result FROM operation WHERE id = $1")
                .bind(id.uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
        state_of = row.0;
        if state_of == "done" {
            assert_eq!(row.1.unwrap()["state"], "built");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(state_of, "done");
}

fn multipart(part: &str, content: &str) -> Request<Body> {
    keyed_multipart(part, content, &key(), "p9-boundary")
}

fn keyed_multipart(part: &str, content: &str, key: &str, boundary: &str) -> Request<Body> {
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{part}\"; filename=\"import.json\"\r\n\
         Content-Type: application/json\r\n\r\n{content}\r\n--{boundary}--\r\n"
    );
    Request::post("/v1/spaces/net/imports")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header("idempotency-key", key)
        .body(Body::from(body))
        .unwrap()
}

async fn wait_for(pool: &PgPool, op: &str) -> (String, Option<Value>) {
    let id: bembel_core::id::OperationId = op.parse().unwrap();
    for _ in 0..100 {
        let row: (String, Option<Value>) =
            sqlx::query_as("SELECT state, problem FROM operation WHERE id = $1")
                .bind(id.uuid())
                .fetch_one(pool)
                .await
                .unwrap();
        if row.0 == "done" || row.0 == "failed" {
            return row;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the operation {op} does not end");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_import_takes_one_command_file(pool: PgPool) {
    let setup = setup(pool.clone()).await;
    let state = &setup.state;
    db::answer_in_write(&mut pool.acquire().await.unwrap(), &["operation"]).await;
    let file = json!({
        "format": 1, "source": "test", "space": "net", "branch": "import/ona",
        "key": "ona-ref",
        "items": [{"origin": "vrf:global", "kind": "network/vrf", "key": "ona:vrf:global",
                   "set": {"network/vrf.name": "global"}}]
    });

    // The file is checked before the operation starts.
    let reply = send(state, multipart("other", &file.to_string())).await;
    assert_eq!(
        reply.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        reply.json()
    );
    let reply = send(state, multipart("file", "{\"format\": 1}")).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut other = file.clone();
    other["space"] = json!("cfg");
    let reply = send(state, multipart("file", &other.to_string())).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);

    // The kind has no field with the key: the operation fails with the
    // pointer of the item.
    let retry_key = key();
    let first = keyed_multipart("file", &file.to_string(), &retry_key, "p9-a");
    let reply = send(state, first).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.json());
    let op = reply.json()["id"].as_str().unwrap().to_owned();
    // A retry with the same file in a new multipart boundary gets the
    // first answer.
    let retry = keyed_multipart("file", &file.to_string(), &retry_key, "p9-bb");
    let again = send(state, retry).await;
    assert_eq!(again.status, StatusCode::ACCEPTED, "{}", again.json());
    assert_eq!(again.headers["idempotent-replayed"], "true");
    assert_eq!(again.json()["id"], json!(op));
    let (end, problem) = wait_for(&pool, &op).await;
    assert_eq!(end, "failed");
    let problem = problem.unwrap();
    assert_eq!(problem["code"], "validation.failed");
    assert_eq!(problem["errors"][0]["pointer"], "/items/0/kind");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_import_over_the_limit_is_refused(pool: PgPool) {
    let mut setup = setup(pool).await;
    let mut config = (*setup.state.engine.config).clone();
    config.limits.import_body_bytes = 64;
    setup.state.engine = Engine::new(
        setup.state.engine.pool.clone(),
        config,
        setup.state.engine.packs.clone(),
    );
    let reply = send(&setup.state, multipart("file", &"x".repeat(200))).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
}
