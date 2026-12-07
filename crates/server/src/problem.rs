//! Problems as HTTP answers. See `design/contract#errors`.

use axum::response::{IntoResponse, Response};
use bembel_core::Problem;
use http::{HeaderValue, StatusCode, header};

/// The media type of a problem document.
pub const PROBLEM_JSON: &str = "application/problem+json";

/// The answer of a problem. `instance` is the path of the call.
pub fn response(mut problem: Problem, instance: &str, call_id: &str) -> Response {
    problem.instance.get_or_insert_with(|| instance.to_owned());
    problem.call_id.get_or_insert_with(|| call_id.to_owned());
    let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = serde_json::to_vec(&problem).unwrap_or_default();
    let mut response = (status, body).into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
    response
}
