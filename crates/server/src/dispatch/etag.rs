//! `ETag`, `If-Match` and `If-None-Match` for declarations and bundles.
//! See `design/contract#conventions`.

use bembel_core::{Code, Problem, Result};
use http::{HeaderMap, header};

use crate::call::{Answer, Call};

/// The strong entity tag of a version text: `"<version>"`.
pub fn tag(version: impl std::fmt::Display) -> String {
    format!("\"{version}\"")
}

/// The tags of a header list. `None` for `*`.
fn tags(value: &str) -> Option<Vec<&str>> {
    let value = value.trim();
    if value == "*" {
        return None;
    }
    Some(
        value
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect(),
    )
}

/// The opaque part of a tag, without `W/`.
fn opaque(tag: &str) -> &str {
    tag.strip_prefix("W/").unwrap_or(tag)
}

/// Checks `If-Match` against the tag of the current declaration. `None`:
/// the declaration does not exist yet. No header passes. A mismatch gives
/// `412 precondition.failed` with the member `current_etag`.
pub fn check_if_match(headers: &HeaderMap, current: Option<&str>) -> Result<()> {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return Ok(());
    };
    let value = value
        .to_str()
        .map_err(|_| Problem::invalid_request("If-Match is no text"))?;
    // Strong comparison: a weak tag never matches.
    let matches = match (tags(value), current) {
        (None, Some(_)) => true,
        (Some(list), Some(current)) => list.iter().any(|t| !t.starts_with("W/") && *t == current),
        (_, None) => false,
    };
    if matches {
        Ok(())
    } else {
        let mut problem = Problem::new(Code::PreconditionFailed);
        problem = match current {
            Some(current) => problem.with("current_etag", current),
            None => problem.detail("the declaration does not exist"),
        };
        Err(problem)
    }
}

/// True when `If-None-Match` names the current tag: the client has it.
/// Weak comparison.
pub fn not_modified(headers: &HeaderMap, current: &str) -> bool {
    let Some(value) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    match tags(value) {
        None => true,
        Some(list) => list.iter().any(|t| opaque(t) == opaque(current)),
    }
}

/// [`check_if_match`] for a call.
pub fn if_match(call: &Call, current: Option<&str>) -> Result<()> {
    check_if_match(&call.headers, current)
}

/// The `304` answer with the current `ETag` when `If-None-Match` names
/// the current tag.
pub fn if_none_match(call: &Call, current: &str) -> Option<Answer> {
    not_modified(&call.headers, current).then(|| {
        let answer = Answer::Json {
            status: 304,
            body: serde_json::Value::Null,
            headers: Vec::new(),
        };
        answer.with_header(header::ETAG, current)
    })
}

/// Adds the `ETag` header to an answer.
pub fn with_tag(answer: Answer, current: &str) -> Answer {
    answer.with_header(header::ETAG, current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    fn headers(name: header::HeaderName, value: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(name, HeaderValue::from_str(value).unwrap());
        map
    }

    #[test]
    fn if_match_rules() {
        let current = tag(7);
        assert_eq!(current, "\"7\"");
        assert!(check_if_match(&HeaderMap::new(), Some(&current)).is_ok());
        assert!(check_if_match(&headers(header::IF_MATCH, "\"7\""), Some(&current)).is_ok());
        assert!(check_if_match(&headers(header::IF_MATCH, "\"6\", \"7\""), Some(&current)).is_ok());
        assert!(check_if_match(&headers(header::IF_MATCH, "*"), Some(&current)).is_ok());

        let stale =
            check_if_match(&headers(header::IF_MATCH, "\"6\""), Some(&current)).unwrap_err();
        assert_eq!(stale.status, 412);
        assert_eq!(stale.extra["current_etag"], "\"7\"");
        assert!(check_if_match(&headers(header::IF_MATCH, "W/\"7\""), Some(&current)).is_err());
        assert!(check_if_match(&headers(header::IF_MATCH, "*"), None).is_err());
    }

    #[test]
    fn if_none_match_rules() {
        let current = tag("gen-4");
        assert!(!not_modified(&HeaderMap::new(), &current));
        assert!(not_modified(
            &headers(header::IF_NONE_MATCH, "\"gen-4\""),
            &current
        ));
        assert!(not_modified(
            &headers(header::IF_NONE_MATCH, "W/\"gen-4\""),
            &current
        ));
        assert!(not_modified(&headers(header::IF_NONE_MATCH, "*"), &current));
        assert!(!not_modified(
            &headers(header::IF_NONE_MATCH, "\"gen-3\""),
            &current
        ));
    }
}
