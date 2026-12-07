//! The join checks the things of facets, the tree rule and reference
//! targets on the merged result, and `conflict.resolve` checks a value like
//! `record.update`.

mod fix_join_support;
mod p2_support;

use bembel_core::dto::branches::{ChangeSetCreate, Reason};
use bembel_core::{BranchSel, ThingId};
use fix_join_support::{conflict_types, forecast, importer, join, main_values, on_main};
use p2_support::{code, lab, net, world};
use serde_json::{Value, json};
use sqlx::PgPool;

fn update(thing: &ThingId, set: Value) -> Value {
    json!({"op": "record.update", "thing": thing.to_string(), "set": set})
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_facet_waits_for_its_proposed_thing(pool: PgPool) {
    let w = world(pool).await;
    let set = w
        .engine
        .change_set_create(
            &w.person,
            ChangeSetCreate {
                title: "New device".into(),
                external_ref: None,
                spaces: vec![lab(), net()],
                branches: Vec::new(),
            },
        )
        .await
        .unwrap();
    let in_space = |space| {
        let branch = set.branches.iter().find(|b| b.space == space).unwrap();
        BranchSel::Id(branch.id)
    };
    let (a, b) = (in_space(lab()), in_space(net()));
    let made = w
        .lab_ok(
            &a,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d"}}]),
        )
        .await;
    let device = &made[0];
    w.submit(
        &w.person,
        &net(),
        &b,
        json!([{"op": "record.create", "thing": device.to_string(),
                "set": {"net/mgmt.vlan": 5}}]),
    )
    .await
    .unwrap();

    // The proposing branch joins first.
    let early = forecast(&w, &net(), &b).await;
    assert_eq!(conflict_types(&early), ["ref.proposed"]);
    assert_eq!(
        early.result.conflicts[0].thing.as_ref(),
        Some(device),
        "{:?}",
        early.result.conflicts
    );

    // A discarded thing takes no facet.
    w.engine
        .branch_close(&w.person, &lab(), &a, Reason::default())
        .await
        .unwrap();
    assert_eq!(w.thing_state(device).await, "discarded");
    let gone = forecast(&w, &net(), &b).await;
    assert_eq!(conflict_types(&gone), ["ref.retired"]);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_facet_joins_after_its_thing(pool: PgPool) {
    let w = world(pool).await;
    let set = w
        .engine
        .change_set_create(
            &w.person,
            ChangeSetCreate {
                title: "New device".into(),
                external_ref: None,
                spaces: vec![lab(), net()],
                branches: Vec::new(),
            },
        )
        .await
        .unwrap();
    let in_space = |space| {
        let branch = set.branches.iter().find(|b| b.space == space).unwrap();
        BranchSel::Id(branch.id)
    };
    let (a, b) = (in_space(lab()), in_space(net()));
    let device = w
        .lab_ok(
            &a,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d"}}]),
        )
        .await
        .remove(0);
    w.submit(
        &w.person,
        &net(),
        &b,
        json!([{"op": "record.create", "thing": device.to_string(),
                "set": {"net/mgmt.vlan": 5}}]),
    )
    .await
    .unwrap();
    join(&w, &lab(), &a).await.unwrap();
    join(&w, &net(), &b).await.unwrap();
    assert_eq!(main_values(&w, w.net.id, &device).await["net/mgmt.vlan"], 5);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn two_branches_never_join_a_cycle(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "owner").await;
    let made = on_main(
        &w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "s1"}},
            {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "s2"}}
        ]),
    )
    .await;
    let (s1, s2) = (&made[0], &made[1]);
    let a = w.branch(&w.lab, &w.person).await;
    let b = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &a,
        json!([update(s1, json!({"lab/site.parent": s2.to_string()}))]),
    )
    .await;
    w.lab_ok(
        &b,
        json!([update(s2, json!({"lab/site.parent": s1.to_string()}))]),
    )
    .await;
    join(&w, &lab(), &a).await.unwrap();
    let cycle = forecast(&w, &lab(), &b).await;
    assert_eq!(conflict_types(&cycle), ["tree.cycle"]);
    assert_eq!(cycle.result.conflicts[0].thing.as_ref(), Some(s2));
    assert_eq!(
        cycle.result.conflicts[0].path.as_deref(),
        Some("lab/site.parent")
    );
    // Main keeps its tree.
    assert!(
        main_values(&w, w.lab.id, s2)
            .await
            .get("lab/site.parent")
            .is_none()
    );
}

/// A port whose device changed on main and on the branch.
async fn port_conflict(w: &p2_support::World) -> (ThingId, ThingId, BranchSel) {
    let importer = importer(w, "owner").await;
    let made = on_main(
        w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d1"}},
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d2"}},
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d3"}},
            {"op": "record.create", "kind": "lab/rack", "set": {"lab/rack.name": "r", "lab/rack.height": 4}},
            {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}}
        ]),
    )
    .await;
    let (d1, d2, d3, rack, port) = (&made[0], &made[1], &made[2], &made[3], &made[4]);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([update(port, json!({"lab/port.device": d2.to_string()}))]),
    )
    .await;
    on_main(
        w,
        &importer,
        json!([update(port, json!({"lab/port.device": d3.to_string()}))]),
    )
    .await;
    let found = forecast(w, &lab(), &branch).await;
    assert_eq!(conflict_types(&found), ["field.both-changed"]);
    let _ = d1;
    (port.clone(), rack.clone(), branch)
}

fn resolve(port: &ThingId, value: Value) -> Value {
    json!([{"op": "conflict.resolve", "thing": port.to_string(),
            "path": "lab/port.device", "take": "value", "value": value}])
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_resolved_value_must_name_a_thing(pool: PgPool) {
    let w = world(pool).await;
    let (port, rack, branch) = port_conflict(&w).await;
    let text = rack.to_string();
    let space = text.split(':').next().unwrap();
    let missing = format!("{space}:device/7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
    let dangling = w
        .submit(&w.person, &lab(), &branch, resolve(&port, json!(missing)))
        .await;
    assert_eq!(code(dangling), "ref.unknown");
    let wrong_kind = w
        .submit(&w.person, &lab(), &branch, resolve(&port, json!(text)))
        .await;
    assert_eq!(code(wrong_kind), "ref.unknown");
    let not_an_id = w
        .submit(&w.person, &lab(), &branch, resolve(&port, json!(42)))
        .await;
    assert_eq!(code(not_an_id), "validation.failed");
    // The conflict stays.
    let again = forecast(&w, &lab(), &branch).await;
    assert_eq!(conflict_types(&again), ["field.both-changed"]);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_resolved_parent_keeps_the_tree(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "owner").await;
    let made = on_main(
        &w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "s1"}},
            {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "s2"}},
            {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "s3"}},
            {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "s4", "lab/site.parent": "$0"}}
        ]),
    )
    .await;
    let (s1, s2, s3, s4) = (&made[0], &made[1], &made[2], &made[3]);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([update(s1, json!({"lab/site.parent": s2.to_string()}))]),
    )
    .await;
    on_main(
        &w,
        &importer,
        json!([update(s1, json!({"lab/site.parent": s3.to_string()}))]),
    )
    .await;
    // s4 is below s1: it can not be the parent of s1.
    let cycle = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "conflict.resolve", "thing": s1.to_string(),
                    "path": "lab/site.parent", "take": "value", "value": s4.to_string()}]),
        )
        .await;
    assert_eq!(code(cycle), "tree.cycle");
}
