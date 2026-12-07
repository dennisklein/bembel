//! Observations, drift and the Chef data collector.

mod p8_seed;

use bembel_core::access::{Actor, SubjectKind};
use bembel_core::dto::read::{DriftQuery, ObservationsQuery};
use bembel_core::record::ObservationBatch;
use bembel_core::time::SignedDuration;
use bembel_core::{Code, Timestamp};
use bembel_testkit::fixtures::ROLE;
use p8_seed::{Seed, name, seed};
use serde_json::{Value, json};
use sqlx::PgPool;

const HOST: &str = "
word: kind
name: config/host
description: A host.
keys: [fqdn]
fields:
  fqdn: {type: string, key: fqdn}
  cores: {type: integer}
  os-image: {type: string, mode: both, sources: [ansible, chef], drift: {level: warning, task: true, after: PT1H}}
  kernel: {type: string, mode: observed, sources: [ansible, chef]}
  policy-name: {type: string, mode: observed, sources: [chef]}
  memory: {type: integer, mode: observed, sources: [ansible, chef]}
  vcpus: {type: integer, mode: observed, sources: [ansible, chef]}
";

const RUN: &str = "
word: aspect
name: config/run
description: The last configuration run of a host.
applies_to: [config/host]
fields:
  status: {type: enum, list: config/run-status, mode: observed, sources: [ansible, chef]}
  updated-resources: {type: integer, mode: observed, sources: [ansible, chef]}
";

const RUN_STATUS: &str = "
word: list
name: config/run-status
description: The status of a run.
values: [ok, changed, failed, unreachable]
";

const INTERFACE: &str = "
word: kind
name: config/interface
description: A network interface of a host.
fields:
  name: {type: string}
  mac: {type: string, mode: observed, sources: [chef]}
  host: {type: ref, target: config/host}
";

async fn setup(s: &Seed) -> bembel_core::id::ThingId {
    s.space("cfg").await;
    s.words("cfg", &[ROLE, RUN_STATUS, HOST, RUN, INTERFACE])
        .await;
    let h = s
        .create(
            "cfg",
            "config/host",
            json!({"config/host.fqdn": "cn-017.example.org", "config/host.os-image": "rocky-9.4"}),
        )
        .await;
    s.key(&h, "fqdn", "cn-017.example.org").await;
    h
}

