//! The handlers of `bembel_contract::ops::words`.

use bembel_core::Result;
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::words::{
    DeclarationCheck, SchemaQuery, WordGetQuery, WordPath, WordSearch, WordsQuery,
};
use http::header::ETAG;

use crate::call::{Answer, Call, Route, route};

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

/// The schema with its `ETag`. A matching `If-None-Match` gives `304`.
async fn schema(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: SchemaQuery = call.query()?;
    let document = call
        .state
        .engine
        .words_schema(&call.actor, &path.space, &query)
        .await?;
    if call
        .header("if-none-match")
        .is_some_and(|tags| matches_etag(tags, &document.etag))
    {
        return Ok(Answer::Empty(304));
    }
    Ok(Answer::json(&document.schema)?.with_header(ETAG, &document.etag))
}

/// True when an `If-None-Match` list holds the tag, or is `*`. A weak tag
/// matches too.
fn matches_etag(tags: &str, etag: &str) -> bool {
    tags.split(',')
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_none_match_lists() {
        assert!(matches_etag("\"4-9\"", "\"4-9\""));
        assert!(matches_etag("\"1-1\", W/\"4-9\"", "\"4-9\""));
        assert!(matches_etag("*", "\"4-9\""));
        assert!(!matches_etag("\"4-8\"", "\"4-9\""));
    }
}
