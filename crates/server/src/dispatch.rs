//! The path of one call: call id, authentication, rate limit, body,
//! access check, idempotency key, handler with time limit, answer, audit
//! row, metrics and log line. See `design/contract#conventions`.

use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{OriginalUri, RawPathParams, Request, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, on};
use bembel_contract::{Body, Client, Header, Idempotency, Method, Operation};
use bembel_core::id::CallId;
use bembel_core::{Actor, Code, Origin, Problem, SpaceName};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use http_body_util::BodyExt;
use opentelemetry::Context;
use opentelemetry::trace::{SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState};
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::call::{Answer, Call, Handler, Route};
use crate::idempotency::{self, Begin, IDEMPOTENT_REPLAYED};
use crate::security::{AuditEntry, CallInfo};
use crate::state::AppState;
use crate::{audit, limits, metrics, problem};

pub mod etag;

pub const X_CALL_ID: HeaderName = HeaderName::from_static("x-call-id");
pub const BEMBEL_ACTOR: HeaderName = HeaderName::from_static("bembel-actor");
pub const BEMBEL_ACTS_FOR: HeaderName = HeaderName::from_static("bembel-acts-for");
pub const BEMBEL_ORIGIN: HeaderName = HeaderName::from_static("bembel-origin");
pub const TRACEPARENT: HeaderName = HeaderName::from_static("traceparent");

/// The `/v1` router: one route for each registry entry with `rest`. An
/// entry without a handler answers `500 server.error`.
pub fn v1(state: &AppState, routes: Vec<Route>) -> Router<AppState> {
    let mut router = Router::new();
    for operation in state.registry.for_client(Client::Rest).copied() {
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
        let service =
            move |State(state): State<AppState>, params: RawPathParams, request: Request| {
                let handler = handler.clone();
                let path = params
                    .iter()
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect();
                async move { execute(state, operation, handler, path, request).await }
            };
        router = router.route(operation.route, on(filter, service));
    }
    router
        .fallback(no_route)
        .method_not_allowed_fallback(no_route)
}

/// The answer of a path that names no operation.
async fn no_route(State(state): State<AppState>, OriginalUri(uri): OriginalUri) -> Response {
    let call_id = new_call_id(&state);
    let mut response = problem::response(
        Problem::not_found("no operation has this method and path"),
        uri.path(),
        &call_id,
    );
    if let Ok(value) = HeaderValue::from_str(&call_id) {
        response.headers_mut().insert(X_CALL_ID, value);
    }
    metrics::observe_call("unmatched", "", 404, Duration::ZERO);
    response
}

fn new_call_id(state: &AppState) -> String {
    CallId::from(state.engine.ids.ulid()).to_string()
}

/// What the path of a call tells the log and the response.
#[derive(Default)]
struct Outcome {
    actor: Option<Actor>,
    /// The JSON body, for the audit log.
    body: Option<serde_json::Value>,
    /// The space of the object of the access rule, for the audit log.
    object_space: Option<SpaceName>,
    replayed: bool,
}

