//! The router: the probes, `/v1` from the registry, `/auth`, `/mcp` and
//! the UI files.

use axum::Router;
use axum::routing::get;
use http::{HeaderValue, header};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::state::AppState;
use crate::{api, auth, dispatch, mcp, probes, ui};

/// The router of the main port. Only the probes, the login paths and the
/// UI files are anonymous. Each answer has `X-Content-Type-Options:
/// nosniff`.
pub fn router(state: AppState) -> Router {
    let v1 = dispatch::v1(&state, api::routes());
    Router::new()
        .route("/livez", get(probes::livez))
        .route("/readyz", get(probes::readyz))
        .nest("/v1", v1)
        .nest("/auth", auth::routes())
        .nest("/mcp", mcp::routes())
        .fallback(get(ui::serve))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .with_state(state)
}
