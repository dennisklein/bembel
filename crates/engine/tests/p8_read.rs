//! Reads of records: contexts, `as_of`, pages, limits, history,
//! backlinks, columns and redaction.

mod p8_seed;

use std::collections::BTreeSet;
use std::sync::Arc;

use bembel_core::access::SubjectKind;
use bembel_core::dto::read::{CountMode, HistoryQuery, RecordGetQuery, RecordQuery};
use bembel_core::id::{ChangeSetId, ThingId, Ulid};
use bembel_core::time::SignedDuration;
use bembel_core::{BranchSel, Code, Config, Context, PageParams};
use bembel_rules::NoRules;
use bembel_testkit::fixtures::{GROUP, HOST, PATCHING, ROLE};
use p8_seed::{FakeRules, HideSpaces, Seed, name, seed, seed_with};
use serde_json::{Value, json};
use sqlx::PgPool;

const VLAN: &str = "
word: kind
name: network/vlan
description: A VLAN.
published: true
fields:
  vid: {type: integer}
  name: {type: string}
";

const BMC: &str = "
word: kind
name: config/bmc
description: The controller of a host.
fields:
  name: {type: string}
  password: {type: string, sensitive: true}
";

fn host(fqdn: &str, cores: i64) -> Value {
    json!({"config/host.fqdn": fqdn, "config/host.cores": cores})
}

fn get(context: Option<Context>) -> RecordGetQuery {
    RecordGetQuery {
        context,
        ..RecordGetQuery::default()
    }
}

fn query_of(kind: &str) -> RecordQuery {
    serde_json::from_value(json!({"of": kind})).unwrap()
}

fn cores(view: &bembel_core::Record) -> Value {
    view.values
        .get(&"config/host.cores".parse().unwrap())
        .cloned()
        .unwrap_or(Value::Null)
}

