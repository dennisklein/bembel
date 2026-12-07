//! The journey of the tutorials "Run Bembel on your laptop", "Your first
//! change" and "Add a field", through the binary: migrations, bootstrap,
//! `bembel server`, `bembel login` with the device grant of a fake OIDC
//! issuer, and the CLI calls of the tutorials with their answers.

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use bembel_testkit::oidc::{CLIENT_SECRET, FakeIssuer, FakeUser};
use serde_json::{Value, json};
use sqlx::PgPool;

const BEMBEL: &str = env!("CARGO_BIN_EXE_bembel");

/// A free local port. Another process can take it before the server
/// does, but that is rare.
fn free_port() -> u16 {
    let socket = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    socket.local_addr().expect("address").port()
}

/// The settings of the binary: the test database, the fake issuer, the
/// secret files and the CLI directory.
struct Setup {
    dir: tempfile::TempDir,
    env: Vec<(String, String)>,
}

impl Setup {
    fn new(pool: &PgPool, issuer: &FakeIssuer, url: &str, port: u16) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let options = pool.connect_options();
        let password = std::env::var("DATABASE_URL")
            .ok()
            .and_then(|u| url::Url::parse(&u).ok())
            .and_then(|u| u.password().map(str::to_owned))
            .unwrap_or_default();
        let file = |name: &str, text: &str| -> String {
            let path = dir.path().join(name);
            std::fs::write(&path, text).expect("write");
            path.display().to_string()
        };
        let env = [
            ("BEMBEL_INSTANCE", "dc1".to_owned()),
            ("BEMBEL_PUBLIC_URL", url.to_owned()),
            ("BEMBEL_LISTEN", format!("127.0.0.1:{port}")),
            (
                "BEMBEL_METRICS_LISTEN",
                format!("127.0.0.1:{}", free_port()),
            ),
            ("BEMBEL_LOG__FORMAT", "text".to_owned()),
            ("BEMBEL_DB__HOST", options.get_host().to_owned()),
            ("BEMBEL_DB__PORT", options.get_port().to_string()),
            (
                "BEMBEL_DB__NAME",
                options.get_database().unwrap_or("bembel").to_owned(),
            ),
            ("BEMBEL_DB__SSL_MODE", "disable".to_owned()),
            (
                "BEMBEL_DB__USER_FILE",
                file("db-user", options.get_username()),
            ),
            ("BEMBEL_DB__PASSWORD_FILE", file("db-password", &password)),
            ("BEMBEL_AUTH__ISSUER", issuer.url().to_owned()),
            ("BEMBEL_AUTH__ALLOW_HTTP_ISSUER", "true".to_owned()),
            (
                "BEMBEL_AUTH__CLIENT_SECRET_FILE",
                file("client-secret", CLIENT_SECRET),
            ),
            (
                "BEMBEL_AUTH__SESSION_KEY_FILE",
                file("session-key", "a session key for the journey test"),
            ),
            ("BEMBEL_URL", url.to_owned()),
            (
                "BEMBEL_CONFIG_DIR",
                dir.path().join("cli").display().to_string(),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        Self { dir, env }
    }

    fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(BEMBEL);
        command
            .args(args)
            .env_remove("BEMBEL_CONFIG")
            .env_remove("BEMBEL_TOKEN")
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(self.dir.path())
            .kill_on_drop(true);
        command
    }

