//! The handlers of `bembel_contract::ops::access`.
//! See `reference/api#access-and-admin`.

use bembel_core::dto::access::SubjectInfo;
use bembel_core::id::from_uuid;
use bembel_core::{
    Actor, Permission, Problem, Result, SpaceName, SubjectId, SubjectKind, Timestamp, Ulid,
};
use bembel_store::{Conn, DbResultExt};
use uuid::Uuid;

use crate::call::{Route, route};
use crate::state::AppState;

mod admin;
mod grants;
mod me;
mod tokens;

pub fn routes() -> Vec<Route> {
    vec![
        route("me.get", me::get),
        route("me.permissions", me::permissions),
        route("teams.list", admin::teams_list),
        route("teams.create", admin::teams_create),
        route("grants.list", grants::list),
        route("grants.create", grants::create),
        route("grants.delete", grants::delete),
        route("services.create", admin::services_create),
        route("agents.create", me::agents_create),
        route("agents.list", me::agents_list),
        route("agents.disable", me::agents_disable),
        route("tokens.create", tokens::create),
        route("tokens.enroll", tokens::enroll),
        route("tokens.rotate", tokens::rotate),
        route("tokens.list", tokens::list),
        route("tokens.revoke", tokens::revoke),
        route("subjects.forget", admin::subjects_forget),
        route("audit.list", admin::audit_list),
    ]
}

/// A row of `subject`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct SubjectRow {
    pub id: Uuid,
    pub kind: String,
    pub handle: String,
    pub disabled: bool,
    pub acts_for: Option<Uuid>,
    pub description: String,
    pub created_at: Timestamp,
}

impl SubjectRow {
    pub fn kind(&self) -> Result<SubjectKind> {
        self.kind.parse().map_err(Problem::internal)
    }

    pub fn id(&self) -> Result<SubjectId> {
        Ok(SubjectId::new(self.kind()?, from_uuid(self.id)))
    }

    pub fn info(&self) -> Result<SubjectInfo> {
        Ok(SubjectInfo {
            id: self.id()?,
            kind: self.kind()?,
            handle: self.handle.clone(),
            disabled: self.disabled,
        })
    }
}

pub(crate) async fn subject_row(conn: &mut Conn, id: Uuid) -> Result<Option<SubjectRow>> {
    sqlx::query_as(
        "SELECT id, kind, handle, disabled, acts_for, description, created_at \
         FROM subject WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(conn)
    .await
    .db()
}

/// A subject of a path: the id `kind:ULID`, or its bare ULID.
pub(crate) fn path_subject(text: &str) -> Result<Uuid> {
    let ulid = match text.parse::<SubjectId>() {
        Ok(id) => id.id,
        Err(_) => {
            Ulid::from_string(text).map_err(|_| Problem::not_found(format!("no subject {text}")))?
        }
    };
    Ok(bembel_core::id::to_uuid(ulid))
}

/// True when the actor has the permission.
pub(crate) async fn can(
    state: &AppState,
    conn: &mut Conn,
    actor: &Actor,
    space: Option<&SpaceName>,
    permission: Permission,
) -> Result<bool> {
    state
        .engine
        .access
        .can(conn, actor, space, permission)
        .await
}

/// A space id by name, or `404`.
pub(crate) async fn space_id(conn: &mut Conn, name: &SpaceName) -> Result<i16> {
    sqlx::query_scalar("SELECT id FROM space WHERE name = $1")
        .bind(name.as_str())
        .fetch_optional(conn)
        .await
        .db()?
        .ok_or_else(|| Problem::not_found(format!("no space {name}")))
}

/// The space names of space ids, in the order of the ids.
pub(crate) async fn space_names(conn: &mut Conn, ids: &[i16]) -> Result<Vec<SpaceName>> {
    let rows: Vec<(i16, String)> = sqlx::query_as("SELECT id, name FROM space WHERE id = ANY ($1)")
        .bind(ids)
        .fetch_all(conn)
        .await
        .db()?;
    ids.iter()
        .filter_map(|id| rows.iter().find(|(i, _)| i == id))
        .map(|(_, name)| name.parse().map_err(Problem::internal))
        .collect()
}

/// Tells the other replicas that grants changed, at the commit. Call
/// [`crate::access::invalidate`] after the commit for this replica.
pub(crate) async fn notify(conn: &mut Conn, subject: Option<Uuid>) -> Result<()> {
    crate::auth::store::notify_access(conn, subject).await.db()
}
