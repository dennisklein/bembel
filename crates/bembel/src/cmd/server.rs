//! `bembel server`.

use std::sync::Arc;

use bembel_core::Config;
use bembel_engine::Engine;
use bembel_server::AppState;
use opentelemetry::KeyValue;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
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
    let traces = init_log(&config)?;
    let pool = bembel_store::connect(&config.db)
        .await
        .map_err(|e| e.to_string())?;
    let engine = Engine::new(pool, config, bembel_packs::registry());
    let state = AppState::new(engine, Arc::new(Embedded));

    let stop = CancellationToken::new();
    tokio::spawn(stop_on_signal(stop.clone()));
    let served = bembel_server::serve(state, stop).await;
    if let Some(provider) = traces {
        // Sends the spans that wait in the batch.
        let flushed = tokio::task::spawn_blocking(move || provider.shutdown()).await;
        if let Ok(Err(error)) = flushed {
            tracing::warn!(%error, "the last traces are not sent");
        }
    }
    served.map_err(Failure::from)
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

/// Logs to stdout in the format of `log.format`. With
/// `tracing.otlp_endpoint`, the spans also go to that OTLP endpoint; the
/// answer is the provider that sends them.
fn init_log(config: &Config) -> Result<Option<SdkTracerProvider>, Failure> {
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = log_filter(&config.log.level);
    let log = if config.log.format == "text" {
        tracing_subscriber::fmt::layer().boxed()
    } else {
        tracing_subscriber::fmt::layer().json().boxed()
    };
    let provider = tracer_provider(&config.tracing.otlp_endpoint, &config.instance)?;
    // Only spans go to the traces. Log events can name the subject;
    // traces carry no subject.
    let traces = provider.as_ref().map(|provider| {
        tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("bembel"))
            .with_filter(tracing_subscriber::filter::filter_fn(|meta| meta.is_span()))
    });
    let result = tracing_subscriber::registry()
        .with(filter)
        .with(log)
        .with(traces)
        .try_init();
    if let Err(error) = result {
        eprintln!("bembel: the log does not start: {error}");
    }
    Ok(provider)
}

/// The URL of the OTLP/HTTP trace endpoint: the configured URL, with
/// `/v1/traces` when it has no path.
fn traces_url(endpoint: &str) -> Result<String, Failure> {
    let url = url::Url::parse(endpoint)
        .map_err(|e| Failure::from(format!("tracing.otlp_endpoint: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Failure::from(
            "tracing.otlp_endpoint: the scheme is http or https".to_owned(),
        ));
    }
    let base = endpoint.trim_end_matches('/');
    Ok(if url.path().trim_matches('/').is_empty() {
        format!("{base}/v1/traces")
    } else {
        base.to_owned()
    })
}

/// The provider that sends spans over OTLP/HTTP in batches, or `None` when
/// `tracing.otlp_endpoint` is empty.
fn tracer_provider(endpoint: &str, instance: &str) -> Result<Option<SdkTracerProvider>, Failure> {
    if endpoint.trim().is_empty() {
        return Ok(None);
    }
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(traces_url(endpoint.trim())?)
        .with_timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| Failure::from(format!("tracing.otlp_endpoint: {e}")))?;
    let resource = Resource::builder()
        .with_service_name("bembel")
        .with_attribute(KeyValue::new("service.version", env!("CARGO_PKG_VERSION")))
        .with_attribute(KeyValue::new("service.namespace", instance.to_owned()))
        .build();
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(resource)
        .build();
    Ok(Some(provider))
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
    fn the_traces_url_gets_the_path_of_otlp_http() {
        let url = |e: &str| traces_url(e).ok();
        assert_eq!(
            url("http://otel.example.org:4318").as_deref(),
            Some("http://otel.example.org:4318/v1/traces")
        );
        assert_eq!(
            url("https://otel.example.org/").as_deref(),
            Some("https://otel.example.org/v1/traces")
        );
        assert_eq!(
            url("https://otel.example.org/custom/traces").as_deref(),
            Some("https://otel.example.org/custom/traces")
        );
        assert_eq!(url("otel.example.org:4318"), None);
        assert_eq!(url("grpc://otel.example.org:4317"), None);
    }

    #[test]
    fn no_endpoint_gives_no_traces() {
        assert!(tracer_provider("", "dc1").unwrap().is_none());
    }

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
