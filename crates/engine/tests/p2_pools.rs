//! Integer pools, branch holds, change set holds and the reaper.

mod p2_support;

use bembel_core::branch::HoldState;
use bembel_core::dto::commands::{HoldCreate, HoldExtend, HoldsQuery};
use std::sync::Arc;

use bembel_core::{BranchSel, ChangeSetId, Clock, HoldId, Permission, ThingId};
use chrono::TimeDelta;
use p2_support::{Grants, World, code, lab, things, world};
use serde_json::{Value, json};
use sqlx::PgPool;

/// A rack of height 10 and a VLAN domain on main, made by a service.
async fn pools_on_main(w: &World) -> (ThingId, ThingId, bembel_core::Actor) {
    let service = w
        .service(
            "importer",
            &["lab/rack", "lab/device", "lab/domain", "lab/vlan"],
        )
        .await;
    let result = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([
                {"op": "record.create", "kind": "lab/rack", "set": {"lab/rack.name": "r1", "lab/rack.height": 10}},
                {"op": "record.create", "kind": "lab/domain"}
            ]),
        )
        .await
        .unwrap();
    let made = things(&result);
    (made[0].clone(), made[1].clone(), service)
}

fn allocate(rack: &ThingId, holder: &str, extra: Value) -> Value {
    let mut command =
        json!({"op": "pool.allocate", "pool": format!("{rack}#front"), "holder": holder});
    for (key, value) in extra.as_object().unwrap() {
        command[key] = value.clone();
    }
    command
}

fn device(name: &str) -> Value {
    json!({"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": name}})
}

