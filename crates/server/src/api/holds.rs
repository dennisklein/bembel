//! The handlers of `bembel_contract::ops::holds`.

use bembel_core::Result;
use bembel_core::dto::commands::{HoldCreate, HoldExtend, HoldPath, HoldsQuery, SpacePath};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("holds.create", create),
        route("holds.list", list),
        route("holds.extend", extend),
        route("holds.release", release),
    ]
}

async fn create(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let body: HoldCreate = call.json()?;
    let hold = call
        .state
        .engine
        .hold_create(&call.actor, &path.space, body)
        .await?;
    Answer::created(&hold)
}

async fn list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: HoldsQuery = call.query()?;
    let page = call
        .state
        .engine
        .holds_list(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&page)
}

async fn extend(call: Call) -> Result<Answer> {
    let path: HoldPath = call.path()?;
    let body: HoldExtend = call.json()?;
    let hold = call
        .state
        .engine
        .hold_extend(&call.actor, &path.space, path.hold, body)
        .await?;
    Answer::json(&hold)
}

async fn release(call: Call) -> Result<Answer> {
    let path: HoldPath = call.path()?;
    let hold = call
        .state
        .engine
        .hold_release(&call.actor, &path.space, path.hold)
        .await?;
    Answer::json(&hold)
}
