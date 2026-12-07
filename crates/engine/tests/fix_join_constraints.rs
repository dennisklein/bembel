//! The join writes a branch that moves unique values, keys, spans and edge
//! ends between records, and keeps the size of a new allocation.

mod fix_join_support;
mod p2_support;

use bembel_core::{BranchSel, ThingId};
use fix_join_support::{importer, join, main_spans, main_values, on_main, unique_of};
use p2_support::{World, lab, world};
use serde_json::{Value, json};
use sqlx::PgPool;

fn update(thing: &ThingId, set: Value) -> Value {
    json!({"op": "record.update", "thing": thing.to_string(), "set": set})
}

async fn thing_key(w: &World, thing: &ThingId) -> Option<String> {
    sqlx::query_scalar(
        "SELECT value FROM thing_key WHERE thing = $1 AND name = 'serial' AND active",
    )
    .bind(thing.uuid())
    .fetch_optional(&w.pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_branch_swaps_unique_values(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "owner").await;
    let made = on_main(
        &w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "x"}},
            {"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "y"}}
        ]),
    )
    .await;
    let (g1, g2) = (&made[0], &made[1]);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([
            update(g1, json!({"lab/group.name": "tmp"})),
            update(g2, json!({"lab/group.name": "x"})),
            update(g1, json!({"lab/group.name": "y"}))
        ]),
    )
    .await;
    join(&w, &lab(), &branch).await.unwrap();
    assert_eq!(main_values(&w, w.lab.id, g1).await["lab/group.name"], "y");
    assert_eq!(main_values(&w, w.lab.id, g2).await["lab/group.name"], "x");
    assert_eq!(
        unique_of(&w, "lab/group.name", g1).await.as_deref(),
        Some("y")
    );
    assert_eq!(
        unique_of(&w, "lab/group.name", g2).await.as_deref(),
        Some("x")
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_branch_swaps_landscape_keys(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "owner").await;
    let made = on_main(
        &w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/device",
             "set": {"lab/device.name": "d1", "lab/device.serial": "S1"}},
            {"op": "record.create", "kind": "lab/device",
             "set": {"lab/device.name": "d2", "lab/device.serial": "S2"}}
        ]),
    )
    .await;
    let (d1, d2) = (&made[0], &made[1]);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([
            update(d1, json!({"lab/device.serial": "S0"})),
            update(d2, json!({"lab/device.serial": "S1"})),
            update(d1, json!({"lab/device.serial": "S2"}))
        ]),
    )
    .await;
    join(&w, &lab(), &branch).await.unwrap();
    assert_eq!(thing_key(&w, d1).await.as_deref(), Some("S2"));
    assert_eq!(thing_key(&w, d2).await.as_deref(), Some("S1"));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_branch_reshuffles_a_rack(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "owner").await;
    let made = on_main(
        &w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/rack", "set": {"lab/rack.name": "r1", "lab/rack.height": 10}},
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d1"}},
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d2"}},
            {"op": "pool.allocate", "pool": "$0#front", "holder": "$1", "size": 2},
            {"op": "pool.allocate", "pool": "$0#front", "holder": "$2", "size": 2}
        ]),
    )
    .await;
    let (d1, d2) = (&made[1], &made[2]);
    assert_eq!(main_spans(&w, d1).await, [(1, 3)]);
    assert_eq!(main_spans(&w, d2).await, [(3, 5)]);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([
            update(d2, json!({"lab/device.position": 7})),
            update(d1, json!({"lab/device.position": 3})),
            update(d2, json!({"lab/device.position": 1}))
        ]),
    )
    .await;
    join(&w, &lab(), &branch).await.unwrap();
    assert_eq!(main_spans(&w, d1).await, [(3, 5)]);
    assert_eq!(main_spans(&w, d2).await, [(1, 3)]);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_branch_swaps_cable_ends(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "owner").await;
    let made = on_main(
        &w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "d"}},
            {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
            {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
            {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
            {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
            {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
            {"op": "edge.connect", "kind": "lab/cable", "a": "$1", "b": "$2"},
            {"op": "edge.connect", "kind": "lab/cable", "a": "$3", "b": "$4"}
        ]),
    )
    .await;
    let (p1, p3, spare) = (&made[1], &made[3], &made[5]);
    let (c1, c2) = (&made[6], &made[7]);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([
            update(c2, json!({"lab/cable.a": spare.to_string()})),
            update(c1, json!({"lab/cable.a": p3.to_string()})),
            update(c2, json!({"lab/cable.a": p1.to_string()}))
        ]),
    )
    .await;
    join(&w, &lab(), &branch).await.unwrap();
    assert_eq!(
        main_values(&w, w.lab.id, c1).await["lab/cable.a"],
        p3.to_string()
    );
    assert_eq!(
        main_values(&w, w.lab.id, c2).await["lab/cable.a"],
        p1.to_string()
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_join_keeps_the_size_of_a_new_allocation(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "owner").await;
    let made = on_main(
        &w,
        &importer,
        json!([
            {"op": "record.create", "kind": "lab/rack", "set": {"lab/rack.name": "r1", "lab/rack.height": 10}},
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "m"}},
            {"op": "pool.allocate", "pool": "$0#front", "holder": "$1", "size": 2}
        ]),
    )
    .await;
    let (rack, m) = (&made[0], &made[1]);
    assert_eq!(main_spans(&w, m).await, [(1, 3)]);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([{"op": "pool.allocate", "pool": format!("{rack}#front"),
                "holder": m.to_string(), "size": 4}]),
    )
    .await;
    join(&w, &lab(), &branch).await.unwrap();
    assert_eq!(main_spans(&w, m).await, [(3, 7)]);
    // The units of the device are taken on main.
    let n = on_main(
        &w,
        &importer,
        json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "n"}}]),
    )
    .await;
    let overlap = w
        .submit(
            &importer,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "pool.allocate", "pool": format!("{rack}#front"),
                    "holder": n[0].to_string(), "span": {"from": 5, "to": 6}}]),
        )
        .await
        .unwrap_err();
    assert_eq!(overlap.code.as_str(), "pool.overlap");
}