async fn active_holds(w: &World) -> Vec<(Option<uuid::Uuid>, Option<uuid::Uuid>, Value)> {
    sqlx::query_as(
        "SELECT h.branch, h.change_set, s.span FROM hold h JOIN hold_span s ON s.hold = h.id \
         WHERE h.space = $1 AND h.state = 'active' ORDER BY s.span::text",
    )
    .bind(w.lab.id)
    .fetch_all(&w.pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_strategies_choose_free_spans(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, _) = pools_on_main(&w).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let result = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([
                device("a"),
                device("b"),
                device("c"),
                device("d"),
                allocate(&rack, "$0", json!({"size": 2})),
                allocate(&rack, "$1", json!({"size": 2, "strategy": "last"})),
                allocate(&rack, "$2", json!({"span": {"from": 5, "to": 6}})),
                allocate(&rack, "$3", json!({"size": 2, "strategy": "best-fit"}))
            ]),
        )
        .await
        .unwrap();
    let spans: Vec<Value> = result
        .events
        .iter()
        .filter(|e| e.etype == "bembel.pool.allocated")
        .map(|e| e.data["span"].clone())
        .collect();
    assert_eq!(
        spans,
        [
            json!({"from": 1, "to": 2}),
            json!({"from": 9, "to": 10}),
            json!({"from": 5, "to": 6}),
            json!({"from": 3, "to": 4})
        ]
    );
    let made = things(&result);
    let values = w.values(&w.lab, &branch, &made[1]).await;
    assert_eq!(values["lab/device.position"], 9);
    assert_eq!(values["lab/device.rack"], rack.to_string());
    // Each span is a branch hold on main at once.
    let holds = active_holds(&w).await;
    assert_eq!(holds.len(), 4);
    let BranchSel::Id(id) = &branch else {
        panic!("a branch")
    };
    assert!(
        holds
            .iter()
            .all(|h| h.0 == Some(id.uuid()) && h.1.is_none())
    );

    let full = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([device("e"), allocate(&rack, "$0", json!({"size": 3}))]),
        )
        .await
        .unwrap_err();
    assert_eq!(full.code.as_str(), "pool.exhausted");
    assert_eq!(full.status, 409);
    assert_eq!(full.extra["largest_free"], json!({"from": 7, "to": 8}));
    let overlap = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([device("e"), allocate(&rack, "$0", json!({"span": 6}))]),
        )
        .await;
    assert_eq!(code(overlap), "pool.overlap");
    let outside = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([device("e"), allocate(&rack, "$0", json!({"span": 11}))]),
        )
        .await;
    assert_eq!(code(outside), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn other_branches_skip_a_branch_hold(pool: PgPool) {
    let w = world(pool).await;
    let (rack, domain, _) = pools_on_main(&w).await;
    let first = w.branch(&w.lab, &w.person).await;
    let second = w.branch(&w.lab, &w.other).await;
    let a = w
        .submit(
            &w.person,
            &lab(),
            &first,
            json!([device("a"), allocate(&rack, "$0", json!({"size": 4}))]),
        )
        .await
        .unwrap();
    assert_eq!(a.events[1].data["span"], json!({"from": 1, "to": 4}));
    let b = w
        .submit(
            &w.other,
            &lab(),
            &second,
            json!([device("b"), allocate(&rack, "$0", json!({"size": 4}))]),
        )
        .await
        .unwrap();
    assert_eq!(b.events[1].data["span"], json!({"from": 5, "to": 8}));
    // An update that moves a holder onto a held span fails.
    let moved = w
        .submit(
            &w.other,
            &lab(),
            &second,
            json!([{"op": "record.update", "thing": things(&b)[0].to_string(),
                    "set": {"lab/device.position": 3}}]),
        )
        .await;
    assert_eq!(code(moved), "pool.overlap");

    // The unnamed pool of a domain.
    let vlans = w
        .submit(
            &w.person,
            &lab(),
            &first,
            json!([
                {"op": "record.create", "kind": "lab/vlan", "set": {"lab/vlan.domain": domain.to_string()}},
                {"op": "pool.allocate", "pool": domain.to_string(), "holder": "$0", "size": 1, "strategy": "last"}
            ]),
        )
        .await
        .unwrap();
    let vlan = w.values(&w.lab, &first, &things(&vlans)[0]).await;
    assert_eq!(vlan["lab/vlan.vid"], 4094);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn concurrent_batches_on_one_pool_never_overlap(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, _) = pools_on_main(&w).await;
    let mut branches = Vec::new();
    for _ in 0..4 {
        branches.push(w.branch(&w.lab, &w.person).await);
    }
    let space = lab();
    let runs = branches.iter().map(|branch| {
        w.submit(
            &w.person,
            &space,
            branch,
            json!([device("x"), allocate(&rack, "$0", json!({"size": 2}))]),
        )
    });
    let results = futures::future::join_all(runs).await;
    let mut spans: Vec<(i64, i64)> = results
        .into_iter()
        .map(|r| {
            let span = r.unwrap().events[1].data["span"].clone();
            (span["from"].as_i64().unwrap(), span["to"].as_i64().unwrap())
        })
        .collect();
    spans.sort_unstable();
    for pair in spans.windows(2) {
        assert!(pair[0].1 < pair[1].0, "{spans:?} overlap");
    }
    assert_eq!(active_holds(&w).await.len(), 4);
    // A fifth branch finds the pool full.
    let fifth = w.branch(&w.lab, &w.person).await;
    let full = w
        .submit(
            &w.person,
            &lab(),
            &fifth,
            json!([device("y"), allocate(&rack, "$0", json!({"size": 3}))]),
        )
        .await;
    assert_eq!(code(full), "pool.exhausted");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn release_frees_a_span_and_grace_keeps_it(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, service) = pools_on_main(&w).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let result = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([device("a"), allocate(&rack, "$0", json!({"size": 2}))]),
        )
        .await
        .unwrap();
    let holder = things(&result)[0].to_string();
    let released = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "pool.release", "pool": format!("{rack}#front"), "holder": holder}]),
        )
        .await
        .unwrap();
    assert_eq!(released.events[0].etype, "bembel.pool.released");
    assert_eq!(released.events[0].data["span"], json!({"from": 1, "to": 2}));
    assert!(active_holds(&w).await.is_empty());
    let values = w.values(&w.lab, &branch, &things(&result)[0]).await;
    assert!(values.get("lab/device.position").is_none());
    let twice = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "pool.release", "pool": format!("{rack}#front"), "holder": holder}]),
        )
        .await;
    assert_eq!(code(twice), "validation.failed");

    // On main a grace keeps the span as a hold until the reaper ends it.
    let main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([device("m"), allocate(&rack, "$0", json!({"size": 3}))]),
        )
        .await
        .unwrap();
    let on_main = things(&main)[0].to_string();
    w.submit(
        &service,
        &lab(),
        &BranchSel::Main,
        json!([{"op": "pool.release", "pool": format!("{rack}#front"), "holder": on_main, "grace": "P7D"}]),
    )
    .await
    .unwrap();
    let holds = active_holds(&w).await;
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].2, json!({"from": 1, "to": 3}));
    let blocked = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([device("b"), allocate(&rack, "$0", json!({"size": 1}))]),
        )
        .await
        .unwrap();
    assert_eq!(blocked.events[1].data["span"], json!({"from": 4, "to": 4}));
    assert_eq!(w.engine.expire_holds().await.unwrap(), 0);
    w.clock.advance(TimeDelta::days(8));
    assert_eq!(w.engine.expire_holds().await.unwrap(), 1);
    assert_eq!(active_holds(&w).await.len(), 1);
    let bad = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([device("n"), allocate(&rack, "$0", json!({"size": 1})),
                   {"op": "pool.release", "pool": format!("{rack}#front"), "holder": "$0", "grace": "soon"}]),
        )
        .await;
    assert_eq!(code(bad), "validation.failed");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn allocations_on_main(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, service) = pools_on_main(&w).await;
    let result = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([
                device("a"),
                device("b"),
                allocate(&rack, "$0", json!({"size": 5})),
                allocate(&rack, "$1", json!({"size": 5}))
            ]),
        )
        .await
        .unwrap();
    let a = things(&result)[0].clone();
    assert_eq!(result.events[3].data["span"], json!({"from": 6, "to": 10}));
    // A new allocation of a holder gives its old span back first.
    let again = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([allocate(
                &rack,
                &a.to_string(),
                json!({"size": 4, "strategy": "last"})
            )]),
        )
        .await
        .unwrap();
    assert_eq!(again.events[0].data["span"], json!({"from": 2, "to": 5}));
    assert!(active_holds(&w).await.is_empty());
    let stale = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([allocate(
                &rack,
                &a.to_string(),
                json!({"size": 1, "expect_seq": 1})
            )]),
        )
        .await;
    assert_eq!(code(stale), "record.changed");
    let spans: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT lower(span), upper(span) FROM pool_span WHERE space = $1 AND on_main ORDER BY span",
    )
    .bind(w.lab.id)
    .fetch_all(&w.pool)
    .await
    .unwrap();
    assert_eq!(spans, [(2, 6), (6, 11)]);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn change_set_holds(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, _) = pools_on_main(&w).await;
    let set = w.change_set(&w.person).await;
    let pool_ref = format!("{rack}#front");
    let body = |size: u64| -> HoldCreate {
        serde_json::from_value(json!({"pool": pool_ref, "size": size,
            "change_set": ChangeSetId::from_uuid(set).to_string()}))
        .unwrap()
    };
    let hold = w
        .engine
        .hold_create(&w.person, &lab(), body(4))
        .await
        .unwrap();
    assert_eq!(hold.span, json!({"from": 1, "to": 4}));
    assert_eq!(hold.state, HoldState::Active);
    assert_eq!(hold.expires_at, Some(w.clock.now() + TimeDelta::days(14)));

    let strict = w.engine.clone().with_access(Arc::new(Grants(vec![
        Permission::SpaceRead,
        Permission::BranchWrite,
    ])));
    let other = strict.hold_create(&w.other, &lab(), body(1)).await;
    assert_eq!(code(other), "permission.denied");
    // A holder of space.admin may hold for any change set.
    let admin = w
        .engine
        .hold_create(&w.other, &lab(), body(1))
        .await
        .unwrap();
    w.engine
        .hold_release(&w.other, &lab(), admin.id)
        .await
        .unwrap();
    let agent = w.agent(&w.person).await;
    let by_agent = w.engine.hold_create(&agent, &lab(), body(1)).await;
    assert_eq!(code(by_agent), "permission.denied");

    // A branch of the set takes a span inside the hold; others skip it.
    let inside = w.branch_with(&w.lab, &w.person, Some(set), "space").await;
    let result = w
        .submit(
            &w.person,
            &lab(),
            &inside,
            json!([
                device("a"),
                allocate(
                    &rack,
                    "$0",
                    json!({"size": 2, "strategy": "last", "hold": hold.id})
                )
            ]),
        )
        .await
        .unwrap();
    assert_eq!(result.events[1].data["span"], json!({"from": 3, "to": 4}));
    assert_eq!(result.events[1].data["hold"], json!(hold.id));
    let outside = w.branch(&w.lab, &w.person).await;
    let skipped = w
        .submit(
            &w.person,
            &lab(),
            &outside,
            json!([device("b"), allocate(&rack, "$0", json!({"size": 1}))]),
        )
        .await
        .unwrap();
    assert_eq!(skipped.events[1].data["span"], json!({"from": 5, "to": 5}));
    let foreign = w
        .submit(
            &w.person,
            &lab(),
            &outside,
            json!([
                device("c"),
                allocate(&rack, "$0", json!({"size": 1, "hold": hold.id}))
            ]),
        )
        .await;
    assert_eq!(code(foreign), "validation.failed");

    let page = w
        .engine
        .holds_list(&w.person, &lab(), &HoldsQuery::default())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 3);
    let active: HoldsQuery = serde_json::from_value(json!({"state": "active"})).unwrap();
    let page = w
        .engine
        .holds_list(&w.person, &lab(), &active)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2);
    let only: HoldsQuery = serde_json::from_value(
        json!({"change_set": ChangeSetId::from_uuid(set).to_string(),
            "state": "active"}),
    )
    .unwrap();
    let page = w.engine.holds_list(&w.person, &lab(), &only).await.unwrap();
    assert_eq!(page.items, std::slice::from_ref(&hold));
    let small: HoldsQuery = serde_json::from_value(json!({"page_size": 2})).unwrap();
    let first = w
        .engine
        .holds_list(&w.person, &lab(), &small)
        .await
        .unwrap();
    assert_eq!(first.items.len(), 2);
    assert!(first.next_page_token.is_some());
    let next = HoldsQuery {
        page_token: first.next_page_token.clone(),
        ..small
    };
    let rest = w.engine.holds_list(&w.person, &lab(), &next).await.unwrap();
    assert_eq!(rest.items.len(), 1);
    assert!(rest.next_page_token.is_none());
    // The token belongs to the filter of its list.
    let other = HoldsQuery {
        state: Some(HoldState::Active),
        page_token: first.next_page_token.clone(),
        ..HoldsQuery::default()
    };
    let refused = w.engine.holds_list(&w.person, &lab(), &other).await;
    assert_eq!(code(refused), "request.invalid");

    let later = w.clock.now() + TimeDelta::days(30);
    let extended = w
        .engine
        .hold_extend(&w.person, &lab(), hold.id, HoldExtend { expires_at: later })
        .await
        .unwrap();
    assert_eq!(extended.expires_at, Some(later));
    let too_far = w
        .engine
        .hold_extend(
            &w.person,
            &lab(),
            hold.id,
            HoldExtend {
                expires_at: w.clock.now() + TimeDelta::days(91),
            },
        )
        .await;
    assert_eq!(code(too_far), "validation.failed");

    // After the end time the hold is expired, also before the reaper runs.
    w.clock.advance(TimeDelta::days(31));
    let expired = w
        .submit(
            &w.person,
            &lab(),
            &inside,
            json!([
                device("d"),
                allocate(&rack, "$0", json!({"size": 1, "hold": hold.id}))
            ]),
        )
        .await
        .unwrap_err();
    assert_eq!(expired.code.as_str(), "hold.expired");
    assert_eq!(expired.status, 409);
    let release = w.engine.hold_release(&w.person, &lab(), hold.id).await;
    assert_eq!(code(release), "hold.expired");
    assert_eq!(w.engine.expire_holds().await.unwrap(), 1);
    let events: Vec<String> = sqlx::query_scalar(
        "SELECT type FROM event WHERE space = $1 AND type LIKE 'hold.%' ORDER BY seq",
    )
    .bind(w.lab.id)
    .fetch_all(&w.pool)
    .await
    .unwrap();
    assert_eq!(
        events,
        [
            "hold.created",
            "hold.created",
            "hold.released",
            "hold.extended",
            "hold.expired"
        ]
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn holds_release_and_refuse_bad_input(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, _) = pools_on_main(&w).await;
    let set = w.change_set(&w.person).await;
    let make = |value: Value| -> HoldCreate { serde_json::from_value(value).unwrap() };
    let cs = ChangeSetId::from_uuid(set).to_string();
    let exact = w
        .engine
        .hold_create(
            &w.person,
            &lab(),
            make(json!({"pool": format!("{rack}#front"), "span": {"from": 4, "to": 5}, "change_set": cs})),
        )
        .await
        .unwrap();
    let overlap = w
        .engine
        .hold_create(
            &w.person,
            &lab(),
            make(json!({"pool": format!("{rack}#front"), "span": 5, "change_set": cs})),
        )
        .await;
    assert_eq!(code(overlap), "pool.overlap");
    let both = w
        .engine
        .hold_create(
            &w.person,
            &lab(),
            make(json!({"pool": format!("{rack}#front"), "change_set": cs})),
        )
        .await;
    assert_eq!(code(both), "validation.failed");
    let no_pool = w
        .engine
        .hold_create(
            &w.person,
            &lab(),
            make(json!({"pool": format!("{rack}#back"), "size": 1, "change_set": cs})),
        )
        .await;
    assert_eq!(code(no_pool), "validation.failed");
    let past = w
        .engine
        .hold_create(
            &w.person,
            &lab(),
            make(
                json!({"pool": format!("{rack}#front"), "size": 1, "change_set": cs,
                        "expires_at": "2020-01-01T00:00:00Z"}),
            ),
        )
        .await;
    assert_eq!(code(past), "validation.failed");
    let ghost = w
        .engine
        .hold_create(
            &w.person,
            &lab(),
            make(json!({"pool": format!("{rack}#front"), "size": 1,
                        "change_set": ChangeSetId::from_uuid(uuid::Uuid::new_v4()).to_string()})),
        )
        .await;
    assert_eq!(code(ghost), "not-found");

    let released = w
        .engine
        .hold_release(&w.person, &lab(), exact.id)
        .await
        .unwrap();
    assert_eq!(released.state, HoldState::Released);
    let again = w.engine.hold_release(&w.person, &lab(), exact.id).await;
    assert_eq!(code(again), "validation.failed");
    let missing = w
        .engine
        .hold_release(&w.person, &lab(), HoldId::from_uuid(uuid::Uuid::new_v4()))
        .await;
    assert_eq!(code(missing), "not-found");
    // The span is free again.
    let reuse = w
        .engine
        .hold_create(
            &w.person,
            &lab(),
            make(json!({"pool": format!("{rack}#front"), "span": 5, "change_set": cs})),
        )
        .await
        .unwrap();
    assert_eq!(reuse.span, json!({"from": 5, "to": 5}));
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE space = $1")
        .bind(w.lab.id)
        .fetch_one(&w.pool)
        .await
        .unwrap();
    // The rack, the domain, and three hold events.
    assert_eq!(outbox, 5);
}