async fn config_space(s: &Seed) {
    s.space("cfg").await;
    s.words("cfg", &[HOST, GROUP, ROLE, PATCHING, BMC]).await;
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn each_context_reads_its_own_rows(pool: PgPool) {
    let s = seed(pool).await;
    config_space(&s).await;
    s.space("net").await;
    s.words("net", &[VLAN]).await;
    let cfg = name("cfg");
    let h = s
        .create_as(
            "cfg",
            "config/host",
            None,
            host("cn-001.example.org", 8),
            Some("planned"),
        )
        .await;
    let vlan = s
        .create("net", "network/vlan", json!({"network/vlan.vid": 100}))
        .await;
    let branch = s.branch("cfg", None, "space").await;
    s.update(
        "cfg",
        &BranchSel::Id(branch),
        &h,
        host("cn-001.example.org", 16),
        Some("planned"),
    )
    .await;
    let cs = s.change_set().await;
    let cs_branch = s.branch("cfg", Some(cs), "space").await;
    s.update(
        "cfg",
        &BranchSel::Id(cs_branch),
        &h,
        host("cn-001.example.org", 32),
        Some("planned"),
    )
    .await;

    let main = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &get(None))
        .await
        .unwrap();
    assert_eq!(cores(&main.record), json!(8));
    assert!(main.as_of_seq.is_empty());
    let on_branch = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &get(Some(Context::Branch(branch))))
        .await
        .unwrap();
    assert_eq!(cores(&on_branch.record), json!(16));
    let change_set = Context::ChangeSet(ChangeSetId::from_uuid(cs));
    let in_cs = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &get(Some(change_set)))
        .await
        .unwrap();
    assert_eq!(cores(&in_cs.record), json!(32));
    // A space without a branch of the change set reads main.
    let net = s
        .engine
        .record_get(&s.actor, &name("net"), vlan.ulid, &get(Some(change_set)))
        .await
        .unwrap();
    assert_eq!(net.record.values.len(), 1);

    let mut query = query_of("config/host");
    query.context = Some(Context::Branch(branch));
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(cores(&page.items[0]), json!(16));

    // A private branch of another person is not there.
    let private = s.branch("cfg", None, "private").await;
    let bob = s.subject(SubjectKind::Person, "bob", None).await;
    let problem = s
        .engine
        .record_get(&bob, &cfg, h.ulid, &get(Some(Context::Branch(private))))
        .await
        .unwrap_err();
    assert!(problem.is(Code::NotFound));
    assert!(
        s.engine
            .record_get(&s.actor, &cfg, h.ulid, &get(Some(Context::Branch(private))))
            .await
            .is_ok()
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn as_of_reads_main_at_a_time(pool: PgPool) {
    let s = seed(pool).await;
    config_space(&s).await;
    let cfg = name("cfg");
    let h = s
        .create_as(
            "cfg",
            "config/host",
            None,
            host("cn-001.example.org", 8),
            Some("planned"),
        )
        .await;
    let created = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &get(None))
        .await
        .unwrap();
    let at = s.event_at("cfg", created.record.seq).await;
    s.update(
        "cfg",
        &BranchSel::Main,
        &h,
        host("cn-001.example.org", 16),
        Some("active"),
    )
    .await;
    s.create("cfg", "config/host", host("cn-002.example.org", 4))
        .await;

    let then = RecordGetQuery {
        as_of: Some(at),
        ..RecordGetQuery::default()
    };
    let old = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &then)
        .await
        .unwrap();
    assert_eq!(cores(&old.record), json!(8));
    assert_eq!(old.record.state.as_deref(), Some("planned"));
    assert_eq!(old.as_of_seq[&cfg], created.record.seq);
    assert!(old.record.allowed.is_empty(), "as_of turns edits off");
    // The seq of the answer repeats the read.
    let again = RecordGetQuery {
        as_of_seq: Some(old.as_of_seq[&cfg]),
        ..RecordGetQuery::default()
    };
    let repeat = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &again)
        .await
        .unwrap();
    assert_eq!(repeat.record, old.record);

    let now = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &get(None))
        .await
        .unwrap();
    assert_eq!(cores(&now.record), json!(16));
    assert!(now.record.allowed.contains(&"record.set-state".to_owned()));

    let mut query = query_of("config/host");
    query.as_of = Some(at);
    query.count = Some(CountMode::Exact);
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.count, Some(1));
    assert_eq!(page.as_of_seq[&cfg], created.record.seq);

    let branch = s.branch("cfg", None, "space").await;
    let bad = RecordGetQuery {
        as_of: Some(at),
        context: Some(Context::Branch(branch)),
        ..RecordGetQuery::default()
    };
    let problem = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &bad)
        .await
        .unwrap_err();
    assert!(problem.is(Code::ValidationFailed));
    assert_eq!(
        problem.extra.get("errors").map(|e| e[0]["pointer"].clone()),
        Some(json!("/as_of"))
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn as_of_reads_use_the_words_of_that_time(pool: PgPool) {
    const OWNER: &str = "
word: aspect
name: config/owner
description: The team of a host.
applies_to: [config/host]
fields:
  team: {type: string}
";
    const SWITCH: &str = "
word: kind
name: config/switch
description: A switch.
fields:
  name: {type: string}
";
    let s = seed(pool).await;
    config_space(&s).await;
    let cfg = name("cfg");
    let h = s
        .create("cfg", "config/host", host("cn-001.example.org", 8))
        .await;
    let created = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &get(None))
        .await
        .unwrap();
    let at = s.event_at("cfg", created.record.seq).await;
    s.words("cfg", &[OWNER, SWITCH]).await;

    // Now the new words are there.
    let mut sorted = query_of("config/host");
    sorted.sort = vec!["config/owner.team".into()];
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &sorted)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    s.engine
        .records_query(&s.actor, &cfg, &query_of("config/switch"))
        .await
        .unwrap();

    // At the time of the record they were not.
    sorted.as_of = Some(at);
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &sorted)
        .await
        .unwrap_err();
    assert!(problem.is(Code::ValidationFailed), "{problem:?}");
    let mut switches = query_of("config/switch");
    switches.as_of = Some(at);
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &switches)
        .await
        .unwrap_err();
    assert!(problem.is(Code::WordUnknown), "{problem:?}");
    let mut hosts = query_of("config/host");
    hosts.as_of = Some(at);
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &hosts)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn pages_stay_stable_under_writes(pool: PgPool) {
    let s = seed(pool).await;
    config_space(&s).await;
    let cfg = name("cfg");
    let mut first: Vec<ThingId> = Vec::new();
    for n in 0..5 {
        first.push(
            s.create(
                "cfg",
                "config/host",
                host(&format!("cn-{n}.example.org"), 1),
            )
            .await,
        );
    }
    let mut query = query_of("config/host");
    query.page_size = Some(2);
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    let mut seen: Vec<ThingId> = page.items.iter().map(|r| r.id.clone()).collect();
    // Writes between pages: a record before the cursor, a change, a record
    // after the cursor.
    s.create_as(
        "cfg",
        "config/host",
        Some(Ulid::from_parts(1, 1)),
        host("cn-x.example.org", 1),
        None,
    )
    .await;
    s.update(
        "cfg",
        &BranchSel::Main,
        &first[2],
        host("cn-2.example.org", 99),
        None,
    )
    .await;
    let late = s
        .create("cfg", "config/host", host("cn-late.example.org", 1))
        .await;
    let mut token = page.next_page_token;
    while let Some(next) = token {
        query.page_token = Some(next);
        let page = s
            .engine
            .records_query(&s.actor, &cfg, &query)
            .await
            .unwrap();
        seen.extend(page.items.iter().map(|r| r.id.clone()));
        token = page.next_page_token;
    }
    let mut expected = first.clone();
    expected.push(late);
    assert_eq!(seen, expected, "each record once, in ULID order");

    // A token belongs to its filter and lives 24 hours.
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &{
            let mut q = query_of("config/host");
            q.page_size = Some(1);
            q
        })
        .await
        .unwrap();
    let mut other = query_of("config/group");
    other.page_token = page.next_page_token.clone();
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &other)
        .await
        .unwrap_err();
    assert!(problem.is(Code::RequestInvalid));
    s.clock.advance(SignedDuration::from_hours(25));
    let mut old = query_of("config/host");
    old.page_size = Some(1);
    old.page_token = page.next_page_token;
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &old)
        .await
        .unwrap_err();
    assert!(problem.is(Code::RequestInvalid));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn query_limits(pool: PgPool) {
    let mut config = Config::default();
    config.query.max_sort = 2;
    config.query.max_scan = 2;
    let s = seed_with(
        pool,
        config,
        Arc::new(NoRules),
        Arc::new(bembel_engine::AllowAll),
    )
    .await;
    config_space(&s).await;
    let cfg = name("cfg");
    for n in 0..3 {
        s.create(
            "cfg",
            "config/host",
            host(&format!("cn-{n}.example.org"), n),
        )
        .await;
    }
    let mut sorted = query_of("config/host");
    sorted.sort = vec!["-config/host.fqdn".into()];
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &sorted)
        .await
        .unwrap_err();
    assert!(problem.is(Code::QueryTooCostly));

    // Without a sort the scan limit ends the page early, with a token.
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query_of("config/host"))
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    assert!(page.next_page_token.is_some());

    // Counts: exact without `where`, an estimate with it.
    let mut counted = query_of("config/host");
    counted.count = Some(CountMode::Exact);
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &counted)
        .await
        .unwrap();
    assert_eq!(page.count, Some(3));
    counted.filter = Some("true".into());
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &counted)
        .await
        .unwrap_err();
    assert!(problem.is(Code::RequestInvalid));
    counted.count = Some(CountMode::Estimate);
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &counted)
        .await
        .unwrap();
    assert_eq!(page.count, Some(3));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn sort_and_filter(pool: PgPool) {
    let s = seed_with(
        pool,
        Config::default(),
        Arc::new(FakeRules),
        Arc::new(bembel_engine::AllowAll),
    )
    .await;
    config_space(&s).await;
    let cfg = name("cfg");
    for (n, c) in [(0, 8), (1, 16), (2, 8)] {
        s.create(
            "cfg",
            "config/host",
            host(&format!("cn-{n}.example.org"), c),
        )
        .await;
    }
    let mut query = query_of("config/host");
    query.filter = Some("eq config/host.cores 8".into());
    query.sort = vec!["-host.fqdn".into()];
    query.page_size = Some(1);
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let fqdn = |r: &bembel_core::Record| r.values[&"config/host.fqdn".parse().unwrap()].clone();
    assert_eq!(fqdn(&page.items[0]), json!("cn-2.example.org"));
    query.page_token = page.next_page_token;
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(fqdn(&page.items[0]), json!("cn-0.example.org"));
    assert!(page.next_page_token.is_none());

    let mut bad = query_of("config/host");
    bad.filter = Some("bad".into());
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &bad)
        .await
        .unwrap_err();
    assert!(problem.is(Code::CelInvalid));
    let mut unknown = query_of("config/rack");
    unknown.page_size = Some(1);
    let problem = s
        .engine
        .records_query(&s.actor, &cfg, &unknown)
        .await
        .unwrap_err();
    assert!(problem.is(Code::WordUnknown));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn history_and_backlinks(pool: PgPool) {
    let s = seed(pool).await;
    config_space(&s).await;
    let cfg = name("cfg");
    let g = s
        .create(
            "cfg",
            "config/group",
            json!({"config/group.name": "slurm-gpu"}),
        )
        .await;
    let mut values = host("cn-001.example.org", 8);
    values["config/host.group"] = json!(g.to_string());
    let h = s.create("cfg", "config/host", values.clone()).await;
    values["config/host.cores"] = json!(16);
    s.update("cfg", &BranchSel::Main, &h, values, None).await;

    let history = HistoryQuery {
        page_size: Some(1),
        ..HistoryQuery::default()
    };
    let page = s
        .engine
        .record_history(&s.actor, &cfg, h.ulid, &history)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].etype, "bembel.record.updated");
    let next = HistoryQuery {
        page_token: page.next_page_token,
        ..history
    };
    let page = s
        .engine
        .record_history(&s.actor, &cfg, h.ulid, &next)
        .await
        .unwrap();
    assert_eq!(page.items[0].etype, "bembel.record.created");

    let links = s
        .engine
        .backlinks(&s.actor, &cfg, g.ulid, &PageParams::default())
        .await
        .unwrap();
    assert_eq!(links.items.len(), 1);
    assert_eq!(links.items[0].thing, h);
    assert_eq!(links.items[0].field.to_string(), "config/host.group");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn columns_denied_and_redaction(pool: PgPool) {
    let s = seed_with(
        pool,
        Config::default(),
        Arc::new(FakeRules),
        Arc::new(HideSpaces(vec!["net"])),
    )
    .await;
    config_space(&s).await;
    s.space("net").await;
    s.words("net", &[VLAN]).await;
    let cfg = name("cfg");
    let h = s
        .create("cfg", "config/host", host("cn-001.example.org", 8))
        .await;
    let query = RecordGetQuery {
        fields: vec![
            "host.fqdn".into(),
            "col config/host.cores".into(),
            "cross net:network/vlan".into(),
        ],
        ..RecordGetQuery::default()
    };
    let view = s
        .engine
        .record_get(&s.actor, &cfg, h.ulid, &query)
        .await
        .unwrap();
    assert_eq!(view.record.fields["host.fqdn"], json!("cn-001.example.org"));
    assert_eq!(view.record.fields["col config/host.cores"], json!(8));
    assert_eq!(view.record.denied, ["cross net:network/vlan"]);
    let vlan = s
        .create("net", "network/vlan", json!({"network/vlan.vid": 7}))
        .await;
    let problem = s
        .engine
        .record_get(&s.actor, &name("net"), vlan.ulid, &get(None))
        .await
        .unwrap_err();
    assert!(problem.is(Code::NotFound));

    let bmc = s
        .create(
            "cfg",
            "config/bmc",
            json!({"config/bmc.name": "bmc-1", "config/bmc.password": "hunter2"}),
        )
        .await;
    let agent = s
        .subject(SubjectKind::Agent, "helper", Some(s.person))
        .await;
    let seen = s
        .engine
        .record_get(&agent, &cfg, bmc.ulid, &get(None))
        .await
        .unwrap();
    assert_eq!(
        seen.record.values[&"config/bmc.password".parse().unwrap()],
        json!("[redacted]")
    );
    let own = s
        .engine
        .record_get(&s.actor, &cfg, bmc.ulid, &get(None))
        .await
        .unwrap();
    assert_eq!(
        own.record.values[&"config/bmc.password".parse().unwrap()],
        json!("hunter2")
    );
    let mut page = query_of("config/bmc");
    page.page_size = Some(5);
    let items = s
        .engine
        .records_query(&agent, &cfg, &page)
        .await
        .unwrap()
        .items;
    assert_eq!(
        items[0].values[&"config/bmc.password".parse().unwrap()],
        json!("[redacted]")
    );
}

