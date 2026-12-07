//! The partition keeper: new partitions and the retention of old ones. See `design/operations#migrations`.

use std::sync::Arc;

use super::Worker;

pub fn workers() -> Vec<Arc<dyn Worker>> {
    Vec::new()
}
