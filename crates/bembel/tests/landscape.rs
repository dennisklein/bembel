//! The packs of the binary in one landscape.

use std::sync::Arc;

use bembel_core::dto::branches::BranchCreate;
use bembel_core::dto::words::{SpaceCreate, WordsQuery};
use bembel_core::space::SpaceKind;
use bembel_core::{BranchSel, Config, SubjectKind};
use bembel_engine::{AllowAll, Engine};
use bembel_rules::NoRules;
use bembel_store::MIGRATOR;
use bembel_testkit::{FakeClock, SeededIds, db};
use serde_json::{Value, json};
use sqlx::PgPool;

fn create(name: &str, pack: &str) -> SpaceCreate {
    SpaceCreate {
        name: name.parse().unwrap(),
        title: format!("The {name} space"),
        kind: SpaceKind::Native,
        owner_team: "infra".into(),
        packs: vec![pack.to_owned()],
    }
}

/// The Network words pin words of `phy` and `cfg`. The space `net` can
/// come first.
#[sqlx::test(migrator = "MIGRATOR")]
async fn the_pack_spaces_come_in_any_order(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    db::team(&mut conn, "infra").await;
    let actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let engine = Engine::new(pool.clone(), Config::default(), bembel_packs::registry())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(3)));

    for (name, pack) in [("net", "network"), ("phy", "physical")] {
        let space = engine.space_create(&actor, &create(name, pack)).await;
        let space = space.unwrap_or_else(|problem| panic!("{name}: {problem:?}"));
        assert_eq!(space.words_version, 1);
        let words = engine
            .words_list(&actor, &space.name, &WordsQuery::default())
            .await
            .unwrap();
        assert!(!words.items.is_empty());
        assert!(words.items.iter().all(|word| word.published));
    }
}

/// `pool.allocate` gives an address of a subnet to an address record, and
/// the units of a rack face to a device. The pools are on main.
#[sqlx::test(migrator = "MIGRATOR")]
async fn the_pack_pools_give_spans_to_their_holders(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    db::team(&mut conn, "infra").await;
    let actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let service = db::session(db::subject(&mut conn, SubjectKind::Service, "importer", None).await);
    let engine = Engine::new(pool.clone(), Config::default(), bembel_packs::registry())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(5)));
    for (name, pack) in [("phy", "physical"), ("net", "network")] {
        engine
            .space_create(&actor, &create(name, pack))
            .await
            .unwrap();
    }
    let policy = json!({"direct_main": [{"service": "importer", "kinds": [
        "network/vrf", "network/prefix", "physical/device-type", "physical/rack"
    ]}]});
    sqlx::query("UPDATE space SET settings = $1")
        .bind(policy)
        .execute(&mut *conn)
        .await
        .unwrap();

    // The service writes the pools on main; the person works on a branch.
    let on_main = async |space: &str, commands: Value| -> Vec<String> {
        let batch = serde_json::from_value(json!({"commands": commands})).unwrap();
        let result = engine
            .submit(&service, &space.parse().unwrap(), &BranchSel::Main, batch)
            .await;
        let result = result.unwrap_or_else(|problem| panic!("{space}: {problem:?}"));
        result
            .events
            .into_iter()
            .filter_map(|e| e.subject)
            .collect()
    };
    let on_branch = async |space: &str, commands: Value| -> Value {
        let name = space.parse().unwrap();
        let new = BranchCreate {
            name: "work".into(),
            visibility: None,
            change_set: None,
        };
        let branch = engine.branch_create(&actor, &name, new).await.unwrap();
        let batch = serde_json::from_value(json!({"commands": commands})).unwrap();
        let result = engine
            .submit(&actor, &name, &BranchSel::Id(branch.id), batch)
            .await;
        let result = result.unwrap_or_else(|problem| panic!("{space}: {problem:?}"));
        serde_json::to_value(result.events.last().unwrap()).unwrap()
    };

    let made = on_main(
        "net",
        json!([
            {"op": "record.create", "kind": "network/vrf", "set": {"network/vrf.name": "default"}},
            {"op": "record.create", "kind": "network/prefix", "set": {
                "network/prefix.vrf": "$0", "network/prefix.cidr": "192.0.2.0/24",
                "network/prefix.role": "subnet"}}
        ]),
    )
    .await;
    let (vrf, prefix) = (&made[0], &made[1]);
    let event = on_branch(
        "net",
        json!([
            {"op": "record.create", "kind": "network/address", "set": {"network/address.vrf": vrf}},
            {"op": "pool.allocate", "pool": prefix, "holder": "$0", "size": 1}
        ]),
    )
    .await;
    assert_eq!(event["type"], "bembel.pool.allocated", "{event}");
    assert_eq!(event["data"]["span"], "192.0.2.1", "{event}");
    assert_eq!(event["data"]["set"]["network/address.ip"], "192.0.2.1");

    let made = on_main(
        "phy",
        json!([
            {"op": "record.create", "kind": "physical/device-type", "set": {
                "physical/device-type.vendor": "example", "physical/device-type.model": "m1",
                "physical/device-type.height": 2}},
            {"op": "record.create", "kind": "physical/rack", "set": {
                "physical/rack.name": "R07", "physical/rack.height": 42}}
        ]),
    )
    .await;
    let (model, rack) = (&made[0], &made[1]);
    let event = on_branch(
        "phy",
        json!([
            {"op": "record.create", "kind": "physical/device", "set": {
                "physical/device.name": "cn-017", "physical/device.type": model}},
            {"op": "pool.allocate", "pool": format!("{rack}#front"), "holder": "$0", "size": 2}
        ]),
    )
    .await;
    assert_eq!(event["type"], "bembel.pool.allocated", "{event}");
    let set = &event["data"]["set"];
    assert_eq!(set["physical/device.position"]["from"], 1, "{event}");
    assert_eq!(set["physical/device.position"]["to"], 2, "{event}");
    assert_eq!(set["physical/device.rack"], json!(rack), "{event}");
}