/// Runs one call of an operation: the REST routes and the MCP tools use
/// it. `path` holds the path parameters by name.
pub async fn execute(
    state: AppState,
    operation: Operation,
    handler: Option<Handler>,
    path: Vec<(String, String)>,
    request: Request,
) -> Response {
    let started = Instant::now();
    let call_id = new_call_id(&state);
    let instance = request.extensions().get::<OriginalUri>().map_or_else(
        || request.uri().path().to_owned(),
        |u| u.0.path().to_owned(),
    );
    let query = request.uri().query().map(str::to_owned);
    let parent = remote_parent(request.headers());
    let route = format!("/v1{}", operation.route);
    let span = tracing::info_span!(
        "call",
        call_id = %call_id,
        op = operation.name,
        route = %route,
        trace_id = tracing::field::Empty,
    );
    let trace_id = join_trace(&span, parent);
    span.record("trace_id", tracing::field::display(&trace_id));

    let mut outcome = Outcome::default();
    let result = call(
        &state,
        operation,
        handler,
        &path,
        &instance,
        query.as_deref(),
        request,
        &call_id,
        &mut outcome,
    )
    .instrument(span.clone())
    .await;

    let (status, failure) = match &result {
        Ok(answer) => (status_of(answer), None),
        Err(problem) => (problem.status, Some(problem)),
    };
    let entry = AuditEntry {
        actor: outcome.actor.as_ref(),
        operation: operation.name,
        call: CallInfo {
            path: &path,
            query: query.as_deref(),
            body: outcome.body.as_ref(),
        },
        status,
        problem: failure,
        call_id: &call_id,
        object_space: outcome.object_space.as_ref(),
    };
    state.audit.record(&state, &entry).await;

    let mut response = match result {
        Ok(answer) => answer_response(answer),
        Err(problem) => {
            let retry = problem.extra.get("retry_after").and_then(|v| v.as_u64());
            let mut response = problem::response(problem, &instance, &call_id);
            if let Some(Ok(value)) = retry.map(|s| HeaderValue::from_str(&s.to_string())) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
    };
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&call_id) {
        headers.insert(X_CALL_ID, value);
    }
    if outcome.replayed {
        headers.insert(IDEMPOTENT_REPLAYED, HeaderValue::from_static("true"));
    }
    if let Some(actor) = &outcome.actor {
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

    let status = response.status().as_u16();
    let duration = started.elapsed();
    metrics::observe_call(&route, operation.method.as_str(), status, duration);
    metrics::observe_pool(state.pool());
    let duration_ms = duration.as_millis() as u64;
    let subject_kind = outcome.actor.as_ref().map(|a| a.kind().as_str());
    // A log line names the subject only for refused and failed calls.
    if matches!(status, 401 | 403 | 429) || status >= 500 {
        let subject = outcome.actor.as_ref().map(|a| a.subject.to_string());
        tracing::info!(parent: &span, status, duration_ms, subject_kind, subject, "call");
    } else {
        tracing::info!(parent: &span, status, duration_ms, subject_kind, "call");
    }
    response
}

#[allow(clippy::too_many_arguments)]
async fn call(
    state: &AppState,
    operation: Operation,
    handler: Option<Handler>,
    path: &[(String, String)],
    instance: &str,
    query: Option<&str>,
    request: Request,
    call_id: &str,
    outcome: &mut Outcome,
) -> Result<Answer, Problem> {
    let (parts, body) = request.into_parts();
    origin(&parts.headers)?;
    let limit = limits::body_limit(&state.config().limits, &operation);
    if let (Some(limit), Some(length)) = (limit, content_length(&parts.headers))
        && length > limit
    {
        return Err(limits::too_large(limit));
    }

    // A refusal of a known subject keeps its actor for the audit row.
    let actor = match state.auth.authenticate(&parts, &operation, call_id).await {
        Ok(actor) => actor,
        Err(refusal) => {
            outcome.actor = refusal.actor;
            return Err(refusal.problem);
        }
    };
    outcome.actor = Some(actor.clone());
    limits::check(state, &actor, &operation)?;

    let keyed = operation.idempotency != Idempotency::None
        && parts.headers.contains_key(Header::IdempotencyKey.as_str());
    // `raw`: a multipart body that the fingerprint of the key reads.
    let (bytes, raw, stream) = match (operation.body, limit) {
        (Body::Json(_), Some(limit)) => (read(body, limit).await?, None, None),
        (Body::Multipart, Some(limit)) if keyed => {
            let raw = read(body, limit).await?;
            let stream = axum::body::Body::from(raw.clone());
            (bytes::Bytes::new(), Some(raw), Some(stream))
        }
        (Body::Multipart | Body::Stream(_), Some(limit)) => (
            bytes::Bytes::new(),
            None,
            Some(limits::limit_stream(body, limit)),
        ),
        _ => (bytes::Bytes::new(), None, None),
    };
    outcome.body = match operation.body {
        Body::Json(_) => Some(
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .map_err(|e| Problem::invalid_request(format!("body: {e}")))?,
        ),
        _ => None,
    };
    let json = outcome.body.as_ref();
    let info = CallInfo {
        path,
        query,
        body: json,
    };
    let authorized = state
        .authz
        .authorize(state, &actor, &operation, &info)
        .await;
    // The audit row names the space of the object. The handler can remove
    // the object, so the dispatch reads its space first.
    if let Some(object) = crate::access::rules::object_of(&operation.access)
        && (audit::is_audited(operation.name)
            || authorized.as_ref().is_err_and(|p| p.status == 403))
    {
        outcome.object_space = crate::access::rules::object_space(state, &actor, &info, object)
            .await
            .ok()
            .flatten();
    }
    authorized?;

    let Some(handler) = handler else {
        return Err(Problem::not_implemented(operation.name));
    };
    let claim = match idempotency::key_of(&operation, &parts.headers, json)? {
        None => None,
        Some(key) => {
            let fingerprint = idempotency::fingerprint(
                &operation,
                instance,
                query,
                &parts.headers,
                json,
                raw.as_deref(),
            );
            match idempotency::begin(state, &actor, &operation, &key, &fingerprint).await? {
                Begin::Run(claim) => Some(claim),
                Begin::Replay(answer) => {
                    outcome.replayed = true;
                    return Ok(answer);
                }
            }
        }
    };

    let work = handler(Call {
        state: state.clone(),
        actor,
        operation,
        path: path.to_vec(),
        query: query.map(str::to_owned),
        headers: parts.headers,
        body: bytes,
        stream,
        key: claim.as_ref().map(idempotency::Claim::key),
    });
    let result = match tokio::time::timeout(operation.timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(Problem::new(Code::ServerUnavailable)
            .detail(format!(
                "the call reached its time limit of {} s",
                operation.timeout.as_secs()
            ))
            .with("retry_after", 1)),
    };
    if let Some(claim) = claim {
        claim.finish(&result).await;
    }
    result
}

/// Checks the form of `Bembel-Origin`. The authenticator checks the value
/// against the token kind.
pub fn origin(headers: &HeaderMap) -> Result<Option<Origin>, Problem> {
    let Some(value) = headers.get(BEMBEL_ORIGIN) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|text| text.parse().ok())
        .map(Some)
        .ok_or_else(|| {
            Problem::invalid_request("Bembel-Origin is ui, cli, mcp, chat or adapter:<name>")
        })
}

