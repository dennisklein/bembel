//! The handlers of `bembel_contract::ops::spaces`.

use bembel_core::Result;
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::words::{SpaceCreate, SpaceUpdate};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("spaces.list", list),
        route("spaces.get", get),
        route("spaces.create", create),
        route("spaces.update", update),
    ]
}

async fn list(call: Call) -> Result<Answer> {
    Answer::json(&call.state.engine.space_list(&call.actor).await?)
}

async fn get(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    Answer::json(&call.state.engine.space_get(&path.space).await?)
}

async fn create(call: Call) -> Result<Answer> {
    let create: SpaceCreate = call.json()?;
    let space = call.state.engine.space_create(&call.actor, &create).await?;
    Answer::created(&space)
}

async fn update(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let update: SpaceUpdate = call.json()?;
    let space = call.state.engine.space_update(&path.space, &update).await?;
    Answer::json(&space)
}
