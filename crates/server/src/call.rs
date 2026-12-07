//! What a handler gets and gives. Each area module binds handlers to
//! operation names; the dispatch does the rest.

use std::any::Any;
use std::future::Future;
use std::sync::Arc;

use bembel_contract::Operation;
use bembel_core::{Actor, Code, Problem, Result};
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
    /// gives `422`.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|e| match e.classify() {
            serde_json::error::Category::Data => {
                Problem::new(Code::ValidationFailed).detail(e.to_string())
            }
            _ => Problem::invalid_request(format!("body: {e}")),
        })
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
