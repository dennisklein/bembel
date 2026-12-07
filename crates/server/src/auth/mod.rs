//! The authenticators and the login paths.
//! See `design/access#authenticators` and `design/access#login`.

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post};
use bembel_engine::Engine;
use bembel_store::DbResultExt;

use crate::security::Authenticator;
use crate::state::AppState;

pub mod login;
pub mod oidc;
pub mod secret;
pub mod session;
pub mod standard;
pub mod store;
pub mod trusted;

pub use standard::{COLLECTOR_HEADER, CSRF_HEADER, ORIGIN_HEADER, SESSION_COOKIE, Standard};

/// The authenticator of the binary: session cookie, tokens, JWT of trusted
/// issuers and the data collector token.
pub fn standard(engine: &Engine) -> Arc<dyn Authenticator> {
    Arc::new(Standard::new(engine))
}

/// The login paths below `/auth`. `/auth/login` and `/auth/callback` and
/// the device paths below `/auth/login` are anonymous.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/login", get(login::login))
        .route("/callback", get(login::callback))
        .route("/login/device", post(login::device_start))
        .route("/login/device/token", post(login::device_token))
        .route("/logout", post(login::logout))
}

/// Removes ended sessions and expired tokens. The reaper calls it.
pub async fn sweep(state: &AppState) -> bembel_core::Result<()> {
    let now = state.engine.clock.now();
    let mut conn = state.pool().acquire().await.db()?;
    let (sessions, tokens) = store::sweep(&mut conn, now).await.db()?;
    if sessions + tokens > 0 {
        tracing::debug!(
            sessions,
            tokens,
            "the sweep removed ended sessions and tokens"
        );
    }
    Ok(())
}
