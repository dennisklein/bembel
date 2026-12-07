//! The counts of engine events for the metrics of the server. The engine
//! calls its [`Meter`] where an event happens; the server gives a meter
//! that writes the Prometheus metrics. See `reference/config#metrics`.

use std::time::Duration;

use bembel_core::{Problem, SpaceName};

/// The results of the rule evaluations of one run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuleCounts {
    /// The rule holds, or its `when` is false.
    pub pass: u64,
    /// The check is false: a finding.
    pub finding: u64,
    /// The evaluation fails.
    pub error: u64,
    /// The evaluation goes over its cost limit.
    pub cost: u64,
}

/// Takes the counts of the engine. Each method does nothing by default.
pub trait Meter: Send + Sync + 'static {
    /// One command of a batch with its result: see [`result_of`].
    fn command(&self, _space: &SpaceName, _op: &str, _result: &str) {}
    /// One join with its result and its duration.
    fn join(&self, _space: &SpaceName, _result: &str, _duration: Duration) {}
    /// The rule evaluations of one run.
    fn rules(&self, _counts: &RuleCounts) {}
    /// Observed values of one source: `accepted` or `rejected`.
    fn observations(&self, _space: &SpaceName, _source: &str, _result: &str, _count: u64) {}
}

/// A meter that counts nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoMeter;

impl Meter for NoMeter {}

/// The `result` label of a call: `ok`, `failed` for a problem with a
/// `4xx` status, or `error`.
pub fn result_of<T>(result: &Result<T, Problem>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(problem) if problem.status < 500 => "failed",
        Err(_) => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::Code;

    #[test]
    fn results_of_calls() {
        assert_eq!(result_of(&Ok::<(), Problem>(())), "ok");
        assert_eq!(
            result_of::<()>(&Err(Problem::new(Code::JoinConflicts))),
            "failed"
        );
        assert_eq!(result_of::<()>(&Err(Problem::internal("x"))), "error");
    }
}
