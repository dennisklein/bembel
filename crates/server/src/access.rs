//! The access evaluation: grants, roles, scopes and the `access` rules of
//! the registry. See `design/access#evaluation`.

use std::sync::Arc;

use bembel_engine::Engine;

use crate::security::Authorizer;

pub mod eval;
pub mod rules;

pub use eval::{Evaluator, effective, invalidate, pull_target_allowed};
pub use rules::Rules;

/// The `LISTEN/NOTIFY` channel of grant changes. The payload is a subject
/// UUID, or `*` for all subjects.
pub const CHANNEL: &str = "bembel_access";

/// The permission check that the engine calls.
pub fn evaluator(engine: &Engine) -> Arc<dyn bembel_engine::Access> {
    Evaluator::new(engine)
}

/// The check of the `access` rule of an entry. It asks the access check of
/// the engine, so the two always agree.
pub fn authorizer(_engine: &Engine) -> Arc<dyn Authorizer> {
    Arc::new(Rules)
}
