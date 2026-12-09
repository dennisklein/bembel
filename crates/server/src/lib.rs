//! The server: the axum router over the operation registry, the
//! authenticators, the access evaluation, `/mcp` and the workers.
//! See `design/index#components`.

pub mod call;
pub mod probes;
pub mod problem;
pub mod router;
pub mod security;
pub mod serve;
pub mod state;
pub mod ui;

pub mod access;
pub mod api;
pub mod audit;
pub mod auth;
pub mod dispatch;
pub mod idempotency;
pub mod limits;
pub mod mcp;
pub mod metrics;
pub mod push;
pub mod secrets;
pub mod webhooks;
pub mod workers;

pub use call::{Answer, Call, Handler, Route, route};
pub use router::router;
pub use security::{AuditEntry, AuditLog, Authenticator, Authorizer};
pub use serve::serve;
pub use state::AppState;
pub use ui::{NoUi, UiFile, UiFiles};
