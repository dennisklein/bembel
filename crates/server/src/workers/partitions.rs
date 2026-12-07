//! The partition keeper: new partitions and the retention of old ones. See `design/operations#migrations`.
//!
//! Each run creates the audit and observation partitions that the next
//! writes need, and drops the partitions that are older than
//! `audit.retention`, `audit.access_retention` and
//! `observations.retention`. The `SECURITY DEFINER` functions of the owner
//! role do the DDL.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_core::Result;
use bembel_store::{DbResultExt, partitions};
use tokio_util::sync::CancellationToken;

use super::Worker;
use crate::state::AppState;

struct Keeper;

#[async_trait]
impl Worker for Keeper {
    fn name(&self) -> &'static str {
        "partitions"
    }

    fn period(&self) -> Duration {
        Duration::from_secs(3600)
    }

    async fn tick(&self, state: &AppState, _stop: &CancellationToken) -> Result<()> {
        keep(state).await.map(|_| ())
    }
}

/// One run. It returns the count of dropped partitions.
pub async fn keep(state: &AppState) -> Result<i32> {
    let mut conn = state.pool().acquire().await.db()?;
    partitions::ensure(&mut conn).await.db()?;
    let config = state.config();
    let dropped = partitions::drop_old(
        &mut conn,
        config.audit.retention,
        config.audit.access_retention,
        config.observations.retention,
    )
    .await
    .db()?;
    if dropped > 0 {
        tracing::info!(dropped, "old partitions are dropped");
    }
    Ok(dropped)
}

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(Keeper)]
}
