//! The handlers of `bembel_contract::ops::spaces`.

use bembel_core::Result;
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::words::{SpaceCreate, SpaceUpdate};

use bembel_store::DbResultExt;

use crate::api::operations;
use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("spaces.list", list),
        route("spaces.get", get),
        route("spaces.create", create),
        route("spaces.update", update),
        route("spaces.rebuild", rebuild),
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
    let work = call.state.engine.space_create(&call.actor, &create);
    call.write(work, Answer::created).await
}

async fn update(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let update: SpaceUpdate = call.json()?;
    let work = call.state.engine.space_update(&path.space, &update);
    call.write(work, Answer::json).await
}

/// `spaces.rebuild` runs as a long-running operation: a replay reads the
/// whole log of the space.
async fn rebuild(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let engine = call.state.engine.clone();
    let row = {
        let mut conn = engine.pool.acquire().await.db()?;
        engine.space(&mut conn, &path.space).await?
    };
    let space = path.space;
    operations::spawn(&call, Some(row.id), move |_progress| async move {
        let report = engine.space_rebuild(&space).await?;
        if !report.equal {
            tracing::warn!(
                %space,
                differences = report.difference_count,
                "the state tables differ from the event log"
            );
        }
        serde_json::to_value(report).map_err(bembel_core::Problem::internal)
    })
    .await
}