    /// Runs the binary; a failure stops the test.
    async fn run(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().await.expect("run bembel");
        assert!(
            output.status.success(),
            "bembel {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    /// Runs `bembel <group> <verb> ... -o json` and gives the answer.
    async fn json(&self, args: &[&str]) -> Value {
        let mut all = args.to_vec();
        all.extend(["-o", "json"]);
        let output = self.run(&all).await;
        serde_json::from_slice(&output.stdout).expect("JSON answer")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write(path: &Path, value: &Value) -> String {
    std::fs::write(path, value.to_string()).expect("write");
    path.display().to_string()
}

fn rules(list: &Value) -> Vec<&str> {
    list.as_array()
        .expect("a list")
        .iter()
        .filter_map(|f| f["rule"].as_str())
        .collect()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_tutorial_journey(pool: PgPool) {
    let issuer = FakeIssuer::start().await;
    issuer.set_user(FakeUser::new("sub-admin1", "admin1", &["bembel-admins"]));
    issuer.auto_approve(true);
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}");
    let s = Setup::new(&pool, &issuer, &url, port);

    // Run Bembel on your laptop.
    let out = s.run(&["migrate", "up"]).await;
    assert_eq!(text(&out), "the schema is up to date\n");
    let out = s.run(&["config", "check"]).await;
    assert_eq!(text(&out), "the configuration is valid\n");
    let out = s
        .run(&[
            "admin",
            "bootstrap",
            "--team",
            "infra",
            "--oidc-group",
            "bembel-admins",
        ])
        .await;
    assert_eq!(
        text(&out),
        format!(
            "the team infra (group bembel-admins) has the role admin and owns the space landscape\n\
             log in at {url}\n"
        )
    );
    let mut server = s
        .command(&["server"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("server");
    let client = reqwest::Client::new();
    let mut ready = false;
    for _ in 0..300 {
        if let Ok(answer) = client.get(format!("{url}/readyz")).send().await
            && answer.status().is_success()
        {
            ready = true;
            break;
        }
        assert!(
            server.try_wait().expect("wait").is_none(),
            "the server ends"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "the server is not ready");

    let out = s.run(&["login"]).await;
    let shown = String::from_utf8_lossy(&out.stderr);
    assert!(shown.contains("enter the code BMBL-"), "{shown}");
    assert!(shown.contains("logged in as admin1 (person:"), "{shown}");
    let me = s.json(&["me", "get"]).await;
    assert_eq!(me["subject"]["handle"], "admin1");
    assert_eq!(me["teams"][0]["handle"], "infra");
    assert_eq!(me["grants"][0]["role"], "admin");

    // Your first change.
    let space = s
        .json(&[
            "spaces",
            "create",
            "--name",
            "net",
            "--title",
            "Network",
            "--owner-team",
            "infra",
            "--packs",
            "network",
        ])
        .await;
    assert_eq!(space["packs"], json!(["network"]));
    let kinds = s
        .json(&["words", "list", "--space", "net", "--type", "kind"])
        .await;
    let names: Vec<&str> = kinds["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|w| w["name"].as_str())
        .collect();
    assert!(names.contains(&"network/address"), "{names:?}");
    let branch = s
        .json(&[
            "branches",
            "create",
            "--space",
            "net",
            "--name",
            "add-web-subnet",
        ])
        .await;
    let branch = branch["id"].as_str().expect("id").to_owned();
    assert!(branch.starts_with("br_"), "{branch}");
    let batch = json!({"commands": [
        {"op": "record.create", "kind": "network/vrf", "set": {"network/vrf.name": "default"}},
        {"op": "record.create", "kind": "network/prefix", "set": {
            "network/prefix.vrf": "$0", "network/prefix.cidr": "192.0.2.0/24",
            "network/prefix.role": "subnet", "network/prefix.gateway": "192.0.2.1"}},
        {"op": "record.create", "kind": "network/range", "set": {
            "network/range.subnet": "$1", "network/range.first": "192.0.2.1",
            "network/range.last": "192.0.2.9", "network/range.purpose": "infrastructure"}},
        {"op": "record.create", "kind": "network/address", "set": {"network/address.vrf": "$0"}},
        {"op": "pool.allocate", "pool": "$1", "holder": "$3", "size": 1, "strategy": "first"}
    ]});
    let file = write(&s.path("subnet.json"), &batch);
    let answer = s
        .json(&[
            "commands", "submit", "--space", "net", "--branch", &branch, "--file", &file,
        ])
        .await;
    let events: Vec<&str> = answer["events"]
        .as_array()
        .expect("events")
        .iter()
        .filter_map(|e| e["type"].as_str())
        .collect();
    assert_eq!(
        events,
        [
            "bembel.record.created",
            "bembel.record.created",
            "bembel.record.created",
            "bembel.record.created",
            "bembel.pool.allocated"
        ]
    );
    assert_eq!(rules(&answer["findings"]["added"]), ["dns.no-reverse-zone"]);
    let context = format!("branch:{branch}");
    let ip = |page: &Value| page["items"][0]["values"]["network/address.ip"].clone();
    let on_branch = s
        .json(&[
            "records",
            "query",
            "--space",
            "net",
            "--of",
            "network/address",
            "--context",
            &context,
        ])
        .await;
    assert_eq!(ip(&on_branch), "192.0.2.10");
    let on_main = s
        .json(&[
            "records",
            "query",
            "--space",
            "net",
            "--of",
            "network/address",
        ])
        .await;
    assert_eq!(on_main["items"], json!([]));

    let forecast = s
        .json(&[
            "branches", "forecast", "--space", "net", "--branch", &branch,
        ])
        .await;
    assert_eq!(
        forecast["counts"],
        json!({"created": 4, "changed": 0, "retired": 0, "deleted": 0})
    );
    assert_eq!(forecast["result"]["conflicts"], json!([]));
    let new = &forecast["result"]["findings"]["new"];
    assert_eq!(rules(new), ["dns.no-reverse-zone"]);
    assert_eq!(
        new[0]["message"],
        "No reverse zone holds the subnet 192.0.2.0/24 in the view default."
    );
    let hash = forecast["hash"].as_str().expect("hash").to_owned();
    let review = s
        .json(&[
            "branches",
            "request-review",
            "--space",
            "net",
            "--branch",
            &branch,
            "--note",
            "Subnet for the web hosts",
        ])
        .await;
    assert_eq!(review["state"], "review");
    let accept = json!({"thing": new[0]["thing"], "rule": new[0]["rule"]}).to_string();
    let approval = s
        .json(&[
            "branches",
            "approve",
            "--space",
            "net",
            "--branch",
            &branch,
            "--forecast-hash",
            &hash,
            "--accept",
            &accept,
        ])
        .await;
    assert_eq!(rules(&approval["accepted"]), ["dns.no-reverse-zone"]);
    let joined = s
        .json(&[
            "branches",
            "join",
            "--space",
            "net",
            "--branch",
            &branch,
            "--forecast-hash",
            &hash,
        ])
        .await;
    assert!(joined["first_seq"].as_i64() < joined["last_seq"].as_i64());
    let on_main = s
        .json(&[
            "records",
            "query",
            "--space",
            "net",
            "--of",
            "network/address",
        ])
        .await;
    assert_eq!(ip(&on_main), "192.0.2.10");

    // Add a field.
    let branch = s
        .json(&[
            "branches",
            "create",
            "--space",
            "net",
            "--name",
            "prefix-contact",
        ])
        .await;
    let branch = branch["id"].as_str().expect("id").to_owned();
    let context = format!("branch:{branch}");
    let aspect = json!({"commands": [{"op": "word.put", "declaration": {
        "word": "aspect", "name": "infra/ownership",
        "description": "The team that answers for a prefix.",
        "applies_to": ["network/prefix"],
        "fields": {"contact": {"type": "string", "pattern": "^[^@ ]+@[^@ ]+$",
                               "description": "The mail address of the team."}}}}]});
    let file = write(&s.path("aspect.json"), &aspect);
    let answer = s
        .json(&[
            "commands", "submit", "--space", "net", "--branch", &branch, "--file", &file,
        ])
        .await;
    assert_eq!(answer["events"][0]["type"], "bembel.word.changed");
    let rule = json!({"word": "rule", "name": "infra/prefix-has-contact",
        "description": "Each subnet names a contact.",
        "on": "network/prefix",
        "when": "self.prefix.role == 'subnet'",
        "check": "has(self.ownership.contact)",
        "level": "warning",
        "message": "The subnet {prefix.cidr} has no contact."});
    let report = s
        .json(&[
            "declarations",
            "check",
            "--space",
            "net",
            "--context",
            &context,
            "--declaration",
            &rule.to_string(),
        ])
        .await;
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["errors"], json!([]));
    let put = json!({"commands": [{"op": "word.put", "declaration": rule}]}).to_string();
    let answer = s
        .json(&[
            "commands", "submit", "--space", "net", "--branch", &branch, "--json", &put,
        ])
        .await;
    let added = &answer["findings"]["added"];
    assert_eq!(rules(added), ["infra/prefix-has-contact@1"]);
    assert_eq!(added[0]["level"], "warning");
    assert_eq!(
        added[0]["message"],
        "The subnet 192.0.2.0/24 has no contact."
    );
    let forecast = s
        .json(&[
            "branches", "forecast", "--space", "net", "--branch", &branch,
        ])
        .await;
    let words: Vec<(&str, &str)> = forecast["result"]["words"]
        .as_array()
        .expect("words")
        .iter()
        .map(|w| {
            (
                w["name"].as_str().unwrap_or_default(),
                w["change"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        words,
        [
            ("infra/ownership", "created"),
            ("infra/prefix-has-contact", "created")
        ]
    );
    let prefixes = s
        .json(&[
            "records",
            "query",
            "--space",
            "net",
            "--of",
            "network/prefix",
        ])
        .await;
    let prefix = prefixes["items"][0]["id"].as_str().expect("prefix");
    let update = json!({"commands": [{"op": "record.update", "thing": prefix,
        "set": {"infra/ownership.contact": "network@example.org"}}]})
    .to_string();
    let answer = s
        .json(&[
            "commands", "submit", "--space", "net", "--branch", &branch, "--json", &update,
        ])
        .await;
    assert_eq!(
        rules(&answer["findings"]["cleared"]),
        ["infra/prefix-has-contact@1"]
    );
    let forecast = s
        .json(&[
            "branches", "forecast", "--space", "net", "--branch", &branch,
        ])
        .await;
    assert_eq!(
        forecast["counts"],
        json!({"created": 0, "changed": 1, "retired": 0, "deleted": 0})
    );
    assert_eq!(forecast["result"]["findings"]["new"], json!([]));
    let hash = forecast["hash"].as_str().expect("hash");
    let joined = s
        .json(&[
            "branches",
            "join",
            "--space",
            "net",
            "--branch",
            &branch,
            "--forecast-hash",
            hash,
        ])
        .await;
    assert_eq!(joined["words_version"], 2);
    let word = s
        .json(&[
            "words",
            "get",
            "--space",
            "net",
            "--team",
            "infra",
            "--name",
            "ownership",
        ])
        .await;
    assert_eq!(word["name"], "infra/ownership");
    assert_eq!(word["release"], 1);
    assert_eq!(word["revision"], 1);
    assert_eq!(word["state"], "active");

    server.start_kill().expect("stop the server");
    let _ = server.wait().await;
}
