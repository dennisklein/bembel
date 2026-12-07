//! The handlers of `bembel_contract::ops::words`.

use bembel_core::Result;
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::words::{
    DeclarationCheck, SchemaQuery, WordGetQuery, WordPath, WordSearch, WordsQuery,
};

use crate::call::{Answer, Call, Route, route};
use crate::dispatch::etag;

pub fn routes() -> Vec<Route> {
    vec![
        route("words.list", list),
        route("words.get", get),
        route("words.use", usage),
        route("words.schema", schema),
        route("words.search", search),
        route("declarations.check", check),
    ]
}

async fn list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: WordsQuery = call.query()?;
    let page = call
        .state
        .engine
        .words_list(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&page)
}

async fn get(call: Call) -> Result<Answer> {
    let path: WordPath = call.path()?;
    let query: WordGetQuery = call.query()?;
    let word = call
        .state
        .engine
        .words_get(&call.actor, &path.space, &path.word()?, &query)
        .await?;
    Answer::json(&word)
}

async fn usage(call: Call) -> Result<Answer> {
    let path: WordPath = call.path()?;
    let usage = call
        .state
        .engine
        .words_use(&call.actor, &path.space, &path.word()?)
        .await?;
    Answer::json(&usage)
}

/// The schema with its `ETag`. A matching `If-None-Match` gives `304`
/// with the tag.
async fn schema(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: SchemaQuery = call.query()?;
    let document = call
        .state
        .engine
        .words_schema(&call.actor, &path.space, &query)
        .await?;
    if let Some(cached) = etag::if_none_match(&call, &document.etag) {
        return Ok(cached);
    }
    Ok(etag::with_tag(
        Answer::json(&document.schema)?,
        &document.etag,
    ))
}

async fn search(call: Call) -> Result<Answer> {
    let search: WordSearch = call.json()?;
    let page = call.state.engine.words_search(&call.actor, &search).await?;
    Answer::json(&page)
}

async fn check(call: Call) -> Result<Answer> {
    let check: DeclarationCheck = call.json()?;
    let report = call
        .state
        .engine
        .check_declarations(&call.actor, &check)
        .await?;
    Answer::json(&report)
}