async fn main_id(w: &World) -> uuid::Uuid {
    let mut conn = w.conn().await;
    bembel_store::state::main_branch(&mut conn, w.lab.id)
        .await
        .unwrap()
        .id
}

/// Review, approval and join of a branch by its author.
async fn join_branch(w: &World, branch: &BranchSel) {
    use bembel_core::dto::branches::{ApproveRequest, JoinRequest, ReviewRequest};
    w.engine
        .request_review(&w.person, &lab(), branch, ReviewRequest::default())
        .await
        .unwrap();
    let forecast = w.engine.forecast(&w.person, &lab(), branch).await.unwrap();
    assert!(forecast.is_clean(), "{:?}", forecast.result.conflicts);
    w.engine
        .approve(
            &w.person,
            &lab(),
            branch,
            ApproveRequest {
                forecast_hash: forecast.hash.clone(),
                accept: Vec::new(),
                note: None,
            },
        )
        .await
        .unwrap();
    w.engine
        .join(
            &w.person,
            &lab(),
            branch,
            JoinRequest {
                forecast_hash: forecast.hash,
            },
        )
        .await
        .unwrap();
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_grace_on_a_branch_keeps_a_span_of_main_after_the_join(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, service) = pools_on_main(&w).await;
    let main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([device("m"), allocate(&rack, "$0", json!({"size": 3}))]),
        )
        .await
        .unwrap();
    let holder = things(&main)[0].to_string();
    let branch = w.branch(&w.lab, &w.person).await;
    w.submit(
        &w.person,
        &lab(),
        &branch,
        json!([{"op": "pool.release", "pool": format!("{rack}#front"), "holder": holder, "grace": "P7D"}]),
    )
    .await
    .unwrap();
    // Until the join, main keeps the span of the holder.
    let waiting = active_holds(&w).await;
    assert_eq!(waiting.len(), 1);
    assert_ne!(waiting[0].0, Some(main_id(&w).await));
    join_branch(&w, &branch).await;

    let holds = active_holds(&w).await;
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].0, Some(main_id(&w).await));
    assert_eq!(holds[0].2, json!({"from": 1, "to": 3}));
    let next = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([device("n"), allocate(&rack, "$0", json!({"size": 1}))]),
        )
        .await
        .unwrap();
    assert_eq!(next.events[1].data["span"], json!({"from": 4, "to": 4}));
    w.clock.advance(TimeDelta::days(8));
    assert_eq!(w.engine.expire_holds().await.unwrap(), 1);
    let freed = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([device("o"), allocate(&rack, "$0", json!({"size": 1}))]),
        )
        .await
        .unwrap();
    assert_eq!(freed.events[1].data["span"], json!({"from": 1, "to": 1}));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_closed_branch_drops_its_grace(pool: PgPool) {
    let w = world(pool).await;
    let (rack, _, service) = pools_on_main(&w).await;
    let main = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([device("m"), allocate(&rack, "$0", json!({"size": 2}))]),
        )
        .await
        .unwrap();
    let holder = things(&main)[0].to_string();
    let branch = w.branch(&w.lab, &w.person).await;
    w.submit(
        &w.person,
        &lab(),
        &branch,
        json!([{"op": "pool.release", "pool": format!("{rack}#front"), "holder": holder, "grace": "P1D"}]),
    )
    .await
    .unwrap();
    // The reaper leaves the grace of an open branch alone.
    w.clock.advance(TimeDelta::days(2));
    assert_eq!(w.engine.expire_holds().await.unwrap(), 0);
    w.engine
        .branch_close(&w.person, &lab(), &branch, Default::default())
        .await
        .unwrap();
    assert!(active_holds(&w).await.is_empty());
}
