//! The export builder: a join starts a build of each target that reads the space. See `design/integrations#build`.
//!
//! Each run compares the snapshot of each target with the last data
//! `seq` of the spaces that it reads. A target with a change and the
//! trigger `join` gets a build. The lease `export:<space>/<target>` keeps
//! two replicas from one build.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bembel_adapters::build::{self, Mode};
use bembel_adapters::exports;
use bembel_adapters::query::StoredQuery;
use bembel_adapters::targets;
use bembel_core::dto::exports::TargetName;
use bembel_core::{Problem, Result, SpaceName};
use bembel_store::{DbResultExt, landscape};
use tokio_util::sync::CancellationToken;

use super::{Worker, lease};
use crate::state::AppState;

/// The time between two runs.
pub const PERIOD: Duration = Duration::from_secs(30);

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(ExportBuilder)]
}

/// Builds the targets whose spaces changed.
pub struct ExportBuilder;

/// The targets of all spaces: space name and target name.
async fn all_targets(state: &AppState) -> Result<Vec<(SpaceName, TargetName)>> {
    let mut conn = state.engine.pool.acquire().await.db()?;
    let rows = targets::targets(&mut conn, None).await.db()?;
    let mut out = Vec::new();
    for row in rows {
        let Some(space) = landscape::space_by_id(&mut conn, row.space).await.db()? else {
            continue;
        };
        let space: SpaceName = space.name.parse().map_err(Problem::internal)?;
        out.push((space, row.name.parse().map_err(Problem::internal)?));
    }
    Ok(out)
}

#[async_trait]
impl Worker for ExportBuilder {
    fn name(&self) -> &'static str {
        "export-builder"
    }

    fn period(&self) -> Duration {
        PERIOD
    }

    async fn tick(&self, state: &AppState, stop: &CancellationToken) -> Result<()> {
        let list = all_targets(state).await?;
        if list.is_empty() {
            return Ok(());
        }
        let signer = exports::signer(&state.engine.config)?;
        for (space, target) in list {
            if stop.is_cancelled() {
                break;
            }
            let lease_name = format!("export:{space}/{target}");
            let Some(lease) = lease::hold(state, &lease_name, PERIOD).await? else {
                continue;
            };
            let build = build::run(
                &state.engine,
                &StoredQuery,
                &signer,
                &space,
                &target,
                Mode::Auto,
            );
            // The writes of the build check the lease of the target.
            let outcome = lease::fenced(lease, build).await;
            crate::metrics::observe_build(&space, target.as_str(), &outcome);
            match outcome {
                Ok(outcome) => {
                    if let Some(build) = outcome.build {
                        tracing::info!(%space, %target, %build, state = ?outcome.state, "export build");
                    }
                }
                Err(problem) => {
                    tracing::warn!(%space, %target, %problem, "an export build fails");
                }
            }
            if let Err(problem) = lease::release(state, &lease_name).await {
                tracing::warn!(%space, %target, %problem, "the lease release fails");
            }
        }
        Ok(())
    }
}
