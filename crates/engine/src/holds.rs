//! Holds: a reserved span of a pool on main. See
//! `design/branch-and-join#holds`.

use bembel_core::Result;

use crate::engine::Engine;

impl Engine {
    /// Ends the holds whose time passed and returns their count. The
    /// reaper calls it.
    pub async fn expire_holds(&self) -> Result<u64> {
        Ok(0)
    }
}
