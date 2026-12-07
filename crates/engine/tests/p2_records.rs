//! The record and edge commands of `commands.submit` against the database.

mod p2_support;

use std::sync::Arc;

use bembel_core::{BranchSel, Permission, ThingId};
use bembel_store::state;
use p2_support::{Grants, code, lab, net, things, world};
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_batch_creates_things_with_batch_references(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let result = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/rack", "set": {"lab/rack.name": "r1", "lab/rack.height": 42}},
                {"op": "record.create", "kind": "lab/device",
                 "set": {"lab/device.name": "cn-1", "lab/device.rack": "$0"}},
                {"op": "record.update", "thing": "$1", "set": {"lab/device.cores": 16}}
            ]),
        )
        .await
        .unwrap();
    let made = things(&result);
    assert_eq!(made.len(), 2);
    assert_eq!(result.events.len(), 3);
    assert_eq!(result.head, result.events[2].bembelseq);
    let seqs: Vec<i64> = result.events.iter().map(|e| e.bembelseq).collect();
    assert_eq!(seqs, [seqs[0], seqs[0] + 1, seqs[0] + 2]);
    let device = w.values(&w.lab, &branch, &made[1]).await;
    assert_eq!(device["lab/device.rack"], made[0].to_string());
    assert_eq!(device["lab/device.cores"], 16);
    assert_eq!(w.thing_state(&made[0]).await, "proposed");
    // Main does not see the branch.
    assert!(w.row(&w.lab, &BranchSel::Main, &made[1]).await.is_none());
    let row = w.row(&w.lab, &branch, &made[1]).await.unwrap();
    assert_eq!(row.lc_state.as_deref(), Some("planned"));
    assert_eq!(row.base, None);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn absent_fields_stay_and_null_is_refused(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([{"op": "record.create", "kind": "lab/device",
                    "set": {"lab/device.name": "cn-1", "lab/device.cores": 4, "lab/device.serial": "s-1"}}]),
        )
        .await;
    let device = made[0].to_string();
    w.lab_ok(
        &branch,
        json!([{"op": "record.update", "thing": device, "set": {"lab/device.cores": 8}}]),
    )
    .await;
    let values = w.values(&w.lab, &branch, &made[0]).await;
    assert_eq!(values["lab/device.serial"], "s-1");
    assert_eq!(values["lab/device.cores"], 8);

    let null = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": device, "set": {"lab/device.serial": null}}]),
        )
        .await
        .unwrap_err();
    assert_eq!(null.code.as_str(), "validation.failed");
    assert_eq!(null.extra["command_index"], 0);

    w.lab_ok(
        &branch,
        json!([{"op": "record.update", "thing": device, "unset": ["lab/device.serial"]}]),
    )
    .await;
    let values = w.values(&w.lab, &branch, &made[0]).await;
    assert!(values.get("lab/device.serial").is_none());
    assert_eq!(values["lab/device.cores"], 8);

    let required = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": device, "unset": ["lab/device.name"]}]),
        )
        .await;
    assert_eq!(code(required), "validation.failed");
    let bad = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": device, "set": {"lab/device.cores": 0}}]),
        )
        .await;
    assert_eq!(code(bad), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn an_update_to_the_same_state_writes_nothing(pool: PgPool) {
    let w = world(pool).await;
    let service = w.service("importer", &["lab/device"]).await;
    let made = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/device",
                    "set": {"lab/device.name": "cn-1", "lab/device.cores": 4}}]),
        )
        .await
        .unwrap();
    let device = things(&made)[0].clone();
    let branch = w.branch(&w.lab, &w.person).await;
    let head = w.last_seq(&w.lab).await;
    // A repeat import sets the values that the record has.
    let same = json!([{"op": "record.update", "thing": device.to_string(),
                       "set": {"lab/device.name": "cn-1", "lab/device.cores": 4}}]);
    let result = w.submit(&w.person, &lab(), &branch, same).await.unwrap();
    assert!(result.events.is_empty());
    assert_eq!(w.last_seq(&w.lab).await, head);
    // The branch has no overlay row: it sees the row of main.
    let BranchSel::Id(id) = &branch else {
        unreachable!("a branch")
    };
    assert_ne!(
        w.row(&w.lab, &branch, &device).await.unwrap().branch,
        id.uuid()
    );
    let diff = w
        .engine
        .branch_diff(&w.person, &lab(), &branch, Default::default())
        .await
        .unwrap();
    assert!(diff.items.is_empty(), "{:?}", diff.items);

    // A real change still writes.
    let other = json!([{"op": "record.update", "thing": device.to_string(),
                        "set": {"lab/device.name": "cn-1", "lab/device.cores": 8}}]);
    let result = w.submit(&w.person, &lab(), &branch, other).await.unwrap();
    assert_eq!(result.events.len(), 1);
    let diff = w
        .engine
        .branch_diff(&w.person, &lab(), &branch, Default::default())
        .await
        .unwrap();
    assert_eq!(diff.items.len(), 1);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_record_that_leaves_the_token_states_loses_its_tokens(pool: PgPool) {
    let w = world(pool).await;
    let service = w.service("chef", &["lab/device"]).await;
    let space = lab();
    let submit = |commands| w.submit(&service, &space, &BranchSel::Main, commands);
    let made = submit(json!([
        {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "cn-1"}},
        {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "cn-2"}}
    ]))
    .await
    .unwrap();
    let (direct, joined) = (things(&made)[0].clone(), things(&made)[1].clone());
    for device in [&direct, &joined] {
        let id = device.to_string();
        submit(json!([{"op": "record.set-state", "thing": id, "state": "active"}]))
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO token (id, subject, kind, hash, scopes, record, expires_at) \
             VALUES ($1, $2, 'service', $3, '{read,observe}', $4, now() + interval '1 day')",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(service.subject.uuid())
        .bind(id.as_bytes())
        .bind(&id)
        .execute(&w.pool)
        .await
        .unwrap();
    }
    let revoked = |device: &ThingId| {
        let id = device.to_string();
        let pool = w.pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT revoked_at IS NOT NULL FROM token WHERE record = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    // A change in a usable state keeps the token.
    submit(json!([{"op": "record.update", "thing": direct.to_string(),
                   "set": {"lab/device.cores": 8}}]))
    .await
    .unwrap();
    assert!(!revoked(&direct).await);
    // The state leaves the token states on main: the token stops.
    // The thing itself stays.
    submit(json!([{"op": "record.set-state", "thing": direct.to_string(), "state": "retired"}]))
        .await
        .unwrap();
    assert!(revoked(&direct).await);
    assert_eq!(w.thing_state(&direct).await, "active");

    // A branch that moves the state does not touch main; its join does.
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([{"op": "record.set-state", "thing": joined.to_string(), "state": "retired"}]),
    )
    .await;
    assert!(!revoked(&joined).await);
    sqlx::query(
        "UPDATE space SET settings = settings || '{\"join_policy\": \"owner\"}' WHERE id = $1",
    )
    .bind(w.lab.id)
    .execute(&w.pool)
    .await
    .unwrap();
    let forecast = w.engine.forecast(&w.person, &lab(), &branch).await.unwrap();
    let request = bembel_core::dto::branches::JoinRequest {
        forecast_hash: forecast.hash,
    };
    w.engine
        .join(&w.person, &lab(), &branch, request)
        .await
        .unwrap();
    assert!(revoked(&joined).await);
}

