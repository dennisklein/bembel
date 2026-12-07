//! The interfaces of authentication, access check and audit that the
//! dispatch calls, and stand-ins for tests.
//! See `design/access#authenticators` and `design/access#evaluation`.

use async_trait::async_trait;
use bembel_contract::Operation;
use bembel_core::{Actor, Problem, Result, SpaceName};
use http::request::Parts;
use serde_json::Value;

use crate::state::AppState;

/// A call that the authenticator refuses.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub problem: Problem,
    /// The subject that the authenticator found before it refused the
    /// call, with `call_id` set. The audit log records the refusal of a
    /// found subject.
    pub actor: Option<Actor>,
}

impl From<Problem> for Refusal {
    fn from(problem: Problem) -> Self {
        Self {
            problem,
            actor: None,
        }
    }
}

/// Finds the actor of a call from its headers.
#[async_trait]
pub trait Authenticator: Send + Sync + 'static {
    /// The actor, with `call_id` set. No credential gives
    /// `401 auth.required`; a bad one gives `401 auth.invalid-token`. The
    /// authenticator also checks `Bembel-Origin` against the token kind,
    /// the CSRF value of a session write and the `auth` list of the entry.
    /// A refusal after the subject is known carries the actor.
    async fn authenticate(
        &self,
        parts: &Parts,
        operation: &Operation,
        call_id: &str,
    ) -> std::result::Result<Actor, Refusal>;
}

/// What the access check of one call reads.
#[derive(Debug, Clone, Copy)]
pub struct CallInfo<'a> {
    /// The path parameters, by name.
    pub path: &'a [(String, String)],
    /// The raw query string.
    pub query: Option<&'a str>,
    /// The JSON body, when the entry has one.
    pub body: Option<&'a Value>,
}

impl CallInfo<'_> {
    pub fn path_param(&self, name: &str) -> Option<&str> {
        self.path
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Checks the `access` rule of an entry for an actor.
#[async_trait]
pub trait Authorizer: Send + Sync + 'static {
    /// `Ok` when the rule passes. A missing permission gives
    /// `403 permission.denied`; a space that the actor cannot read gives
    /// `404`. An entry that is closed to agents refuses an agent.
    async fn authorize(
        &self,
        state: &AppState,
        actor: &Actor,
        operation: &Operation,
        call: &CallInfo<'_>,
    ) -> Result<()>;
}

/// One row for the audit log.
#[derive(Debug, Clone)]
pub struct AuditEntry<'a> {
    /// `None`: the authentication failed.
    pub actor: Option<&'a Actor>,
    pub operation: &'a str,
    pub call: CallInfo<'a>,
    /// The HTTP status of the answer.
    pub status: u16,
    /// The problem code of a refused call.
    pub problem: Option<&'a Problem>,
    pub call_id: &'a str,
    /// The space of the stored object that the access rule names, as the
    /// dispatch found it before the handler.
    pub object_space: Option<&'a SpaceName>,
}

/// Writes the audit log. See `design/access#audit-log`.
#[async_trait]
pub trait AuditLog: Send + Sync + 'static {
    /// Records one call. A write error never fails the call; the log
    /// counts it.
    async fn record(&self, state: &AppState, entry: &AuditEntry<'_>);
}

/// Refuses each call with `401 auth.required`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoAuth;

#[async_trait]
impl Authenticator for NoAuth {
    async fn authenticate(
        &self,
        _: &Parts,
        _: &Operation,
        _: &str,
    ) -> std::result::Result<Actor, Refusal> {
        Err(Problem::new(bembel_core::Code::AuthRequired).into())
    }
}

/// Gives each call the same actor. Only for tests.
#[derive(Debug, Clone)]
pub struct FixedActor(pub Actor);

#[async_trait]
impl Authenticator for FixedActor {
    async fn authenticate(
        &self,
        _: &Parts,
        _: &Operation,
        call_id: &str,
    ) -> std::result::Result<Actor, Refusal> {
        Ok(Actor {
            call_id: call_id.to_owned(),
            ..self.0.clone()
        })
    }
}

/// Refuses each call with `403 permission.denied`.
#[derive(Debug, Default, Clone, Copy)]
pub struct DenyAll;

#[async_trait]
impl Authorizer for DenyAll {
    async fn authorize(
        &self,
        _: &AppState,
        _: &Actor,
        _: &Operation,
        _: &CallInfo<'_>,
    ) -> Result<()> {
        Err(Problem::new(bembel_core::Code::PermissionDenied))
    }
}

/// Passes each call. Only for tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAll;

#[async_trait]
impl Authorizer for AllowAll {
    async fn authorize(
        &self,
        _: &AppState,
        _: &Actor,
        _: &Operation,
        _: &CallInfo<'_>,
    ) -> Result<()> {
        Ok(())
    }
}

/// Writes no audit rows. Only for tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoAudit;

#[async_trait]
impl AuditLog for NoAudit {
    async fn record(&self, _: &AppState, _: &AuditEntry<'_>) {}
}
