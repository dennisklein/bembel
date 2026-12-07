//! `/livez` and `/readyz`. See `design/operations#probes-and-shutdown`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::State;
use bembel_store::migrate;
use http::StatusCode;
use tokio_util::sync::CancellationToken;

use crate::auth::oidc::Provider;
use crate::metrics;
use crate::state::AppState;

/// The period of the schema check and the OIDC check.
pub const SCHEMA_CHECK_PERIOD: Duration = Duration::from_secs(30);

/// The cached input of `/readyz`.
#[derive(Debug, Default)]
pub struct Readiness {
    schema_ok: AtomicBool,
    draining: AtomicBool,
}

impl Readiness {
    pub fn is_ready(&self) -> bool {
        self.schema_ok.load(Ordering::Relaxed) && !self.draining.load(Ordering::Relaxed)
    }

    pub fn set_schema_ok(&self, ok: bool) {
        self.schema_ok.store(ok, Ordering::Relaxed);
    }

    /// The replica drains: `/readyz` fails from now on.
    pub fn drain(&self) {
        self.draining.store(true, Ordering::Relaxed);
    }
}

/// The liveness probe. It does not test the database.
pub async fn livez() -> &'static str {
    "ok\n"
}

/// The readiness probe. It reads the cached result of the schema check.
pub async fn readyz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    if state.ready.is_ready() {
        (StatusCode::OK, "ok\n")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "not ready\n")
    }
}

/// Runs the schema check one time and stores the result. The gauge
/// `bembel_dependency_up{dependency="database"}` shows it.
pub async fn check_schema(state: &AppState) -> Result<(), String> {
    let result = async {
        let mut conn = state.pool().acquire().await.map_err(|e| e.to_string())?;
        migrate::check_schema(&mut conn, env!("CARGO_PKG_VERSION")).await
    }
    .await;
    state.ready.set_schema_ok(result.is_ok());
    metrics::observe_dependency("database", result.is_ok());
    result
}

/// Reads the discovery document of the OIDC provider one time. The gauge
/// `bembel_dependency_up{dependency="oidc"}` shows the result. Without an
/// issuer there is no check.
pub async fn check_oidc(state: &AppState) -> Result<(), String> {
    let auth = &state.config().auth;
    if auth.issuer.is_empty() {
        return Ok(());
    }
    let result = Provider::get(&auth.issuer, &auth.discovery_url)
        .check()
        .await
        .map_err(|e| e.to_string());
    metrics::observe_dependency("oidc", result.is_ok());
    result
}

/// Runs the schema check and the OIDC check at start and then every 30 s,
/// until `stop`. A failed check gives a log warning.
pub async fn watch_schema(state: AppState, stop: CancellationToken) {
    let mut timer = tokio::time::interval(SCHEMA_CHECK_PERIOD);
    loop {
        tokio::select! {
            _ = stop.cancelled() => return,
            _ = timer.tick() => {
                if let Err(reason) = check_schema(&state).await {
                    tracing::warn!(reason, "the schema check fails");
                }
                if let Err(reason) = check_oidc(&state).await {
                    tracing::warn!(reason, "the OIDC check fails");
                }
            }
        }
    }
}
