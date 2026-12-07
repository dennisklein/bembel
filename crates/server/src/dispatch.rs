//! The path of one call: call id, authentication, body, access check,
//! handler, answer. See `design/contract#conventions`.

use axum::Router;
use axum::extract::{OriginalUri, RawPathParams, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, on};
use bembel_contract::{Body, Method, Operation};
use bembel_core::id::CallId;
use bembel_core::{Actor, Code, Problem};
use http::{HeaderName, HeaderValue, StatusCode, header};
use http_body_util::BodyExt;

use crate::call::{Answer, Call, Handler, Route};
use crate::problem;
use crate::security::{AuditEntry, CallInfo};
use crate::state::AppState;

pub const X_CALL_ID: HeaderName = HeaderName::from_static("x-call-id");
pub const BEMBEL_ACTOR: HeaderName = HeaderName::from_static("bembel-actor");
pub const BEMBEL_ACTS_FOR: HeaderName = HeaderName::from_static("bembel-acts-for");

/// The `/v1` router: one route for each registry entry with `rest`. An
/// entry without a handler answers `500 server.error`.
pub fn v1(state: &AppState, routes: Vec<Route>) -> Router<AppState> {
    let mut router = Router::new();
    for operation in state.registry.iter().copied() {
        let handler = routes
            .iter()
            .find(|r| r.operation == operation.name)
            .map(|r| r.handler.clone());
        let filter = match operation.method {
            Method::Get => MethodFilter::GET,
            Method::Post => MethodFilter::POST,
            Method::Put => MethodFilter::PUT,
            Method::Patch => MethodFilter::PATCH,
            Method::Delete => MethodFilter::DELETE,
        };
        let service = move |State(state): State<AppState>,
                            OriginalUri(uri): OriginalUri,
                            params: RawPathParams,
                            request: Request| {
            let handler = handler.clone();
            async move { run(state, operation, handler, uri.path(), params, request).await }
        };
        router = router.route(operation.route, on(filter, service));
    }
    router.fallback(
        |State(state): State<AppState>, OriginalUri(uri): OriginalUri| async move {
            let call_id = new_call_id(&state);
            problem::response(Problem::not_found("no such path"), uri.path(), &call_id)
        },
    )
}

fn new_call_id(state: &AppState) -> String {
    CallId::from(state.engine.ids.ulid()).to_string()
}

/// Runs one call and writes its audit entry.
async fn run(
    state: AppState,
    operation: Operation,
    handler: Option<Handler>,
    instance: &str,
    params: RawPathParams,
    request: Request,
) -> Response {
    let call_id = new_call_id(&state);
    let path: Vec<(String, String)> = params
        .iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let query = request.uri().query().map(str::to_owned);

    let mut actor = None;
    let result = call(
        &state, operation, handler, &path, &query, request, &call_id, &mut actor,
    )
    .await;
    let (status, failure) = match &result {
        Ok(answer) => (status_of(answer), None),
        Err(problem) => (problem.status, Some(problem)),
    };
    let entry = AuditEntry {
        actor: actor.as_ref(),
        operation: operation.name,
        call: CallInfo {
            path: &path,
            query: query.as_deref(),
            body: None,
        },
        status,
        problem: failure,
        call_id: &call_id,
    };
    state.audit.record(&state, &entry).await;

    let mut response = match result {
        Ok(answer) => answer_response(answer),
        Err(problem) => problem::response(problem, instance, &call_id),
    };
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&call_id) {
        headers.insert(X_CALL_ID, value);
    }
    if let Some(actor) = &actor {
        if let Ok(value) = HeaderValue::from_str(&actor.subject.to_string()) {
            headers.insert(BEMBEL_ACTOR, value);
        }
        if let Some(Ok(value)) = actor
            .acts_for
            .map(|s| HeaderValue::from_str(&s.to_string()))
        {
            headers.insert(BEMBEL_ACTS_FOR, value);
        }
    }
    response
}

#[allow(clippy::too_many_arguments)]
async fn call(
    state: &AppState,
    operation: Operation,
    handler: Option<Handler>,
    path: &[(String, String)],
    query: &Option<String>,
    request: Request,
    call_id: &str,
    actor_out: &mut Option<Actor>,
) -> Result<Answer, Problem> {
    let (parts, body) = request.into_parts();
    let actor = state.auth.authenticate(&parts, &operation, call_id).await?;
    *actor_out = Some(actor.clone());

    let (bytes, stream) = match operation.body {
        Body::Json(_) => (read(body, state.config().limits.body_bytes).await?, None),
        Body::None => (bytes::Bytes::new(), None),
        Body::Multipart | Body::Stream(_) => (bytes::Bytes::new(), Some(body)),
    };
    let json = match operation.body {
        Body::Json(_) => Some(
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .map_err(|e| Problem::invalid_request(format!("body: {e}")))?,
        ),
        _ => None,
    };
    let info = CallInfo {
        path,
        query: query.as_deref(),
        body: json.as_ref(),
    };
    state
        .authz
        .authorize(state, &actor, &operation, &info)
        .await?;

    let Some(handler) = handler else {
        return Err(Problem::not_implemented(operation.name));
    };
    handler(Call {
        state: state.clone(),
        actor,
        operation,
        path: path.to_vec(),
        query: query.clone(),
        headers: parts.headers,
        body: bytes,
        stream,
    })
    .await
}

/// Reads a body up to the limit. A longer body gives `413`.
pub async fn read(body: axum::body::Body, limit: usize) -> Result<bytes::Bytes, Problem> {
    let limited = http_body_util::Limited::new(body, limit);
    match limited.collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(error) if error.is::<http_body_util::LengthLimitError>() => {
            Err(Problem::new(Code::PayloadTooLarge).detail(format!("the limit is {limit} bytes")))
        }
        Err(error) => Err(Problem::invalid_request(format!("body: {error}"))),
    }
}

fn status_of(answer: &Answer) -> u16 {
    match answer {
        Answer::Json { status, .. } => *status,
        Answer::Bytes { .. } => 200,
        Answer::Empty(status) => *status,
    }
}

fn answer_response(answer: Answer) -> Response {
    let code = |status: u16| StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    let (mut response, extra) = match answer {
        Answer::Json {
            status,
            body,
            headers,
        } => {
            let mut response =
                (code(status), serde_json::to_vec(&body).unwrap_or_default()).into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            (response, headers)
        }
        Answer::Bytes {
            media,
            body,
            headers,
        } => {
            let mut response = body.into_response();
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(media));
            (response, headers)
        }
        Answer::Empty(status) => (code(status).into_response(), Vec::new()),
    };
    for (name, value) in extra {
        response.headers_mut().insert(name, value);
    }
    response
}
