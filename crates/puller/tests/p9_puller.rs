//! The puller against a fake server: verify, check, install, report,
//! keep, rollback, the lock and the Kea control socket.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use bembel_core::dto::exports::{Manifest, TargetKind};
use bembel_puller::config::{Each, Step};
use bembel_puller::{Config, Outcome, Puller};
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const TARGET: &str = "/v1/spaces/net/exports/{target}";

#[derive(Default)]
struct Fake {
    /// The build id and the envelope that the server serves.
    serving: Option<(String, Vec<u8>)>,
    reports: Vec<Value>,
    queries: Vec<String>,
}

type Shared = Arc<Mutex<Fake>>;

async fn bundle(
    State(fake): State<Shared>,
    UrlPath(_target): UrlPath<String>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let mut fake = fake.lock().unwrap();
    fake.queries.push(query.unwrap_or_default());
    let Some((build, envelope)) = fake.serving.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag = format!("\"{build}\"");
    if headers
        .get("if-none-match")
        .is_some_and(|v| v.to_str().unwrap() == etag)
    {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    ([("etag", etag)], envelope).into_response()
}

async fn report(
    State(fake): State<Shared>,
    UrlPath(_target): UrlPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    assert!(headers.contains_key("idempotency-key"));
    assert_eq!(headers["authorization"], "Bearer puller-token");
    let body: Value = serde_json::from_slice(&body).unwrap();
    fake.lock().unwrap().reports.push(body);
    StatusCode::NO_CONTENT
}

async fn server() -> (SocketAddr, Shared) {
    let fake: Shared = Arc::default();
    let app = Router::new()
        .route(&format!("{TARGET}/bundle"), get(bundle))
        .route(&format!("{TARGET}/reports"), post(report))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, fake)
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn build_id(n: u32) -> String {
    format!("build_01JF5B2X9Q8M2Q9W4X6Y1B0C{n:02}")
}

fn tar(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, data) in parts {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        builder
            .append_data(&mut header, path, data.as_slice())
            .unwrap();
    }
    builder.into_inner().unwrap()
}

