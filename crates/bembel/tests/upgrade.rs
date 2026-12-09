//! The upgrade tier: release N-1 seeds a database, release N migrates it
//! and checks it. See `design/testing#upgrade-tests`.
//!
//! `deploy/release/upgrade-test.sh` runs both tests against the database
//! of `BEMBEL_UPGRADE_DATABASE_URL`: `upgrade_seed` in a work tree of
//! release N-1, `upgrade_check` in this tree after `bembel migrate up`.
//! Without the variable both tests do nothing.

use std::sync::Arc;

use bembel_core::branch::Branch;
use bembel_core::dto::branches::{ApproveRequest, BranchCreate, JoinRequest, ReviewRequest};
use bembel_core::dto::read::RecordGetQuery;
use bembel_core::dto::words::{SpaceCreate, SpaceUpdate};
use bembel_core::space::SpaceKind;
use bembel_core::{Actor, BranchSel, CommandBatch, Config, SpaceName, SubjectKind, ThingId};
use bembel_engine::{AllowAll, Engine};
use bembel_testkit::db;
use serde_json::{Value, json};
use sqlx::PgPool;

const HOST: &str = "
word: kind
name: infra/host
description: A host.
keys: [fqdn]
fields:
  fqdn: {type: string, key: fqdn, required: true}
  cores: {type: integer, min: 1}
  group: {type: ref, target: infra/group}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
";

const GROUP: &str = "
word: kind
name: infra/group
description: A group of hosts.
fields:
  name: {type: string, required: true, unique: space}
";

const BIG: &str = "
word: rule
name: infra/big
description: A host has at most 64 cores.
on: infra/host
check: '!has(self.host.cores) || self.host.cores <= 64'
level: warning
message: 'Host {host.fqdn} is big.'
";

async fn pool() -> Option<PgPool> {
    let url = std::env::var("BEMBEL_UPGRADE_DATABASE_URL").ok()?;
    Some(PgPool::connect(&url).await.expect("the upgrade database"))
}

fn engine(pool: &PgPool) -> Engine {
    Engine::new(pool.clone(), Config::default(), bembel_packs::registry())
        .with_access(Arc::new(AllowAll))
}

async fn actor(pool: &PgPool, kind: SubjectKind, handle: &str) -> Actor {
    let id: Option<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM subject WHERE handle = $1")
        .bind(handle)
        .fetch_optional(pool)
        .await
        .unwrap();
    let subject = match id {
        Some(id) => bembel_core::SubjectId::new(kind, bembel_core::id::from_uuid(id)),
        None => db::subject(&mut pool.acquire().await.unwrap(), kind, handle, None).await,
    };
    db::session(subject)
}

async fn submit(
    engine: &Engine,
    actor: &Actor,
    space: &str,
    on: &BranchSel,
    commands: Value,
) -> Vec<ThingId> {
    let batch: CommandBatch = serde_json::from_value(json!({"commands": commands})).unwrap();
    let space: SpaceName = space.parse().unwrap();
    let result = engine.submit(actor, &space, on, batch).await.unwrap();
    result
        .events
        .iter()
        .filter(|e| e.etype == "bembel.record.created")
        .filter_map(|e| e.subject.as_ref()?.parse().ok())
        .collect()
}

async fn branch(engine: &Engine, person: &Actor, space: &str, name: &str) -> Branch {
    let create = BranchCreate {
        name: name.into(),
        visibility: None,
        change_set: None,
    };
    engine
        .branch_create(person, &space.parse().unwrap(), create)
        .await
        .unwrap()
}

