//! The handlers of `bembel_contract::ops::holds`.

use bembel_core::Result;
use bembel_core::dto::commands::{HoldCreate, HoldExtend, HoldPath, HoldsQuery, SpacePath};

use super::commands::detached;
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
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let hold = detached(move || async move { engine.hold_create(&actor, &path.space, body).await })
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
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let hold = detached(move || async move {
        engine
            .hold_extend(&actor, &path.space, path.hold, body)
            .await
    })
    .await?;
    Answer::json(&hold)
}

async fn release(call: Call) -> Result<Answer> {
    let path: HoldPath = call.path()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let hold =
        detached(move || async move { engine.hold_release(&actor, &path.space, path.hold).await })
            .await?;
    Answer::json(&hold)
}
