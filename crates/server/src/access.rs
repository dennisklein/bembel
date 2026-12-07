//! The access evaluation: grants, roles, scopes and the `access` rules of
//! the registry. See `design/access#evaluation`.

use std::sync::Arc;

use bembel_engine::Engine;

use crate::security::{Authorizer, DenyAll};

/// The permission check that the engine calls.
pub fn evaluator(_engine: &Engine) -> Arc<dyn bembel_engine::Access> {
    Arc::new(bembel_engine::DenyAll)
}

/// The check of the `access` rule of an entry.
pub fn authorizer(_engine: &Engine) -> Arc<dyn Authorizer> {
    Arc::new(DenyAll)
}