/// Writes a facet row of a thing on main of a space.
async fn facet(s: &Seed, space: &str, thing: &ThingId, deleted: bool) {
    sqlx::query(
        "INSERT INTO record (space, branch, thing, is_home, vals, deleted, seq) \
         SELECT s.id, b.id, $2, false, '{}', $3, 1 FROM space s \
         JOIN branch b ON b.space = s.id AND b.is_main WHERE s.name = $1",
    )
    .bind(space)
    .bind(thing.uuid())
    .bind(deleted)
    .execute(&s.pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_thing_lists_the_readable_spaces_of_its_records(pool: PgPool) {
    let s = seed_with(
        pool,
        Config::default(),
        Arc::new(NoRules),
        Arc::new(HideSpaces(vec!["sec"])),
    )
    .await;
    config_space(&s).await;
    for space in ["phy", "net", "sec", "web"] {
        s.space(space).await;
    }
    let h = s
        .create("cfg", "config/host", host("cn-001.example.org", 8))
        .await;
    s.key(&h, "fqdn", "cn-001.example.org").await;
    facet(&s, "phy", &h, false).await;
    facet(&s, "net", &h, false).await;
    facet(&s, "sec", &h, false).await;
    facet(&s, "web", &h, true).await;

    // The home comes first; a hidden space and a deleted facet do not count.
    let thing = s.engine.thing_get(&s.actor, h.ulid).await.unwrap();
    let spaces: Vec<&str> = thing.spaces.iter().map(|n| n.as_str()).collect();
    assert_eq!(spaces, ["cfg", "net", "phy"]);
    let found = s
        .engine
        .thing_lookup(&s.actor, "fqdn:cn-001.example.org")
        .await
        .unwrap();
    assert_eq!(found[0].spaces, thing.spaces);
    let json = serde_json::to_value(&thing).unwrap();
    assert_eq!(json["spaces"], json!(["cfg", "net", "phy"]));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn things_and_search(pool: PgPool) {
    let s = seed(pool).await;
    config_space(&s).await;
    s.space("net").await;
    s.words("net", &[VLAN]).await;
    let h = s
        .create("cfg", "config/host", host("cn-001.example.org", 8))
        .await;
    s.key(&h, "fqdn", "cn-001.example.org").await;
    s.create("cfg", "config/host", host("cn-002.example.org", 8))
        .await;
    s.create(
        "net",
        "network/vlan",
        json!({"network/vlan.name": "cn-storage"}),
    )
    .await;
    let bmc = s
        .create(
            "cfg",
            "config/bmc",
            json!({"config/bmc.name": "x", "config/bmc.password": "cn-secret"}),
        )
        .await;

    let thing = s.engine.thing_get(&s.actor, h.ulid).await.unwrap();
    assert_eq!(thing.id, h);
    assert_eq!(thing.keys["fqdn"], "cn-001.example.org");
    let found = s
        .engine
        .thing_lookup(&s.actor, "fqdn:cn-001.example.org")
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert!(s.engine.thing_lookup(&s.actor, "fqdn").await.is_err());
    let problem = s
        .engine
        .thing_get(&s.actor, Ulid::from_parts(5, 5))
        .await
        .unwrap_err();
    assert!(problem.is(Code::NotFound));

    let search = |q: &str, spaces: Option<&str>, size: Option<u32>, token: Option<String>| {
        serde_json::from_value::<bembel_core::dto::read::SearchQuery>(json!({
            "q": q, "spaces": spaces, "page_size": size, "page_token": token
        }))
        .unwrap()
    };
    let hits = s
        .engine
        .search(&s.actor, &search("CN-", None, None, None))
        .await
        .unwrap();
    let ids: BTreeSet<String> = hits.items.iter().map(|h| h.thing.to_string()).collect();
    assert_eq!(ids.len(), 3, "two hosts and the VLAN");
    assert!(
        !ids.contains(&bmc.to_string()),
        "sensitive values are not searched"
    );
    let only_net = s
        .engine
        .search(&s.actor, &search("cn-", Some("net"), None, None))
        .await
        .unwrap();
    assert_eq!(only_net.items.len(), 1);
    assert_eq!(only_net.items[0].matches[0].field, "network/vlan.name");
    let first = s
        .engine
        .search(&s.actor, &search("cn-", None, Some(2), None))
        .await
        .unwrap();
    assert_eq!(first.items.len(), 2);
    let rest = s
        .engine
        .search(
            &s.actor,
            &search("cn-", None, Some(2), first.next_page_token),
        )
        .await
        .unwrap();
    assert_eq!(rest.items.len(), 1);
    assert!(
        s.engine
            .search(&s.actor, &search(" ", None, None, None))
            .await
            .is_err()
    );
}

const VM_TYPE: &str = "
word: kind
name: config/vm-type
description: A size of virtual machines.
fields:
  cores: {type: integer}
";

const VM: &str = "
word: kind
name: config/vm
description: A virtual machine. It takes its cores from its type.
fields:
  name: {type: string}
  type: {type: ref, target: config/vm-type}
  cores: {type: integer, from: type}
";

const POOL: &str = "
word: kind
name: config/pool
description: A computed group of hosts.
fields:
  name: {type: string}
  filter: {type: text, members: config/host}
";

const MEMBER: &str = "
word: kind
name: config/member
description: A static member of a group.
fields:
  host: {type: ref, target: config/host, end: a, max: none}
  group: {type: ref, target: config/group, end: b, max: none}
";

/// A seed with the CEL engine.
async fn cel_seed(pool: PgPool) -> Seed {
    let config = Config::default();
    let limits = bembel_rules::RuleLimits {
        max_static_cost: config.rules.max_static_cost,
        max_runtime_cost: config.rules.max_runtime_cost,
        eval_timeout: config.rules.eval_timeout,
    };
    let rules = Arc::new(bembel_rules::CelRules::new(limits, Vec::new()));
    seed_with(pool, config, rules, Arc::new(bembel_engine::AllowAll)).await
}

fn names(page: &bembel_core::dto::read::RecordPage, field: &str) -> Vec<Value> {
    let path = field.parse().unwrap();
    page.items
        .iter()
        .map(|r| r.values.get(&path).cloned().unwrap_or(Value::Null))
        .collect()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn filters_and_columns_read_derived_values_and_groups(pool: PgPool) {
    let s = cel_seed(pool).await;
    config_space(&s).await;
    s.words("cfg", &[VM_TYPE, VM, POOL, MEMBER]).await;
    let cfg = name("cfg");
    let xl = s
        .create("cfg", "config/vm-type", json!({"config/vm-type.cores": 16}))
        .await;
    s.create(
        "cfg",
        "config/vm",
        json!({"config/vm.name": "vm-1", "config/vm.type": xl.to_string()}),
    )
    .await;
    s.create(
        "cfg",
        "config/vm",
        json!({"config/vm.name": "vm-2", "config/vm.type": xl.to_string(), "config/vm.cores": 2}),
    )
    .await;

    // The filter and a column read the cores of the type; the values of
    // the answer stay as stored.
    let mut query: RecordQuery = serde_json::from_value(json!({
        "of": "config/vm", "where": "self.vm.cores > 8", "fields": ["config/vm.cores"]
    }))
    .unwrap();
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(names(&page, "config/vm.name"), [json!("vm-1")]);
    assert_eq!(page.items[0].fields["config/vm.cores"], json!(16));
    assert!(
        !page.items[0]
            .values
            .contains_key(&"config/vm.cores".parse().unwrap())
    );
    query.filter = None;
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    let cores: Vec<Value> = page
        .items
        .iter()
        .map(|r| r.fields["config/vm.cores"].clone())
        .collect();
    assert_eq!(cores, [json!(16), json!(2)]);

    // A computed group and a static member.
    let a = s
        .create("cfg", "config/host", host("a.example.org", 64))
        .await;
    let b = s
        .create("cfg", "config/host", host("b.example.org", 8))
        .await;
    let gpu = s
        .create("cfg", "config/group", json!({"config/group.name": "gpu"}))
        .await;
    s.create(
        "cfg",
        "config/member",
        json!({"config/member.host": b.to_string(), "config/member.group": gpu.to_string()}),
    )
    .await;
    s.create(
        "cfg",
        "config/pool",
        json!({"config/pool.name": "big", "config/pool.filter": "self.host.cores >= 32"}),
    )
    .await;
    let query: RecordQuery = serde_json::from_value(json!({
        "of": "config/pool",
        "fields": ["members(self).map(h, h.host.fqdn)"]
    }))
    .unwrap();
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(
        page.items[0].fields["members(self).map(h, h.host.fqdn)"],
        json!(["a.example.org"])
    );
    let query: RecordQuery = serde_json::from_value(json!({
        "of": "config/host",
        "where": "groups(self).size() > 0",
        "fields": ["edges(self, 'config/member').size()"]
    }))
    .unwrap();
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    let hosts: Vec<ThingId> = page.items.iter().map(|r| r.id.clone()).collect();
    assert_eq!(hosts, [a, b]);
    assert_eq!(
        page.items[1].fields["edges(self, 'config/member').size()"],
        json!(1)
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn relations_read_as_of_and_across_spaces(pool: PgPool) {
    const PORT: &str = "
word: kind
name: config/port
description: A port in a VLAN.
published: true
fields:
  name: {type: string}
  vlan: {type: ref, target: 'net:network/vlan@1'}
";
    let s = cel_seed(pool).await;
    s.space("net").await;
    s.words("net", &[VLAN]).await;
    config_space(&s).await;
    s.words("cfg", &[PORT]).await;
    let cfg = name("cfg");
    let vlan = s
        .create(
            "net",
            "network/vlan",
            json!({"network/vlan.vid": 10, "network/vlan.name": "ten"}),
        )
        .await;
    let group = s
        .create("cfg", "config/group", json!({"config/group.name": "gpu"}))
        .await;
    let created = s
        .engine
        .record_get(&s.actor, &cfg, group.ulid, &get(None))
        .await
        .unwrap();
    let at = s.event_at("cfg", created.record.seq).await;
    s.create(
        "cfg",
        "config/host",
        json!({"config/host.fqdn": "a.example.org", "config/host.group": group.to_string()}),
    )
    .await;
    s.create(
        "cfg",
        "config/port",
        json!({"config/port.name": "eth0", "config/port.vlan": vlan.to_string()}),
    )
    .await;

    // backrefs() reads the state at the time of the read.
    let mut query: RecordQuery = serde_json::from_value(json!({
        "of": "config/group", "where": "backrefs(self, 'host.group').size() > 0"
    }))
    .unwrap();
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    query.as_of = Some(at);
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert!(page.items.is_empty());

    // ref() reads the record of another space.
    let query: RecordQuery = serde_json::from_value(json!({
        "of": "config/port", "fields": ["ref(self, 'port.vlan').vlan.name"]
    }))
    .unwrap();
    let page = s
        .engine
        .records_query(&s.actor, &cfg, &query)
        .await
        .unwrap();
    assert_eq!(
        page.items[0].fields["ref(self, 'port.vlan').vlan.name"],
        json!("ten")
    );
}