fn hex256(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn zone(serial: u32, body: &str) -> String {
    format!(
        "$ORIGIN example.org.\n$TTL 3600\n@\t3600\tIN\tSOA\tns1.example.org. hostmaster.example.org. {serial} 3600 900 604800 300\n{body}\n"
    )
}

/// A signed envelope of one build with one zone.
fn envelope(n: u32, generation: i64, zone_body: &str, signer: &SigningKey) -> Vec<u8> {
    let serial = 2026120700 + n;
    let files: BTreeMap<String, Vec<u8>> = BTreeMap::from([
        (
            "zones/default.conf".to_owned(),
            b"zone \"example.org\" { type primary; file \"zones/default/example.org.zone\"; };\n"
                .to_vec(),
        ),
        (
            "zones/default/example.org.zone".to_owned(),
            zone(serial, zone_body).into_bytes(),
        ),
    ]);
    let serials = BTreeMap::from([("default/example.org".into(), serial)]);
    signed(
        n,
        generation,
        TargetKind::Bind,
        "dns-primary",
        &files,
        serials,
        signer,
    )
}

/// A signed envelope of one build of a Kea target with one subnet.
fn kea_envelope(n: u32, generation: i64) -> Vec<u8> {
    let subnet = format!(
        "[{{\"id\": {n}, \"subnet\": \"192.0.2.0/24\", \"pools\": [{{\"pool\": \"192.0.2.100 - 192.0.2.199\"}}]}}]"
    );
    let files = BTreeMap::from([("subnet4.json".to_owned(), subnet.into_bytes())]);
    signed(
        n,
        generation,
        TargetKind::KeaDhcp4,
        "dhcp-a",
        &files,
        BTreeMap::new(),
        &key(),
    )
}

fn signed(
    n: u32,
    generation: i64,
    kind: TargetKind,
    target: &str,
    files: &BTreeMap<String, Vec<u8>>,
    serials: BTreeMap<String, u32>,
    signer: &SigningKey,
) -> Vec<u8> {
    let bundle = tar(&files
        .iter()
        .map(|(p, d)| (p.as_str(), d.clone()))
        .collect::<Vec<_>>());
    let manifest = Manifest {
        format: Manifest::FORMAT,
        kind,
        target: target.parse().unwrap(),
        instance: "dc1".into(),
        space: "net".parse().unwrap(),
        build: build_id(n).parse().unwrap(),
        generation,
        snapshot: BTreeMap::from([("net".into(), 48000 + i64::from(n))]),
        key_id: "export-1".into(),
        bundle_sha256: hex256(&bundle),
        files: files.iter().map(|(p, d)| (p.clone(), hex256(d))).collect(),
        serials,
        root: None,
        change_sets: Vec::new(),
    };
    let manifest = serde_json::to_vec(&manifest).unwrap();
    let signature = signer.sign(&manifest).to_bytes().to_vec();
    tar(&[
        ("manifest.json", manifest),
        ("manifest.json.sig", signature),
        ("bundle.tar", bundle),
    ])
}

fn serve(fake: &Shared, n: u32, generation: i64, zone_body: &str) {
    fake.lock().unwrap().serving = Some((build_id(n), envelope(n, generation, zone_body, &key())));
}

fn config(addr: SocketAddr, dir: &Path) -> Config {
    use base64::Engine as _;
    let public = base64::engine::general_purpose::STANDARD.encode(key().verifying_key().to_bytes());
    let log = dir.join("apply.log");
    let mut config = Config::parse(&format!(
        "url: http://{addr}\ntoken: puller-token\nspace: net\ntarget: dns-primary\nkind: bind\n\
         trusted_keys: [{{id: export-1, public_key: \"{public}\"}}]\n"
    ))
    .unwrap();
    config.dir = Some(dir.join("bind"));
    // The check reads each zone; a zone without the word `good` fails.
    config.check = Some(vec![Step {
        run: vec!["grep".into(), "-q".into(), "good".into(), "{file}".into()],
        each: Each::Zone,
    }]);
    config.apply = Some(vec![Step {
        run: vec![
            "sh".into(),
            "-c".into(),
            format!("echo reload {{zone}} {{view}} >> {}", log.display()),
        ],
        each: Each::ChangedZone,
    }]);
    config
}

/// A puller of the Kea target `dhcp-a` with the default apply.
fn kea_config(addr: SocketAddr, dir: &Path, socket: &Path) -> Config {
    use base64::Engine as _;
    let public = base64::engine::general_purpose::STANDARD.encode(key().verifying_key().to_bytes());
    let mut config = Config::parse(&format!(
        "url: http://{addr}\ntoken: puller-token\nspace: net\ntarget: dhcp-a\nkind: kea-dhcp4\n\
         trusted_keys: [{{id: export-1, public_key: \"{public}\"}}]\n"
    ))
    .unwrap();
    config.dir = Some(dir.join("kea"));
    config.kea_socket = Some(socket.to_owned());
    config
}

/// A fake Kea control socket. It answers each command with `answer` and
/// keeps the commands.
#[derive(Clone)]
struct FakeKea {
    answer: Arc<Mutex<String>>,
    commands: Arc<Mutex<Vec<Value>>>,
}

impl FakeKea {
    fn start(socket: &Path) -> Self {
        let kea = Self {
            answer: Arc::new(Mutex::new(
                r#"{ "result": 0, "text": "Configuration successful." }"#.into(),
            )),
            commands: Arc::default(),
        };
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        let shared = kea.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                let command = loop {
                    let read = stream.read(&mut buffer).await.unwrap();
                    request.extend_from_slice(&buffer[..read]);
                    if let Ok(command) = serde_json::from_slice::<Value>(&request) {
                        break command;
                    }
                };
                shared.commands.lock().unwrap().push(command);
                let answer = shared.answer.lock().unwrap().clone();
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        kea
    }

    fn answer(&self, answer: &str) {
        *self.answer.lock().unwrap() = answer.to_owned();
    }
}

fn current(puller: &Puller) -> Option<String> {
    puller.store.current()
}

fn reports(fake: &Shared) -> Vec<Value> {
    fake.lock().unwrap().reports.clone()
}

#[tokio::test]
async fn a_bundle_installs_reports_and_the_last_five_stay() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let puller = Puller::new(config(addr, dir.path())).unwrap();

    for n in 1..=7u32 {
        serve(
            &fake,
            n,
            i64::from(n),
            &format!("www\tIN\tTXT\t\"good {n}\""),
        );
        let outcome = puller.pull_once().await.unwrap();
        assert_eq!(outcome, Outcome::Installed(build_id(n)));
    }
    assert_eq!(current(&puller).as_deref(), Some(build_id(7).as_str()));
    let served = std::fs::read_to_string(
        dir.path()
            .join("bind/current/zones/default/example.org.zone"),
    )
    .unwrap();
    assert!(served.contains("good 7"));

    // The last five releases stay on disk.
    let on_disk: Vec<String> = puller.store.on_disk().into_keys().collect();
    assert_eq!(on_disk, (3..=7).map(build_id).collect::<Vec<_>>());

    // The same build again: 304.
    assert_eq!(puller.pull_once().await.unwrap(), Outcome::NotModified);
    let queries = fake.lock().unwrap().queries.clone();
    assert_eq!(
        queries.last().unwrap(),
        "generation=7&serials=default/example.org:2026120707"
    );

    let reports = reports(&fake);
    assert_eq!(reports.len(), 7);
    assert_eq!(reports[6]["build"], build_id(7));
    assert_eq!(reports[6]["result"], "ok");
    assert_eq!(
        reports[6]["detail"]["serials"]["default/example.org"],
        2026120707
    );
    let log = std::fs::read_to_string(dir.path().join("apply.log")).unwrap();
    assert_eq!(log.lines().count(), 7);
    assert_eq!(log.lines().next(), Some("reload example.org default"));
}

