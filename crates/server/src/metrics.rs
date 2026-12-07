//! The metrics port. See `design/operations#metrics` and
//! `reference/config#metrics`.
//!
//! All metrics are in the default registry of the `prometheus` crate.
//! [`metrics`] gives them; the code of each area counts its own. The label
//! `route` is the route template, never the real path.

use std::sync::LazyLock;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use bembel_store::Pool;
use prometheus::{
    Encoder, HistogramOpts, HistogramVec, IntCounterVec, IntGaugeVec, Opts, TextEncoder,
};

/// The metrics of the server.
pub struct Metrics {
    /// `route`, `method`, `code`.
    pub http_requests: IntCounterVec,
    /// `route`.
    pub http_duration: HistogramVec,
    /// `space`, `op`, `result`.
    pub commands: IntCounterVec,
    /// `space`, `result`.
    pub joins: IntCounterVec,
    /// `space`.
    pub join_duration: HistogramVec,
    /// `result`: `pass`, `finding`, `error`, `cost`.
    pub rule_evaluations: IntCounterVec,
    /// `space`.
    pub open_branches: IntGaugeVec,
    /// `space`.
    pub active_holds: IntGaugeVec,
    /// `space`, `source`, `result`.
    pub observations: IntCounterVec,
    /// `target`, `result`.
    pub export_builds: IntCounterVec,
    /// `target`.
    pub export_last_pull: IntGaugeVec,
    /// `state`: `active`, `idle`.
    pub db_pool: IntGaugeVec,
    /// `dependency`.
    pub dependency_up: IntGaugeVec,
}

fn counter(name: &str, help: &str, labels: &[&str]) -> IntCounterVec {
    let metric = IntCounterVec::new(Opts::new(name, help), labels).expect("valid counter");
    register(Box::new(metric.clone()));
    metric
}

fn gauge(name: &str, help: &str, labels: &[&str]) -> IntGaugeVec {
    let metric = IntGaugeVec::new(Opts::new(name, help), labels).expect("valid gauge");
    register(Box::new(metric.clone()));
    metric
}

fn histogram(name: &str, help: &str, labels: &[&str]) -> HistogramVec {
    let metric =
        HistogramVec::new(HistogramOpts::new(name, help), labels).expect("valid histogram");
    register(Box::new(metric.clone()));
    metric
}

fn register(metric: Box<dyn prometheus::core::Collector>) {
    if let Err(error) = prometheus::register(metric) {
        tracing::warn!(%error, "a metric is not registered");
    }
}

/// The metrics of the process.
pub fn metrics() -> &'static Metrics {
    static METRICS: LazyLock<Metrics> = LazyLock::new(|| Metrics {
        http_requests: counter(
            "bembel_http_requests_total",
            "Calls of the contract.",
            &["route", "method", "code"],
        ),
        http_duration: histogram(
            "bembel_http_request_duration_seconds",
            "Duration of the calls of the contract.",
            &["route"],
        ),
        commands: counter(
            "bembel_commands_total",
            "Commands.",
            &["space", "op", "result"],
        ),
        joins: counter("bembel_joins_total", "Joins.", &["space", "result"]),
        join_duration: histogram(
            "bembel_join_duration_seconds",
            "Duration of the joins.",
            &["space"],
        ),
        rule_evaluations: counter(
            "bembel_rule_evaluations_total",
            "Rule evaluations.",
            &["result"],
        ),
        open_branches: gauge("bembel_open_branches", "Open branches.", &["space"]),
        active_holds: gauge("bembel_active_holds", "Active holds.", &["space"]),
        observations: counter(
            "bembel_observations_total",
            "Observed values.",
            &["space", "source", "result"],
        ),
        export_builds: counter(
            "bembel_export_builds_total",
            "Export builds.",
            &["target", "result"],
        ),
        export_last_pull: gauge(
            "bembel_export_last_pull_timestamp_seconds",
            "Time of the last pull of an export target.",
            &["target"],
        ),
        db_pool: gauge(
            "bembel_db_pool_connections",
            "Connections of the database pool.",
            &["state"],
        ),
        dependency_up: gauge(
            "bembel_dependency_up",
            "1 when the last check of a dependency passed.",
            &["dependency"],
        ),
    });
    &METRICS
}

/// Counts one call.
pub fn observe_call(route: &str, method: &str, status: u16, duration: Duration) {
    let m = metrics();
    m.http_requests
        .with_label_values(&[route, method, &status.to_string()])
        .inc();
    m.http_duration
        .with_label_values(&[route])
        .observe(duration.as_secs_f64());
}

/// Samples the connections of the pool.
/// Counts one export build of a target. The result is `built`, `failed`,
/// `unchanged` or `error`.
pub fn observe_build(
    space: &bembel_core::SpaceName,
    target: &str,
    outcome: &bembel_core::Result<bembel_core::dto::exports::BuildOutcome>,
) {
    use bembel_core::dto::exports::BuildState;
    let result = match outcome {
        Ok(outcome) => match outcome.state {
            Some(BuildState::Built) => "built",
            Some(BuildState::Failed) => "failed",
            None => "unchanged",
        },
        Err(_) => "error",
    };
    metrics()
        .export_builds
        .with_label_values(&[&format!("{space}/{target}"), result])
        .inc();
}

/// Notes the time of a pull of an export target.
pub fn observe_pull(space: &bembel_core::SpaceName, target: &str, at: bembel_core::Timestamp) {
    metrics()
        .export_last_pull
        .with_label_values(&[&format!("{space}/{target}")])
        .set(at.timestamp());
}

pub fn observe_pool(pool: &Pool) {
    let m = metrics();
    let size = i64::from(pool.size());
    let idle = i64::try_from(pool.num_idle()).unwrap_or(i64::MAX);
    m.db_pool.with_label_values(&["idle"]).set(idle);
    m.db_pool
        .with_label_values(&["active"])
        .set((size - idle).max(0));
}

/// The router of the metrics port: `/metrics` in the Prometheus text form.
pub fn router() -> Router {
    Router::new().route("/metrics", get(render))
}

/// The text form of all metrics.
pub fn text() -> Vec<u8> {
    // The metrics exist before the first scrape.
    let _ = metrics();
    let mut text = Vec::new();
    if let Err(error) = TextEncoder::new().encode(&prometheus::gather(), &mut text) {
        tracing::warn!(%error, "the metrics do not encode");
    }
    text
}

async fn render() -> Vec<u8> {
    text()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_show_in_the_text_form() {
        observe_call(
            "/v1/spaces/{space}/events",
            "GET",
            200,
            Duration::from_millis(3),
        );
        let text = String::from_utf8(text()).unwrap();
        assert!(text.contains(
            "bembel_http_requests_total{code=\"200\",method=\"GET\",route=\"/v1/spaces/{space}/events\"}"
        ));
        assert!(text.contains("bembel_http_request_duration_seconds_bucket"));
    }
}