async fn service(s: &Seed, sources: &[&str]) -> Actor {
    let actor = s.subject(SubjectKind::Service, "awx", None).await;
    sqlx::query(
        "INSERT INTO service (subject, space, sources) \
         VALUES ($1, (SELECT id FROM space WHERE name = 'cfg'), $2)",
    )
    .bind(actor.subject.uuid())
    .bind(sources.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    .execute(&s.pool)
    .await
    .unwrap();
    actor
}

fn batch(source: &str, items: Value) -> ObservationBatch {
    serde_json::from_value(json!({"source": source, "items": items})).unwrap()
}

fn hours_ago(s: &Seed, hours: i64) -> Timestamp {
    use bembel_core::Clock;
    s.clock.now() - SignedDuration::from_hours(hours)
}

async fn count(s: &Seed, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&s.pool).await.unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_service_reports_only_its_sources(pool: PgPool) {
    let s = seed(pool).await;
    let h = setup(&s).await;
    let cfg = name("cfg");
    let awx = service(&s, &["ansible"]).await;
    let at = hours_ago(&s, 1);

    let refused = batch("chef", json!([]));
    let problem = s
        .engine
        .observations_post(&awx, &cfg, &refused)
        .await
        .unwrap_err();
    assert!(problem.is(Code::ObserveSource));

    let items = json!([
        {"thing": h.to_string(), "field": "config/host.kernel", "value": "5.14.0", "as_of": at},
        {"key": "fqdn:cn-017.example.org", "field": "config/run.status", "value": "ok", "as_of": at},
        {"thing": h.to_string(), "field": "config/host.serial", "value": "X1", "as_of": at},
        {"thing": h.to_string(), "field": "config/host.cores", "value": 8, "as_of": at},
        {"thing": h.to_string(), "field": "config/host.kernel", "value": 7, "as_of": at},
        {"key": "fqdn:nowhere.example.org", "field": "config/host.kernel", "value": "x", "as_of": at},
        {"thing": h.to_string(), "field": "config/host.policy-name", "value": "x", "as_of": at},
        {"thing": h.to_string(), "field": "config/host.kernel", "value": "x",
         "as_of": hours_ago(&s, -1)}
    ]);
    let result = s
        .engine
        .observations_post(&awx, &cfg, &batch("ansible", items))
        .await
        .unwrap();
    assert_eq!(result.accepted, 2);
    let rejected: Vec<usize> = result.rejected.iter().map(|r| r.index).collect();
    assert_eq!(rejected, [2, 3, 4, 5, 6, 7]);
    assert!(result.rejected[1].reason.contains("not observed"));
    assert!(result.rejected[4].reason.contains("no source ansible"));

    // An equal value only moves "as of".
    let later = hours_ago(&s, 0);
    let again = json!([{"thing": h.to_string(), "field": "config/host.kernel",
                        "value": "5.14.0", "as_of": later}]);
    s.engine
        .observations_post(&awx, &cfg, &batch("ansible", again))
        .await
        .unwrap();
    assert_eq!(count(&s, "SELECT count(*) FROM observation").await, 2);
    // A person may report any source.
    let chef = json!([{"thing": h.to_string(), "field": "config/host.kernel",
                       "value": "5.15.0", "as_of": at}]);
    s.engine
        .observations_post(&s.actor, &cfg, &batch("chef", chef))
        .await
        .unwrap();

    let list = s
        .engine
        .observations_list(&s.actor, &cfg, h.ulid, &ObservationsQuery::default())
        .await
        .unwrap();
    assert_eq!(list.thing, h);
    let kernel: Vec<_> = list
        .latest
        .iter()
        .filter(|e| e.field.to_string() == "config/host.kernel")
        .collect();
    assert_eq!(kernel.len(), 2);
    let ansible = kernel.iter().find(|e| e.source == "ansible").unwrap();
    assert!(ansible.effective, "ansible comes first in sources");
    assert_eq!(ansible.as_of, later);
    assert!(
        !kernel
            .iter()
            .find(|e| e.source == "chef")
            .unwrap()
            .effective
    );
    assert_eq!(list.raw.len(), 3);
    let only_chef = ObservationsQuery {
        source: Some("chef".into()),
        ..ObservationsQuery::default()
    };
    let list = s
        .engine
        .observations_list(&s.actor, &cfg, h.ulid, &only_chef)
        .await
        .unwrap();
    assert_eq!((list.latest.len(), list.raw.len()), (1, 1));

    // The record also shows its observed values.
    let view = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &Default::default())
        .await
        .unwrap();
    let observed = &view.record.observed[&"config/host.kernel".parse().unwrap()];
    assert_eq!(observed[0].source, "ansible");
    assert!(view.record.allowed.contains(&"record.adopt".to_owned()));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn an_item_finds_an_interface_by_its_name(pool: PgPool) {
    let s = seed(pool).await;
    let h = setup(&s).await;
    let cfg = name("cfg");
    let nic = s
        .create(
            "cfg",
            "config/interface",
            json!({"config/interface.name": "eno1", "config/interface.host": h.to_string()}),
        )
        .await;
    let chef = service(&s, &["chef"]).await;
    let at = hours_ago(&s, 1);
    let key = "fqdn:cn-017.example.org";
    let items = json!([
        {"key": key, "interface": "eno1", "field": "config/interface.mac",
         "value": "00:00:5e:00:53:22", "as_of": at},
        {"key": key, "interface": "eno9", "field": "config/interface.mac",
         "value": "00:00:5e:00:53:23", "as_of": at},
        {"key": key, "field": "config/interface.mac", "value": "00:00:5e:00:53:24", "as_of": at}
    ]);
    let result = s
        .engine
        .observations_post(&chef, &cfg, &batch("chef", items))
        .await
        .unwrap();
    assert_eq!(result.accepted, 1);
    let rejected: Vec<usize> = result.rejected.iter().map(|r| r.index).collect();
    assert_eq!(rejected, [1, 2]);
    assert!(result.rejected[0].reason.contains("no interface eno9"));
    let list = s
        .engine
        .observations_list(&s.actor, &cfg, nic.ulid, &ObservationsQuery::default())
        .await
        .unwrap();
    assert_eq!(list.latest[0].value, json!("00:00:5e:00:53:22"));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn drift_gives_a_finding_after_its_time(pool: PgPool) {
    let s = seed(pool).await;
    let h = setup(&s).await;
    let cfg = name("cfg");
    let image = |value: &str, at: Timestamp| {
        batch(
            "ansible",
            json!([{"thing": h.to_string(), "field": "config/host.os-image",
                    "value": value, "as_of": at}]),
        )
    };
    let findings = "SELECT count(*) FROM finding WHERE rule = 'drift' AND level = 'warning'";
    let events = |etype: &'static str| {
        let pool = s.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM event WHERE type = $1")
                .bind(etype)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };

    s.engine
        .observations_post(&s.actor, &cfg, &image("rocky-9.5", hours_ago(&s, 1)))
        .await
        .unwrap();
    let list = s
        .engine
        .drift_list(&s.actor, &cfg, &DriftQuery::default())
        .await
        .unwrap();
    assert_eq!(list.items.len(), 1);
    let item = &list.items[0];
    assert_eq!(
        (item.intended.clone(), item.observed.value.clone()),
        (json!("rocky-9.4"), json!("rocky-9.5"))
    );
    assert!(!item.reported);
    assert_eq!(count(&s, findings).await, 0);

    s.clock.advance(SignedDuration::from_mins(30));
    assert_eq!(s.engine.drift_sweep(&s.actor, &cfg).await.unwrap(), 0);
    assert_eq!(count(&s, findings).await, 0);

    s.clock.advance(SignedDuration::from_mins(31));
    assert_eq!(s.engine.drift_sweep(&s.actor, &cfg).await.unwrap(), 1);
    assert_eq!(count(&s, findings).await, 1);
    assert_eq!(events("drift.detected").await, 1);
    let list = s
        .engine
        .drift_list(&s.actor, &cfg, &DriftQuery::default())
        .await
        .unwrap();
    assert!(list.items[0].reported);
    // A second sweep reports nothing new.
    assert_eq!(s.engine.drift_sweep(&s.actor, &cfg).await.unwrap(), 0);

    let filtered = DriftQuery {
        field: Some("config/host.kernel".parse().unwrap()),
        ..DriftQuery::default()
    };
    let none = s
        .engine
        .drift_list(&s.actor, &cfg, &filtered)
        .await
        .unwrap();
    assert!(none.items.is_empty());

    // The host gets its intended image again: the drift ends.
    s.engine
        .observations_post(&s.actor, &cfg, &image("rocky-9.4", hours_ago(&s, 0)))
        .await
        .unwrap();
    assert_eq!(events("drift.cleared").await, 1);
    assert_eq!(count(&s, findings).await, 0);
    let list = s
        .engine
        .drift_list(&s.actor, &cfg, &DriftQuery::default())
        .await
        .unwrap();
    assert!(list.items.is_empty());
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_full_rule_run_reports_drift_and_repairs_its_finding(pool: PgPool) {
    let s = seed(pool).await;
    let h = setup(&s).await;
    let cfg = name("cfg");
    let post = batch(
        "ansible",
        json!([{"thing": h.to_string(), "field": "config/host.os-image",
                "value": "rocky-9.5", "as_of": hours_ago(&s, 0)}]),
    );
    s.engine
        .observations_post(&s.actor, &cfg, &post)
        .await
        .unwrap();
    s.clock.advance(SignedDuration::from_mins(61));
    let system = Actor::system(bembel_core::id::Ulid::nil(), "rules.full_run");
    // The full run reports the due drift without a sweep.
    let delta = s.engine.rules_full_run(&system, &cfg).await.unwrap();
    let added: Vec<&str> = delta.added.iter().map(|f| f.rule.as_str()).collect();
    assert_eq!(added, ["drift"]);
    let drift = "SELECT count(*) FROM finding WHERE rule = 'drift'";
    assert_eq!(count(&s, drift).await, 1);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM event WHERE type = 'drift.detected'"
        )
        .await,
        1
    );
    assert_eq!(
        count(&s, "SELECT count(*) FROM task WHERE cause = 'drift'").await,
        1
    );
    assert_eq!(
        count(&s, "SELECT count(*) FROM event WHERE type = 'task.opened'").await,
        1
    );

    // A lost finding comes back with the next full run, without an event.
    sqlx::query("DELETE FROM finding WHERE rule = 'drift'")
        .execute(&s.pool)
        .await
        .unwrap();
    s.engine.rules_full_run(&system, &cfg).await.unwrap();
    assert_eq!(count(&s, drift).await, 1);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM event WHERE type = 'drift.detected'"
        )
        .await,
        1
    );
    let delta = s.engine.rules_full_run(&system, &cfg).await.unwrap();
    assert!(delta.added.is_empty() && delta.cleared.is_empty());
}