#[tokio::test]
async fn a_bad_signature_or_hash_is_refused() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let puller = Puller::new(config(addr, dir.path())).unwrap();

    let other = SigningKey::from_bytes(&[9; 32]);
    fake.lock().unwrap().serving = Some((build_id(1), envelope(1, 1, "good", &other)));
    let outcome = puller.pull_once().await.unwrap();
    let Outcome::Failed { step, message, .. } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(step, "verify");
    assert!(message.contains("signature"), "{message}");
    assert_eq!(current(&puller), None);
    let reports = reports(&fake);
    assert_eq!(reports[0]["result"], "failed");
    assert_eq!(reports[0]["detail"]["step"], "verify");

    // A changed byte in a file breaks the hash of bundle.tar.
    let mut bytes = envelope(2, 2, "good", &key());
    let at = bytes
        .windows(4)
        .position(|w| w == b"good")
        .expect("the zone text in the envelope");
    bytes[at] = b'G';
    fake.lock().unwrap().serving = Some((build_id(2), bytes));
    let outcome = puller.pull_once().await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { step: "verify", message, .. } if message.contains("hash")),
        "{outcome:?}"
    );
    assert!(puller.store.on_disk().is_empty());
}

#[tokio::test]
async fn a_failed_check_keeps_the_current_release() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let puller = Puller::new(config(addr, dir.path())).unwrap();

    serve(&fake, 1, 1, "www\tIN\tTXT\t\"good\"");
    assert_eq!(
        puller.pull_once().await.unwrap(),
        Outcome::Installed(build_id(1))
    );
    serve(&fake, 2, 2, "www\tIN\tTXT\t\"bad\"");
    let outcome = puller.pull_once().await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { step: "check", .. }),
        "{outcome:?}"
    );
    assert_eq!(current(&puller).as_deref(), Some(build_id(1).as_str()));
    assert!(!puller.store.release_dir(&build_id(2)).exists());
    let reports = reports(&fake);
    let last = reports.last().unwrap();
    assert_eq!(last["build"], build_id(2));
    assert_eq!(last["result"], "failed");
    assert_eq!(last["detail"]["step"], "check");
    // The served serial is the one of the current release.
    assert_eq!(last["detail"]["serials"]["default/example.org"], 2026120701);
}

#[tokio::test]
async fn a_lower_generation_is_refused_and_a_failed_apply_goes_back() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(addr, dir.path());
    let puller = Puller::new(config.clone()).unwrap();
    serve(&fake, 5, 5, "good");
    assert_eq!(
        puller.pull_once().await.unwrap(),
        Outcome::Installed(build_id(5))
    );
    serve(&fake, 3, 3, "good");
    let outcome = puller.pull_once().await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { step: "verify", message, .. } if message.contains("generation")),
        "{outcome:?}"
    );

    config.apply = Some(vec![Step {
        run: vec!["false".into()],
        each: Each::Once,
    }]);
    let puller = Puller::new(config).unwrap();
    serve(&fake, 6, 6, "good 6");
    let outcome = puller.pull_once().await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { step: "apply", .. }),
        "{outcome:?}"
    );
    assert_eq!(current(&puller).as_deref(), Some(build_id(5).as_str()));
}