/// A pool that is new on a branch gives spans on that branch without a
/// hold on main: main has no such pool, and no other branch sees it.
#[sqlx::test(migrator = "MIGRATOR")]
async fn a_pool_new_on_the_branch_gives_spans_without_a_hold(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    db::team(&mut conn, "infra").await;
    let actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let engine = Engine::new(pool.clone(), Config::default(), bembel_packs::registry())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(7)));
    for (name, pack) in [("phy", "physical"), ("net", "network")] {
        engine
            .space_create(&actor, &create(name, pack))
            .await
            .unwrap();
    }
    let on_branch = async |space: &str, commands: Value| -> Value {
        let name = space.parse().unwrap();
        let new = BranchCreate {
            name: "work".into(),
            visibility: None,
            change_set: None,
        };
        let branch = engine.branch_create(&actor, &name, new).await.unwrap();
        let batch = serde_json::from_value(json!({"commands": commands})).unwrap();
        let result = engine
            .submit(&actor, &name, &BranchSel::Id(branch.id), batch)
            .await;
        let result = result.unwrap_or_else(|problem| panic!("{space}: {problem:?}"));
        serde_json::to_value(result.events.last().unwrap()).unwrap()
    };

    let event = on_branch(
        "net",
        json!([
            {"op": "record.create", "kind": "network/vrf", "set": {"network/vrf.name": "default"}},
            {"op": "record.create", "kind": "network/prefix", "set": {
                "network/prefix.vrf": "$0", "network/prefix.cidr": "192.0.2.0/24",
                "network/prefix.role": "subnet", "network/prefix.gateway": "192.0.2.1"}},
            {"op": "record.create", "kind": "network/range", "set": {
                "network/range.subnet": "$1", "network/range.first": "192.0.2.1",
                "network/range.last": "192.0.2.9", "network/range.purpose": "infrastructure"}},
            {"op": "record.create", "kind": "network/address", "set": {"network/address.vrf": "$0"}},
            {"op": "pool.allocate", "pool": "$1", "holder": "$3", "size": 1, "strategy": "first"}
        ]),
    )
    .await;
    assert_eq!(event["type"], "bembel.pool.allocated", "{event}");
    assert_eq!(event["data"]["span"], "192.0.2.10", "{event}");
    assert_eq!(event["data"]["hold"], Value::Null, "{event}");

    let event = on_branch(
        "phy",
        json!([
            {"op": "record.create", "kind": "physical/rack", "set": {
                "physical/rack.name": "R07", "physical/rack.height": 42}},
            {"op": "record.create", "kind": "physical/device", "set": {
                "physical/device.name": "cn-017"}},
            {"op": "pool.allocate", "pool": "$0#front", "holder": "$1", "size": 4}
        ]),
    )
    .await;
    assert_eq!(event["type"], "bembel.pool.allocated", "{event}");
    assert_eq!(
        event["data"]["span"],
        json!({"from": 1, "to": 4, "face": "front"})
    );
    assert_eq!(event["data"]["hold"], Value::Null, "{event}");
    let (holds,): (i64,) = sqlx::query_as("SELECT count(*) FROM hold")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(holds, 0);
}
