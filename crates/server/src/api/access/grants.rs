//! `grants.*`. See `design/access#grants`.

use bembel_core::access::SubjectRef;
use bembel_core::dto::access::{
    Grant, GrantCreate, GrantList, GrantPath, GrantsQuery, SubjectInfo,
};
use bembel_core::id::from_uuid;
use bembel_core::space::SpaceSettings;
use bembel_core::{
    Code, GrantId, Permission, Problem, Result, Role, SpaceName, SubjectId, SubjectKind, Timestamp,
};
use bembel_store::landscape;
use bembel_store::{Conn, DbResultExt};
use sqlx::FromRow;
use uuid::Uuid;

use super::{can, notify, subject_row};
use crate::call::{Answer, Call};

/// A grant row with its subject and space.
#[derive(Debug, Clone, FromRow)]
struct GrantRow {
    id: Uuid,
    subject: Uuid,
    subject_kind: String,
    subject_handle: String,
    subject_disabled: bool,
    role: String,
    space: Option<String>,
    targets: Option<Vec<String>>,
    expires_at: Option<Timestamp>,
    created_at: Timestamp,
}

impl GrantRow {
    fn grant(self) -> Result<Grant> {
        let kind: SubjectKind = self.subject_kind.parse().map_err(Problem::internal)?;
        Ok(Grant {
            id: GrantId::from_uuid(self.id),
            subject: SubjectInfo {
                id: SubjectId::new(kind, from_uuid(self.subject)),
                kind,
                handle: self.subject_handle,
                disabled: self.subject_disabled,
            },
            role: self.role.parse().map_err(Problem::internal)?,
            space: self
                .space
                .map(|s| s.parse::<SpaceName>())
                .transpose()
                .map_err(Problem::internal)?,
            targets: self.targets,
            expires_at: self.expires_at,
            created_at: self.created_at,
        })
    }
}

macro_rules! select_grants {
    ($tail:literal) => {
        concat!(
            "SELECT g.id, g.subject, s.kind AS subject_kind, s.handle AS subject_handle, \
               s.disabled AS subject_disabled, g.role, sp.name AS space, g.targets, \
               g.expires_at, g.created_at \
             FROM grant_row g JOIN subject s ON s.id = g.subject \
             LEFT JOIN space sp ON sp.id = g.space ",
            $tail
        )
    };
}

/// The grants of a subject and of its teams.
pub(super) async fn grants_of(conn: &mut Conn, subject: Uuid) -> Result<Vec<Grant>> {
    let rows: Vec<GrantRow> = sqlx::query_as(select_grants!(
        "WHERE g.subject = $1 \
            OR g.subject IN (SELECT team FROM subject_team WHERE subject = $1) \
         ORDER BY sp.name NULLS FIRST, g.role, g.created_at"
    ))
    .bind(subject)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(GrantRow::grant).collect()
}

pub async fn list(call: Call) -> Result<Answer> {
    let query: GrantsQuery = call.query()?;
    let mut conn = call.state.pool().acquire().await.db()?;
    let space = match &query.space {
        Some(name) => Some(super::space_id(&mut conn, name).await?),
        None => None,
    };
    let rows: Vec<GrantRow> = sqlx::query_as(select_grants!(
        "WHERE g.space IS NOT DISTINCT FROM $1 AND ($2::uuid IS NULL OR g.subject = $2) \
         ORDER BY g.created_at, g.id"
    ))
    .bind(space)
    .bind(query.subject.map(|s| s.uuid()))
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let items = rows
        .into_iter()
        .map(GrantRow::grant)
        .collect::<Result<_>>()?;
    Answer::json(&GrantList { items })
}

