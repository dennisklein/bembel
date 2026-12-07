//! The state that all handlers share.

use std::sync::Arc;

use bembel_contract::Registry;
use bembel_core::Config;
use bembel_engine::Engine;
use bembel_store::Pool;

use crate::probes::Readiness;
use crate::security::{AuditLog, Authenticator, Authorizer};
use crate::ui::UiFiles;

/// The state of the server. A clone is cheap.
#[derive(Clone)]
pub struct AppState {
    pub engine: Engine,
    pub registry: Arc<Registry>,
    pub auth: Arc<dyn Authenticator>,
    pub authz: Arc<dyn Authorizer>,
    pub audit: Arc<dyn AuditLog>,
    pub ui: Arc<dyn UiFiles>,
    pub ready: Arc<Readiness>,
}

impl AppState {
    /// The state of the binary: the standard registry, the authenticators,
    /// the access evaluation and the audit log of this crate. The engine
    /// gets the same access evaluation and the meter of the metrics.
    pub fn new(engine: Engine, ui: Arc<dyn UiFiles>) -> Self {
        let engine = engine
            .clone()
            .with_access(crate::access::evaluator(&engine))
            .with_meter(Arc::new(crate::metrics::EngineMeter));
        Self {
            registry: Arc::new(Registry::standard()),
            auth: crate::auth::standard(&engine),
            authz: crate::access::authorizer(&engine),
            audit: crate::audit::log(&engine),
            ui,
            ready: Arc::new(Readiness::default()),
            engine,
        }
    }

    pub fn config(&self) -> &Config {
        &self.engine.config
    }

    pub fn pool(&self) -> &Pool {
        &self.engine.pool
    }
}