/// A host whose life cycle has a maintenance state.
const HOST: &str = "
word: kind
name: lab/host
description: A host that a configuration team runs.
fields:
  name: {type: string}
life_cycle:
  states: [planned, provisioning, active, maintenance, retired]
  initial: planned
  transitions:
    planned: [provisioning]
    provisioning: [active]
    active: [maintenance, retired]
    maintenance: [active, retired]
";

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_host_in_maintenance_keeps_its_tokens(pool: PgPool) {
    let w = world(pool).await;
    w.seed_words(&lab(), &[HOST]).await;
    let service = w.service("chef", &["lab/host"]).await;
    let space = lab();
    let submit = |commands| w.submit(&service, &space, &BranchSel::Main, commands);
    let made = submit(json!([
        {"op": "record.create", "kind": "lab/host", "set": {"lab/host.name": "web-1"}}
    ]))
    .await
    .unwrap();
    let host = things(&made)[0].to_string();
    let set_state =
        |state: &str| json!([{"op": "record.set-state", "thing": host.clone(), "state": state}]);
    submit(set_state("provisioning")).await.unwrap();
    sqlx::query(
        "INSERT INTO token (id, subject, kind, hash, scopes, record, expires_at) \
         VALUES ($1, $2, 'service', $3, '{read,observe}', $4, now() + interval '1 day')",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(service.subject.uuid())
    .bind(host.as_bytes())
    .bind(&host)
    .execute(&w.pool)
    .await
    .unwrap();
    let revoked = || async {
        sqlx::query_scalar::<_, bool>("SELECT revoked_at IS NOT NULL FROM token WHERE record = $1")
            .bind(&host)
            .fetch_one(&w.pool)
            .await
            .unwrap()
    };

    // The host goes into maintenance and back: its configuration runs go
    // on, so the token stays.
    for state in ["active", "maintenance", "active", "maintenance"] {
        submit(set_state(state)).await.unwrap();
        assert!(!revoked().await, "{state}");
    }
    // The host retires: the token stops.
    submit(set_state("retired")).await.unwrap();
    assert!(revoked().await);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn sketches_and_estimates(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([{"op": "record.create", "kind": "lab/device", "sketch": true,
                    "set": {"lab/device.cores": 4}, "estimate": ["lab/device.cores"]}]),
        )
        .await;
    let device = made[0].to_string();
    let row = w.row(&w.lab, &branch, &made[0]).await.unwrap();
    assert!(row.sketch);
    assert_eq!(row.estimates, ["lab/device.cores"]);
    let missing = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": device, "sketch": false}]),
        )
        .await;
    assert_eq!(code(missing), "validation.failed");
    w.lab_ok(
        &branch,
        json!([{"op": "record.update", "thing": device, "sketch": false,
                "set": {"lab/device.name": "cn-1"}, "final": ["lab/device.cores"]}]),
    )
    .await;
    let row = w.row(&w.lab, &branch, &made[0]).await.unwrap();
    assert!(!row.sketch);
    assert!(row.estimates.is_empty());
    let again = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": device, "sketch": true}]),
        )
        .await;
    assert_eq!(code(again), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn unknown_words_and_references(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let kind = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/nothing"}]),
        )
        .await;
    assert_eq!(code(kind), "word.unknown");
    let field = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/site", "set": {"lab/other.name": "x"}}]),
        )
        .await;
    assert_eq!(code(field), "word.unknown");

    let ghost: ThingId = "dc1/lab:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W".parse().unwrap();
    let missing = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/device",
                    "set": {"lab/device.name": "cn-1", "lab/device.rack": ghost.to_string()}}]),
        )
        .await
        .unwrap_err();
    assert_eq!(missing.code.as_str(), "ref.unknown");
    assert_eq!(missing.extra["pointer"], "/commands/0/set/lab~1device.rack");

    let site = w
        .lab_ok(
            &branch,
            json!([{"op": "record.create", "kind": "lab/site"}]),
        )
        .await;
    let wrong_kind = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/device",
                    "set": {"lab/device.name": "cn-1", "lab/device.rack": site[0].to_string()}}]),
        )
        .await;
    assert_eq!(code(wrong_kind), "ref.unknown");

    // A thing that another branch proposes is not visible.
    let other = w.branch(&w.lab, &w.person).await;
    let hidden = w
        .submit(
            &w.person,
            &lab(),
            &other,
            json!([{"op": "record.update", "thing": site[0].to_string(), "set": {"lab/site.name": "x"}}]),
        )
        .await;
    assert_eq!(code(hidden), "ref.unknown");
    let forward = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}}]),
        )
        .await;
    assert_eq!(code(forward), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn expect_seq_guards_a_changed_record(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let result = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/site"}]),
        )
        .await
        .unwrap();
    let site = things(&result)[0].to_string();
    let seq = result.head;
    w.lab_ok(
        &branch,
        json!([{"op": "record.update", "thing": site, "set": {"lab/site.name": "a"}, "expect_seq": seq}]),
    )
    .await;
    let stale = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": site, "set": {"lab/site.name": "b"}, "expect_seq": seq}]),
        )
        .await
        .unwrap_err();
    assert_eq!(stale.code.as_str(), "record.changed");
    assert_eq!(stale.status, 409);
    assert_eq!(stale.extra["seq"], seq + 1);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn keys_and_unique_values(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let two = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a", "lab/device.serial": "S1"}},
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "b", "lab/device.serial": "S1"}}
            ]),
        )
        .await
        .unwrap_err();
    assert_eq!(two.code.as_str(), "key.taken");
    assert_eq!(two.extra["command_index"], 1);
    let groups = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "g"}},
                {"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "g"}}
            ]),
        )
        .await;
    assert_eq!(code(groups), "key.taken");

    // A key of main blocks a branch; the database guards main.
    let service = w.service("importer", &["lab/device", "lab/group"]).await;
    w.submit(
        &service,
        &lab(),
        &BranchSel::Main,
        json!([
            {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "m", "lab/device.serial": "S2"}},
            {"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "main"}}
        ]),
    )
    .await
    .unwrap();
    let taken = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "b", "lab/device.serial": "S2"}}]),
        )
        .await;
    assert_eq!(code(taken), "key.taken");
    let unique = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "main"}}]),
        )
        .await;
    assert_eq!(code(unique), "key.taken");
    let on_main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "n", "lab/device.serial": "S2"}}]),
        )
        .await
        .unwrap_err();
    assert_eq!(on_main.code.as_str(), "key.taken");
    assert_eq!(on_main.extra["constraint"], "thing_key_unique");
    let unique_main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "main"}}]),
        )
        .await;
    assert_eq!(code(unique_main), "key.taken");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn life_cycle_steps(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}}]),
        )
        .await;
    let device = made[0].to_string();
    let result = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.set-state", "thing": device, "state": "active"}]),
        )
        .await
        .unwrap();
    assert_eq!(result.events[0].etype, "bembel.record.state-changed");
    assert_eq!(result.events[0].data["from"], "planned");
    let back = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.set-state", "thing": device, "state": "planned"}]),
        )
        .await
        .unwrap_err();
    assert_eq!(back.code.as_str(), "lifecycle.transition");
    assert_eq!(back.status, 422);
    let unknown = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.set-state", "thing": device, "state": "lost"}]),
        )
        .await;
    assert_eq!(code(unknown), "validation.failed");
    let start = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "b"}, "state": "lost"}]),
        )
        .await;
    assert_eq!(code(start), "validation.failed");
    let none = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/site"},
                   {"op": "record.set-state", "thing": "$0", "state": "active"}]),
        )
        .await;
    assert_eq!(code(none), "validation.failed");
    let row = w.row(&w.lab, &branch, &made[0]).await.unwrap();
    assert_eq!(row.lc_state.as_deref(), Some("active"));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn trees_refuse_cycles(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "top"}},
                {"op": "record.create", "kind": "lab/site", "set": {"lab/site.parent": "$0"}},
                {"op": "record.create", "kind": "lab/site", "set": {"lab/site.parent": "$1"}}
            ]),
        )
        .await;
    let cycle = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": made[0].to_string(),
                    "set": {"lab/site.parent": made[2].to_string()}}]),
        )
        .await
        .unwrap_err();
    assert_eq!(cycle.code.as_str(), "tree.cycle");
    let own = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": made[1].to_string(),
                    "set": {"lab/site.parent": made[1].to_string()}}]),
        )
        .await;
    assert_eq!(code(own), "tree.cycle");

    // A chain of 32 sites is the limit.
    let mut commands = vec![json!({"op": "record.create", "kind": "lab/site"})];
    for n in 0..31 {
        commands.push(json!({"op": "record.create", "kind": "lab/site", "set": {"lab/site.parent": format!("${n}")}}));
    }
    w.lab_ok(&branch, json!(commands)).await;
    commands.push(
        json!({"op": "record.create", "kind": "lab/site", "set": {"lab/site.parent": "$31"}}),
    );
    let deep = w.submit(&w.person, &lab(), &branch, json!(commands)).await;
    assert_eq!(code(deep), "tree.cycle");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn edges_keep_their_end_limits(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}},
                {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
                {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
                {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
                {"op": "edge.connect", "kind": "lab/cable", "a": "$1", "b": "$2", "set": {"lab/cable.length": 3}}
            ]),
        )
        .await;
    let (p1, p2, p3, cable) = (&made[1], &made[2], &made[3], &made[4]);
    let values = w.values(&w.lab, &branch, cable).await;
    assert_eq!(values["lab/cable.a"], p1.to_string());
    assert_eq!(values["lab/cable.length"], 3);
    let full = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "edge.connect", "kind": "lab/cable", "a": p3.to_string(), "b": p2.to_string()}]),
        )
        .await
        .unwrap_err();
    assert_eq!(full.code.as_str(), "graph.end-full");
    assert_eq!(full.status, 409);
    let not_edge = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "edge.connect", "kind": "lab/port", "a": p3.to_string(), "b": p2.to_string()}]),
        )
        .await;
    assert_eq!(code(not_edge), "validation.failed");

    // After a disconnect the port is free again.
    let result = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([
                {"op": "edge.disconnect", "edge": cable.to_string()},
                {"op": "edge.connect", "kind": "lab/cable", "a": p3.to_string(), "b": p2.to_string()}
            ]),
        )
        .await
        .unwrap();
    assert_eq!(result.events[0].etype, "bembel.record.retired");
    assert_eq!(w.thing_state(cable).await, "discarded");

    // On main the unique index of the edge ends guards a port.
    let service = w
        .service("importer", &["lab/device", "lab/port", "lab/cable"])
        .await;
    let main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "m"}},
                {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
                {"op": "record.create", "kind": "lab/port", "set": {"lab/port.device": "$0"}},
                {"op": "edge.connect", "kind": "lab/cable", "a": "$1", "b": "$2"}
            ]),
        )
        .await
        .unwrap();
    let ports = things(&main);
    let twice = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "edge.connect", "kind": "lab/cable", "a": ports[2].to_string(), "b": ports[1].to_string()}]),
        )
        .await
        .unwrap_err();
    assert_eq!(twice.code.as_str(), "graph.end-full");
    assert_eq!(twice.extra["constraint"], "edge_end_single");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn memberships_have_no_limit(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}},
                {"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "g1"}},
                {"op": "record.create", "kind": "lab/group", "set": {"lab/group.name": "g2"}},
                {"op": "edge.connect", "kind": "lab/member", "a": "$0", "b": "$1", "set": {"lab/member.role": "x"}},
                {"op": "edge.connect", "kind": "lab/member", "a": "$0", "b": "$2"},
                {"op": "edge.connect", "kind": "lab/member", "a": "$0", "b": "$1"}
            ]),
        )
        .await;
    assert_eq!(made.len(), 6);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn templates_add_child_records(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([{"op": "record.create", "kind": "lab/device", "template": "lab/server",
                    "set": {"lab/device.name": "gpu-1"}}]),
        )
        .await;
    assert_eq!(made.len(), 3);
    let device = w.values(&w.lab, &branch, &made[0]).await;
    assert_eq!(device["lab/device.cores"], 8);
    assert_eq!(device["lab/device.name"], "gpu-1");
    let port = w.values(&w.lab, &branch, &made[2]).await;
    assert_eq!(port["lab/port.device"], made[0].to_string());
    assert_eq!(port["lab/port.name"], "eth1");
    let wrong = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/site", "template": "lab/server"}]),
        )
        .await;
    assert_eq!(code(wrong), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn retire_and_delete(pool: PgPool) {
    let w = world(pool).await;
    let service = w.service("importer", &["lab/device", "lab/site"]).await;
    let main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "m", "lab/device.serial": "K"}},
                {"op": "record.create", "kind": "lab/site"}
            ]),
        )
        .await
        .unwrap();
    let kept = things(&main);
    assert_eq!(w.thing_state(&kept[0]).await, "active");
    let branch = w.branch(&w.lab, &w.person).await;
    let device = kept[0].to_string();
    let wrong = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.delete", "thing": device}]),
        )
        .await;
    assert_eq!(code(wrong), "validation.failed");
    w.lab_ok(
        &branch,
        json!([{"op": "record.update", "thing": device, "set": {"lab/device.cores": 2}},
               {"op": "record.retire", "thing": device}]),
    )
    .await;
    let tomb = w.row(&w.lab, &branch, &kept[0]).await.unwrap();
    assert!(tomb.deleted);
    assert_eq!(tomb.base.as_ref().unwrap()["lab/device.name"], "m");
    assert!(w.row(&w.lab, &BranchSel::Main, &kept[0]).await.is_some());
    let gone = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.update", "thing": device, "set": {"lab/device.cores": 3}}]),
        )
        .await;
    assert_eq!(code(gone), "ref.unknown");

    // A proposed thing goes with record.delete.
    let made = w
        .lab_ok(
            &branch,
            json!([{"op": "record.create", "kind": "lab/site"}]),
        )
        .await;
    let proposed = made[0].to_string();
    let retire = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.retire", "thing": proposed}]),
        )
        .await;
    assert_eq!(code(retire), "validation.failed");
    w.lab_ok(&branch, json!([{"op": "record.delete", "thing": proposed}]))
        .await;
    assert!(w.row(&w.lab, &branch, &made[0]).await.is_none());
    assert_eq!(w.thing_state(&made[0]).await, "discarded");

    // On main a retire removes the record and frees the key.
    w.submit(
        &service,
        &lab(),
        &BranchSel::Main,
        json!([{"op": "record.retire", "thing": device},
               {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "n", "lab/device.serial": "K"}}]),
    )
    .await
    .unwrap();
    assert!(w.row(&w.lab, &BranchSel::Main, &kept[0]).await.is_none());
    assert_eq!(w.thing_state(&kept[0]).await, "retired");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn facets_add_fields_of_another_space(pool: PgPool) {
    let w = world(pool).await;
    let service = w.service("importer", &["lab/device"]).await;
    let main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "m"}}]),
        )
        .await
        .unwrap();
    let device = things(&main)[0].clone();
    let branch = w.branch(&w.net, &w.person).await;
    let result = w
        .submit(
            &w.person,
            &net(),
            &branch,
            json!([{"op": "record.create", "thing": device.to_string(),
                    "set": {"net/mgmt.vlan": 7, "net/mgmt.secret": "x"}}]),
        )
        .await
        .unwrap();
    assert_eq!(result.events[0].data["home"], false);
    let row = w.row(&w.net, &branch, &device).await.unwrap();
    assert!(!row.is_home);
    assert_eq!(row.vals["net/mgmt.vlan"], 7);
    let twice = w
        .submit(
            &w.person,
            &net(),
            &branch,
            json!([{"op": "record.create", "thing": device.to_string()}]),
        )
        .await;
    assert_eq!(code(twice), "validation.failed");
    let own_field = w
        .submit(
            &w.person,
            &net(),
            &branch,
            json!([{"op": "record.update", "thing": device.to_string(), "set": {"lab/device.name": "x"}}]),
        )
        .await;
    assert_eq!(code(own_field), "word.unknown");
    let retire = w
        .submit(
            &w.person,
            &net(),
            &branch,
            json!([{"op": "record.retire", "thing": device.to_string()}]),
        )
        .await;
    assert_eq!(code(retire), "validation.failed");
    let home = w
        .submit(
            &w.person,
            &lab(),
            &w.branch(&w.lab, &w.person).await,
            json!([{"op": "record.create", "thing": device.to_string()}]),
        )
        .await;
    assert_eq!(code(home), "validation.failed");
    w.submit(
        &w.person,
        &net(),
        &branch,
        json!([{"op": "record.delete", "thing": device.to_string()}]),
    )
    .await
    .unwrap();
    assert!(w.row(&w.net, &branch, &device).await.is_none());
    assert_eq!(w.thing_state(&device).await, "active");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn adopt_takes_the_observed_value(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a"}}]),
        )
        .await;
    let device = made[0].to_string();
    let none = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.adopt", "thing": device, "field": "lab/device.os"}]),
        )
        .await;
    assert_eq!(code(none), "validation.failed");
    sqlx::query(
        "INSERT INTO observed_value (space, thing, field, source, value, as_of, received_at) \
         VALUES ($1, $2, 'lab/device.os', 'ansible', '\"rocky-9\"', now(), now())",
    )
    .bind(w.lab.id)
    .bind(made[0].uuid())
    .execute(&w.pool)
    .await
    .unwrap();
    let result = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.adopt", "thing": device, "field": "lab/device.os"}]),
        )
        .await
        .unwrap();
    assert_eq!(result.events[0].data["adopted"]["source"], "ansible");
    let values = w.values(&w.lab, &branch, &made[0]).await;
    assert_eq!(values["lab/device.os"], "rocky-9");
    let intended = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.adopt", "thing": device, "field": "lab/device.name"}]),
        )
        .await;
    assert_eq!(code(intended), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_dry_run_writes_nothing(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let before = w.last_seq(&w.lab).await;
    let result = w
        .dry_run(
            &w.person,
            &lab(),
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/domain"},
                {"op": "record.create", "kind": "lab/vlan", "set": {"lab/vlan.domain": "$0"}},
                {"op": "pool.allocate", "pool": "$0", "holder": "$1", "size": 1}
            ]),
        )
        .await
        .unwrap();
    assert_eq!(result.events.len(), 3);
    assert_eq!(result.head, before + 3);
    assert_eq!(w.last_seq(&w.lab).await, before);
    let made = things(&result);
    let mut conn = w.conn().await;
    assert!(
        state::thing(&mut conn, made[0].uuid())
            .await
            .unwrap()
            .is_none()
    );
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM record WHERE space = $1), \
                (SELECT count(*) FROM pool_span WHERE space = $1), \
                (SELECT count(*) FROM hold WHERE space = $1)",
    )
    .bind(w.lab.id)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_writer_rules_of_a_branch(pool: PgPool) {
    let w = world(pool).await;
    let create = json!([{"op": "record.create", "kind": "lab/site"}]);

    let closed = w.branch(&w.lab, &w.person).await;
    let BranchSel::Id(id) = &closed else {
        panic!("a branch")
    };
    sqlx::query("UPDATE branch SET state = 'closed' WHERE id = $1")
        .bind(id.uuid())
        .execute(&w.pool)
        .await
        .unwrap();
    let not_open = w
        .submit(&w.person, &lab(), &closed, create.clone())
        .await
        .unwrap_err();
    assert_eq!(not_open.code.as_str(), "branch.not-open");
    assert_eq!(not_open.status, 409);

    // A command on a branch in review opens it again.
    let review = w.branch(&w.lab, &w.person).await;
    let BranchSel::Id(review_id) = &review else {
        panic!("a branch")
    };
    sqlx::query("UPDATE branch SET state = 'review' WHERE id = $1")
        .bind(review_id.uuid())
        .execute(&w.pool)
        .await
        .unwrap();
    w.lab_ok(&review, create.clone()).await;
    let mut conn = w.conn().await;
    let row = state::branch(&mut conn, review_id.uuid())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "open");
    assert_eq!(row.head_seq, w.last_seq(&w.lab).await);

    let private = w.branch_with(&w.lab, &w.person, None, "private").await;
    let hidden = w.submit(&w.other, &lab(), &private, create.clone()).await;
    assert_eq!(code(hidden), "not-found");
    w.lab_ok(&private, create.clone()).await;

    let agent = w.agent(&w.person).await;
    let foreign = w.submit(&agent, &lab(), &review, create.clone()).await;
    assert_eq!(code(foreign), "permission.denied");
    let own = w.branch(&w.lab, &agent).await;
    w.submit(&agent, &lab(), &own, create.clone())
        .await
        .unwrap();

    let missing = w
        .submit(
            &w.person,
            &lab(),
            &BranchSel::Id(bembel_core::BranchId::from_uuid(uuid::Uuid::new_v4())),
            create,
        )
        .await;
    assert_eq!(code(missing), "not-found");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn each_command_needs_its_permission(pool: PgPool) {
    let mut w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let commands = json!([
        {"op": "record.create", "kind": "lab/site"},
        {"op": "word.publish", "name": "lab/site", "published": true}
    ]);
    w.engine = w.engine.clone().with_access(Arc::new(Grants(vec![])));
    let unseen = w.submit(&w.person, &lab(), &branch, commands.clone()).await;
    assert_eq!(code(unseen), "not-found");
    w.engine = w
        .engine
        .clone()
        .with_access(Arc::new(Grants(vec![Permission::SpaceRead])));
    let no_write = w
        .submit(&w.person, &lab(), &branch, commands.clone())
        .await
        .unwrap_err();
    assert_eq!(no_write.code.as_str(), "permission.denied");
    assert_eq!(no_write.extra["command_index"], 0);
    w.engine = w.engine.clone().with_access(Arc::new(Grants(vec![
        Permission::SpaceRead,
        Permission::BranchWrite,
    ])));
    let no_words = w
        .submit(&w.person, &lab(), &branch, commands)
        .await
        .unwrap_err();
    assert_eq!(no_words.code.as_str(), "permission.denied");
    assert_eq!(no_words.extra["command_index"], 1);
    let main = w
        .submit(
            &w.person,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/site"}]),
        )
        .await;
    assert_eq!(code(main), "permission.denied");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn commands_on_main_need_the_direct_main_policy(pool: PgPool) {
    let w = world(pool).await;
    let create = json!([{"op": "record.create", "kind": "lab/site"}]);
    let person = w
        .submit(&w.person, &lab(), &BranchSel::Main, create.clone())
        .await;
    assert_eq!(code(person), "permission.denied");
    let service = w.service("importer", &["lab/device"]).await;
    let other_kind = w
        .submit(&service, &lab(), &BranchSel::Main, create)
        .await
        .unwrap_err();
    assert_eq!(other_kind.code.as_str(), "permission.denied");
    assert_eq!(other_kind.extra["command_index"], 0);
    let result = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "m"}}]),
        )
        .await
        .unwrap();
    assert_eq!(result.events[0].bembelbranch, "main");
    let outbox: Vec<(i64, serde_json::Value)> =
        sqlx::query_as("SELECT seq, event FROM outbox WHERE space = $1")
            .bind(w.lab.id)
            .fetch_all(&w.pool)
            .await
            .unwrap();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].0, result.head);
    assert_eq!(outbox[0].1["type"], "bembel.record.created");
    let conflict = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "conflict.resolve", "thing": things(&result)[0].to_string(),
                    "path": "lab/device.name", "take": "ours"}]),
        )
        .await;
    assert_eq!(code(conflict), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_get_redacted_values(pool: PgPool) {
    let w = world(pool).await;
    let agent = w.agent(&w.person).await;
    let branch = w.branch(&w.lab, &agent).await;
    let result = w
        .submit(
            &agent,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/device",
                    "set": {"lab/device.name": "a", "lab/device.token": "vault://kv/a"}}]),
        )
        .await
        .unwrap();
    assert_eq!(
        result.events[0].data["set"]["lab/device.token"],
        "[redacted]"
    );
    assert_eq!(result.events[0].data["set"]["lab/device.name"], "a");
    let values = w.values(&w.lab, &branch, &things(&result)[0]).await;
    assert_eq!(values["lab/device.token"], "vault://kv/a");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_get_redacted_diffs_and_forecasts(pool: PgPool) {
    let w = world(pool).await;
    let service = w.service("importer", &["lab/device"]).await;
    let made = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/device",
                    "set": {"lab/device.name": "a", "lab/device.token": "vault://kv/a"}}]),
        )
        .await
        .unwrap();
    let device = things(&made)[0].to_string();
    let agent = w.agent(&w.person).await;
    let branch = w.branch(&w.lab, &agent).await;
    // The branch and main both change the token: a conflict.
    w.submit(
        &agent,
        &lab(),
        &branch,
        json!([
            {"op": "record.update", "thing": device, "set": {"lab/device.token": "vault://kv/b"}},
            {"op": "record.create", "kind": "lab/device",
             "set": {"lab/device.name": "n", "lab/device.token": "vault://kv/n"}}
        ]),
    )
    .await
    .unwrap();
    w.submit(
        &service,
        &lab(),
        &BranchSel::Main,
        json!([{"op": "record.update", "thing": device, "set": {"lab/device.token": "vault://kv/c"}}]),
    )
    .await
    .unwrap();

    let token = "lab/device.token";
    let space = lab();
    let diff = |actor| {
        w.engine
            .branch_diff(actor, &space, &branch, Default::default())
    };
    let shown = serde_json::to_value(diff(&agent).await.unwrap().items).unwrap();
    let real = serde_json::to_value(diff(&w.person).await.unwrap().items).unwrap();
    let changed = |items: &serde_json::Value| {
        items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["thing"] == device)
            .cloned()
            .unwrap()
    };
    for side in ["base", "ours", "theirs"] {
        assert_eq!(changed(&shown)[side][token], "[redacted]", "{side}");
        assert_eq!(changed(&shown)[side]["lab/device.name"], "a", "{side}");
    }
    assert_eq!(changed(&real)["base"][token], "vault://kv/a");
    assert_eq!(changed(&real)["ours"][token], "vault://kv/b");
    assert_eq!(changed(&real)["theirs"][token], "vault://kv/c");
    assert!(!shown.to_string().contains("vault://"), "{shown}");

    let shown = w.engine.forecast(&agent, &lab(), &branch).await.unwrap();
    let conflict = shown
        .result
        .conflicts
        .iter()
        .find(|c| c.path.as_deref() == Some(token))
        .expect("a conflict on the token");
    for side in [&conflict.base, &conflict.ours, &conflict.theirs] {
        assert_eq!(side.as_ref().unwrap(), "[redacted]");
    }
    let text = serde_json::to_string(&shown.result).unwrap();
    assert!(!text.contains("vault://"), "{text}");
    assert!(
        shown
            .result
            .records
            .iter()
            .any(|r| r.values.get(&token.parse().unwrap()) == Some(&json!("[redacted]")))
    );
    // A person gets the real values; the hash is the same for both.
    let real = w.engine.forecast(&w.person, &lab(), &branch).await.unwrap();
    assert!(
        serde_json::to_string(&real.result)
            .unwrap()
            .contains("vault://kv/b")
    );
    assert_ne!(real.hash, shown.hash);
}

