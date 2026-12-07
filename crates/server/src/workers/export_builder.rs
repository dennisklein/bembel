//! The export builder: a join starts a build of each target that reads the space. See `design/integrations#build`.

use std::sync::Arc;

use super::Worker;

pub fn workers() -> Vec<Arc<dyn Worker>> {
    Vec::new()
}
