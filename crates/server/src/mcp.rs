//! `/mcp`: the MCP tools of the registry over Streamable HTTP, stateless.
//! See `design/contract#mcp`.

use axum::Router;

use crate::state::AppState;

/// The routes below `/mcp`.
pub fn routes() -> Router<AppState> {
    Router::new()
}
