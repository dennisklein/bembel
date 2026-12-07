//! The handlers of `bembel_contract::ops::findings`.

use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::rules::{
    FindingsQuery, ProfileGapPath, ProfileGapQuery, TaskClose, TaskPath, TasksQuery,
};
use bembel_core::{Problem, Result};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("records.profile-gap", profile_gap),
        route("findings.list", findings_list),
        route("tasks.list", tasks_list),
        route("tasks.close", task_close),
    ]
}

async fn profile_gap(call: Call) -> Result<Answer> {
    let path: ProfileGapPath = call.path()?;
    let query: ProfileGapQuery = call.query()?;
    let gap = call
        .state
        .engine
        .profile_gap(
            &call.actor,
            &path.space,
            &path.thing,
            &path.profile,
            query.context.unwrap_or_default(),
        )
        .await?;
    Answer::json(&gap)
}

async fn findings_list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: FindingsQuery = call.query()?;
    let page = call
        .state
        .engine
        .findings_list(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&page)
}

async fn tasks_list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: TasksQuery = call.query()?;
    let page = call
        .state
        .engine
        .tasks_list(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&page)
}

async fn task_close(call: Call) -> Result<Answer> {
    let path: TaskPath = call.path()?;
    let body: TaskClose = call.json()?;
    let engine = call.state.engine.clone();
    let actor = call.actor.clone();
    // Send workaround: see Engine::write
    let task = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current().block_on(async move {
            engine
                .task_close(&actor, &path.space, &path.task, &body)
                .await
        })
    })
    .await
    .map_err(|e| Problem::internal(e.to_string()))??;
    Answer::json(&task)
}
