//! End to end: records of the network pack become a signed BIND bundle,
//! and the puller installs it from the server over HTTP with a puller
//! token. See `design/integrations#dns-and-dhcp`.
//!
//! The check runs `named-checkconf` and `named-checkzone` when the host has
//! them; else a check that each zone file has an SOA record.

use std::path::Path;
use std::sync::Arc;

use bembel_adapters::build::{self, Mode};
use bembel_adapters::exports;
use bembel_adapters::query::StoredQuery;
use bembel_core::dto::words::SpaceCreate;
use bembel_core::space::SpaceKind;
use bembel_core::{BranchSel, Config, SubjectKind};
use bembel_engine::{AllowAll, Engine};
use bembel_puller::config::{Each, Step};
use bembel_puller::{Outcome, Puller};
use bembel_rules::NoRules;
use bembel_server::auth::secret::Sealer;
use bembel_server::auth::session::{self, Kind, OidcTokens};
use bembel_server::auth::standard::SESSION_COOKIE;
use bembel_server::{AppState, NoUi, router};
use bembel_store::MIGRATOR;
use bembel_testkit::db;
use serde_json::{Value, json};
use sqlx::PgPool;

/// The PKCS #8 PEM of a fixed test key.
fn key_pem() -> String {
    use base64::Engine as _;
    let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
    der.extend([7u8; 32]);
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\n")
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file()))
}

/// A client of the served router with the cookie of a CLI session.
struct Client {
    http: reqwest::Client,
    base: String,
    cookie: String,
}