/// The span context of a valid W3C `traceparent` header, as the remote
/// parent of the call. A bad header is ignored.
pub fn remote_parent(headers: &HeaderMap) -> Option<SpanContext> {
    let text = headers.get(TRACEPARENT)?.to_str().ok()?;
    let trace = TraceId::from_hex(&trace_id(headers)?).ok()?;
    let mut parts = text.trim().split('-').skip(2);
    let span = SpanId::from_hex(parts.next()?).ok()?;
    let flags = u8::from_str_radix(parts.next()?, 16).ok()?;
    Some(SpanContext::new(
        trace,
        span,
        TraceFlags::new(flags),
        true,
        TraceState::default(),
    ))
}

/// Makes the span of the call a child of the remote parent and returns the
/// trace id of the call. With OpenTelemetry on, a call without a parent
/// starts a new trace; else its trace id is empty.
fn join_trace(span: &tracing::Span, parent: Option<SpanContext>) -> String {
    if let Some(parent) = &parent {
        // Without the OpenTelemetry layer this does nothing.
        let _ = span.set_parent(Context::new().with_remote_span_context(parent.clone()));
    }
    let own = span.context().span().span_context().trace_id();
    if own != TraceId::INVALID {
        return own.to_string();
    }
    parent.map(|p| p.trace_id().to_string()).unwrap_or_default()
}

/// The trace id of a valid W3C `traceparent` header. A bad header is
/// ignored.
pub fn trace_id(headers: &HeaderMap) -> Option<String> {
    let text = headers.get(TRACEPARENT)?.to_str().ok()?;
    let parts: Vec<&str> = text.trim().split('-').collect();
    let hex = |s: &str, n: usize| {
        s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    match parts.as_slice() {
        [version, trace, parent, flags, ..]
            if hex(version, 2)
                && *version != "ff"
                && hex(trace, 32)
                && hex(parent, 16)
                && hex(flags, 2)
                && trace.bytes().any(|b| b != b'0')
                && parent.bytes().any(|b| b != b'0') =>
        {
            Some((*trace).to_owned())
        }
        _ => None,
    }
}

fn content_length(headers: &HeaderMap) -> Option<usize> {
    headers
        .get(header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

/// Reads a body up to the limit. A longer body gives `413`.
pub async fn read(body: axum::body::Body, limit: usize) -> Result<bytes::Bytes, Problem> {
    let limited = http_body_util::Limited::new(body, limit);
    match limited.collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(error) if over_limit(error.as_ref()) => Err(limits::too_large(limit)),
        Err(error) => Err(Problem::invalid_request(format!("body: {error}"))),
    }
}

/// True when the error, or a cause of it, is the length limit of a body.
fn over_limit(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if error.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        cause = error.source();
    }
    false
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
        // `204` and `304` have no body, but they keep their headers.
        Answer::Json {
            status: status @ (204 | 304),
            headers,
            ..
        } => (code(status).into_response(), headers),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(name: HeaderName, value: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(name, HeaderValue::from_str(value).unwrap());
        map
    }

    #[test]
    fn traceparent_forms() {
        let good = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        assert_eq!(
            trace_id(&headers(TRACEPARENT, good)).as_deref(),
            Some("4bf92f3577b34da6a3ce929d0e0e4736")
        );
        for bad in [
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6-00f067aa0ba902b7-01",
            "nonsense",
        ] {
            assert_eq!(trace_id(&headers(TRACEPARENT, bad)), None, "{bad}");
        }
        assert_eq!(trace_id(&HeaderMap::new()), None);
    }

    #[test]
    fn origin_forms() {
        assert_eq!(origin(&HeaderMap::new()).unwrap(), None);
        assert_eq!(
            origin(&headers(BEMBEL_ORIGIN, "adapter:fnt")).unwrap(),
            Some(Origin::Adapter("fnt".into()))
        );
        assert_eq!(
            origin(&headers(BEMBEL_ORIGIN, "browser"))
                .unwrap_err()
                .status,
            400
        );
    }
}
