//! Queries with CEL: what an agent may read through a relation, the type
//! of the values of a relation record, and the bounds of the evaluation.

mod p8_seed;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::Duration;

use bembel_core::access::SubjectKind;
use bembel_core::dto::read::RecordQuery;
use bembel_core::{Actor, Code, Config};
use bembel_rules::{CelRules, FunctionDef, RuleLimits, Value as CelValue};
use bembel_testkit::fixtures::{GROUP, HOST, ROLE};
use p8_seed::{Seed, name, seed_with};
use serde_json::{Value, json};
use sqlx::PgPool;

const BMC: &str = "
word: kind
name: config/bmc
description: The controller of a host.
fields:
  name: {type: string}
  password: {type: string, sensitive: true}
";

const CONTROLLERS: &str = "
word: kind
name: config/controllers
description: A computed group of controllers.
fields:
  name: {type: string}
  filter: {type: text, members: config/bmc}
";

const WIDGET: &str = "
word: kind
name: config/widget
description: A part with a weight and a date of its arrival.
fields:
  name: {type: string}
  weight: {type: decimal}
  arrived: {type: timestamp}
";

const BAG: &str = "
word: kind
name: config/bag
description: A computed group of parts.
fields:
  name: {type: string}
  filter: {type: text, members: config/widget}
";

/// A seed with the CEL engine and the words of the tests.
async fn cel_seed(pool: PgPool, config: Config, functions: Vec<FunctionDef>) -> Seed {
    let limits = RuleLimits {
        max_static_cost: config.rules.max_static_cost,
        max_runtime_cost: config.rules.max_runtime_cost,
        eval_timeout: config.rules.eval_timeout,
    };
    let rules = Arc::new(CelRules::new(limits, functions));
    let seed = seed_with(pool, config, rules, Arc::new(bembel_engine::AllowAll)).await;
    seed.space("cfg").await;
    seed.words("cfg", &[HOST, GROUP, ROLE, BMC, CONTROLLERS, WIDGET, BAG])
        .await;
    seed
}

fn query(kind: &str, filter: Option<&str>, fields: &[&str]) -> RecordQuery {
    serde_json::from_value(json!({"of": kind, "where": filter, "fields": fields})).unwrap()
}

