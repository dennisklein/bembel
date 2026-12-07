//! `me.*` and `agents.*`.

use bembel_core::dto::access::{
    Agent, AgentCreate, AgentList, AgentPath, Me, Permissions, PermissionsQuery, SessionInfo,
    UiLinks,
};
use bembel_core::id::{from_uuid, is_short_name};
use bembel_core::space::Team;
use bembel_core::time::format_iso_duration;
use bembel_core::{Actor, Code, Permission, Problem, Result, SubjectId, SubjectKind};
use bembel_store::DbResultExt;
use uuid::Uuid;

use super::grants::grants_of;
use super::{SubjectRow, can, path_subject, subject_row};
use crate::auth::secret;
use crate::auth::standard::{SESSION_COOKIE, cookie};
use crate::call::{Answer, Call};
use crate::state::AppState;

/// The subject whose grants apply: the person of an agent, else the actor.
fn holder(call: &Call) -> SubjectId {
    call.actor.person().unwrap_or(call.actor.subject)
}

pub async fn get(call: Call) -> Result<Answer> {
    let actor = &call.actor;
    let mut conn = call.state.pool().acquire().await.db()?;
    let subject = subject_row(&mut conn, actor.subject.uuid())
        .await?
        .ok_or_else(|| Problem::new(Code::AuthInvalidToken).detail("unknown subject"))?;
    let acts_for = match actor.acts_for {
        Some(person) => subject_row(&mut conn, person.uuid())
            .await?
            .map(|row| row.info())
            .transpose()?,
        None => None,
    };
    let holder = holder(&call).uuid();
    let teams: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT t.id, t.handle, t.oidc_group, t.title FROM subject_team st \
         JOIN team t ON t.id = st.team WHERE st.subject = $1 ORDER BY t.handle",
    )
    .bind(holder)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let grants = grants_of(&mut conn, holder).await?;
    let (mut csrf, mut session) = (None, None);
    if actor.auth.is_session()
        && let Some(secret) = cookie(&call.headers, SESSION_COOKIE)
    {
        let row = crate::auth::store::session_by_hash(&mut conn, &secret::hash(secret))
            .await
            .db()?;
        if let Some(row) = row {
            csrf = Some(row.csrf);
            session = Some(SessionInfo {
                expires_at: row.total_end,
                idle_expires_at: row.idle_end,
                idle_timeout: format_iso_duration(crate::auth::session::IDLE),
            });
        }
    }
    let scopes = actor.scopes.iter().copied().collect();
    let ui = &call.state.config().ui;
    Answer::json(&Me {
        subject: subject.info()?,
        acts_for,
        teams: teams
            .into_iter()
            .map(|(id, handle, oidc_group, title)| Team {
                id: SubjectId::new(SubjectKind::Team, from_uuid(id)),
                handle,
                oidc_group,
                title,
            })
            .collect(),
        grants,
        auth: actor.auth,
        scopes,
        spaces: actor.spaces.clone(),
        csrf,
        session,
        ui: UiLinks {
            help_url: ui.help_url.clone(),
            accessibility_statement_url: ui.accessibility_statement_url.clone(),
            feedback_url: ui.feedback_url.clone(),
        },
    })
}

pub async fn permissions(call: Call) -> Result<Answer> {
    let query: PermissionsQuery = call.query()?;
    let mut conn = call.state.pool().acquire().await.db()?;
    let mut permissions = Vec::new();
    for permission in Permission::ALL {
        if can(
            &call.state,
            &mut conn,
            &call.actor,
            query.space.as_ref(),
            *permission,
        )
        .await?
        {
            permissions.push(*permission);
        }
    }
    Answer::json(&Permissions {
        space: query.space,
        permissions,
    })
}

fn agent_of(row: &SubjectRow) -> Result<Agent> {
    let person = row
        .acts_for
        .ok_or_else(|| Problem::internal("an agent without a person"))?;
    Ok(Agent {
        id: row.id()?,
        name: row
            .handle
            .rsplit_once('/')
            .map_or(row.handle.as_str(), |(_, n)| n)
            .to_owned(),
        handle: row.handle.clone(),
        description: row.description.clone(),
        person: SubjectId::new(SubjectKind::Person, from_uuid(person)),
        disabled: row.disabled,
        created_at: row.created_at,
    })
}

