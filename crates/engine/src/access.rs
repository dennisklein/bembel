//! The access check that the engine calls. The server gives the evaluator.
//! See `design/access#evaluation`.

use async_trait::async_trait;
use bembel_core::{Actor, Permission, Problem, Result, SpaceName};
use bembel_store::Conn;

/// Decides if an actor has a permission.
#[async_trait]
pub trait Access: Send + Sync + 'static {
    /// True when the actor has the permission in the space. `None` is the
    /// landscape.
    async fn can(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: Option<&SpaceName>,
        permission: Permission,
    ) -> Result<bool>;

    /// Refuses the call with `403 permission.denied` without the permission.
    async fn require(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: Option<&SpaceName>,
        permission: Permission,
    ) -> Result<()> {
        if self.can(conn, actor, space, permission).await? {
            Ok(())
        } else {
            Err(Problem::denied(permission))
        }
    }
}

/// Refuses each call. The default of a new engine.
#[derive(Debug, Default, Clone, Copy)]
pub struct DenyAll;

#[async_trait]
impl Access for DenyAll {
    async fn can(
        &self,
        _: &mut Conn,
        _: &Actor,
        _: Option<&SpaceName>,
        _: Permission,
    ) -> Result<bool> {
        Ok(false)
    }
}

/// Allows each call. Only for tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAll;

#[async_trait]
impl Access for AllowAll {
    async fn can(
        &self,
        _: &mut Conn,
        _: &Actor,
        _: Option<&SpaceName>,
        _: Permission,
    ) -> Result<bool> {
        Ok(true)
    }
}
