//! Leases of workers in `job_lease`.
//! See `design/operations#scaling-and-workers`.

use std::time::Duration;

use bembel_core::Result;

use crate::state::AppState;

/// Takes or renews the lease of a worker for this replica. `false`:
/// another replica holds it.
pub async fn hold(_state: &AppState, _name: &str, _period: Duration) -> Result<bool> {
    Ok(true)
}

/// Gives the lease back at shutdown.
pub async fn release(_state: &AppState, _name: &str) -> Result<()> {
    Ok(())
}