/// The values of a column of the first record of a query.
async fn column(s: &Seed, actor: &Actor, query: &RecordQuery, spec: &str) -> Value {
    let page = s
        .engine
        .records_query(actor, &name("cfg"), query)
        .await
        .unwrap();
    page.items[0].fields[spec].clone()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn an_agent_cannot_read_a_sensitive_field_of_a_relation_record(pool: PgPool) {
    let s = cel_seed(pool, Config::default(), Vec::new()).await;
    s.create(
        "cfg",
        "config/bmc",
        json!({"config/bmc.name": "bmc-1", "config/bmc.password": "hunter2"}),
    )
    .await;
    s.create(
        "cfg",
        "config/controllers",
        json!({"config/controllers.name": "all",
               "config/controllers.filter": "has(self.bmc.name)"}),
    )
    .await;
    let agent = s
        .subject(SubjectKind::Agent, "helper", Some(s.person))
        .await;
    let cfg = name("cfg");

    // A person reads the field through members().
    let secret = "members(self).map(m, m.bmc.password)";
    let seen = column(
        &s,
        &s.actor,
        &query("config/controllers", None, &[secret]),
        secret,
    )
    .await;
    assert_eq!(seen, json!(["hunter2"]));

    // The check refuses the same column and the same filter for an agent.
    for (filter, fields) in [
        (None, vec![secret]),
        (
            Some("members(self).exists(m, m.bmc.password == 'hunter2')"),
            vec![],
        ),
    ] {
        let problem = s
            .engine
            .records_query(&agent, &cfg, &query("config/controllers", filter, &fields))
            .await
            .unwrap_err();
        assert!(problem.is(Code::CelInvalid), "{problem:?}");
        let detail = problem.detail.clone().unwrap_or_default();
        assert!(detail.contains("sensitive"), "{detail}");
    }
    // An alias that no word of the team has is refused as well.
    let problem = s
        .engine
        .records_query(
            &agent,
            &cfg,
            &query(
                "config/controllers",
                None,
                &["members(self).map(m, m.nothing.password)"],
            ),
        )
        .await
        .unwrap_err();
    let detail = problem.detail.unwrap_or_default();
    assert!(
        detail.contains("an agent cannot read the alias"),
        "{detail}"
    );

    // A field that is not sensitive stays readable.
    let open = "members(self).map(m, m.bmc.name)";
    let seen = column(
        &s,
        &agent,
        &query("config/controllers", None, &[open]),
        open,
    )
    .await;
    assert_eq!(seen, json!(["bmc-1"]));

    // A plain path column of a sensitive field gives the mask.
    let seen = column(
        &s,
        &agent,
        &query("config/bmc", None, &["config/bmc.password"]),
        "config/bmc.password",
    )
    .await;
    assert_eq!(seen, json!("[redacted]"));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_values_of_a_relation_record_keep_their_type(pool: PgPool) {
    let s = cel_seed(pool, Config::default(), Vec::new()).await;
    s.create(
        "cfg",
        "config/widget",
        json!({"config/widget.name": "w-1", "config/widget.weight": "2.5",
               "config/widget.arrived": "2026-01-02T03:04:05Z"}),
    )
    .await;
    s.create(
        "cfg",
        "config/bag",
        json!({"config/bag.name": "all", "config/bag.filter": "has(self.widget.name)"}),
    )
    .await;
    // A decimal compares with a number and a timestamp with a time.
    for spec in [
        "members(self).all(m, m.widget.weight > 1.0)",
        "members(self).all(m, m.widget.arrived < now)",
    ] {
        let seen = column(&s, &s.actor, &query("config/bag", None, &[spec]), spec).await;
        assert_eq!(seen, json!(true), "{spec}");
    }
}

/// A function that records the thread of its evaluation.
fn probe(seen: &Arc<Mutex<HashSet<ThreadId>>>) -> Vec<FunctionDef> {
    let seen = seen.clone();
    vec![FunctionDef::new("probeThread", (0, 0), 1, move |_, _| {
        seen.lock().unwrap().insert(std::thread::current().id());
        Ok(CelValue::Bool(true))
    })]
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_query_evaluates_cel_off_its_own_thread(pool: PgPool) {
    let seen = Arc::new(Mutex::new(HashSet::new()));
    let s = cel_seed(pool, Config::default(), probe(&seen)).await;
    s.create(
        "cfg",
        "config/bmc",
        json!({"config/bmc.name": "bmc-1", "config/bmc.password": "hunter2"}),
    )
    .await;
    s.create(
        "cfg",
        "config/controllers",
        json!({"config/controllers.name": "all",
               "config/controllers.filter": "probeThread() == true"}),
    )
    .await;
    // The filter of the query, its column and the filter of the computed
    // group all call the function.
    let page = s
        .engine
        .records_query(
            &s.actor,
            &name("cfg"),
            &query(
                "config/controllers",
                Some("probeThread() == true"),
                &["probeThread()", "members(self).size()"],
            ),
        )
        .await
        .unwrap();
    assert_eq!(page.items[0].fields["members(self).size()"], json!(1));
    let threads = seen.lock().unwrap().clone();
    assert!(!threads.is_empty());
    assert!(
        !threads.contains(&std::thread::current().id()),
        "the evaluation ran on the thread of the caller"
    );
}

/// A function that takes 20 ms, for the timeout of a query.
fn slow() -> Vec<FunctionDef> {
    vec![FunctionDef::new("slowProbe", (0, 0), 1, |_, _| {
        std::thread::sleep(Duration::from_millis(20));
        Ok(CelValue::Bool(true))
    })]
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_query_stops_at_its_timeout_inside_a_batch(pool: PgPool) {
    let mut config = Config::default();
    config.query.timeout = Duration::from_millis(50);
    let s = cel_seed(pool, config, slow()).await;
    for n in 0..10 {
        s.create(
            "cfg",
            "config/host",
            json!({"config/host.fqdn": format!("h-{n}.example.org"), "config/host.cores": 8}),
        )
        .await;
    }
    // The first page needs one hit, so only the deadline of each
    // candidate stops the filter of the batch.
    let mut input = query("config/host", Some("slowProbe() == true"), &[]);
    input.page_size = Some(1);
    let problem = s
        .engine
        .records_query(&s.actor, &name("cfg"), &input)
        .await
        .unwrap_err();
    assert!(problem.is(Code::QueryTooCostly), "{problem:?}");
    assert_eq!(problem.code.status(), 422);
}