async fn join(engine: &Engine, person: &Actor, space: &str, branch: &Branch) {
    let space: SpaceName = space.parse().unwrap();
    let sel = BranchSel::Id(branch.id);
    engine
        .request_review(person, &space, &sel, ReviewRequest::default())
        .await
        .unwrap();
    let forecast = engine.forecast(person, &space, &sel).await.unwrap();
    assert!(forecast.is_clean(), "{:?}", forecast.result.conflicts);
    let accept = forecast
        .result
        .findings
        .new
        .iter()
        .filter(|f| f.level == bembel_core::record::Level::Warning)
        .map(|f| f.key())
        .collect();
    let approve = ApproveRequest {
        forecast_hash: forecast.hash.clone(),
        accept,
        note: None,
    };
    engine.approve(person, &space, &sel, approve).await.unwrap();
    let request = JoinRequest {
        forecast_hash: forecast.hash,
    };
    engine.join(person, &space, &sel, request).await.unwrap();
}

fn word(yaml: &str) -> Value {
    let declaration: Value = bembel_core::yaml::from_str(yaml).unwrap();
    json!({"op": "word.put", "declaration": declaration})
}

/// Release N-1 writes data as a team would: two spaces, one with the
/// network pack; words through a join; records on main and through joins;
/// a branch in review and an open branch.
#[tokio::test]
#[ignore = "the upgrade tier runs it"]
async fn upgrade_seed() {
    let Some(pool) = pool().await else { return };
    let engine = engine(&pool);
    let mut conn = pool.acquire().await.unwrap();
    db::team(&mut conn, "infra").await;
    db::team(&mut conn, "net").await;
    drop(conn);
    let person = actor(&pool, SubjectKind::Person, "ada").await;
    let service = actor(&pool, SubjectKind::Service, "feed").await;

    for (name, team, packs) in [
        ("cfg", "infra", vec![]),
        ("net", "net", vec!["network".to_owned()]),
    ] {
        let create = SpaceCreate {
            name: name.parse().unwrap(),
            title: name.into(),
            kind: SpaceKind::Native,
            owner_team: team.into(),
            packs,
        };
        engine.space_create(&person, &create).await.unwrap();
    }
    let direct = |kinds: &[&str]| SpaceUpdate {
        title: None,
        settings: Some(
            json!({"direct_main": [{"service": "feed", "kinds": kinds}]})
                .as_object()
                .unwrap()
                .clone(),
        ),
    };
    engine
        .space_update(
            &"net".parse().unwrap(),
            &direct(&["network/vrf", "network/prefix", "network/address"]),
        )
        .await
        .unwrap();

    let words = branch(&engine, &person, "cfg", "words").await;
    let on = BranchSel::Id(words.id);
    submit(
        &engine,
        &person,
        "cfg",
        &on,
        json!([word(GROUP), word(HOST), word(BIG)]),
    )
    .await;
    join(&engine, &person, "cfg", &words).await;
    // The direct-main policy names words of main.
    engine
        .space_update(
            &"cfg".parse().unwrap(),
            &direct(&["infra/host", "infra/group"]),
        )
        .await
        .unwrap();

    let made = submit(
        &engine,
        &service,
        "cfg",
        &BranchSel::Main,
        json!([
            {"op": "record.create", "kind": "infra/group", "set": {"infra/group.name": "web"}},
            {"op": "record.create", "kind": "infra/host",
             "set": {"infra/host.fqdn": "web1.example.org", "infra/host.cores": 8,
                     "infra/host.group": "$0"}},
            {"op": "record.create", "kind": "infra/host", "sketch": true,
             "estimate": ["infra/host.cores"],
             "set": {"infra/host.fqdn": "web2.example.org", "infra/host.cores": 128}},
            {"op": "record.set-state", "thing": "$1", "state": "active"}
        ]),
    )
    .await;
    let web2 = made[2].to_string();

    let data = branch(&engine, &person, "cfg", "data").await;
    let on = BranchSel::Id(data.id);
    submit(
        &engine,
        &person,
        "cfg",
        &on,
        json!([
            {"op": "record.create", "kind": "infra/host",
             "set": {"infra/host.fqdn": "db1.example.org"}},
            {"op": "record.update", "thing": web2, "set": {"infra/host.cores": 16},
             "final": ["infra/host.cores"], "sketch": false},
        ]),
    )
    .await;
    join(&engine, &person, "cfg", &data).await;

    let review = branch(&engine, &person, "cfg", "review").await;
    let on = BranchSel::Id(review.id);
    submit(
        &engine,
        &person,
        "cfg",
        &on,
        json!([{"op": "record.retire", "thing": web2}]),
    )
    .await;
    engine
        .request_review(
            &person,
            &"cfg".parse().unwrap(),
            &on,
            ReviewRequest::default(),
        )
        .await
        .unwrap();
    let open = branch(&engine, &person, "cfg", "open").await;
    submit(
        &engine,
        &person,
        "cfg",
        &BranchSel::Id(open.id),
        json!([{"op": "record.create", "kind": "infra/group", "set": {"infra/group.name": "db"}}]),
    )
    .await;

    submit(
        &engine,
        &service,
        "net",
        &BranchSel::Main,
        json!([
            {"op": "record.create", "kind": "network/vrf", "set": {"network/vrf.name": "global"}},
            {"op": "record.create", "kind": "network/prefix",
             "set": {"network/prefix.vrf": "$0", "network/prefix.cidr": "192.0.2.0/24",
                     "network/prefix.role": "subnet"}},
            {"op": "record.create", "kind": "network/address",
             "set": {"network/address.vrf": "$0", "network/address.ip": "192.0.2.10"}}
        ]),
    )
    .await;
}

