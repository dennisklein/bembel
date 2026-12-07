//! What a handler gets and gives. Each area module binds handlers to
//! operation names; the dispatch does the rest.

use std::any::Any;
use std::future::Future;
use std::sync::Arc;

use bembel_contract::Operation;
use bembel_core::{Actor, Problem, Result};
use bembel_store::Tx;
use bytes::Bytes;
use futures::future::BoxFuture;
use http::{HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::idempotency::{AnswerHook, KeyRef};
use crate::state::AppState;

/// One call after authentication and the access check.
pub struct Call {
    pub state: AppState,
    pub actor: Actor,
    pub operation: Operation,
    /// The path parameters, by name.
    pub path: Vec<(String, String)>,
    /// The raw query string.
    pub query: Option<String>,
    pub headers: HeaderMap,
    /// The bytes of a JSON body. Empty when the entry has no JSON body.
    pub body: Bytes,
    /// The body of a multipart or stream entry. The handler takes it.
    pub stream: Option<axum::body::Body>,
    /// The claimed idempotency key of the call.
    pub key: Option<KeyRef>,
}

impl Call {
    /// The typed path parameters. A bad value gives `404`: the path names
    /// no object.
    pub fn path<T: DeserializeOwned>(&self) -> Result<T> {
        let text = serde_urlencoded::to_string(&self.path).map_err(Problem::internal)?;
        serde_urlencoded::from_str(&text).map_err(|e| Problem::not_found(e.to_string()))
    }

    /// One path parameter as text.
    pub fn path_param(&self, name: &str) -> Result<&str> {
        self.path
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .ok_or_else(|| Problem::internal(format!("no path parameter {name}")))
    }

    /// The typed query parameters. A bad value gives `400`.
    pub fn query<T: DeserializeOwned>(&self) -> Result<T> {
        serde_urlencoded::from_str(self.query.as_deref().unwrap_or(""))
            .map_err(|e| Problem::invalid_request(format!("query: {e}")))
    }

    /// The typed JSON body. Bad JSON gives `400`; a body of the wrong shape
    /// gives `422`; see [`decode`].
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        decode(&self.body)
    }

    /// A header value as text.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// Runs the engine write of the call and makes its answer with
    /// `shape`. With an idempotency key, the write transaction of the
    /// engine also stores the answer: a retry after a crash replays it and
    /// never runs the write again. See `design/contract#idempotency`.
    /// The future does not borrow the call.
    pub fn write<T, F>(
        &self,
        work: F,
        shape: fn(&T) -> Result<Answer>,
    ) -> impl Future<Output = Result<Answer>> + Send + use<T, F>
    where
        T: Any + Send + Sync,
        F: Future<Output = Result<T>> + Send,
    {
        let key = self.key.clone();
        async move {
            let value = match key {
                Some(key) => {
                    let hook = Arc::new(AnswerHook::new(key, shape));
                    bembel_engine::with_commit_hook(hook, work).await?
                }
                None => work.await?,
            };
            shape(&value)
        }
    }

    /// Commits the transaction of a write that does not run through the
    /// engine and gives its answer. With an idempotency key, the
    /// transaction also stores the answer: a retry after a crash replays it
    /// and never runs the write again. See `design/contract#idempotency`.
    /// The future does not borrow the call.
    pub fn commit<'t>(
        &self,
        tx: Tx<'t>,
        answer: Answer,
    ) -> impl Future<Output = Result<Answer>> + Send + 't {
        let key = self.key.clone();
        async move { crate::idempotency::commit(tx, key.as_ref(), answer).await }
    }
}

/// Decodes a JSON body. Bad JSON gives `400 request.invalid`. A body of the
/// wrong shape gives `422 validation.failed` with `errors[]`: the JSON
/// pointer of the member and the message. A pointer into `commands` also
/// gives `command_index`.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = serde_path_to_error::deserialize(&mut de).map_err(|error| {
        let pointer = pointer_of(error.path());
        let inner = error.into_inner();
        if inner.classify() != serde_json::error::Category::Data {
            return Problem::invalid_request(format!("body: {inner}"));
        }
        let text = inner.to_string();
        let place = format!(" at line {} column {}", inner.line(), inner.column());
        let message = text.strip_suffix(&place).unwrap_or(&text);
        let problem = Problem::validation(pointer.clone(), message);
        match command_index(&pointer) {
            Some(index) => problem.at_command(index),
            None => problem,
        }
    })?;
    de.end()
        .map_err(|e| Problem::invalid_request(format!("body: {e}")))?;
    Ok(value)
}

/// The JSON pointer of a path of the decoder. It ends at an unknown part.
fn pointer_of(path: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    let mut pointer = String::new();
    for segment in path.iter() {
        let token = match segment {
            Segment::Seq { index } => index.to_string(),
            Segment::Map { key } => key.replace('~', "~0").replace('/', "~1"),
            Segment::Enum { variant } => variant.replace('~', "~0").replace('/', "~1"),
            Segment::Unknown => break,
        };
        pointer.push('/');
        pointer.push_str(&token);
    }
    pointer
}

