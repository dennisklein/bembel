//! The rule runner: the nightly full run of all rules in main of each space.
//! The full run also renews the findings of rules that read `now`.
//! See `design/rules#findings-and-tasks`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_core::id::Ulid;
use bembel_core::{Actor, Problem, Result};
use tokio_util::sync::CancellationToken;

use super::Worker;
use crate::state::AppState;

struct FullRun;

#[async_trait]
impl Worker for FullRun {
    fn name(&self) -> &'static str {
        "rules.full_run"
    }

    fn period(&self) -> Duration {
        Duration::from_secs(3600)
    }

    async fn tick(&self, state: &AppState, stop: &CancellationToken) -> Result<()> {
        for space in state.engine.rules_due().await? {
            if stop.is_cancelled() {
                break;
            }
            let engine = state.engine.clone();
            let actor = Actor::system(Ulid::nil(), format!("rules.full_run:{space}"));
            // Send workaround: see Engine::write
            let result = tokio::task::spawn_blocking(move || {
                tokio::runtime::Handle::current()
                    .block_on(async move { engine.rules_full_run(&actor, &space).await })
            })
            .await
            .map_err(|e| Problem::internal(e.to_string()))?;
            if let Err(problem) = result {
                tracing::warn!(%problem.code, detail = ?problem.detail, "a full rule run fails");
            }
        }
        Ok(())
    }
}

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(FullRun)]
}