/// Release N checks the data of release N-1 after its migrations: the log
/// rebuilds the state of each space, each record of main reads, each open
/// branch gets a forecast, and a new write and a join work.
#[tokio::test]
#[ignore = "the upgrade tier runs it"]
async fn upgrade_check() {
    let Some(pool) = pool().await else { return };
    let engine = engine(&pool);
    let person = actor(&pool, SubjectKind::Person, "ada").await;
    let spaces: Vec<(i16, String)> = sqlx::query_as("SELECT id, name FROM space ORDER BY name")
        .fetch_all(&pool)
        .await
        .unwrap();
    for (id, name) in &spaces {
        let space: SpaceName = name.parse().unwrap();
        let report = engine.space_rebuild(&space).await.unwrap();
        assert!(report.equal, "{report:#?}");
        let things: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT r.thing FROM record r JOIN branch b ON b.id = r.branch AND b.is_main \
             WHERE r.space = $1",
        )
        .bind(id)
        .fetch_all(&pool)
        .await
        .unwrap();
        for thing in things {
            engine
                .record_get(
                    &person,
                    &space,
                    bembel_core::id::from_uuid(thing),
                    &RecordGetQuery::default(),
                )
                .await
                .unwrap();
        }
        let open: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT id FROM branch WHERE space = $1 AND NOT is_main AND state IN ('open', 'review')",
        )
        .bind(id)
        .fetch_all(&pool)
        .await
        .unwrap();
        for branch in open {
            let sel = BranchSel::Id(bembel_core::BranchId::from_uuid(branch));
            engine.forecast(&person, &space, &sel).await.unwrap();
        }
        println!(
            "{name}: {} events, {} records, {} words",
            report.events, report.records, report.words
        );
    }
    // Release N writes on the data of release N-1.
    if spaces.iter().any(|(_, name)| name == "cfg") {
        let next = branch(&engine, &person, "cfg", "after-upgrade").await;
        let on = BranchSel::Id(next.id);
        submit(
            &engine,
            &person,
            "cfg",
            &on,
            json!([{"op": "record.create", "kind": "infra/group",
                    "set": {"infra/group.name": "after"}}]),
        )
        .await;
        join(&engine, &person, "cfg", &next).await;
        let report = engine.space_rebuild(&"cfg".parse().unwrap()).await.unwrap();
        assert!(report.equal, "{report:#?}");
    }
}
