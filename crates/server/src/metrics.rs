//! The metrics port. See `design/operations#metrics`.

use axum::Router;
use axum::routing::get;
use prometheus::{Encoder, TextEncoder};

/// The router of the metrics port: `/metrics` in the Prometheus text form.
pub fn router() -> Router {
    Router::new().route("/metrics", get(render))
}

async fn render() -> Vec<u8> {
    let mut text = Vec::new();
    if let Err(error) = TextEncoder::new().encode(&prometheus::gather(), &mut text) {
        tracing::warn!(%error, "the metrics do not encode");
    }
    text
}
