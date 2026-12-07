//! The rule runner: the nightly full run and the time rules. See `design/rules#findings-and-tasks`.

use std::sync::Arc;

use super::Worker;

pub fn workers() -> Vec<Arc<dyn Worker>> {
    Vec::new()
}
