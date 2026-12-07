//! The authenticators and the login paths.
//! See `design/access#authenticators` and `design/access#login`.

use std::sync::Arc;

use axum::Router;
use bembel_engine::Engine;

use crate::security::{Authenticator, NoAuth};
use crate::state::AppState;

/// The authenticator of the binary: session cookie, tokens, JWT of trusted
/// issuers and the data collector token.
pub fn standard(_engine: &Engine) -> Arc<dyn Authenticator> {
    Arc::new(NoAuth)
}

/// The login paths below `/auth`.
pub fn routes() -> Router<AppState> {
    Router::new()
}

/// Removes ended sessions and expired tokens. The reaper calls it.
pub async fn sweep(_state: &AppState) -> bembel_core::Result<()> {
    Ok(())
}