/// A rule whose check fails with the token in the error text.
const TOKEN_RULE: &str = "
word: rule
name: lab/token-known
description: The token of a device is a known one.
on: lab/device
check: \"{'vault://kv/known': true}[self.device.token]\"
level: warning
message: 'Device {device.name} has the token {device.token}.'
";

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_get_redacted_finding_messages_in_forecasts(pool: PgPool) {
    let mut w = world(pool).await;
    // The CEL rules of a new engine.
    let cel = bembel_engine::Engine::new(w.pool.clone(), Default::default(), Default::default());
    w.engine = w.engine.clone().with_rules(cel.rules);
    w.seed_words(&lab(), &[TOKEN_RULE]).await;
    let agent = w.agent(&w.person).await;
    let branch = w.branch(&w.lab, &agent).await;
    w.submit(
        &agent,
        &lab(),
        &branch,
        json!([{"op": "record.create", "kind": "lab/device",
                "set": {"lab/device.name": "n", "lab/device.token": "vault://kv/secret"}}]),
    )
    .await
    .unwrap();

    let real = w.engine.forecast(&w.person, &lab(), &branch).await.unwrap();
    let messages = |forecast: &bembel_core::Forecast| -> Vec<String> {
        forecast
            .result
            .findings
            .new
            .iter()
            .map(|f| f.message.clone())
            .collect()
    };
    let error = messages(&real)
        .into_iter()
        .find(|m| m.contains("vault://kv/secret"))
        .unwrap_or_else(|| panic!("an error text with the token: {:?}", messages(&real)));
    assert!(error.contains("lab/token-known"), "{error}");

    let shown = w.engine.forecast(&agent, &lab(), &branch).await.unwrap();
    let text = serde_json::to_string(&shown.result).unwrap();
    assert!(!text.contains("vault://kv/secret"), "{text}");
    assert!(
        messages(&shown).iter().any(|m| m.contains("[redacted]")),
        "{:?}",
        messages(&shown)
    );
    assert_eq!(messages(&shown).len(), messages(&real).len());
    assert_ne!(real.hash, shown.hash);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_get_redacted_finding_messages_in_lists_and_answers(pool: PgPool) {
    use bembel_core::dto::rules::FindingsQuery;
    let mut w = world(pool).await;
    let cel = bembel_engine::Engine::new(w.pool.clone(), Default::default(), Default::default());
    w.engine = w.engine.clone().with_rules(cel.rules);
    w.seed_words(&lab(), &[TOKEN_RULE]).await;
    let agent = w.agent(&w.person).await;
    let branch = w.branch(&w.lab, &agent).await;
    let create = |token: &str| {
        json!([{"op": "record.create", "kind": "lab/device",
                "set": {"lab/device.name": "n", "lab/device.token": token}}])
    };
    let messages = |findings: &[bembel_core::record::Finding]| -> Vec<String> {
        findings.iter().map(|f| f.message.clone()).collect()
    };

    // The answer of a command of an agent.
    let answer = w
        .submit(&agent, &lab(), &branch, create("vault://kv/secret"))
        .await
        .unwrap();
    let shown = messages(&answer.findings.added);
    assert!(
        shown
            .iter()
            .any(|m| m.contains("lab/token-known") && m.contains("[redacted]")),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|m| m.contains("vault://kv/secret")),
        "{shown:?}"
    );

    // `findings.list` of the branch: the person sees the value; the agent
    // does not.
    let query = FindingsQuery {
        branch: Some(branch),
        ..FindingsQuery::default()
    };
    let real = w
        .engine
        .findings_list(&w.person, &lab(), &query)
        .await
        .unwrap();
    assert!(
        messages(&real.items)
            .iter()
            .any(|m| m.contains("vault://kv/secret")),
        "{:?}",
        messages(&real.items)
    );
    let page = w
        .engine
        .findings_list(&agent, &lab(), &query)
        .await
        .unwrap();
    let listed = messages(&page.items);
    assert_eq!(listed.len(), real.items.len());
    assert!(
        !listed.iter().any(|m| m.contains("vault://kv/secret")),
        "{listed:?}"
    );
    assert!(
        listed.iter().any(|m| m.contains("[redacted]")),
        "{listed:?}"
    );

    // A person gets the value in the answer of a command.
    let mine = w.branch(&w.lab, &w.person).await;
    let answer = w
        .submit(&w.person, &lab(), &mine, create("vault://kv/other"))
        .await
        .unwrap();
    assert!(
        messages(&answer.findings.added)
            .iter()
            .any(|m| m.contains("vault://kv/other")),
        "{:?}",
        messages(&answer.findings.added)
    );
}

