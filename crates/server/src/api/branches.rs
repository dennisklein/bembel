//! The handlers of `bembel_contract::ops::branches`.

use std::future::Future;

use bembel_core::dto::branches::{
    ApproveRequest, BranchCreate, BranchesQuery, EvidenceAdd, JoinRequest, Reason, ReviewRequest,
};
use bembel_core::dto::commands::{BranchPath, SpacePath};
use bembel_core::page::PageParams;
use bembel_core::{Problem, Result};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("branches.create", create),
        route("branches.list", list),
        route("branches.get", get),
        route("branches.diff", diff),
        route("branches.evidence-add", evidence_add),
        route("branches.evidence-list", evidence_list),
        route("branches.forecast", forecast),
        route("branches.request-review", request_review),
        route("branches.close", close),
        route("branches.approve", approve),
        route("branches.reject", reject),
        route("branches.join", join),
    ]
}

/// Runs an engine call that awaits `Engine::write` on a blocking thread.
// Send workaround: see Engine::write
pub(crate) async fn off_thread<T, F, Fut>(f: F) -> Result<T>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T>>,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || tokio::runtime::Handle::current().block_on(f()))
        .await
        .map_err(Problem::internal)?
}

async fn create(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let body: BranchCreate = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let branch =
        off_thread(move || async move { engine.branch_create(&actor, &path.space, body).await })
            .await?;
    Answer::created(&branch)
}

async fn list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: BranchesQuery = call.query()?;
    let page = call
        .state
        .engine
        .branch_list(&call.actor, &path.space, query)
        .await?;
    Answer::json(&page)
}

async fn get(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let branch = call
        .state
        .engine
        .branch_get(&call.actor, &path.space, &path.branch)
        .await?;
    Answer::json(&branch)
}

async fn diff(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let page: PageParams = call.query()?;
    let diff = call
        .state
        .engine
        .branch_diff(&call.actor, &path.space, &path.branch, page)
        .await?;
    Answer::json(&diff)
}

async fn evidence_add(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: EvidenceAdd = call.json()?;
    let evidence = call
        .state
        .engine
        .evidence_add(&call.actor, &path.space, &path.branch, body)
        .await?;
    Answer::created(&evidence)
}

async fn evidence_list(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let page: PageParams = call.query()?;
    let list = call
        .state
        .engine
        .evidence_list(&call.actor, &path.space, &path.branch, page)
        .await?;
    Answer::json(&list)
}

async fn forecast(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let forecast =
        off_thread(move || async move { engine.forecast(&actor, &path.space, &path.branch).await })
            .await?;
    Answer::json(&forecast)
}

async fn request_review(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: ReviewRequest = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let branch = off_thread(move || async move {
        engine
            .request_review(&actor, &path.space, &path.branch, body)
            .await
    })
    .await?;
    Answer::json(&branch)
}

async fn close(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: Reason = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let branch = off_thread(move || async move {
        engine
            .branch_close(&actor, &path.space, &path.branch, body)
            .await
    })
    .await?;
    Answer::json(&branch)
}

async fn approve(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: ApproveRequest = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let approval = off_thread(move || async move {
        engine
            .approve(&actor, &path.space, &path.branch, body)
            .await
    })
    .await?;
    Answer::json(&approval)
}

async fn reject(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: Reason = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let branch =
        off_thread(
            move || async move { engine.reject(&actor, &path.space, &path.branch, body).await },
        )
        .await?;
    Answer::json(&branch)
}

async fn join(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: JoinRequest = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let result =
        off_thread(
            move || async move { engine.join(&actor, &path.space, &path.branch, body).await },
        )
        .await?;
    Answer::json(&result)
}
