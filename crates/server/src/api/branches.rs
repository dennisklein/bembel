//! The handlers of `bembel_contract::ops::branches`.

use bembel_core::Result;
use bembel_core::dto::branches::{
    ApproveRequest, BranchCreate, BranchIdPath, BranchesQuery, EvidenceAdd, JoinRequest, Reason,
    ReviewRequest,
};
use bembel_core::dto::commands::{BranchPath, SpacePath};
use bembel_core::page::PageParams;

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("branches.create", create),
        route("branches.list", list),
        route("branches.get", get),
        route("branches.get-by-id", get_by_id),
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

async fn create(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let body: BranchCreate = call.json()?;
    let (engine, actor) = (&call.state.engine, &call.actor);
    let work = engine.branch_create(actor, &path.space, body);
    call.write(work, Answer::created).await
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

async fn get_by_id(call: Call) -> Result<Answer> {
    let path: BranchIdPath = call.path()?;
    let branch = call
        .state
        .engine
        .branch_get_by_id(&call.actor, &path.branch)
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
    let (engine, actor) = (&call.state.engine, &call.actor);
    let work = engine.evidence_add(actor, &path.space, &path.branch, body);
    call.write(work, Answer::created).await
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
    let (engine, actor) = (&call.state.engine, &call.actor);
    let forecast = engine.forecast(actor, &path.space, &path.branch).await?;
    Answer::json(&forecast)
}

async fn request_review(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: ReviewRequest = call.json()?;
    let (engine, actor) = (&call.state.engine, &call.actor);
    let work = engine.request_review(actor, &path.space, &path.branch, body);
    call.write(work, Answer::json).await
}

async fn close(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: Reason = call.json()?;
    let (engine, actor) = (&call.state.engine, &call.actor);
    let work = engine.branch_close(actor, &path.space, &path.branch, body);
    call.write(work, Answer::json).await
}

async fn approve(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: ApproveRequest = call.json()?;
    let (engine, actor) = (&call.state.engine, &call.actor);
    let work = engine.approve(actor, &path.space, &path.branch, body);
    call.write(work, Answer::json).await
}

async fn reject(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: Reason = call.json()?;
    let (engine, actor) = (&call.state.engine, &call.actor);
    let work = engine.reject(actor, &path.space, &path.branch, body);
    call.write(work, Answer::json).await
}

async fn join(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let body: JoinRequest = call.json()?;
    let (engine, actor) = (&call.state.engine, &call.actor);
    let work = engine.join(actor, &path.space, &path.branch, body);
    call.write(work, Answer::json).await
}
