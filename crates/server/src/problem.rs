//! Problems as HTTP answers. See `design/contract#errors`.

use axum::response::{IntoResponse, Response};
use bembel_core::{Code, Problem};
use http::{HeaderValue, StatusCode, header};

/// The media type of a problem document.
pub const PROBLEM_JSON: &str = "application/problem+json";

/// The answer of a problem. `instance` is the path of the call. The
/// detail of a `server.error` goes to the log with the call id, never to
/// the client.
pub fn response(mut problem: Problem, instance: &str, call_id: &str) -> Response {
    if problem.is(Code::ServerError)
        && let Some(detail) = problem.detail.take()
    {
        tracing::error!(call_id, instance, detail, "server error");
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn json_of(answer: Response) -> serde_json::Value {
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn a_fault_keeps_its_detail_from_the_client() {
        let fault = Problem::internal(
            "database error 23503: insert or update on table \"edge\" violates foreign key",
        );
        let answer = response(fault, "/v1/spaces/net/branches/main/commands", "call_1");
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = json_of(answer).await;
        assert_eq!(body["code"], "server.error");
        assert_eq!(body["call_id"], "call_1");
        assert!(body.get("detail").is_none(), "{body}");
        assert!(!body.to_string().contains("edge"), "{body}");

        // Other problems keep their detail.
        let refused = Problem::not_found("no space lab");
        let body = json_of(response(refused, "/v1/spaces/lab/events", "call_2")).await;
        assert_eq!(body["detail"], "no space lab");
    }
}
