//! The metrics port. See `design/operations#metrics` and
//! `reference/config#metrics`.
//!
//! All metrics are in the default registry of the `prometheus` crate.
//! [`metrics`] gives them; the code of each area counts its own. The engine
//! counts through [`EngineMeter`]. [`about`] lists the metrics for the
//! reference page. The label `route` is the route template, never the real
//! path.

use std::sync::LazyLock;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use bembel_core::SpaceName;
use bembel_engine::{Meter, RuleCounts};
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
    /// `result`: `delivered`, `failed`, `dead`.
    pub webhook_deliveries: IntCounterVec,
    /// `target`, `result`: `pushed`, `merged`, `failed`.
    pub export_pushes: IntCounterVec,
    /// `purpose`, `result`.
    pub outbound_calls: IntCounterVec,
    /// `state`: `active`, `idle`.
    pub db_pool: IntGaugeVec,
    /// `dependency`.
    pub dependency_up: IntGaugeVec,
}

/// One metric as `reference/config#metrics` lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct About {
    pub name: &'static str,
    /// `counter`, `gauge` or `histogram`.
    pub kind: &'static str,
    pub labels: &'static [&'static str],
    pub help: &'static str,
}

/// Registers the metrics and notes each one for [`about`].
#[derive(Default)]
struct Build(Vec<About>);

type Labels = &'static [&'static str];

impl Build {
    fn note(&mut self, name: &'static str, kind: &'static str, help: &'static str, labels: Labels) {
        self.0.push(About {
            name,
            kind,
            labels,
            help,
        });
    }

    fn counter(&mut self, name: &'static str, help: &'static str, labels: Labels) -> IntCounterVec {
        self.note(name, "counter", help, labels);
        let metric = IntCounterVec::new(Opts::new(name, help), labels).expect("valid counter");
        register(Box::new(metric.clone()));
        metric
    }

    fn gauge(&mut self, name: &'static str, help: &'static str, labels: Labels) -> IntGaugeVec {
        self.note(name, "gauge", help, labels);
        let metric = IntGaugeVec::new(Opts::new(name, help), labels).expect("valid gauge");
        register(Box::new(metric.clone()));
        metric
    }

    fn histogram(
        &mut self,
        name: &'static str,
        help: &'static str,
        labels: Labels,
    ) -> HistogramVec {
        self.note(name, "histogram", help, labels);
        let metric =
            HistogramVec::new(HistogramOpts::new(name, help), labels).expect("valid histogram");
        register(Box::new(metric.clone()));
        metric
    }
}

fn register(metric: Box<dyn prometheus::core::Collector>) {
    if let Err(error) = prometheus::register(metric) {
        tracing::warn!(%error, "a metric is not registered");
    }
}

static METRICS: LazyLock<(Metrics, Vec<About>)> = LazyLock::new(|| {
    let mut b = Build::default();
    let metrics = Metrics {
        http_requests: b.counter(
            "bembel_http_requests_total",
            "Calls of the contract.",
            &["route", "method", "code"],
        ),
        http_duration: b.histogram(
            "bembel_http_request_duration_seconds",
            "The duration of the calls of the contract.",
            &["route"],
        ),
        commands: b.counter(
            "bembel_commands_total",
            "Commands, one for each command of a batch. `result`: `ok`, `dry_run`, \
             `failed` (an answer with a 4xx status) or `error`.",
            &["space", "op", "result"],
        ),
        joins: b.counter(
            "bembel_joins_total",
            "Joins. `result`: `ok`, `failed` (an answer with a 4xx status) or `error`.",
            &["space", "result"],
        ),
        join_duration: b.histogram(
            "bembel_join_duration_seconds",
            "The duration of the joins.",
            &["space"],
        ),
        rule_evaluations: b.counter(
            "bembel_rule_evaluations_total",
            "Evaluations of a rule for one record. `result`: `pass`, `finding`, `error` \
             or `cost` (over the cost limit).",
            &["result"],
        ),
        open_branches: b.gauge(
            "bembel_open_branches",
            "Branches in the state `open`, `review` or `approved`.",
            &["space"],
        ),
        active_holds: b.gauge("bembel_active_holds", "Active holds.", &["space"]),
        observations: b.counter(
            "bembel_observations_total",
            "Observed values of the calls that succeed. `result`: `accepted` or `rejected`.",
            &["space", "source", "result"],
        ),
        export_builds: b.counter(
            "bembel_export_builds_total",
            "Export builds. `result`: `built`, `failed`, `unchanged` or `error`.",
            &["target", "result"],
        ),
        export_last_pull: b.gauge(
            "bembel_export_last_pull_timestamp_seconds",
            "The time of the last pull of an export target.",
            &["target"],
        ),
        webhook_deliveries: b.counter(
            "bembel_webhook_deliveries_total",
            "Attempts to deliver an event to a webhook. `result`: `delivered` (a 2xx \
             answer), `failed` (another attempt follows) or `dead` (the last attempt \
             failed).",
            &["result"],
        ),
        export_pushes: b.counter(
            "bembel_export_pushes_total",
            "Pushes of export builds to a forge or a Chef Server. `result`: `pushed` \
             (the merge request or the items are written), `merged` (the merge request \
             is merged) or `failed` (another attempt follows).",
            &["target", "result"],
        ),
        outbound_calls: b.counter(
            "bembel_outbound_calls_total",
            "Calls of the outbound client. `purpose`: for example `webhook`. `result`: \
             `ok` (any HTTP answer), `denied` (the deny list or the host list), `timeout` \
             or `failed`.",
            &["purpose", "result"],
        ),
        db_pool: b.gauge(
            "bembel_db_pool_connections",
            "Connections of the database pool. `state`: `active` or `idle`.",
            &["state"],
        ),
        dependency_up: b.gauge(
            "bembel_dependency_up",
            "1 when the last check of a dependency passed, else 0. `dependency`: \
             `database` or `oidc`.",
            &["dependency"],
        ),
    };
    (metrics, b.0)
});