fn run_message(node: &str, status: &str, updated: i64) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "message_type": "run_converge",
        "node_name": node,
        "status": status,
        "end_time": "2029-12-31T23:30:00Z",
        "policy_name": "compute",
        "updated_resource_count": updated,
        "node": {"automatic": {
            "platform": "rocky", "platform_version": "9.5",
            "kernel": {"release": "5.14.0-503.el9.x86_64"},
            "memory": {"total": "2097152kB"},
            "cpu": {"total": 64},
            "network": {"interfaces": {"eno1": {"addresses": {
                "00:00:5e:00:53:22": {"family": "lladdr"}
            }}}}
        }}
    }))
    .unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_collector_turns_runs_into_observations(pool: PgPool) {
    let s = seed(pool).await;
    let h = setup(&s).await;
    let cfg = name("cfg");
    let nic = s
        .create(
            "cfg",
            "config/interface",
            json!({"config/interface.name": "eno1", "config/interface.host": h.to_string()}),
        )
        .await;
    let server = service(&s, &["chef"]).await;

    let start =
        serde_json::to_vec(&json!({"message_type": "run_start", "node_name": "x"})).unwrap();
    s.engine.chef_data_collector(&server, &start).await.unwrap();
    let problem = s
        .engine
        .chef_data_collector(&server, b"{")
        .await
        .unwrap_err();
    assert!(problem.is(Code::RequestInvalid));

    s.engine
        .chef_data_collector(&server, &run_message("cn-017.example.org", "success", 3))
        .await
        .unwrap();
    let list = s
        .engine
        .observations_list(&s.actor, &cfg, h.ulid, &ObservationsQuery::default())
        .await
        .unwrap();
    let value = |field: &str| {
        list.latest
            .iter()
            .find(|e| e.field.to_string() == field)
            .map(|e| (e.value.clone(), e.source.clone()))
    };
    assert_eq!(
        value("config/run.status"),
        Some((json!("changed"), "chef".into()))
    );
    assert_eq!(value("config/host.os-image").unwrap().0, json!("rocky-9.5"));
    assert_eq!(value("config/host.memory").unwrap().0, json!(2048));
    assert_eq!(value("config/host.vcpus").unwrap().0, json!(64));
    assert_eq!(
        value("config/host.policy-name").unwrap().0,
        json!("compute")
    );
    let status = list
        .latest
        .iter()
        .find(|e| e.field.to_string() == "config/run.status")
        .unwrap();
    assert_eq!(status.as_of.to_string(), "2029-12-31T23:30:00Z");
    let mac = s
        .engine
        .observations_list(&s.actor, &cfg, nic.ulid, &ObservationsQuery::default())
        .await
        .unwrap();
    assert_eq!(mac.latest[0].value, json!("00:00:5e:00:53:22"));
    // The image differs from the intended one: drift.
    let drift = s
        .engine
        .drift_list(&s.actor, &cfg, &DriftQuery::default())
        .await
        .unwrap();
    assert_eq!(drift.items.len(), 1);

    // One run report per node and minute.
    let raw = count(&s, "SELECT count(*) FROM observation").await;
    s.engine
        .chef_data_collector(&server, &run_message("cn-017.example.org", "failure", 0))
        .await
        .unwrap();
    assert_eq!(count(&s, "SELECT count(*) FROM observation").await, raw);

    // An unknown node is no error; a node token reads only its own record.
    s.engine
        .chef_data_collector(&server, &run_message("cn-999.example.org", "success", 0))
        .await
        .unwrap();
    let node = Actor {
        record: Some(nic.clone()),
        ..server.clone()
    };
    let problem = s
        .engine
        .chef_data_collector(&node, &run_message("cn-017.example.org", "success", 0))
        .await
        .unwrap_err();
    assert!(problem.is(Code::PermissionDenied));
}

