//! The reaper: expired holds, idle agent branches, sessions, tokens,
//! idempotency keys, outbox rows and lost or old long-running operations.
//! It also samples the gauges of open branches and active holds.
//! See `design/operations#scaling-and-workers`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_core::Result;
use bembel_store::{DbResultExt, sqlx};
use tokio_util::sync::CancellationToken;

use super::{Worker, outbox};
use crate::state::AppState;
use crate::{api, auth, idempotency, metrics};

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
        // One failed step does not stop the others.
        let mut first = None;
        let mut step = |name: &str, result: Result<()>| {
            if let Err(problem) = result {
                tracing::warn!(step = name, %problem, "a reaper step fails");
                first.get_or_insert(problem);
            }
        };
        step("holds", state.engine.expire_holds().await.map(|_| ()));
        step(
            "agent branches",
            state.engine.close_idle_agent_branches().await.map(|_| ()),
        );
        step("sessions", auth::sweep(state).await);
        step("idempotency", idempotency::sweep(state).await);
        step("outbox", outbox::sweep(state).await);
        step("webhook deliveries", crate::webhooks::sweep(state).await);
        step("operations", api::operations::reap(state).await);
        step("gauges", gauges(state).await);
        first.map_or(Ok(()), Err)
    }
}

/// Sets the gauges of open branches and active holds for each space.
pub async fn gauges(state: &AppState) -> Result<()> {
    let branches: Vec<(String, i64)> = sqlx::query_as(concat!(
        "SELECT s.name, count(b.id) FROM space s LEFT JOIN branch b ON b.space = s.id ",
        "AND NOT b.is_main AND b.state IN ('open', 'review', 'approved') GROUP BY s.name"
    ))
    .fetch_all(state.pool())
    .await
    .db()?;
    let holds: Vec<(String, i64)> = sqlx::query_as(concat!(
        "SELECT s.name, count(h.id) FROM space s LEFT JOIN hold h ON h.space = s.id ",
        "AND h.state = 'active' GROUP BY s.name"
    ))
    .fetch_all(state.pool())
    .await
    .db()?;
    let m = metrics::metrics();
    for (space, count) in branches {
        m.open_branches.with_label_values(&[&space]).set(count);
    }
    for (space, count) in holds {
        m.active_holds.with_label_values(&[&space]).set(count);
    }
    Ok(())
}

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(Reaper)]
}