const PORT_TOKEN_RULE: &str = "
word: rule
name: lab/port-token
description: The device of a port has a known token.
on: lab/port
check: \"{'vault://kv/known': true}[ref(self, 'port.device').device.token]\"
level: warning
message: 'Port {port.name} has a device with an unknown token.'
";

const PORT_READY: &str = "
word: profile
name: lab/port-ready
description: A port whose device has a known token.
applies_to: [lab/port]
rules: [lab/port-token]
";

/// A rule error can quote a value of a related record. An agent gets the
/// rule key and `[redacted]` for the error text.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_get_no_related_values_in_rule_errors(pool: PgPool) {
    use bembel_core::Context;
    use bembel_core::dto::rules::FindingsQuery;
    use bembel_core::record::Finding;
    let mut w = world(pool).await;
    let cel = bembel_engine::Engine::new(w.pool.clone(), Default::default(), Default::default());
    w.engine = w.engine.clone().with_rules(cel.rules);
    w.seed_words(&lab(), &[PORT_TOKEN_RULE, PORT_READY]).await;
    // A join gate checks each port against the profile.
    sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
        .bind(w.lab.id)
        .bind(json!({"profile_gates": [{"profile": "lab/port-ready", "kinds": ["lab/port"]}]}))
        .execute(&w.pool)
        .await
        .unwrap();
    let agent = w.agent(&w.person).await;
    let branch = w.branch(&w.lab, &agent).await;
    let secret = "vault://kv/secret";
    let errors = |findings: &[Finding]| -> Vec<String> {
        findings
            .iter()
            .filter(|f| f.rule == "rule.error")
            .map(|f| f.message.clone())
            .collect()
    };
    let redacted = vec!["lab/port-token@1: [redacted]".to_owned()];

    // The answer of a command of an agent.
    let answer = w
        .submit(
            &agent,
            &lab(),
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/device",
                 "set": {"lab/device.name": "n", "lab/device.token": secret}},
                {"op": "record.create", "kind": "lab/port",
                 "set": {"lab/port.device": "$0", "lab/port.name": "eth0"}}
            ]),
        )
        .await
        .unwrap();
    assert_eq!(errors(&answer.findings.added), redacted);
    let port = answer.findings.added[0].thing.clone();

    // `findings.list`: the person sees the error text; the agent does not.
    let query = FindingsQuery {
        branch: Some(branch),
        ..FindingsQuery::default()
    };
    let real = w
        .engine
        .findings_list(&w.person, &lab(), &query)
        .await
        .unwrap();
    let real = errors(&real.items);
    assert!(real.len() == 1 && real[0].contains(secret), "{real:?}");
    let page = w
        .engine
        .findings_list(&agent, &lab(), &query)
        .await
        .unwrap();
    assert_eq!(errors(&page.items), redacted);

    // A forecast.
    let real = w.engine.forecast(&w.person, &lab(), &branch).await.unwrap();
    assert!(
        errors(&real.result.findings.new)[0].contains(secret),
        "{:?}",
        real.result.findings.new
    );
    let shown = w.engine.forecast(&agent, &lab(), &branch).await.unwrap();
    assert_eq!(errors(&shown.result.findings.new), redacted);
    let text = serde_json::to_string(&shown.result).unwrap();
    assert!(!text.contains(secret), "{text}");
    // The gate gap shows the error text to the person only.
    let gap_message = |forecast: &bembel_core::Forecast| {
        forecast.result.gates[0].failing[0].gap.failing[0]
            .message
            .clone()
    };
    assert!(
        gap_message(&real).contains(secret),
        "{:?}",
        real.result.gates
    );
    assert_eq!(gap_message(&shown), "the rule gives an error: [redacted]");
    // The agent gets no hash of the real result.
    assert_ne!(real.hash, shown.hash);

    // `records.profile-gap`.
    let BranchSel::Id(id) = branch else {
        panic!("a branch id")
    };
    let profile = "lab/port-ready".parse().unwrap();
    let gap = |actor| {
        let (engine, port, profile) = (&w.engine, &port, &profile);
        async move {
            engine
                .profile_gap(actor, &lab(), port, profile, Context::Branch(id))
                .await
                .unwrap()
        }
    };
    let real = gap(&w.person).await;
    assert!(real.failing[0].message.contains(secret), "{real:?}");
    let shown = gap(&agent).await;
    assert_eq!(
        shown.failing[0].message,
        "the rule gives an error: [redacted]"
    );
    assert_eq!(shown.failing[0].rule, real.failing[0].rule);

    // The gap of an export gate is a text for all readers.
    let shared = w
        .engine
        .write(&w.person, &lab(), &branch, true, |cx| {
            let (port, profile) = (&port, &profile);
            Box::pin(async move { bembel_engine::profiles::shared_gap(cx, port, profile).await })
        })
        .await
        .unwrap();
    assert_eq!(
        shared.failing[0].message,
        "the rule gives an error: [redacted]"
    );
}

