//! The outbox reader: it gives the events of joins to the export builder.
//! See `design/contract#events`.

use std::sync::Arc;

use super::Worker;

pub fn workers() -> Vec<Arc<dyn Worker>> {
    Vec::new()
}
