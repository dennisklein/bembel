//! The handlers of `bembel_contract::ops::commands`.

use bembel_core::dto::commands::{BranchPath, EventsQuery, SpacePath};
use bembel_core::{CommandBatch, Result};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("commands.submit", submit),
        route("events.list", events_list),
    ]
}

async fn submit(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let batch: CommandBatch = call.json()?;
    batch.check_shape()?;
    let result = call
        .state
        .engine
        .submit(&call.actor, &path.space, &path.branch, batch)
        .await?;
    Answer::json(&result)
}

async fn events_list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: EventsQuery = call.query()?;
    let list = call
        .state
        .engine
        .events_list(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&list)
}