fn pinbox(sensitive: bool, note: bool) -> serde_json::Value {
    let mut fields = json!({"name": {"type": "string"},
                            "pin": {"type": "string", "sensitive": sensitive}});
    if note {
        fields["note"] = json!({"type": "string"});
    }
    json!({"word": "kind", "name": "lab/pinbox", "description": "A box with a pin.",
           "fields": fields})
}

/// A branch never shows a value that main hides: an agent cannot drop
/// `sensitive`, and a branch word that is older than the `sensitive` of
/// main hides the value as well.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_never_see_values_that_main_hides(pool: PgPool) {
    use bembel_core::Context;
    use bembel_core::dto::read::RecordGetQuery;
    let w = world(pool).await;
    let yaml = |sensitive: bool| {
        format!(
            "word: kind\nname: lab/pinbox\ndescription: A box with a pin.\nfields:\n  \
             name: {{type: string}}\n  pin: {{type: string, sensitive: {sensitive}}}\n"
        )
    };
    w.seed_words(&lab(), &[&yaml(false)]).await;
    let service = w.service("importer", &["lab/pinbox"]).await;
    let made = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/pinbox",
                    "set": {"lab/pinbox.name": "a", "lab/pinbox.pin": "4711"}}]),
        )
        .await
        .unwrap();
    let thing = things(&made)[0].ulid;

    // A person changes the word on a branch; then main makes `pin`
    // sensitive.
    let older = w.branch(&w.lab, &w.person).await;
    w.submit(
        &w.person,
        &lab(),
        &older,
        json!([{"op": "word.put", "declaration": pinbox(false, true)}]),
    )
    .await
    .unwrap();
    w.seed_words(&lab(), &[&yaml(true)]).await;
    let agent = w.agent(&w.person).await;
    let BranchSel::Id(id) = older else {
        panic!("a branch id")
    };
    let query = RecordGetQuery {
        context: Some(Context::Branch(id)),
        ..RecordGetQuery::default()
    };
    let pin = |view: &bembel_core::dto::read::RecordView| {
        view.record.values[&"lab/pinbox.pin".parse().unwrap()].clone()
    };
    let shown = w
        .engine
        .record_get(&agent, &lab(), thing, &query)
        .await
        .unwrap();
    assert_eq!(pin(&shown), "[redacted]");
    let real = w
        .engine
        .record_get(&w.person, &lab(), thing, &query)
        .await
        .unwrap();
    assert_eq!(pin(&real), "4711");

    // An agent cannot drop `sensitive` on its own branch.
    let own = w.branch(&w.lab, &agent).await;
    let dropped = w
        .submit(
            &agent,
            &lab(),
            &own,
            json!([{"op": "word.put", "declaration": pinbox(false, false)}]),
        )
        .await;
    assert_eq!(code(dropped), "word.breaking");
}

