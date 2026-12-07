//! The drift sweep: each minute it reports drift that became due and
//! clears drift that ended. See `design/observations#drift`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_core::id::Ulid;
use bembel_core::{Actor, Result};
use tokio_util::sync::CancellationToken;

use super::Worker;
use crate::state::AppState;

struct Sweep;

#[async_trait]
impl Worker for Sweep {
    fn name(&self) -> &'static str {
        "drift.sweep"
    }

    fn period(&self) -> Duration {
        Duration::from_secs(60)
    }

    async fn tick(&self, state: &AppState, stop: &CancellationToken) -> Result<()> {
        for space in state.engine.drift_spaces().await? {
            if stop.is_cancelled() {
                break;
            }
            let actor = Actor::system(Ulid::nil(), format!("drift.sweep:{space}"));
            if let Err(problem) = state.engine.drift_sweep(&actor, &space).await {
                tracing::warn!(%problem.code, detail = ?problem.detail, "a drift sweep fails");
            }
        }
        Ok(())
    }
}

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(Sweep)]
}