impl Client {
    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        let mut request = self
            .http
            .request(method.clone(), format!("{}/v1{path}", self.base))
            .header("cookie", format!("{SESSION_COOKIE}={}", self.cookie));
        if method != reqwest::Method::GET {
            request = request.header("idempotency-key", uuid::Uuid::new_v4().to_string());
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let answer: Value = response.json().await.unwrap_or(Value::Null);
        assert!(status.is_success(), "{method} {path}: {status} {answer}");
        answer
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn records_become_a_bundle_that_the_puller_installs(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("export.pem");
    std::fs::write(&key, key_pem()).unwrap();
    let mut config = Config {
        instance: "dc1".into(),
        ..Config::default()
    };
    config.exports.signing_key_file = key.display().to_string();
    config.exports.key_id = "export-1".into();

    // The space net with the network pack, owned by the team of the admin.
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "network").await;
    let admin = db::subject(&mut conn, SubjectKind::Person, "admin", None).await;
    db::join_team(&mut conn, admin, &team).await;
    sqlx::query("UPDATE subject SET last_login = now() WHERE id = $1")
        .bind(admin.uuid())
        .execute(&mut *conn)
        .await
        .unwrap();
    let importer = db::subject(&mut conn, SubjectKind::Service, "importer", None).await;
    let setup = Engine::new(pool.clone(), config.clone(), bembel_packs::registry())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules));
    let space = SpaceCreate {
        name: "net".parse().unwrap(),
        title: "Network".into(),
        kind: SpaceKind::Native,
        owner_team: "network".into(),
        packs: vec!["network".into()],
    };
    setup
        .space_create(&db::session(admin), &space)
        .await
        .unwrap();
    let policy = json!({"direct_main": [{"service": "importer", "kinds": [
        "network/vrf", "network/prefix", "network/zone", "network/address", "network/dns-record"
    ]}]});
    sqlx::query("UPDATE space SET settings = $1 WHERE name = 'net'")
        .bind(policy)
        .execute(&mut *conn)
        .await
        .unwrap();

    // Real records on main: a subnet, a zone with its reverse zone, two
    // addresses with names and a CNAME.
    let batch = serde_json::from_value(json!({"commands": [
        {"op": "record.create", "kind": "network/vrf", "set": {"network/vrf.name": "default"}},
        {"op": "record.create", "kind": "network/prefix", "set": {
            "network/prefix.vrf": "$0", "network/prefix.cidr": "192.0.2.0/24",
            "network/prefix.role": "subnet", "network/prefix.gateway": "192.0.2.1"}},
        {"op": "record.create", "kind": "network/zone", "set": {
            "network/zone.name": "example.org", "network/zone.ns": ["ns1.example.org"],
            "network/zone.targets": ["dns-primary"],
            "network/zone.soa": {"primary": "ns1.example.org", "mailbox": "hostmaster.example.org"}}},
        {"op": "record.create", "kind": "network/zone", "set": {
            "network/zone.reverse-of": "192.0.2.0/24", "network/zone.ns": ["ns1.example.org"],
            "network/zone.targets": ["dns-primary"],
            "network/zone.soa": {"primary": "ns1.example.org", "mailbox": "hostmaster.example.org"}}},
        {"op": "record.create", "kind": "network/address", "set": {
            "network/address.vrf": "$0", "network/address.ip": "192.0.2.53",
            "network/address.fqdn": "ns1.example.org"}},
        {"op": "record.create", "kind": "network/address", "set": {
            "network/address.vrf": "$0", "network/address.ip": "192.0.2.10",
            "network/address.fqdn": "web-01.example.org"}},
        {"op": "record.create", "kind": "network/dns-record", "set": {
            "network/dns-record.zone": "$2", "network/dns-record.name": "www",
            "network/dns-record.type": "CNAME", "network/dns-record.data": "web-01.example.org."}}
    ]}))
    .unwrap();
    let net = "net".parse().unwrap();
    setup
        .submit(&db::session(importer), &net, &BranchSel::Main, batch)
        .await
        .unwrap();

    // The server of the binary, with its authenticators and access rules.
    let state = AppState::new(
        Engine::new(pool.clone(), config.clone(), bembel_packs::registry()),
        Arc::new(NoUi),
    );
    let opened = session::open(
        &mut conn,
        &state.engine,
        &Sealer::new(b"tests"),
        admin.uuid(),
        Kind::Cli,
        &OidcTokens::default(),
    )
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = router(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let admin = Client {
        http: reqwest::Client::new(),
        base: base.clone(),
        cookie: opened.secret,
    };
    let post = reqwest::Method::POST;

    // The target, its first build, and a puller service with a token.
    admin
        .send(
            reqwest::Method::PUT,
            "/spaces/net/exports/dns-primary",
            Some(json!({"kind": "bind", "trigger": "join"})),
        )
        .await;
    let signer = exports::signer(&state.engine.config).unwrap();
    let target = "dns-primary".parse().unwrap();
    let outcome = build::run(
        &state.engine,
        &StoredQuery,
        &signer,
        &net,
        &target,
        Mode::Manual,
    )
    .await
    .unwrap();
    let build = outcome.build.expect("a new build").to_string();
    assert!(outcome.report.held_back.is_empty(), "{:?}", outcome.report);
    let service = admin
        .send(
            post.clone(),
            "/services",
            Some(json!({"name": "dns-primary-puller", "space": "net"})),
        )
        .await;
    let service = service["id"].as_str().unwrap().to_owned();
    admin
        .send(
            post.clone(),
            "/grants",
            Some(json!({"subject": service, "role": "puller", "space": "net",
                        "targets": ["dns-primary"]})),
        )
        .await;
    let token = admin
        .send(
            post,
            "/tokens",
            Some(
                json!({"kind": "service", "subject": service, "name": "dns-primary",
                        "scopes": ["pull"], "spaces": ["net"]}),
            ),
        )
        .await;
    let token = token["token"].as_str().unwrap().to_owned();

    // The puller: the real BIND checks when the host has them.
    let public = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(signer.verifying_key().to_bytes())
    };
    let mut puller = bembel_puller::Config::parse(&format!(
        "url: {base}\ntoken: {token}\nspace: net\ntarget: dns-primary\nkind: bind\n\
         trusted_keys: [{{id: export-1, public_key: \"{public}\"}}]\n"
    ))
    .unwrap();
    puller.dir = Some(dir.path().join("bind"));
    if !(on_path("named-checkzone") && on_path("named-checkconf")) {
        puller.check = Some(vec![Step {
            run: vec![
                "grep".into(),
                "-q".into(),
                "IN\tSOA".into(),
                "{file}".into(),
            ],
            each: Each::Zone,
        }]);
    }
    let log = dir.path().join("apply.log");
    puller.apply = Some(vec![Step {
        run: vec![
            "sh".into(),
            "-c".into(),
            format!("echo reload {{zone}} {{view}} >> {}", log.display()),
        ],
        each: Each::ChangedZone,
    }]);
    let puller = Puller::new(puller).unwrap();

    let outcome = puller.pull_once().await.unwrap();
    assert_eq!(outcome, Outcome::Installed(build.clone()), "{outcome}");
    assert_eq!(puller.pull_once().await.unwrap(), Outcome::NotModified);

    // The files of the records, behind the link `current`.
    let current = dir.path().join("bind/current/zones");
    let views = read(&current.join("default.conf"));
    assert!(views.contains("zone \"example.org\""), "{views}");
    assert!(views.contains("zone \"2.0.192.in-addr.arpa\""), "{views}");
    let forward = read(&current.join("default/example.org.zone"));
    for line in ["ns1\t", "192.0.2.53", "web-01\t", "192.0.2.10", "www\t"] {
        assert!(forward.contains(line), "{line:?} in\n{forward}");
    }
    assert!(forward.contains("CNAME\tweb-01.example.org."), "{forward}");
    let reverse = read(&current.join("default/2.0.192.in-addr.arpa.zone"));
    assert!(reverse.contains("PTR\tweb-01.example.org."), "{reverse}");
    let reloads = read(&log);
    assert!(reloads.contains("reload example.org default"), "{reloads}");
    assert!(
        reloads.contains("reload 2.0.192.in-addr.arpa default"),
        "{reloads}"
    );

    // The server keeps the report of the puller with the build.
    let builds = admin
        .send(
            reqwest::Method::GET,
            "/spaces/net/exports/dns-primary/builds",
            None,
        )
        .await;
    let first = &builds["items"][0];
    assert_eq!(first["id"], build.as_str(), "{builds}");
    assert_eq!(first["deployments"][0]["result"], "ok", "{builds}");
    assert_eq!(first["deployments"][0]["puller"], service.as_str());
}