/// The checks of `design/access#grants` for one new grant.
pub fn check_grant(
    subject: SubjectKind,
    role: Role,
    on_landscape: bool,
    targets: Option<&[String]>,
) -> Result<()> {
    if !matches!(
        subject,
        SubjectKind::Person | SubjectKind::Team | SubjectKind::Service
    ) {
        return Err(Problem::validation(
            "/subject",
            "a grant goes to a person, a team or a service",
        ));
    }
    if on_landscape && !role.allowed_on_landscape() {
        return Err(Problem::validation(
            "/role",
            "a landscape grant is admin or viewer",
        ));
    }
    if !on_landscape && role == Role::Admin {
        return Err(Problem::validation("/role", "admin is a landscape role"));
    }
    if role.is_service_role() && subject != SubjectKind::Service {
        return Err(Problem::validation(
            "/role",
            "a service role has no effect for a person or a team",
        ));
    }
    match (role, targets) {
        (Role::Puller, Some(list)) if !list.is_empty() => Ok(()),
        (Role::Puller, _) => Err(Problem::validation(
            "/targets",
            "a puller grant names its export targets",
        )),
        (_, Some(_)) => Err(Problem::validation(
            "/targets",
            "only a puller grant names targets",
        )),
        _ => Ok(()),
    }
}

/// What `space.admin` alone may grant: `viewer`, `editor`, `owner` to
/// persons and teams; `observer`, `puller`, `enroller` to services of the
/// space; `writer` also needs the service in the direct-main policy.
pub fn space_admin_may(
    subject: SubjectKind,
    role: Role,
    service_of_space: bool,
    in_direct_main: bool,
) -> bool {
    match subject {
        SubjectKind::Person | SubjectKind::Team => {
            matches!(role, Role::Viewer | Role::Editor | Role::Owner)
        }
        SubjectKind::Service => match role {
            Role::Observer | Role::Puller | Role::Enroller => service_of_space,
            Role::Writer => service_of_space && in_direct_main,
            _ => false,
        },
        _ => false,
    }
}

pub async fn create(call: Call) -> Result<Answer> {
    let body: GrantCreate = call.json()?;
    let state = &call.state;
    let now = state.engine.clock.now();
    let mut tx = state.pool().begin().await.db()?;
    let no_subject = || Problem::validation("/subject", "no such subject");
    let id = match &body.subject {
        SubjectRef::Id(id) => *id,
        SubjectRef::Team(handle) => {
            let team = landscape::team_by_handle(&mut tx, handle)
                .await
                .db()?
                .ok_or_else(no_subject)?;
            SubjectId::new(SubjectKind::Team, from_uuid(team.id))
        }
    };
    let subject = subject_row(&mut tx, id.uuid())
        .await?
        .filter(|row| row.kind == id.kind.as_str())
        .ok_or_else(no_subject)?;
    let kind = subject.kind()?;
    check_grant(
        kind,
        body.role,
        body.space.is_none(),
        body.targets.as_deref(),
    )?;
    if body.expires_at.is_some_and(|end| end <= now) {
        return Err(Problem::validation("/expires_at", "must be in the future"));
    }
    let space = match &body.space {
        Some(name) => {
            let row = state.engine.space(&mut tx, name).await?;
            Some(row)
        }
        None => None,
    };
    let landscape_admin = can(
        state,
        &mut tx,
        &call.actor,
        None,
        Permission::LandscapeAdmin,
    )
    .await?;
    if !landscape_admin {
        let Some(space) = &space else {
            return Err(Problem::denied(Permission::LandscapeAdmin));
        };
        let service_space: Option<i16> =
            sqlx::query_scalar("SELECT space FROM service WHERE subject = $1")
                .bind(subject.id)
                .fetch_optional(&mut *tx)
                .await
                .db()?;
        let settings: SpaceSettings =
            serde_json::from_value(space.settings.clone()).map_err(Problem::internal)?;
        let in_direct_main = settings
            .direct_main
            .iter()
            .any(|entry| entry.service == subject.handle);
        if !space_admin_may(
            kind,
            body.role,
            service_space == Some(space.id),
            in_direct_main,
        ) {
            return Err(Problem::denied(Permission::LandscapeAdmin)
                .detail("space.admin does not grant this role to this subject"));
        }
    }
    let space_id = space.as_ref().map(|s| s.id);
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM grant_row \
         WHERE subject = $1 AND role = $2 AND space IS NOT DISTINCT FROM $3)",
    )
    .bind(subject.id)
    .bind(body.role.as_str())
    .bind(space_id)
    .fetch_one(&mut *tx)
    .await
    .db()?;
    if exists {
        return Err(Problem::new(Code::KeyTaken).detail("the subject holds this grant"));
    }
    let id = bembel_core::id::to_uuid(state.engine.ids.ulid());
    sqlx::query(
        "INSERT INTO grant_row (id, subject, role, space, targets, expires_at, created_by, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(subject.id)
    .bind(body.role.as_str())
    .bind(space_id)
    .bind(&body.targets)
    .bind(body.expires_at)
    .bind(call.actor.subject.uuid())
    .bind(now)
    .execute(&mut *tx)
    .await
    .db()?;
    notify(&mut tx, (kind != SubjectKind::Team).then_some(subject.id)).await?;
    let row: GrantRow = sqlx::query_as(select_grants!("WHERE g.id = $1"))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .db()?;
    let answer = call.commit(tx, Answer::created(&row.grant()?)?).await?;
    crate::access::invalidate();
    Ok(answer)
}