const NAME_RULE: &str = "
word: rule
name: lab/name-short
description: The name of a device is short.
on: lab/device
check: size(self.device.name) < 8
level: warning
message: 'Device {device.name} has a long name.'
";

/// A finding of a record with a hidden value gives an agent a fixed text,
/// so that the message never tells whether a text equals a hidden value.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_get_fixed_texts_for_findings_of_hidden_records(pool: PgPool) {
    use bembel_core::dto::rules::FindingsQuery;
    let mut w = world(pool).await;
    let cel = bembel_engine::Engine::new(w.pool.clone(), Default::default(), Default::default());
    w.engine = w.engine.clone().with_rules(cel.rules);
    w.seed_words(&lab(), &[NAME_RULE]).await;
    let agent = w.agent(&w.person).await;
    let branch = w.branch(&w.lab, &agent).await;
    let create = |name: &str, token: Option<&str>| {
        let mut set = json!({"lab/device.name": name});
        if let Some(token) = token {
            set["lab/device.token"] = json!(token);
        }
        json!([{"op": "record.create", "kind": "lab/device", "set": set}])
    };
    // The name of the agent quotes the hidden token.
    let answer = w
        .submit(
            &agent,
            &lab(),
            &branch,
            create("guess vault://kv/a", Some("vault://kv/a")),
        )
        .await
        .unwrap();
    let messages: Vec<&str> = answer
        .findings
        .added
        .iter()
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(messages, ["[redacted]"]);
    // A record without a hidden value keeps its message.
    let answer = w
        .submit(&agent, &lab(), &branch, create("a long name", None))
        .await
        .unwrap();
    assert_eq!(
        answer.findings.added[0].message,
        "Device a long name has a long name."
    );
    let query = FindingsQuery {
        branch: Some(branch),
        ..FindingsQuery::default()
    };
    let page = w
        .engine
        .findings_list(&agent, &lab(), &query)
        .await
        .unwrap();
    let mut listed: Vec<&str> = page.items.iter().map(|f| f.message.as_str()).collect();
    listed.sort_unstable();
    assert_eq!(
        listed,
        ["Device a long name has a long name.", "[redacted]"]
    );
    let real = w
        .engine
        .findings_list(&w.person, &lab(), &query)
        .await
        .unwrap();
    assert!(
        real.items
            .iter()
            .any(|f| f.message == "Device guess vault://kv/a has a long name."),
        "{:?}",
        real.items
    );
}

