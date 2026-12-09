//! The export pusher against fake APIs on a local address: a merge
//! request on GitHub and on GitLab, merge tracking, the controller status,
//! data bag items on a Chef Server with signed calls, retries, and the
//! rules of `push` in a declaration.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bembel_adapters::bundle;
use bembel_adapters::exports as export_ops;
use bembel_adapters::targets::{self, BuildRow};
use bembel_contract::Registry;
use bembel_core::config::Credential;
use bembel_core::dto::exports::{ControllerStatus, TargetDeclaration};
use bembel_core::time::SignedDuration;
use bembel_core::{Code, Config, SpaceName, SubjectKind, Timestamp};
use bembel_engine::{Engine, PackRegistry};
use bembel_outbound::{Outbound, Policy};
use bembel_server::probes::Readiness;
use bembel_server::push;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::{AppState, NoUi};
use bembel_store::sqlx::{self, PgPool};
use bembel_testkit::{FakeClock, db};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const CHEF_KEY: &str = include_str!("fixtures/chef-client.pem");

/// The calls that a fake API got, and its state.
#[derive(Clone, Default)]
struct Fake {
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    /// Chef: the items by `<bag>/<item>`.
    items: Arc<Mutex<BTreeMap<String, Value>>>,
    bags: Arc<Mutex<Vec<String>>>,
    /// Forge: the merge request is open, merged or missing.
    opened: Arc<Mutex<bool>>,
    merged: Arc<Mutex<bool>>,
    broken: Arc<Mutex<bool>>,
    ref_made: Arc<Mutex<bool>>,
}

