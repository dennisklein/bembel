//! The words step: a retired word loses its values on main, a resolved word
//! never breaks main, and a retire that meets new values needs four eyes.

mod fix_join_support;
mod p2_support;

use bembel_core::Code;
use bembel_core::dto::branches::{JoinRequest, ReviewRequest};
use fix_join_support::{
    NOTE, TAG, approvals, approve, branch_state, conflict_types, forecast, importer, join,
    join_four_eyes, main_values, on_main, unique_of,
};
use p2_support::{code, lab, net, world};
use serde_json::{Value, json};
use sqlx::PgPool;

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_retired_word_leaves_main(pool: PgPool) {
    let w = world(pool).await;
    w.seed_words(&lab(), &[TAG]).await;
    let importer = importer(&w, "owner").await;
    let device = on_main(
        &w,
        &importer,
        json!([{"op": "record.create", "kind": "lab/device",
                "set": {"lab/device.name": "d", "lab/tag.code": "c1"}}]),
    )
    .await
    .remove(0);
    assert_eq!(
        unique_of(&w, "lab/tag.code", &device).await.as_deref(),
        Some("c1")
    );
    // A facet in `net` with a value of `net/mgmt`.
    let facet = w.branch(&w.net, &w.person).await;
    w.submit(
        &w.person,
        &net(),
        &facet,
        json!([{"op": "record.create", "thing": device.to_string(),
                "set": {"net/mgmt.vlan": 5}}]),
    )
    .await
    .unwrap();
    join(&w, &net(), &facet).await.unwrap();
    assert_eq!(main_values(&w, w.net.id, &device).await["net/mgmt.vlan"], 5);

    let retire = w.branch(&w.net, &w.person).await;
    w.submit(
        &w.person,
        &net(),
        &retire,
        json!([{"op": "word.retire", "name": "net/mgmt"}]),
    )
    .await
    .unwrap();
    let seen = forecast(&w, &net(), &retire).await;
    assert!(seen.four_eyes);
    assert_eq!(seen.counts.changed, 1);
    assert!(seen.result.records.iter().any(|r| r.thing == device));
    join_four_eyes(&w, &net(), &retire).await;
    assert_eq!(main_values(&w, w.net.id, &device).await, json!({}));

    let retire = w.branch(&w.lab, &w.person).await;
    w.lab_ok(&retire, json!([{"op": "word.retire", "name": "lab/tag"}]))
        .await;
    join_four_eyes(&w, &lab(), &retire).await;
    let values = main_values(&w, w.lab.id, &device).await;
    assert!(values.get("lab/tag.code").is_none(), "{values}");
    assert_eq!(values["lab/device.name"], "d");
    assert_eq!(unique_of(&w, "lab/tag.code", &device).await, None);
}

fn box_word(size: &str) -> Value {
    json!({"op": "word.put", "declaration": {"word": "kind", "name": "lab/box",
        "description": "A box.",
        "fields": {"name": {"type": "string"}, "size": {"type": size}}}})
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_resolved_word_never_breaks_main(pool: PgPool) {
    let w = world(pool).await;
    w.seed_words(
        &lab(),
        &["word: kind\nname: lab/box\ndescription: A box.\nfields:\n  name: {type: string}\n"],
    )
    .await;
    importer(&w, "owner").await;
    let a = w.branch(&w.lab, &w.person).await;
    w.lab_ok(&a, json!([box_word("string")])).await;
    let b = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &b,
        json!([box_word("integer"),
               {"op": "record.create", "kind": "lab/box", "set": {"lab/box.size": 7}}]),
    )
    .await;
    join(&w, &lab(), &b).await.unwrap();

    let found = forecast(&w, &lab(), &a).await;
    assert_eq!(conflict_types(&found), ["word.both-changed"]);
    assert_eq!(
        found.result.conflicts[0].path.as_deref(),
        Some("/fields/size")
    );
    let resolve = |take: &str| json!([{"op": "conflict.resolve", "word": "lab/box", "path": "/fields/size", "take": take}]);
    let ours = w.submit(&w.person, &lab(), &a, resolve("ours")).await;
    assert_eq!(code(ours), "word.breaking");
    let value = w
        .submit(
            &w.person,
            &lab(),
            &a,
            json!([{"op": "conflict.resolve", "word": "lab/box", "path": "/fields/size",
                    "take": "value", "value": {"type": "boolean"}}]),
        )
        .await;
    assert_eq!(code(value), "word.breaking");
    assert_eq!(
        conflict_types(&forecast(&w, &lab(), &a).await),
        ["word.both-changed"]
    );
    w.submit(&w.person, &lab(), &a, resolve("theirs"))
        .await
        .unwrap();
    join(&w, &lab(), &a).await.unwrap();
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_retire_that_meets_new_values_needs_four_eyes(pool: PgPool) {
    let w = world(pool).await;
    w.seed_words(&lab(), &[NOTE]).await;
    let importer = importer(&w, "owner").await;
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(&branch, json!([{"op": "word.retire", "name": "lab/note"}]))
        .await;
    w.engine
        .request_review(&w.person, &lab(), &branch, ReviewRequest::default())
        .await
        .unwrap();
    let early = forecast(&w, &lab(), &branch).await;
    assert!(!early.four_eyes);
    // Under the policy `owner` the author approves.
    approve(&w, &w.person, &lab(), &branch, &early.hash)
        .await
        .unwrap();
    // Main gains a record of the kind.
    on_main(
        &w,
        &importer,
        json!([{"op": "record.create", "kind": "lab/note"}]),
    )
    .await;
    let late = w
        .engine
        .join(
            &w.person,
            &lab(),
            &branch,
            JoinRequest {
                forecast_hash: early.hash.clone(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(late.code, Code::JoinStale);
    assert_eq!(approvals(&w, &branch).await, 0);
    assert_eq!(branch_state(&w, &branch).await, "review");
    // The stored forecast asks for four eyes.
    let again = approve(&w, &w.person, &lab(), &branch, &early.hash).await;
    assert_eq!(code(again), "join.self-approval");
    approve(&w, &w.other, &lab(), &branch, &early.hash)
        .await
        .unwrap();
    w.engine
        .join(
            &w.person,
            &lab(),
            &branch,
            JoinRequest {
                forecast_hash: early.hash,
            },
        )
        .await
        .unwrap();
    assert_eq!(branch_state(&w, &branch).await, "joined");
}