pub async fn delete(call: Call) -> Result<Answer> {
    let path: GrantPath = call.path()?;
    let mut tx = call.state.pool().begin().await.db()?;
    // (subject, role, owner team of the space, subject kind)
    type Found = (Uuid, String, Option<Uuid>, String);
    let row: Option<Found> = sqlx::query_as(
        "SELECT g.subject, g.role, sp.owner_team, s.kind FROM grant_row g \
         JOIN subject s ON s.id = g.subject LEFT JOIN space sp ON sp.id = g.space \
         WHERE g.id = $1",
    )
    .bind(path.grant.uuid())
    .fetch_optional(&mut *tx)
    .await
    .db()?;
    let (subject, role, owner_team, kind) =
        row.ok_or_else(|| Problem::not_found(format!("no grant {}", path.grant)))?;
    if role == Role::Owner.as_str() && owner_team == Some(subject) {
        return Err(Problem::validation(
            "/grant",
            "the owner team of a space always holds owner",
        ));
    }
    sqlx::query("DELETE FROM grant_row WHERE id = $1")
        .bind(path.grant.uuid())
        .execute(&mut *tx)
        .await
        .db()?;
    notify(&mut tx, (kind != "team").then_some(subject)).await?;
    tx.commit().await.db()?;
    crate::access::invalidate();
    Ok(Answer::no_content())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_shapes() {
        use SubjectKind::*;
        assert!(check_grant(Person, Role::Editor, false, None).is_ok());
        assert!(check_grant(Team, Role::Admin, true, None).is_ok());
        assert!(check_grant(Team, Role::Admin, false, None).is_err());
        assert!(check_grant(Person, Role::Editor, true, None).is_err());
        assert!(check_grant(Agent, Role::Viewer, false, None).is_err());
        assert!(check_grant(Person, Role::Observer, false, None).is_err());
        assert!(check_grant(Service, Role::Puller, false, None).is_err());
        let targets = ["bind".to_owned()];
        assert!(check_grant(Service, Role::Puller, false, Some(&targets)).is_ok());
        assert!(check_grant(Service, Role::Observer, false, Some(&targets)).is_err());
    }

    #[test]
    fn what_a_space_admin_grants() {
        use SubjectKind::*;
        assert!(space_admin_may(Person, Role::Owner, false, false));
        assert!(space_admin_may(Team, Role::Viewer, false, false));
        assert!(!space_admin_may(Person, Role::Admin, false, false));
        assert!(space_admin_may(Service, Role::Observer, true, false));
        assert!(!space_admin_may(Service, Role::Observer, false, false));
        assert!(!space_admin_may(Service, Role::Writer, true, false));
        assert!(space_admin_may(Service, Role::Writer, true, true));
        assert!(!space_admin_may(Service, Role::Viewer, true, false));
    }
}
