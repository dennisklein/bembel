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

/// The directive for the notices of PostgreSQL. The start of the server
/// makes partitions with `CREATE TABLE IF NOT EXISTS`, and each existing
/// table gives a notice. They go to the log only at `warn`.
const NOTICES: &str = "sqlx::postgres::notice=warn";

/// The log filter of `log.level`. A level that names `sqlx` keeps its own
/// directives for sqlx.
fn log_filter(level: &str) -> tracing_subscriber::EnvFilter {
    let text = if level.contains("sqlx") {
        level.to_owned()
    } else {
        format!("{level},{NOTICES}")
    };
    tracing_subscriber::EnvFilter::try_new(text)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(format!("info,{NOTICES}")))
}

/// Logs to stdout in the format of `log.format`.
fn init_log(config: &Config) {
    let filter = log_filter(&config.log.level);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_of_postgres_go_to_warn() {
        assert_eq!(
            log_filter("info").to_string(),
            "sqlx::postgres::notice=warn,info"
        );
        assert_eq!(log_filter("debug,sqlx=info").to_string(), "sqlx=info,debug");
        // A bad level falls back to `info`.
        assert_eq!(
            log_filter("info,[").to_string(),
            "sqlx::postgres::notice=warn,info"
        );
    }
}
