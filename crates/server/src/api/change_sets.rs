//! The handlers of `bembel_contract::ops::change_sets`.

use bembel_core::Result;
use bembel_core::dto::branches::{
    ChangeSetAddSpace, ChangeSetCreate, ChangeSetPath, ChangeSetsQuery, Reason,
};

use crate::api::branches::off_thread;
use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("change-sets.create", create),
        route("change-sets.list", list),
        route("change-sets.get", get),
        route("change-sets.add-space", add_space),
        route("change-sets.stop", stop),
    ]
}

async fn create(call: Call) -> Result<Answer> {
    let body: ChangeSetCreate = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let set =
        off_thread(move || async move { engine.change_set_create(&actor, body).await }).await?;
    Answer::created(&set)
}

async fn list(call: Call) -> Result<Answer> {
    let query: ChangeSetsQuery = call.query()?;
    let page = call
        .state
        .engine
        .change_set_list(&call.actor, query)
        .await?;
    Answer::json(&page)
}

async fn get(call: Call) -> Result<Answer> {
    let path: ChangeSetPath = call.path()?;
    let set = call
        .state
        .engine
        .change_set_get(&call.actor, &path.cs)
        .await?;
    Answer::json(&set)
}

async fn add_space(call: Call) -> Result<Answer> {
    let path: ChangeSetPath = call.path()?;
    let body: ChangeSetAddSpace = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let branch =
        off_thread(
            move || async move { engine.change_set_add_space(&actor, &path.cs, body).await },
        )
        .await?;
    Answer::created(&branch)
}

async fn stop(call: Call) -> Result<Answer> {
    let path: ChangeSetPath = call.path()?;
    let body: Reason = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let set =
        off_thread(move || async move { engine.change_set_stop(&actor, &path.cs, body).await })
            .await?;
    Answer::json(&set)
}
