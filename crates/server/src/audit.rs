//! The audit log. See `design/access#audit-log`.

use std::sync::Arc;

use bembel_engine::Engine;

use crate::security::{AuditLog, NoAudit};

/// The audit log of the binary.
pub fn log(_engine: &Engine) -> Arc<dyn AuditLog> {
    Arc::new(NoAudit)
}