const LONG: &str = "
word: kind
name: config/node
description: A node with long limits for its observed values.
fields:
  name: {type: string}
  image: {type: string, mode: both, sources: [ansible], max_age: P9999999D, drift: {level: warning, after: P3000000D}}
";

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn long_durations_of_a_word_stop_at_the_end_of_time(pool: PgPool) {
    let s = seed(pool).await;
    s.space("cfg").await;
    s.words("cfg", &[LONG]).await;
    let cfg = name("cfg");
    let node = s
        .create(
            "cfg",
            "config/node",
            json!({"config/node.name": "n1", "config/node.image": "rocky-9.4"}),
        )
        .await;
    let items = json!([{"thing": node.to_string(), "field": "config/node.image",
                        "value": "rocky-9.5", "as_of": hours_ago(&s, 1)}]);
    s.engine
        .observations_post(&s.actor, &cfg, &batch("ansible", items))
        .await
        .unwrap();
    // The drift of `after: P3000000D` never comes due.
    s.clock.advance(SignedDuration::from_hours(24 * 365));
    assert_eq!(s.engine.drift_sweep(&s.actor, &cfg).await.unwrap(), 0);
    // A `max_age` of `P9999999D` keeps the observed value fresh.
    let adopt: bembel_core::command::CommandBatch = serde_json::from_value(json!({"commands": [
        {"op": "record.adopt", "thing": node.to_string(), "field": "config/node.image"}
    ]}))
    .unwrap();
    let branch = s.branch("cfg", None, "space").await;
    let result = s
        .engine
        .submit(&s.actor, &cfg, &bembel_core::BranchSel::Id(branch), adopt)
        .await
        .unwrap();
    assert_eq!(result.events[0].data["adopted"]["source"], "ansible");
}

