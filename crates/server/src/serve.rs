//! The run of the server: listeners, workers and the shutdown.
//! See `design/operations#probes-and-shutdown`.

use std::time::Duration;

use bembel_core::config::listen_addr;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::state::AppState;
use crate::{metrics, probes, router, secrets, workers};

/// The longest wait for running calls after the stop signal.
pub const DRAIN: Duration = Duration::from_secs(30);

/// Serves the main port and the metrics port until `stop`. Then the
/// replica fails `/readyz`, waits for running calls and stops the workers.
pub async fn serve(state: AppState, stop: CancellationToken) -> Result<(), String> {
    let main = TcpListener::bind(listen_addr(&state.config().listen)?)
        .await
        .map_err(|e| format!("listen {}: {e}", state.config().listen))?;
    let side = TcpListener::bind(listen_addr(&state.config().metrics_listen)?)
        .await
        .map_err(|e| format!("listen {}: {e}", state.config().metrics_listen))?;
    tracing::info!(listen = %state.config().listen, "the server listens");

    let background = CancellationToken::new();
    let schema = tokio::spawn(probes::watch_schema(state.clone(), background.clone()));
    let jobs = tokio::spawn(workers::run(state.clone(), background.clone()));
    let credentials = tokio::spawn(secrets::watch_db(state.clone(), background.clone()));
    let side_stop = background.clone();
    let side_task = tokio::spawn(async move {
        axum::serve(side, metrics::router())
            .with_graceful_shutdown(side_stop.cancelled_owned())
            .await
    });

    let ready = state.ready.clone();
    let drain = stop.clone();
    let calls = axum::serve(main, router(state)).with_graceful_shutdown(async move {
        drain.cancelled().await;
        ready.drain();
    });
    let served = tokio::select! {
        result = calls => result.map_err(|e| e.to_string()),
        _ = async { stop.cancelled().await; tokio::time::sleep(DRAIN).await } => Ok(()),
    };

    background.cancel();
    let _ = tokio::join!(schema, jobs, credentials, side_task);
    served
}