#[tokio::test]
async fn a_failed_first_apply_keeps_the_release_in_place() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(addr, dir.path());
    let working = config.apply.clone();
    // The DNS server does not run yet.
    config.apply = Some(vec![Step {
        run: vec!["false".into()],
        each: Each::Once,
    }]);
    serve(&fake, 1, 1, "good");
    let puller = Puller::new(config.clone()).unwrap();
    let outcome = puller.pull_once().await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { step: "apply", .. }),
        "{outcome:?}"
    );
    assert_eq!(reports(&fake).last().unwrap()["result"], "failed");
    // The server can start with the files of the release.
    assert_eq!(current(&puller), Some(build_id(1)));
    let zone = dir
        .path()
        .join("bind/current/zones/default/example.org.zone");
    assert!(std::fs::read_to_string(zone).unwrap().contains("good"));

    config.apply = working;
    let puller = Puller::new(config).unwrap();
    assert_eq!(puller.pull_once().await.unwrap(), Outcome::NotModified);
    serve(&fake, 2, 2, "good 2");
    assert_eq!(
        puller.pull_once().await.unwrap(),
        Outcome::Installed(build_id(2))
    );
}

#[tokio::test]
async fn rollback_works_without_bembel_and_holds_until_a_newer_build() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let puller = Puller::new(config(addr, dir.path())).unwrap();
    for n in 1..=3u32 {
        serve(&fake, n, i64::from(n), &format!("good {n}"));
        puller.pull_once().await.unwrap();
    }

    // No server for the rollback: a puller with a closed port.
    let mut offline = config(addr, dir.path());
    offline.url = "http://127.0.0.1:9".into();
    let offline = Puller::new(offline).unwrap();
    let back = offline.rollback(None).await.unwrap();
    assert_eq!(back, build_id(2));
    assert_eq!(current(&puller).as_deref(), Some(build_id(2).as_str()));
    let served = std::fs::read_to_string(
        dir.path()
            .join("bind/current/zones/default/example.org.zone"),
    )
    .unwrap();
    assert!(served.contains("good 2"));

    // The server still serves build 3: the rollback holds.
    let outcome = puller.pull_once().await.unwrap();
    assert!(
        matches!(outcome, Outcome::NotModified | Outcome::Held(_)),
        "{outcome:?}"
    );
    assert_eq!(current(&puller).as_deref(), Some(build_id(2).as_str()));

    // `--to` an older release.
    assert_eq!(
        offline.rollback(Some(&build_id(1))).await.unwrap(),
        build_id(1)
    );
    assert_eq!(current(&puller).as_deref(), Some(build_id(1).as_str()));
    // A tampered release is refused.
    let zone = puller
        .store
        .release_dir(&build_id(3))
        .join("zones/default/example.org.zone");
    std::fs::write(&zone, "good but changed").unwrap();
    let error = offline.rollback(Some(&build_id(3))).await.unwrap_err();
    assert!(error.contains("hash"), "{error}");

    // A newer build ends the hold.
    serve(&fake, 4, 4, "good 4");
    assert_eq!(
        puller.pull_once().await.unwrap(),
        Outcome::Installed(build_id(4))
    );
    assert!(puller.store.state().unwrap().held.is_none());
}

