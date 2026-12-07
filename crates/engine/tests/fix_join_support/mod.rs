//! Helpers for the join tests on the command world of `p2_support`:
//! forecast, review and join, a direct-main service, main rows.

#![allow(dead_code)]

use bembel_core::branch::{Approval, Forecast, JoinResult};
use bembel_core::dto::branches::{ApproveRequest, JoinRequest, ReviewRequest};
use bembel_core::{Actor, BranchSel, Result, SpaceName, ThingId};
use serde_json::{Value, json};

use crate::p2_support::{World, lab, things};

/// The kinds of `lab` that the importer writes on main.
pub const LAB_KINDS: &[&str] = &[
    "lab/rack",
    "lab/device",
    "lab/port",
    "lab/cable",
    "lab/group",
    "lab/site",
    "lab/note",
];

/// A kind that no other word uses.
pub const NOTE: &str = "
word: kind
name: lab/note
description: A note.
fields:
  text: {type: string}
";

/// An aspect of devices with a unique field.
pub const TAG: &str = "
word: aspect
name: lab/tag
description: An inventory tag of a device.
applies_to: ['lab/device']
fields:
  code: {type: string, unique: space}
";

/// A service that writes the kinds of `lab` on main, with a join policy.
pub async fn importer(w: &World, policy: &str) -> Actor {
    let actor = w.service("importer", LAB_KINDS).await;
    let settings = json!({
        "join_policy": policy,
        "direct_main": [{"service": "importer", "kinds": LAB_KINDS}],
    });
    sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
        .bind(w.lab.id)
        .bind(settings)
        .execute(&w.pool)
        .await
        .unwrap();
    actor
}

/// Runs a batch on main of `lab` and returns the things it creates.
pub async fn on_main(w: &World, actor: &Actor, commands: Value) -> Vec<ThingId> {
    let result = w
        .submit(actor, &lab(), &BranchSel::Main, commands)
        .await
        .unwrap();
    things(&result)
}

pub async fn forecast(w: &World, space: &SpaceName, branch: &BranchSel) -> Forecast {
    w.engine
        .forecast(&w.person, space, branch)
        .await
        .expect("a forecast")
}

/// The conflict types of a forecast, as text.
pub fn conflict_types(forecast: &Forecast) -> Vec<String> {
    forecast
        .result
        .conflicts
        .iter()
        .map(|c| c.ctype.to_string())
        .collect()
}

/// Approves and joins in one call by the person (policy `owner`).
pub async fn join(w: &World, space: &SpaceName, branch: &BranchSel) -> Result<JoinResult> {
    let forecast = forecast(w, space, branch).await;
    assert!(forecast.is_clean(), "{:#?}", forecast.result.conflicts);
    w.engine
        .join(
            &w.person,
            space,
            branch,
            JoinRequest {
                forecast_hash: forecast.hash,
            },
        )
        .await
}

/// Review by the person, approval by the other person, join by the person.
pub async fn join_four_eyes(w: &World, space: &SpaceName, branch: &BranchSel) -> JoinResult {
    w.engine
        .request_review(&w.person, space, branch, ReviewRequest::default())
        .await
        .unwrap();
    let forecast = forecast(w, space, branch).await;
    assert!(forecast.is_clean(), "{:#?}", forecast.result.conflicts);
    approve(w, &w.other, space, branch, &forecast.hash)
        .await
        .unwrap();
    w.engine
        .join(
            &w.person,
            space,
            branch,
            JoinRequest {
                forecast_hash: forecast.hash,
            },
        )
        .await
        .unwrap()
}

pub async fn approve(
    w: &World,
    actor: &Actor,
    space: &SpaceName,
    branch: &BranchSel,
    hash: &str,
) -> Result<Approval> {
    w.engine
        .approve(
            actor,
            space,
            branch,
            ApproveRequest {
                forecast_hash: hash.into(),
                accept: Vec::new(),
                note: None,
            },
        )
        .await
}

/// The values of a record on main of a space.
pub async fn main_values(w: &World, space: i16, thing: &ThingId) -> Value {
    let (vals,): (Value,) = sqlx::query_as(
        "SELECT r.vals FROM record r JOIN branch b ON b.id = r.branch AND b.is_main \
         WHERE r.space = $1 AND r.thing = $2",
    )
    .bind(space)
    .bind(thing.uuid())
    .fetch_one(&w.pool)
    .await
    .unwrap();
    vals
}

/// The main spans of a holder: `(lower, upper)`, half-open.
pub async fn main_spans(w: &World, holder: &ThingId) -> Vec<(i64, i64)> {
    sqlx::query_as(
        "SELECT lower(span), upper(span) FROM pool_span \
         WHERE space = $1 AND on_main AND NOT deleted AND holder = $2 ORDER BY span",
    )
    .bind(w.lab.id)
    .bind(holder.uuid())
    .fetch_all(&w.pool)
    .await
    .unwrap()
}

/// The value of a `unique: space` field on main by its thing.
pub async fn unique_of(w: &World, field: &str, thing: &ThingId) -> Option<String> {
    sqlx::query_scalar(
        "SELECT value FROM record_unique WHERE space = $1 AND field = $2 AND thing = $3",
    )
    .bind(w.lab.id)
    .bind(field)
    .bind(thing.uuid())
    .fetch_optional(&w.pool)
    .await
    .unwrap()
}

/// The state of a branch.
pub async fn branch_state(w: &World, branch: &BranchSel) -> String {
    let BranchSel::Id(id) = branch else {
        panic!("not a branch id")
    };
    sqlx::query_scalar("SELECT state FROM branch WHERE id = $1")
        .bind(id.uuid())
        .fetch_one(&w.pool)
        .await
        .unwrap()
}

/// The number of approvals of a branch.
pub async fn approvals(w: &World, branch: &BranchSel) -> i64 {
    let BranchSel::Id(id) = branch else {
        panic!("not a branch id")
    };
    sqlx::query_scalar("SELECT count(*) FROM approval WHERE branch = $1")
        .bind(id.uuid())
        .fetch_one(&w.pool)
        .await
        .unwrap()
}
