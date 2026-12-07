//! A join with a hash other than the approved hash keeps the approval.

mod fix_join_support;
mod p2_support;

use bembel_core::ThingId;
use bembel_core::dto::branches::{JoinRequest, ReviewRequest};
use fix_join_support::{
    approvals, approve, branch_state, forecast, importer, main_values, on_main,
};
use p2_support::{World, lab, world};
use serde_json::json;
use sqlx::PgPool;

async fn set_cores(w: &World, actor: &bembel_core::Actor, device: &ThingId, cores: i64) {
    on_main(
        w,
        actor,
        json!([{"op": "record.update", "thing": device.to_string(),
                "set": {"lab/device.cores": cores}}]),
    )
    .await;
}

fn join(hash: &str) -> JoinRequest {
    JoinRequest {
        forecast_hash: hash.into(),
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn another_hash_keeps_the_approval(pool: PgPool) {
    let w = world(pool).await;
    let importer = importer(&w, "four-eyes").await;
    let device = on_main(
        &w,
        &importer,
        json!([{"op": "record.create", "kind": "lab/device",
                "set": {"lab/device.name": "d", "lab/device.cores": 8}}]),
    )
    .await
    .remove(0);
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([{"op": "record.update", "thing": device.to_string(),
                "set": {"lab/device.name": "e"}}]),
    )
    .await;
    w.engine
        .request_review(&w.person, &lab(), &branch, ReviewRequest::default())
        .await
        .unwrap();
    let first = forecast(&w, &lab(), &branch).await;
    set_cores(&w, &importer, &device, 9).await;
    let other = forecast(&w, &lab(), &branch).await;
    assert_ne!(other.hash, first.hash);
    set_cores(&w, &importer, &device, 8).await;
    assert_eq!(forecast(&w, &lab(), &branch).await.hash, first.hash);
    approve(&w, &w.other, &lab(), &branch, &first.hash)
        .await
        .unwrap();

    // The author names the other forecast: the approval stays.
    let wrong = w
        .engine
        .join(&w.person, &lab(), &branch, join(&other.hash))
        .await
        .unwrap_err();
    assert_eq!(wrong.code.as_str(), "validation.failed");
    assert_eq!(wrong.extra["approved_hash"], json!(first.hash));
    assert_eq!(approvals(&w, &branch).await, 1);
    assert_eq!(branch_state(&w, &branch).await, "approved");

    w.engine
        .join(&w.person, &lab(), &branch, join(&first.hash))
        .await
        .unwrap();
    assert_eq!(
        main_values(&w, w.lab.id, &device).await["lab/device.name"],
        "e"
    );
    assert_eq!(branch_state(&w, &branch).await, "joined");
}
