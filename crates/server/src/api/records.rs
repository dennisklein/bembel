//! The handlers of `bembel_contract::ops::records`.

use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::read::{
    HistoryQuery, LookupQuery, RecordGetQuery, RecordPath, RecordQuery, SearchQuery, ThingPath,
};
use bembel_core::{PageParams, Problem, Result};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("records.get", get),
        route("records.query", query),
        route("records.history", history),
        route("records.backlinks", backlinks),
        route("things.get", thing_get),
        route("things.lookup", thing_lookup),
        route("search.run", search),
    ]
}

/// The query of `records.get`: `fields` may repeat, which the form reader
/// of the other calls does not take.
pub fn record_get_query(text: Option<&str>) -> Result<RecordGetQuery> {
    let bad = |e: String| Problem::invalid_request(format!("query: {e}"));
    let pairs: Vec<(String, String)> =
        serde_urlencoded::from_str(text.unwrap_or("")).map_err(|e| bad(e.to_string()))?;
    let mut query = RecordGetQuery::default();
    for (name, value) in pairs {
        match name.as_str() {
            "context" => {
                query.context = Some(
                    value
                        .parse()
                        .map_err(|_| bad(format!("bad context {value}")))?,
                )
            }
            "as_of" => {
                let at =
                    chrono::DateTime::parse_from_rfc3339(&value).map_err(|e| bad(e.to_string()))?;
                query.as_of = Some(at.with_timezone(&chrono::Utc));
            }
            "as_of_seq" => {
                query.as_of_seq = Some(
                    value
                        .parse()
                        .map_err(|_| bad(format!("bad as_of_seq {value}")))?,
                )
            }
            "fields" => query.fields.push(value),
            other => return Err(bad(format!("unknown parameter {other}"))),
        }
    }
    Ok(query)
}

async fn get(call: Call) -> Result<Answer> {
    let path: RecordPath = call.path()?;
    let query = record_get_query(call.query.as_deref())?;
    let view = call
        .state
        .engine
        .record_get(&call.actor, &path.space, path.thing.0, &query)
        .await?;
    Answer::json(&view)
}

async fn query(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: RecordQuery = call.json()?;
    let page = call
        .state
        .engine
        .records_query(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&page)
}

async fn history(call: Call) -> Result<Answer> {
    let path: RecordPath = call.path()?;
    let query: HistoryQuery = call.query()?;
    let page = call
        .state
        .engine
        .record_history(&call.actor, &path.space, path.thing.0, &query)
        .await?;
    Answer::json(&page)
}

async fn backlinks(call: Call) -> Result<Answer> {
    let path: RecordPath = call.path()?;
    let query: PageParams = call.query()?;
    let page = call
        .state
        .engine
        .backlinks(&call.actor, &path.space, path.thing.0, &query)
        .await?;
    Answer::json(&page)
}

async fn thing_get(call: Call) -> Result<Answer> {
    let path: ThingPath = call.path()?;
    let thing = call
        .state
        .engine
        .thing_get(&call.actor, path.thing.0)
        .await?;
    Answer::json(&thing)
}

async fn thing_lookup(call: Call) -> Result<Answer> {
    let query: LookupQuery = call.query()?;
    let things = call
        .state
        .engine
        .thing_lookup(&call.actor, &query.key)
        .await?;
    Answer::json(&things)
}

async fn search(call: Call) -> Result<Answer> {
    let query: SearchQuery = call.query()?;
    let page = call.state.engine.search(&call.actor, &query).await?;
    Answer::json(&page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_repeat_in_the_query() {
        let query = record_get_query(Some(
            "context=main&fields=config%2Fhost.fqdn&fields=size(self.host.fqdn)&as_of_seq=4",
        ))
        .unwrap();
        assert_eq!(query.fields, ["config/host.fqdn", "size(self.host.fqdn)"]);
        assert_eq!(query.as_of_seq, Some(4));
        assert!(record_get_query(Some("colour=red")).is_err());
        assert!(record_get_query(Some("as_of=yesterday")).is_err());
        assert_eq!(record_get_query(None).unwrap(), RecordGetQuery::default());
    }
}
