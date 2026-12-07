//! The reaper: expired holds, sessions, tokens and idempotency keys.
//! See `design/operations#scaling-and-workers`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_core::Result;
use tokio_util::sync::CancellationToken;

use super::Worker;
use crate::state::AppState;
use crate::{auth, idempotency};

struct Reaper;

#[async_trait]
impl Worker for Reaper {
    fn name(&self) -> &'static str {
        "reaper"
    }

    fn period(&self) -> Duration {
        Duration::from_secs(60)
    }

    async fn tick(&self, state: &AppState, _stop: &CancellationToken) -> Result<()> {
        state.engine.expire_holds().await?;
        auth::sweep(state).await?;
        idempotency::sweep(state).await
    }
}

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(Reaper)]
}