/// Counts the observations that the engine meters, by result.
#[derive(Default)]
struct Counted(std::sync::Mutex<std::collections::BTreeMap<String, u64>>);

impl bembel_engine::Meter for Counted {
    fn observations(&self, _: &bembel_core::SpaceName, _: &str, result: &str, count: u64) {
        *self.0.lock().unwrap().entry(result.to_owned()).or_default() += count;
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_retried_call_counts_its_observations_once(pool: PgPool) {
    use std::sync::Arc;

    let mut config = bembel_core::Config::default();
    config.limits.lock_wait = std::time::Duration::from_millis(200);
    let mut s = p8_seed::seed_with(
        pool,
        config,
        Arc::new(bembel_rules::NoRules),
        Arc::new(bembel_engine::AllowAll),
    )
    .await;
    let counted = Arc::new(Counted::default());
    s.engine.meter = counted.clone();
    let h = setup(&s).await;
    let cfg = name("cfg");
    let post = batch(
        "ansible",
        json!([
            {"thing": h.to_string(), "field": "config/host.os-image", "value": "rocky-9.5",
             "as_of": hours_ago(&s, 0)},
            {"thing": h.to_string(), "field": "config/host.serial", "value": "X1",
             "as_of": hours_ago(&s, 0)},
        ]),
    );
    s.engine
        .observations_post(&s.actor, &cfg, &post)
        .await
        .unwrap();
    let counts = || counted.0.lock().unwrap().clone();
    assert_eq!(counts()["accepted"], 1);
    assert_eq!(counts()["rejected"], 1);

    // The drift is due an hour later. Another write holds the sequence
    // lock: the observations commit, the drift write fails, the call
    // gives 409.
    s.clock.advance(SignedDuration::from_mins(61));
    let mut holder = s.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM space WHERE name = 'cfg' FOR NO KEY UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let problem = s
        .engine
        .observations_post(&s.actor, &cfg, &post)
        .await
        .unwrap_err();
    assert!(problem.is(Code::SpaceBusy), "{problem:?}");
    assert_eq!(counts()["accepted"], 1);
    assert_eq!(counts()["rejected"], 1);
    holder.rollback().await.unwrap();

    // The client tries again: its items count once.
    s.engine
        .observations_post(&s.actor, &cfg, &post)
        .await
        .unwrap();
    assert_eq!(counts()["accepted"], 2);
    assert_eq!(counts()["rejected"], 2);
}
