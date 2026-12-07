//! The outbox reader: it gives the events of joins to the export builder.
//! See `design/contract#events`.
//!
//! The reader takes committed rows in `id` order, in batches of 500. It
//! gives each batch to each [`Sink`] and then marks the rows done in the
//! same transaction. A failed sink leaves the batch open for the next run.
//! The reaper removes done rows after `outbox.retention`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_core::Result;
use bembel_store::{DbResultExt, sqlx};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::Worker;
use crate::state::AppState;

/// Rows of one batch.
pub const BATCH: i64 = 500;

/// One committed outbox row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct OutboxEvent {
    pub id: i64,
    pub space: i16,
    pub seq: i64,
    /// The CloudEvent.
    pub event: Value,
}

/// A reader of outbox rows, for example the export builder.
#[async_trait]
pub trait Sink: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    /// Takes one batch, in `id` order. An error keeps the batch for the
    /// next run, so a sink must accept a batch twice.
    async fn deliver(&self, state: &AppState, events: &[OutboxEvent]) -> Result<()>;
}

/// The sinks of the binary. The export builder adds its sink here.
pub fn sinks() -> Vec<Arc<dyn Sink>> {
    Vec::new()
}

struct Reader {
    sinks: Vec<Arc<dyn Sink>>,
}

#[async_trait]
impl Worker for Reader {
    fn name(&self) -> &'static str {
        "outbox"
    }

    fn period(&self) -> Duration {
        Duration::from_secs(5)
    }

    async fn tick(&self, state: &AppState, stop: &CancellationToken) -> Result<()> {
        while !stop.is_cancelled() {
            if read_batch(state, &self.sinks).await? < BATCH as usize {
                break;
            }
        }
        Ok(())
    }
}

/// Gives one batch to the sinks and marks it done. It returns the size of
/// the batch.
pub async fn read_batch(state: &AppState, sinks: &[Arc<dyn Sink>]) -> Result<usize> {
    let mut tx = state.pool().begin().await.db()?;
    let events: Vec<OutboxEvent> = sqlx::query_as(concat!(
        "SELECT id, space, seq, event FROM outbox WHERE done_at IS NULL ",
        "ORDER BY id LIMIT $1 FOR UPDATE SKIP LOCKED"
    ))
    .bind(BATCH)
    .fetch_all(&mut *tx)
    .await
    .db()?;
    if events.is_empty() {
        return Ok(0);
    }
    for sink in sinks {
        if let Err(problem) = sink.deliver(state, &events).await {
            tracing::warn!(sink = sink.name(), %problem, "the outbox sink fails");
            return Err(problem);
        }
    }
    let ids: Vec<i64> = events.iter().map(|e| e.id).collect();
    sqlx::query("UPDATE outbox SET done_at = now() WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&mut *tx)
        .await
        .db()?;
    // The lease of the reader, when it runs as a worker.
    bembel_engine::write::before_commit(&mut tx, &()).await?;
    tx.commit().await.db()?;
    Ok(events.len())
}

/// Removes done rows that are older than `outbox.retention`.
pub async fn sweep(state: &AppState) -> Result<()> {
    let retention = state.config().outbox.retention;
    loop {
        let removed = sqlx::query(concat!(
            "DELETE FROM outbox WHERE id IN (SELECT id FROM outbox ",
            "WHERE done_at < now() - make_interval(secs => $1) ",
            "LIMIT $2 FOR UPDATE SKIP LOCKED)"
        ))
        .bind(retention.as_secs_f64())
        .bind(BATCH)
        .execute(state.pool())
        .await
        .db()?
        .rows_affected();
        if removed < BATCH as u64 {
            return Ok(());
        }
    }
}

pub fn workers() -> Vec<Arc<dyn super::Worker>> {
    vec![Arc::new(Reader { sinks: sinks() })]
}