const NAME_READY: &str = "
word: profile
name: lab/name-ready
description: A device with a short name.
applies_to: [lab/device]
rules: [lab/name-short]
";

/// The gap of an export gate goes into a build report that each reader of
/// the space reads, agents too. Its messages follow the rule of agents for
/// all readers; `profiles::gap` keeps the real text.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_shared_gap_follows_the_rule_of_agents(pool: PgPool) {
    use bembel_core::WordRef;
    use bembel_engine::profiles;
    let mut w = world(pool).await;
    let cel = bembel_engine::Engine::new(w.pool.clone(), Default::default(), Default::default());
    w.engine = w.engine.clone().with_rules(cel.rules);
    w.seed_words(&lab(), &[NAME_RULE, NAME_READY]).await;
    let service = w.service("importer", &["lab/device"]).await;
    let made = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([
                {"op": "record.create", "kind": "lab/device",
                 "set": {"lab/device.name": "hidden-1", "lab/device.token": "vault://kv/h"}},
                {"op": "record.create", "kind": "lab/device",
                 "set": {"lab/device.name": "plain-01"}}
            ]),
        )
        .await
        .unwrap();
    let made = things(&made);
    let profile: WordRef = "lab/name-ready".parse().unwrap();
    let (hidden, plain, real) = w
        .engine
        .write(&w.person, &lab(), &BranchSel::Main, true, |cx| {
            let (made, profile) = (&made, &profile);
            Box::pin(async move {
                Ok((
                    profiles::shared_gap(cx, &made[0], profile).await?,
                    profiles::shared_gap(cx, &made[1], profile).await?,
                    profiles::gap(cx, &made[0], profile).await?,
                ))
            })
        })
        .await
        .unwrap();
    // A record with a hidden value: the whole message goes.
    assert_eq!(hidden.failing[0].message, "[redacted]");
    assert_eq!(hidden.failing[0].rule, real.failing[0].rule);
    assert_eq!(real.failing[0].message, "Device hidden-1 has a long name.");
    // Another record keeps its message.
    assert_eq!(plain.failing[0].message, "Device plain-01 has a long name.");
}