pub async fn agents_create(call: Call) -> Result<Answer> {
    let body: AgentCreate = call.json()?;
    let actor = &call.actor;
    if actor.kind() != SubjectKind::Person {
        return Err(Problem::new(Code::PermissionDenied).detail("only a person creates agents"));
    }
    if !is_short_name(&body.name) {
        return Err(Problem::validation(
            "/name",
            "must match ^[a-z][a-z0-9-]{0,47}$",
        ));
    }
    if body.description.chars().count() > bembel_core::limits::DESCRIPTION_CHARS {
        return Err(Problem::validation(
            "/description",
            "at most 2000 characters",
        ));
    }
    let mut tx = call.state.pool().begin().await.db()?;
    let person = subject_row(&mut tx, actor.subject.uuid())
        .await?
        .ok_or_else(|| Problem::new(Code::AuthInvalidToken))?;
    let handle = format!("{}/{}", person.handle, body.name);
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM subject WHERE kind = 'agent' AND handle = $1)",
    )
    .bind(&handle)
    .fetch_one(&mut *tx)
    .await
    .db()?;
    if taken {
        return Err(Problem::new(Code::KeyTaken).detail(format!("the agent {handle} exists")));
    }
    let id = bembel_core::id::to_uuid(call.state.engine.ids.ulid());
    let row: SubjectRow = sqlx::query_as(
        "INSERT INTO subject (id, kind, handle, acts_for, description) \
         VALUES ($1, 'agent', $2, $3, $4) \
         RETURNING id, kind, handle, disabled, acts_for, description, created_at",
    )
    .bind(id)
    .bind(&handle)
    .bind(person.id)
    .bind(&body.description)
    .fetch_one(&mut *tx)
    .await
    .db()?;
    let answer = Answer::created(&agent_of(&row)?)?;
    call.commit(tx, answer).await
}

pub async fn agents_list(call: Call) -> Result<Answer> {
    let Some(person) = call.actor.person() else {
        return Answer::json(&AgentList { items: Vec::new() });
    };
    let mut conn = call.state.pool().acquire().await.db()?;
    let rows: Vec<SubjectRow> = sqlx::query_as(
        "SELECT id, kind, handle, disabled, acts_for, description, created_at \
         FROM subject WHERE kind = 'agent' AND acts_for = $1 ORDER BY handle",
    )
    .bind(person.uuid())
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let items = rows.iter().map(agent_of).collect::<Result<_>>()?;
    Answer::json(&AgentList { items })
}

/// The agent of a path that the actor owns or, with `landscape.admin`,
/// any agent. Others give `404`.
async fn own_agent(
    state: &AppState,
    actor: &Actor,
    conn: &mut bembel_store::Conn,
    id: Uuid,
) -> Result<SubjectRow> {
    let gone = || Problem::not_found("no such agent");
    let row = subject_row(&mut *conn, id)
        .await?
        .filter(|row| row.kind == "agent")
        .ok_or_else(gone)?;
    let own = actor.person().map(|p| p.uuid()) == row.acts_for;
    if own || can(state, conn, actor, None, Permission::LandscapeAdmin).await? {
        Ok(row)
    } else {
        Err(gone())
    }
}

pub async fn agents_disable(call: Call) -> Result<Answer> {
    let path: AgentPath = call.path()?;
    let id = path_subject(&path.agent)?;
    let mut tx = call.state.pool().begin().await.db()?;
    own_agent(&call.state, &call.actor, &mut tx, id).await?;
    let now = call.state.engine.clock.now();
    let row: SubjectRow = sqlx::query_as(
        "UPDATE subject SET disabled = true WHERE id = $1 \
         RETURNING id, kind, handle, disabled, acts_for, description, created_at",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .db()?;
    sqlx::query("UPDATE token SET revoked_at = $2 WHERE subject = $1 AND revoked_at IS NULL")
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .db()?;
    let answer = Answer::json(&agent_of(&row)?)?;
    call.commit(tx, answer).await
}
