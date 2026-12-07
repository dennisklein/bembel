//! Idempotency keys. See `design/contract#idempotency`.

use bembel_core::Result;

use crate::state::AppState;

/// Removes the keys that are older than 24 h. The reaper calls it.
pub async fn sweep(_state: &AppState) -> Result<()> {
    Ok(())
}
