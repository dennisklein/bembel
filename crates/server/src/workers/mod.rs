//! The workers: jobs that run on one replica at a time.
//! See `design/operations#scaling-and-workers`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_core::Result;
use tokio_util::sync::CancellationToken;

use crate::state::AppState;

pub mod drift;
pub mod export_builder;
pub mod lease;
pub mod outbox;
pub mod partitions;
pub mod reaper;
pub mod rule_runner;

/// One job. The runner calls `tick` each `period` on the replica that
/// holds the lease with the name of the worker.
#[async_trait]
pub trait Worker: Send + Sync + 'static {
    /// The name of the lease in `job_lease`.
    fn name(&self) -> &'static str;

    fn period(&self) -> Duration;

    /// One run. It ends before the lease ends, or it stops when `stop`
    /// fires.
    async fn tick(&self, state: &AppState, stop: &CancellationToken) -> Result<()>;
}

/// All workers of the binary.
pub fn all() -> Vec<Arc<dyn Worker>> {
    [
        reaper::workers(),
        rule_runner::workers(),
        drift::workers(),
        export_builder::workers(),
        outbox::workers(),
        partitions::workers(),
        crate::webhooks::sender::workers(),
        crate::push::workers(),
    ]
    .concat()
}

/// Runs all workers until `stop`.
pub async fn run(state: AppState, stop: CancellationToken) {
    let tasks: Vec<_> = all()
        .into_iter()
        .map(|worker| tokio::spawn(run_one(state.clone(), worker, stop.clone())))
        .collect();
    for task in tasks {
        let _ = task.await;
    }
}

async fn run_one(state: AppState, worker: Arc<dyn Worker>, stop: CancellationToken) {
    let mut timer = tokio::time::interval(worker.period());
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = timer.tick() => {}
        }
        let lease = match lease::hold(&state, worker.name(), worker.period()).await {
            Ok(Some(lease)) => lease,
            Ok(None) => continue,
            Err(problem) => {
                tracing::warn!(worker = worker.name(), %problem.code, "the lease check fails");
                continue;
            }
        };
        // Each write of the run checks the lease in its transaction.
        if let Err(problem) = lease::fenced(lease, worker.tick(&state, &stop)).await {
            tracing::warn!(worker = worker.name(), %problem.code, detail = ?problem.detail, "the worker run fails");
        }
    }
    if let Err(problem) = lease::release(&state, worker.name()).await {
        tracing::warn!(worker = worker.name(), %problem.code, "the lease release fails");
    }
}