#[tokio::test]
async fn kea_refuses_a_config_and_the_release_before_stays() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kea4.sock");
    let kea = FakeKea::start(&socket);
    let puller = Puller::new(kea_config(addr, dir.path(), &socket)).unwrap();

    fake.lock().unwrap().serving = Some((build_id(1), kea_envelope(1, 1)));
    assert_eq!(
        puller.pull_once().await.unwrap(),
        Outcome::Installed(build_id(1))
    );

    // The JSON is fine, but Kea refuses the subnet.
    kea.answer(r#"{ "result": 1, "text": "Config reload failed: subnet configuration failed" }"#);
    fake.lock().unwrap().serving = Some((build_id(2), kea_envelope(2, 2)));
    let outcome = puller.pull_once().await.unwrap();
    let Outcome::Failed { step, message, .. } = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(*step, "apply");
    assert!(
        message.contains("result 1: Config reload failed"),
        "{message}"
    );
    assert_eq!(current(&puller).as_deref(), Some(build_id(1).as_str()));
    assert!(!puller.store.release_dir(&build_id(2)).exists());
    let reports = reports(&fake);
    let last = reports.last().unwrap();
    assert_eq!(last["build"], build_id(2));
    assert_eq!(last["result"], "failed");
    assert_eq!(last["detail"]["step"], "apply");
    // Install 1, try 2, then 1 again.
    let commands = kea.commands.lock().unwrap().clone();
    assert_eq!(
        commands,
        vec![serde_json::json!({"command": "config-reload"}); 3]
    );
}

#[tokio::test]
async fn a_kea_main_file_without_the_include_fails_the_check() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kea4.sock");
    FakeKea::start(&socket);
    let main = dir.path().join("kea-dhcp4.conf");
    let mut config = kea_config(addr, dir.path(), &socket);
    config.kea_config = Some(main.clone());
    // The check shows which release the staged main file includes.
    config.check = Some(vec![Step {
        run: vec![
            "grep".into(),
            "-q".into(),
            "{release}/subnet4.json".into(),
            "{main}".into(),
        ],
        each: Each::Once,
    }]);
    let puller = Puller::new(config).unwrap();
    fake.lock().unwrap().serving = Some((build_id(1), kea_envelope(1, 1)));

    std::fs::write(
        &main,
        r#"{"Dhcp4": {"subnet4": <?include "/etc/kea/subnet4.json"?>}}"#,
    )
    .unwrap();
    let outcome = puller.pull_once().await.unwrap();
    assert!(
        matches!(&outcome, Outcome::Failed { step: "check", message, .. }
            if message.contains("includes no file below")),
        "{outcome:?}"
    );
    assert_eq!(current(&puller), None);

    let include = dir.path().join("kea/current/subnet4.json");
    std::fs::write(
        &main,
        format!(
            r#"{{"Dhcp4": {{"subnet4": <?include "{}"?>}}}}"#,
            include.display()
        ),
    )
    .unwrap();
    assert_eq!(
        puller.pull_once().await.unwrap(),
        Outcome::Installed(build_id(1))
    );
}

#[tokio::test]
async fn a_rollback_during_a_pull_waits_for_the_pull() {
    let (addr, fake) = server().await;
    let dir = tempfile::tempdir().unwrap();
    let base = config(addr, dir.path());
    let puller = Puller::new(base.clone()).unwrap();
    for n in 1..=2u32 {
        serve(&fake, n, i64::from(n), &format!("good {n}"));
        puller.pull_once().await.unwrap();
    }

    // The check of build 3 runs until the test opens the gate.
    let started = dir.path().join("checking");
    let gate = dir.path().join("go");
    let mut slow = base.clone();
    slow.check = Some(vec![Step {
        run: vec![
            "sh".into(),
            "-c".into(),
            format!(
                "touch {}; while [ ! -e {} ]; do sleep 0.05; done",
                started.display(),
                gate.display()
            ),
        ],
        each: Each::Once,
    }]);
    let slow = Puller::new(slow).unwrap();
    serve(&fake, 3, 3, "good 3");
    let pull = tokio::spawn(async move { slow.pull_once().await });
    for _ in 0..200 {
        if started.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(started.exists(), "the check of build 3 does not start");

    let mut offline = base.clone();
    offline.url = "http://127.0.0.1:9".into();
    let offline = Puller::new(offline).unwrap();
    let rollback = tokio::spawn(async move { offline.rollback(None).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!rollback.is_finished(), "the rollback does not wait");

    std::fs::write(&gate, "").unwrap();
    assert_eq!(
        pull.await.unwrap().unwrap(),
        Outcome::Installed(build_id(3))
    );
    // The rollback comes after the pull: from 3 back to 2, and it holds.
    assert_eq!(rollback.await.unwrap().unwrap(), build_id(2));
    let state = puller.store.state().unwrap();
    assert_eq!(state.current.as_deref(), Some(build_id(2).as_str()));
    assert_eq!(current(&puller), state.current);
    assert_eq!(state.held.map(|h| h.build), Some(build_id(2)));
}