/// The index of a command of a batch: `/commands/<n>/...`.
fn command_index(pointer: &str) -> Option<usize> {
    pointer
        .strip_prefix("/commands/")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

/// The answer of a handler.
#[derive(Debug)]
pub enum Answer {
    Json {
        status: u16,
        body: Value,
        headers: Vec<(HeaderName, HeaderValue)>,
    },
    Bytes {
        media: &'static str,
        body: Bytes,
        headers: Vec<(HeaderName, HeaderValue)>,
    },
    Empty(u16),
}

impl Answer {
    /// `200` with a JSON body.
    pub fn json<T: Serialize>(value: &T) -> Result<Self> {
        Self::json_status(200, value)
    }

    /// `201` with a JSON body.
    pub fn created<T: Serialize>(value: &T) -> Result<Self> {
        Self::json_status(201, value)
    }

    pub fn json_status<T: Serialize>(status: u16, value: &T) -> Result<Self> {
        Ok(Answer::Json {
            status,
            body: serde_json::to_value(value).map_err(Problem::internal)?,
            headers: Vec::new(),
        })
    }

    pub fn bytes(media: &'static str, body: impl Into<Bytes>) -> Self {
        Answer::Bytes {
            media,
            body: body.into(),
            headers: Vec::new(),
        }
    }

    /// `204`.
    pub fn no_content() -> Self {
        Answer::Empty(204)
    }

    /// Adds a header, for example `ETag` or `Location`. A value that is no
    /// header text is a fault of the handler; the answer leaves it out.
    pub fn with_header(mut self, name: HeaderName, value: &str) -> Self {
        if let (Answer::Json { headers, .. } | Answer::Bytes { headers, .. }, Ok(value)) =
            (&mut self, HeaderValue::from_str(value))
        {
            headers.push((name, value));
        }
        self
    }
}

/// The code of one operation.
pub type Handler = Arc<dyn Fn(Call) -> BoxFuture<'static, Result<Answer>> + Send + Sync>;

/// A handler bound to the name of its registry entry.
#[derive(Clone)]
pub struct Route {
    pub operation: &'static str,
    pub handler: Handler,
}

/// Binds an async function to an operation name.
pub fn route<F, Fut>(operation: &'static str, handler: F) -> Route
where
    F: Fn(Call) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Answer>> + Send + 'static,
{
    Route {
        operation,
        handler: Arc::new(move |call| Box::pin(handler(call))),
    }
}

#[cfg(test)]
mod tests {
    use bembel_core::dto::branches::ApproveRequest;
    use bembel_core::{Code, CommandBatch};
    use serde_json::json;

    use super::*;

    fn refusal<T: DeserializeOwned + std::fmt::Debug>(body: Value) -> Problem {
        decode::<T>(body.to_string().as_bytes()).expect_err("a refusal")
    }

    #[test]
    fn a_wrong_shape_names_its_pointer() {
        let problem = refusal::<ApproveRequest>(json!({"forecast_hash": 7}));
        assert_eq!(problem.code, Code::ValidationFailed);
        assert_eq!(problem.extra["errors"][0]["pointer"], "/forecast_hash");
        let message = problem.extra["errors"][0]["message"].as_str().unwrap();
        assert!(message.starts_with("invalid type"), "{message}");
        assert!(!message.contains("line"), "{message}");
        assert!(problem.extra.get("command_index").is_none());

        let problem = refusal::<ApproveRequest>(json!({}));
        assert_eq!(problem.extra["errors"][0]["pointer"], "");
        assert!(
            problem.extra["errors"][0]["message"]
                .as_str()
                .unwrap()
                .contains("forecast_hash")
        );

        // The failing command of a batch.
        let problem = refusal::<CommandBatch>(json!({"commands": [
            {"op": "record.create", "kind": "lab/rack"},
            {"op": "record.create", "kind": "lab/rack", "set": 5}
        ]}));
        assert_eq!(problem.code, Code::ValidationFailed);
        let pointer = problem.extra["errors"][0]["pointer"].as_str().unwrap();
        assert!(pointer.starts_with("/commands/1"), "{pointer}");
        assert_eq!(problem.extra["command_index"], 1);
        let problem = refusal::<CommandBatch>(json!({"commands": [{"kind": "lab/rack"}]}));
        assert_eq!(problem.extra["command_index"], 0);

        // A key with `/` and `~` in a pointer.
        let problem = refusal::<std::collections::BTreeMap<String, u8>>(json!({"a/b~c": "x"}));
        assert_eq!(problem.extra["errors"][0]["pointer"], "/a~1b~0c");
    }

    #[test]
    fn bad_json_is_a_bad_request() {
        for bytes in [&b"{"[..], b"{} x", b"not json"] {
            let problem = decode::<Value>(bytes).expect_err("a refusal");
            assert_eq!(problem.code, Code::RequestInvalid, "{bytes:?}");
        }
        assert_eq!(decode::<Value>(b" {} ").unwrap(), json!({}));
    }
}