/// The metrics of the process.
pub fn metrics() -> &'static Metrics {
    &METRICS.0
}

/// All metrics of [`metrics`], in their order.
pub fn about() -> &'static [About] {
    &METRICS.1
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
        .set(at.as_second());
}

/// Counts one attempt of a webhook delivery.
pub fn observe_delivery(result: &str) {
    metrics()
        .webhook_deliveries
        .with_label_values(&[result])
        .inc();
}

/// Counts one push of an export build.
pub fn observe_push(target: &str, result: &str) {
    metrics()
        .export_pushes
        .with_label_values(&[target, result])
        .inc();
}

/// The observer of the outbound client: counts each call.
pub fn outbound_observer() -> bembel_outbound::Observer {
    std::sync::Arc::new(|purpose, result| {
        metrics()
            .outbound_calls
            .with_label_values(&[purpose, result])
            .inc();
    })
}

/// The outbound client of a configuration, with the metric.
pub fn outbound_client(config: &bembel_core::Config) -> bembel_outbound::Outbound {
    match bembel_outbound::from_config(config) {
        Ok(client) => client,
        Err(error) => {
            // `config check` refuses a bad list; deny all private ranges.
            tracing::error!(%error, "the outbound configuration is not valid");
            bembel_outbound::Outbound::new(bembel_outbound::Policy::default(), None)
        }
    }
    .with_observer(outbound_observer())
}

/// Samples the connections of the pool.
pub fn observe_pool(pool: &Pool) {
    let m = metrics();
    let size = i64::from(pool.size());
    let idle = i64::try_from(pool.num_idle()).unwrap_or(i64::MAX);
    m.db_pool.with_label_values(&["idle"]).set(idle);
    m.db_pool
        .with_label_values(&["active"])
        .set((size - idle).max(0));
}

/// Notes the result of a check of a dependency: `database` or `oidc`.
pub fn observe_dependency(dependency: &str, up: bool) {
    metrics()
        .dependency_up
        .with_label_values(&[dependency])
        .set(i64::from(up));
}

/// The meter of the engine: it counts commands, joins, rule evaluations
/// and observed values.
#[derive(Debug, Default, Clone, Copy)]
pub struct EngineMeter;

impl Meter for EngineMeter {
    fn command(&self, space: &SpaceName, op: &str, result: &str) {
        metrics()
            .commands
            .with_label_values(&[space.as_str(), op, result])
            .inc();
    }

    fn join(&self, space: &SpaceName, result: &str, duration: Duration) {
        let m = metrics();
        m.joins.with_label_values(&[space.as_str(), result]).inc();
        m.join_duration
            .with_label_values(&[space.as_str()])
            .observe(duration.as_secs_f64());
    }

    fn rules(&self, counts: &RuleCounts) {
        let m = metrics();
        for (result, count) in [
            ("pass", counts.pass),
            ("finding", counts.finding),
            ("error", counts.error),
            ("cost", counts.cost),
        ] {
            if count > 0 {
                m.rule_evaluations
                    .with_label_values(&[result])
                    .inc_by(count);
            }
        }
    }

    fn observations(&self, space: &SpaceName, source: &str, result: &str, count: u64) {
        if count > 0 {
            metrics()
                .observations
                .with_label_values(&[space.as_str(), source, result])
                .inc_by(count);
        }
    }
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
