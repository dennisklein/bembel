//! The handlers of `bembel_contract::ops::commands`.

use bembel_core::dto::commands::BranchPath;
use bembel_core::{CommandBatch, Result};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![route("commands.submit", submit)]
}

async fn submit(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let batch: CommandBatch = call.json()?;
    let engine = &call.state.engine;
    let result = engine
        .submit(&call.actor, &path.space, &path.branch, batch)
        .await?;
    Answer::json(&result)
}
