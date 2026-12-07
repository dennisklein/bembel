//! The router: the probes, `/v1` from the registry, `/auth`, `/mcp` and
//! the UI files.

use axum::Router;
use axum::routing::get;

use crate::state::AppState;
use crate::{api, auth, dispatch, mcp, probes, ui};

/// The router of the main port. Only the probes, the login paths and the
/// UI files are anonymous.
pub fn router(state: AppState) -> Router {
    let v1 = dispatch::v1(&state, api::routes());
    Router::new()
        .route("/livez", get(probes::livez))
        .route("/readyz", get(probes::readyz))
        .nest("/v1", v1)
        .nest("/auth", auth::routes())
        .nest("/mcp", mcp::routes())
        .fallback(get(ui::serve))
        .with_state(state)
}