impl Fake {
    fn calls(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn set(flag: &Arc<Mutex<bool>>, value: bool) {
        *flag.lock().unwrap() = value;
    }

    fn get(flag: &Arc<Mutex<bool>>) -> bool {
        *flag.lock().unwrap()
    }
}

fn reply(status: u16, body: Value) -> Response {
    (StatusCode::from_u16(status).unwrap(), axum::Json(body)).into_response()
}

fn blob(text: &str) -> String {
    bembel_server::push::forge::blob_sha(text.as_bytes())
}

/// GitHub: a repository `infra/state` with `README.md`, `facts/old.yaml`
/// and `facts/gone.yaml` on `main`.
async fn github(State(fake): State<Fake>, method: Method, uri: Uri, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let path = uri.path().to_owned();
    fake.calls
        .lock()
        .unwrap()
        .push((method.to_string(), uri.to_string(), body.clone()));
    if Fake::get(&fake.broken) {
        return reply(500, json!({}));
    }
    let repo = "/repos/infra/state";
    let pull = json!({"number": 7, "html_url": "https://forge.example.org/infra/state/pull/7"});
    match (method.as_str(), path.strip_prefix(repo).unwrap_or("")) {
        ("GET", "/git/ref/heads/main") => reply(200, json!({"object": {"sha": "base1"}})),
        ("GET", "/git/commits/base1") => reply(200, json!({"tree": {"sha": "tree1"}})),
        ("GET", "/git/trees/tree1") => reply(
            200,
            json!({"truncated": false, "tree": [
                {"path": "README.md", "type": "blob", "sha": blob("hello\n")},
                {"path": "facts", "type": "tree", "sha": "t2"},
                {"path": "facts/old.yaml", "type": "blob", "sha": blob("old: 1\n")},
                {"path": "facts/gone.yaml", "type": "blob", "sha": blob("gone: 1\n")},
            ]}),
        ),
        ("POST", "/git/trees") => reply(201, json!({"sha": "tree2"})),
        ("POST", "/git/commits") => reply(201, json!({"sha": "head1"})),
        ("PATCH", "/git/refs/heads/bembel/facts") if !Fake::get(&fake.ref_made) => {
            reply(422, json!({"message": "Reference does not exist"}))
        }
        ("PATCH", "/git/refs/heads/bembel/facts") => reply(200, json!({})),
        ("POST", "/git/refs") => {
            Fake::set(&fake.ref_made, true);
            reply(201, json!({}))
        }
        ("GET", "/pulls") if Fake::get(&fake.opened) => reply(200, json!([pull])),
        ("GET", "/pulls") => reply(200, json!([])),
        ("POST", "/pulls") => {
            Fake::set(&fake.opened, true);
            reply(201, pull)
        }
        ("GET", "/pulls/7") => {
            let merged = Fake::get(&fake.merged);
            reply(
                200,
                json!({"merged": merged, "state": if merged {"closed"} else {"open"},
                       "merge_commit_sha": "abcdef1234567"}),
            )
        }
        ("GET", "/compare/abcdef1234567...1234567abcdef") => reply(200, json!({"status": "ahead"})),
        ("GET", p) if p.starts_with("/compare/") => reply(200, json!({"status": "diverged"})),
        _ => reply(404, json!({"message": "Not Found"})),
    }
}

/// GitLab: a project `infra/state` with `facts/old.yaml` on `main`.
async fn gitlab(State(fake): State<Fake>, method: Method, uri: Uri, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.calls
        .lock()
        .unwrap()
        .push((method.to_string(), uri.to_string(), body.clone()));
    let path = uri.path().to_owned();
    let project = "/api/v4/projects/infra%2Fstate";
    let request =
        json!({"iid": 3, "web_url": "https://forge.example.org/infra/state/-/merge_requests/3"});
    match (method.as_str(), path.strip_prefix(project).unwrap_or("")) {
        ("GET", "/repository/tree") => reply(
            200,
            json!([{"path": "facts/old.yaml", "type": "blob", "id": blob("old: 1\n")}]),
        ),
        ("POST", "/repository/commits") => reply(201, json!({"id": "head3"})),
        ("GET", "/merge_requests") if Fake::get(&fake.opened) => reply(200, json!([request])),
        ("GET", "/merge_requests") => reply(200, json!([])),
        ("POST", "/merge_requests") => {
            Fake::set(&fake.opened, true);
            reply(201, request)
        }
        ("GET", "/merge_requests/3") if Fake::get(&fake.merged) => reply(
            200,
            json!({"state": "merged", "merge_commit_sha": "abcdef7654321"}),
        ),
        ("GET", "/merge_requests/3") => reply(200, json!({"state": "opened"})),
        _ => reply(404, json!({"message": "404 Not Found"})),
    }
}

/// A Chef Server for the organisation `hpc`. It checks the signature of
/// each call with the public key of the client `bembel`.
async fn chef(
    State(fake): State<Fake>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let header = |name: &str| {
        headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default()
    };
    let hash = STANDARD.encode(Sha256::digest(&body));
    let mut signature = String::new();
    for i in 1.. {
        let part = header(&format!("x-ops-authorization-{i}"));
        if part.is_empty() {
            break;
        }
        signature.push_str(&part);
    }
    let text = format!(
        "Method:{}\nPath:{}\nX-Ops-Content-Hash:{hash}\nX-Ops-Sign:version=1.3\n\
         X-Ops-Timestamp:{}\nX-Ops-UserId:{}\nX-Ops-Server-API-Version:1",
        method.as_str(),
        uri.path(),
        header("x-ops-timestamp"),
        header("x-ops-userid"),
    );
    let key = bembel_server::push::chef::key(CHEF_KEY).unwrap();
    let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.public().as_ref());
    let signed = STANDARD
        .decode(signature)
        .ok()
        .is_some_and(|s| public.verify(text.as_bytes(), &s).is_ok());
    if !signed
        || header("x-ops-content-hash") != hash
        || header("x-ops-userid") != "bembel"
        || !header("x-ops-sign").contains("version=1.3")
    {
        return reply(401, json!({"error": ["bad signature"]}));
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.calls
        .lock()
        .unwrap()
        .push((method.to_string(), uri.path().to_owned(), body.clone()));
    let rest = uri
        .path()
        .strip_prefix("/organizations/hpc/data")
        .unwrap_or("?");
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    let mut items = fake.items.lock().unwrap();
    let mut bags = fake.bags.lock().unwrap();
    match (method.as_str(), parts.as_slice()) {
        ("POST", []) => {
            bags.push(body["name"].as_str().unwrap().to_owned());
            reply(201, json!({}))
        }
        ("POST", [bag]) if bags.iter().any(|b| b == bag) => {
            items.insert(format!("{bag}/{}", body["id"].as_str().unwrap()), body);
            reply(201, json!({}))
        }
        ("PUT", [bag, item]) if items.contains_key(&format!("{bag}/{item}")) => {
            items.insert(format!("{bag}/{item}"), body);
            reply(200, json!({}))
        }
        ("DELETE", [bag, item]) if items.remove(&format!("{bag}/{item}")).is_some() => {
            reply(200, json!({}))
        }
        _ => reply(404, json!({"error": ["not found"]})),
    }
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://127.0.0.1:{port}")
}

fn client() -> Outbound {
    Outbound::new(
        Policy::default().permit_for_tests(["127.0.0.0/8".parse().unwrap()]),
        None,
    )
}

fn secret_file(text: &str) -> String {
    let path = std::env::temp_dir().join(format!("push-{}", Uuid::new_v4()));
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

struct Setup {
    state: AppState,
    clock: Arc<FakeClock>,
    space: i16,
}

async fn setup(pool: PgPool) -> Setup {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let space = db::space(&mut conn, "cfg", &team, &[]).await;
    drop(conn);
    let mut config = Config::default();
    let hosts = vec![
        "127.0.0.1".to_owned(),
        "forge.example.org".to_owned(),
        "chef.example.org".to_owned(),
    ];
    for (name, text) in [("forge", "a forge token"), ("chef", CHEF_KEY)] {
        config.credentials.insert(
            name.into(),
            Credential {
                file: secret_file(text),
                allowed_hosts: hosts.clone(),
                spaces: vec!["cfg".into()],
            },
        );
    }
    let clock = Arc::new(FakeClock::at(Timestamp::now()));
    let engine = Engine::new(pool, config, PackRegistry::default())
        .with_access(Arc::new(bembel_engine::AllowAll))
        .with_clock(clock.clone());
    let state = AppState {
        engine,
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(db::loose_session())),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    };
    Setup {
        state,
        clock,
        space: space.id,
    }
}

async fn target(s: &Setup, name: &str, body: Value) {
    sqlx::query("INSERT INTO export_target (space, name, kind, body) VALUES ($1, $2, $3, $4)")
        .bind(s.space)
        .bind(name)
        .bind(body["kind"].as_str().unwrap())
        .bind(&body)
        .execute(s.state.pool())
        .await
        .unwrap();
}

/// Stores a built build with these files and returns its id.
async fn build(s: &Setup, target: &str, generation: i64, files: &[(&str, &str)]) -> Uuid {
    let files: bundle::Files = files
        .iter()
        .map(|(p, t)| ((*p).to_owned(), t.as_bytes().to_vec()))
        .collect();
    let id = Uuid::new_v4();
    let paths: BTreeMap<String, String> = BTreeMap::new();
    let manifest = json!({
        "format": 1, "kind": "git", "target": target, "instance": "dc1", "space": "cfg",
        "build": bembel_core::id::BuildId::from_uuid(id), "generation": generation,
        "snapshot": {"cfg": 100 + generation}, "key_id": "export-1", "bundle_sha256": "",
        "files": {}, "change_sets": []
    });
    let mut conn = s.state.pool().acquire().await.unwrap();
    targets::insert_build(
        &mut conn,
        &BuildRow {
            id,
            space: s.space,
            target: target.into(),
            generation,
            snapshot: json!({"cfg": 100 + generation}),
            state: "built".into(),
            manifest: Some(manifest),
            signature: None,
            bundle: Some(bundle::tar(&files).unwrap()),
            report: json!({}),
            paths: serde_json::to_value(paths).unwrap(),
            created_at: Timestamp::now(),
        },
    )
    .await
    .unwrap();
    id
}

async fn run(s: &Setup) -> usize {
    push::run(&s.state, &client(), &CancellationToken::new())
        .await
        .unwrap()
}

async fn push_row(s: &Setup, target: &str) -> targets::PushRow {
    let mut conn = s.state.pool().acquire().await.unwrap();
    targets::push_row(&mut conn, s.space, target)
        .await
        .unwrap()
        .expect("a push row")
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_build_opens_one_merge_request_on_github(pool: PgPool) {
    let s = setup(pool).await;
    let fake = Fake::default();
    let url = serve(Router::new().fallback(github).with_state(fake.clone())).await;
    target(
        &s,
        "facts",
        json!({"kind": "git", "query": "hosts@1", "root": "facts/", "path": "{host.fqdn}.yaml",
               "credential": "forge",
               "push": {"to": "github", "url": url, "repository": "infra/state",
                        "observe": "config/host.deployed"}}),
    )
    .await;
    let first = build(
        &s,
        "facts",
        1,
        &[
            ("facts/new.yaml", "new: 1\n"),
            ("facts/old.yaml", "old: 1\n"),
        ],
    )
    .await;
    assert_eq!(run(&s).await, 1);
    let calls = fake.calls();
    let auth_ok = calls.iter().all(|(_, uri, _)| !uri.contains("token"));
    assert!(auth_ok);
    let (_, _, tree) = calls
        .iter()
        .find(|(m, u, _)| m == "POST" && u.ends_with("/git/trees"))
        .unwrap();
    assert_eq!(tree["base_tree"], "tree1");
    // Only the new file and the delete: the same file and README.md stay.
    assert_eq!(
        tree["tree"],
        json!([
            {"path": "facts/new.yaml", "mode": "100644", "type": "blob", "content": "new: 1\n"},
            {"path": "facts/gone.yaml", "mode": "100644", "type": "blob", "sha": null},
        ])
    );
    let (_, _, commit) = calls
        .iter()
        .find(|(m, u, _)| m == "POST" && u.ends_with("/git/commits"))
        .unwrap();
    assert_eq!(commit["parents"], json!(["base1"]));
    let message = commit["message"].as_str().unwrap();
    assert!(
        message.contains("Bembel-Export: facts\nBembel-Snapshot: dc1/cfg/101"),
        "{message}"
    );
    let (_, _, pull) = calls
        .iter()
        .find(|(m, u, _)| m == "POST" && u.ends_with("/pulls"))
        .unwrap();
    assert_eq!(
        (pull["head"].as_str(), pull["base"].as_str()),
        (Some("bembel/facts"), Some("main"))
    );
    let row = push_row(&s, "facts").await;
    assert_eq!((row.build, row.state.as_str()), (first, "pushed"));
    assert_eq!(
        row.detail["url"],
        "https://forge.example.org/infra/state/pull/7"
    );

    // The open merge request: nothing to do. Then the merge.
    assert_eq!(run(&s).await, 0);
    Fake::set(&fake.merged, true);
    assert_eq!(run(&s).await, 1);
    let row = push_row(&s, "facts").await;
    assert_eq!(row.state, "merged");
    assert_eq!(row.detail["merge_commit"], "abcdef1234567");

    // A Flux event for a later commit reports the deployment of the build.
    let space: SpaceName = "cfg".parse().unwrap();
    let flux: ControllerStatus = serde_json::from_value(json!({
        "involvedObject": {"kind": "Kustomization", "name": "facts"},
        "severity": "info", "reason": "ReconciliationSucceeded",
        "message": "Applied revision", "metadata": {"revision": "main@sha1:1234567abcdef"},
        "reportingController": "kustomize-controller", "timestamp": "2030-01-01T00:00:00Z"
    }))
    .unwrap();
    // A puller of another target: refused before any call to the forge.
    let mut conn = s.state.pool().acquire().await.unwrap();
    let other = db::subject(&mut conn, SubjectKind::Service, "dns-puller", None).await;
    sqlx::query(
        "INSERT INTO grant_row (id, subject, role, space, targets) \
         VALUES ($1, $2, 'puller', $3, ARRAY['dns'])",
    )
    .bind(Uuid::new_v4())
    .bind(other.uuid())
    .bind(s.space)
    .execute(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    let before = fake.calls().len();
    let refused = push::status_with(
        &s.state,
        &client(),
        &db::session(other),
        &space,
        &"facts".parse().unwrap(),
        flux.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, Code::PermissionDenied);
    assert_eq!(fake.calls().len(), before);

    let actor = db::loose_session();
    let answer = push::status_with(
        &s.state,
        &client(),
        &actor,
        &space,
        &"facts".parse().unwrap(),
        flux.clone(),
    )
    .await
    .unwrap();
    assert_eq!(answer.build.map(|b| b.uuid()), Some(first));
    let (result,): (String,) = sqlx::query_as("SELECT result FROM export_report WHERE build = $1")
        .bind(first)
        .fetch_one(s.state.pool())
        .await
        .unwrap();
    assert_eq!(result, "ok");
    let deployed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE type = 'export.deployed'")
            .fetch_one(s.state.pool())
            .await
            .unwrap();
    assert_eq!(deployed, 1);
    // A commit on another line holds no build.
    let mut other = flux;
    other.metadata = Some(BTreeMap::from([(
        "revision".into(),
        "main@sha1:fedcba9876543".into(),
    )]));
    let answer = push::status_with(
        &s.state,
        &client(),
        &actor,
        &space,
        &"facts".parse().unwrap(),
        other,
    )
    .await
    .unwrap();
    assert_eq!(answer.build, None);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_build_commits_actions_and_opens_a_merge_request_on_gitlab(pool: PgPool) {
    let s = setup(pool).await;
    let fake = Fake::default();
    let url = serve(Router::new().fallback(gitlab).with_state(fake.clone())).await;
    target(
        &s,
        "facts",
        json!({"kind": "git", "query": "hosts@1", "root": "facts/", "path": "{host.fqdn}.yaml",
               "credential": "forge",
               "push": {"to": "gitlab", "url": format!("{url}/api/v4"), "repository": "infra/state",
                        "branch": "production"}}),
    )
    .await;
    build(
        &s,
        "facts",
        1,
        &[
            ("facts/new.yaml", "new: 1\n"),
            ("facts/old.yaml", "old: 2\n"),
        ],
    )
    .await;
    assert_eq!(run(&s).await, 1);
    let calls = fake.calls();
    let (_, tree_uri, _) = &calls[0];
    assert!(
        tree_uri.contains("path=facts") && tree_uri.contains("ref=production"),
        "{tree_uri}"
    );
    let (_, _, commit) = calls
        .iter()
        .find(|(m, u, _)| m == "POST" && u.ends_with("/repository/commits"))
        .unwrap();
    assert_eq!(commit["branch"], "bembel/facts");
    assert_eq!(commit["start_branch"], "production");
    assert_eq!(
        commit["actions"],
        json!([
            {"action": "create", "file_path": "facts/new.yaml", "content": "new: 1\n"},
            {"action": "update", "file_path": "facts/old.yaml", "content": "old: 2\n"},
        ])
    );
    let (_, _, request) = calls
        .iter()
        .find(|(m, u, _)| m == "POST" && u.ends_with("/merge_requests"))
        .unwrap();
    assert_eq!(request["target_branch"], "production");
    Fake::set(&fake.merged, true);
    assert_eq!(run(&s).await, 1);
    let row = push_row(&s, "facts").await;
    assert_eq!(
        (row.state.as_str(), &row.detail["merge_commit"]),
        ("merged", &json!("abcdef7654321"))
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_failed_push_waits_and_a_new_build_goes_at_once(pool: PgPool) {
    let s = setup(pool).await;
    let fake = Fake::default();
    let url = serve(Router::new().fallback(github).with_state(fake.clone())).await;
    target(
        &s,
        "facts",
        json!({"kind": "git", "query": "hosts@1", "root": "facts/", "path": "{host.fqdn}.yaml",
               "credential": "forge",
               "push": {"to": "github", "url": url, "repository": "infra/state"}}),
    )
    .await;
    build(&s, "facts", 1, &[("facts/new.yaml", "new: 1\n")]).await;
    Fake::set(&fake.broken, true);
    run(&s).await;
    let row = push_row(&s, "facts").await;
    assert_eq!((row.state.as_str(), row.attempts), ("failed", 1));
    assert!(row.error.unwrap().contains("500"));
    let calls = fake.calls().len();
    // The next attempt waits a minute.
    assert_eq!(run(&s).await, 0);
    assert_eq!(fake.calls().len(), calls);
    Fake::set(&fake.broken, false);
    s.clock.advance(SignedDuration::from_secs(61));
    assert_eq!(run(&s).await, 1);
    assert_eq!(push_row(&s, "facts").await.state, "pushed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn data_bag_items_follow_the_builds_with_signed_calls(pool: PgPool) {
    let s = setup(pool).await;
    let fake = Fake::default();
    let url = serve(Router::new().fallback(chef).with_state(fake.clone())).await;
    target(
        &s,
        "nodes",
        json!({"kind": "chef-data-bag", "query": "hosts@1", "root": "bembel_hosts/",
               "path": "{host.hostname}.json", "credential": "chef",
               "push": {"to": "chef", "url": format!("{url}/organizations/hpc"), "client": "bembel"}}),
    )
    .await;
    build(
        &s,
        "nodes",
        1,
        &[
            (
                "bembel_hosts/cn-017.json",
                r#"{"values": {"config/host.role": "compute"}}"#,
            ),
            ("bembel_hosts/cn-018.json", r#"{"values": {}}"#),
        ],
    )
    .await;
    assert_eq!(run(&s).await, 1);
    assert_eq!(*fake.bags.lock().unwrap(), vec!["bembel_hosts".to_owned()]);
    assert_eq!(
        fake.items.lock().unwrap()["bembel_hosts/cn-017"],
        json!({"id": "cn-017", "bembel": {"values": {"config/host.role": "compute"}}})
    );
    let row = push_row(&s, "nodes").await;
    assert_eq!(row.state, "pushed");
    assert_eq!(row.detail["written"], 2);

    // The next build: one change, one delete, one new item; cn-020 stays.
    build(
        &s,
        "nodes",
        2,
        &[
            (
                "bembel_hosts/cn-017.json",
                r#"{"values": {"config/host.role": "login"}}"#,
            ),
            ("bembel_hosts/cn-019.json", r#"{"values": {}}"#),
        ],
    )
    .await;
    fake.calls.lock().unwrap().clear();
    assert_eq!(run(&s).await, 1);
    let items: Vec<String> = fake.items.lock().unwrap().keys().cloned().collect();
    assert_eq!(items, ["bembel_hosts/cn-017", "bembel_hosts/cn-019"]);
    let methods: Vec<String> = fake
        .calls()
        .iter()
        .map(|(m, p, _)| format!("{m} {p}"))
        .collect();
    assert!(
        methods.contains(&"DELETE /organizations/hpc/data/bembel_hosts/cn-018".to_owned()),
        "{methods:?}"
    );
    assert!(
        methods
            .iter()
            .all(|m| !m.contains("/nodes") && !m.contains("/roles") && !m.contains("/policy"))
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_declaration_keeps_push_to_its_kind_and_hosts(pool: PgPool) {
    let s = setup(pool).await;
    let engine = &s.state.engine;
    let mut conn = s.state.pool().acquire().await.unwrap();
    let space: SpaceName = "cfg".parse().unwrap();
    let name = "facts".parse().unwrap();
    let git = json!({"kind": "git", "query": "hosts@1", "root": "facts/", "path": "{host.fqdn}.yaml",
                     "credential": "forge"});
    let bag = json!({"kind": "chef-data-bag", "query": "hosts@1", "root": "bembel_hosts/",
                     "path": "{host.hostname}.json", "credential": "chef"});
    let with = |base: &Value, push: Value| {
        let mut out = base.clone();
        out["push"] = push;
        serde_json::from_value::<TargetDeclaration>(out).unwrap()
    };
    let cases = [
        (
            with(
                &git,
                json!({"to": "github", "url": "https://forge.example.org/api", "repository": "infra/state"}),
            ),
            None,
        ),
        (
            with(
                &bag,
                json!({"to": "chef", "url": "https://chef.example.org/organizations/hpc", "client": "bembel"}),
            ),
            None,
        ),
        (serde_json::from_value(bag.clone()).unwrap(), Some("/push")),
        (
            with(
                &git,
                json!({"to": "chef", "url": "https://chef.example.org/x", "client": "bembel"}),
            ),
            Some("/push/to"),
        ),
        (
            with(
                &bag,
                json!({"to": "gitlab", "url": "https://forge.example.org/x", "repository": "a/b"}),
            ),
            Some("/push/to"),
        ),
        (
            with(
                &git,
                json!({"to": "github", "url": "https://other.example.org/api", "repository": "infra/state"}),
            ),
            Some("/push/url"),
        ),
        (
            with(
                &git,
                json!({"to": "github", "url": "http://forge.example.org/api", "repository": "infra/state"}),
            ),
            Some("/push/url"),
        ),
        (
            with(
                &git,
                json!({"to": "github", "url": "https://169.254.169.254/api", "repository": "infra/state"}),
            ),
            Some("/push/url"),
        ),
        (
            with(
                &git,
                json!({"to": "github", "url": "https://forge.example.org/api", "repository": "state"}),
            ),
            Some("/push/repository"),
        ),
        (
            with(
                &git,
                json!({"to": "github", "url": "https://forge.example.org/api", "repository": "a/b", "branch": "../main"}),
            ),
            Some("/push/branch"),
        ),
        (
            with(
                &bag,
                json!({"to": "chef", "url": "https://chef.example.org/o", "client": "bembel", "observe": "config/host.x"}),
            ),
            Some("/push/observe"),
        ),
    ];
    for (declaration, member) in cases {
        let got = export_ops::check(engine, &mut conn, &space, &name, &declaration).await;
        match member {
            None => assert!(got.is_ok(), "{declaration:?}: {got:?}"),
            Some(member) => {
                let problem = got.expect_err("a refusal");
                let errors = serde_json::to_string(&problem).unwrap();
                assert!(errors.contains(member), "{member}: {errors}");
            }
        }
    }
}
