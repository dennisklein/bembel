//! The handlers of `bembel_contract::ops::screens`.

use bembel_core::Result;
use bembel_core::dto::read::{
    NamePath, NewRequest, QueryDecl, QueryGetQuery, QueryListQuery, QueryRun, RequestListQuery,
    RequestPath, RequestUpdate, RequestVote, ScreenDecl, ShareScreen,
};
use bembel_engine::query::saved::etag;
use http::header;

use crate::api::observations::blocking;
use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("screens.list", screens_list),
        route("screens.get", screen_get),
        route("screens.put", screen_put),
        route("screens.delete", screen_delete),
        route("screens.share", screen_share),
        route("queries.list", queries_list),
        route("queries.get", query_get),
        route("queries.put", query_put),
        route("queries.delete", query_delete),
        route("queries.run", query_run),
        route("requests.create", request_create),
        route("requests.list", requests_list),
        route("requests.vote", request_vote),
        route("requests.update", request_update),
    ]
}

/// A JSON answer with the entity tag of a revision.
fn tagged<T: serde::Serialize>(value: &T, revision: u32) -> Result<Answer> {
    Ok(Answer::json(value)?.with_header(header::ETAG, &etag(revision)))
}

async fn screens_list(call: Call) -> Result<Answer> {
    let screens = call.state.engine.screens_list(&call.actor).await?;
    Answer::json(&screens)
}

async fn screen_get(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    let screen = call
        .state
        .engine
        .screen_get(&call.actor, &path.name)
        .await?;
    tagged(&screen, screen.revision)
}

async fn screen_put(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    let decl: ScreenDecl = call.json()?;
    let screen = call
        .state
        .engine
        .screen_put(&call.actor, &path.name, &decl, call.header("if-match"))
        .await?;
    tagged(&screen, screen.revision)
}

async fn screen_delete(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    call.state
        .engine
        .screen_delete(&call.actor, &path.name)
        .await?;
    Ok(Answer::no_content())
}

async fn screen_share(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    let body: ShareScreen = call.json()?;
    let screen = call
        .state
        .engine
        .screen_share(&call.actor, &path.name, &body.team)
        .await?;
    tagged(&screen, screen.revision)
}

async fn queries_list(call: Call) -> Result<Answer> {
    let query: QueryListQuery = call.query()?;
    let list = call.state.engine.queries_list(&call.actor, &query).await?;
    Answer::json(&list)
}

async fn query_get(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    let query: QueryGetQuery = call.query()?;
    let saved = call
        .state
        .engine
        .query_get(&call.actor, &path.name, &query)
        .await?;
    tagged(&saved, saved.revision)
}

async fn query_put(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    let decl: QueryDecl = call.json()?;
    let saved = call
        .state
        .engine
        .query_put(&call.actor, &path.name, &decl, call.header("if-match"))
        .await?;
    tagged(&saved, saved.revision)
}

async fn query_delete(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    let query: QueryListQuery = call.query()?;
    call.state
        .engine
        .query_delete(&call.actor, &path.name, query.space.as_ref())
        .await?;
    Ok(Answer::no_content())
}

async fn query_run(call: Call) -> Result<Answer> {
    let path: NamePath = call.path()?;
    let run: QueryRun = call.json()?;
    let page = call
        .state
        .engine
        .queries_run(&call.actor, &path.name, &run)
        .await?;
    Answer::json(&page)
}

async fn request_create(call: Call) -> Result<Answer> {
    let new: NewRequest = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let request = blocking(move || {
        tokio::runtime::Handle::current()
            .block_on(async move { engine.request_create(&actor, &new).await })
    })
    .await?;
    Answer::created(&request)
}

async fn requests_list(call: Call) -> Result<Answer> {
    let query: RequestListQuery = call.query()?;
    let page = call.state.engine.requests_list(&call.actor, &query).await?;
    Answer::json(&page)
}

async fn request_vote(call: Call) -> Result<Answer> {
    let path: RequestPath = call.path()?;
    let vote: RequestVote = call.json()?;
    let request = call
        .state
        .engine
        .request_vote(&call.actor, path.req, &vote)
        .await?;
    Answer::json(&request)
}

async fn request_update(call: Call) -> Result<Answer> {
    let path: RequestPath = call.path()?;
    let update: RequestUpdate = call.json()?;
    let request = call
        .state
        .engine
        .request_update(&call.actor, path.req, &update)
        .await?;
    Answer::json(&request)
}
