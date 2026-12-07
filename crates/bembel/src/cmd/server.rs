//! `bembel server`.

use std::sync::Arc;

use bembel_core::Config;
use bembel_engine::Engine;
use bembel_server::AppState;
use tokio_util::sync::CancellationToken;

use super::{ConfigFile, Failure};
use crate::ui::Embedded;

#[derive(Debug, Clone, clap::Args)]
pub struct ServerArgs {
    #[command(flatten)]
    pub file: ConfigFile,
}

pub async fn run(args: ServerArgs) -> Result<(), Failure> {
    let config = args.file.load()?;
    init_log(&config);
    let pool = bembel_store::connect(&config.db)
        .await
        .map_err(|e| e.to_string())?;
    let engine = Engine::new(pool, config, bembel_packs::registry());
    let state = AppState::new(engine, Arc::new(Embedded));

    let stop = CancellationToken::new();
    tokio::spawn(stop_on_signal(stop.clone()));
    bembel_server::serve(state, stop)
        .await
        .map_err(Failure::from)
}

/// Logs to stdout in the format of `log.format`.
fn init_log(config: &Config) {
    let filter = tracing_subscriber::EnvFilter::try_new(&config.log.level)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let result = if config.log.format == "text" {
        builder.try_init()
    } else {
        builder.json().try_init()
    };
    if let Err(error) = result {
        eprintln!("bembel: the log does not start: {error}");
    }
}

/// Fires `stop` on SIGTERM or SIGINT.
async fn stop_on_signal(stop: CancellationToken) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = match signal(SignalKind::terminate()) {
        Ok(term) => term,
        Err(error) => {
            tracing::error!(%error, "no SIGTERM handler");
            return;
        }
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    tracing::info!("stop signal; the server drains");
    stop.cancel();
}
