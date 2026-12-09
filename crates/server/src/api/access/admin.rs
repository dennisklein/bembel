//! `teams.*`, `services.create`, `subjects.forget` and `audit.list`.

use bembel_core::dto::access::SubjectInfo;
use bembel_core::dto::access::{
    AuditQuery, AuditRow, AuditTable, ForgetRequest, Service, ServiceCreate, SubjectPath,
    TeamCreate, TeamList,
};
use bembel_core::id::{from_uuid, is_short_name, is_team_handle};
use bembel_core::page::{Page, PageParams};
use bembel_core::space::Team;
use bembel_core::time::SignedDuration;
use bembel_core::{Code, Problem, Result, SpaceName, SubjectId, SubjectKind, Timestamp};
use bembel_store::landscape::{self, TeamRow};
use bembel_store::{Conn, DbResultExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

use super::{notify, path_subject, space_id, subject_row};
use crate::audit;
use crate::auth::secret;
use crate::call::{Answer, Call};

pub async fn teams_list(call: Call) -> Result<Answer> {
    let mut conn = call.state.pool().acquire().await.db()?;
    let rows: Vec<(Uuid, String, String, String)> =
        sqlx::query_as("SELECT id, handle, oidc_group, title FROM team ORDER BY handle")
            .fetch_all(&mut *conn)
            .await
            .db()?;
    let items = rows
        .into_iter()
        .map(|(id, handle, oidc_group, title)| Team {
            id: SubjectId::new(SubjectKind::Team, from_uuid(id)),
            handle,
            oidc_group,
            title,
        })
        .collect();
    Answer::json(&TeamList { items })
}

/// The checks of a new team.
pub fn check_team(body: &TeamCreate) -> Result<()> {
    if !is_team_handle(&body.handle) {
        return Err(Problem::validation(
            "/handle",
            "must match ^[a-z][a-z0-9-]{1,31}$",
        ));
    }
    if body.oidc_group.trim().is_empty() || body.oidc_group.len() > 255 {
        return Err(Problem::validation("/oidc_group", "1 to 255 characters"));
    }
    if body.title.trim().is_empty() || body.title.chars().count() > 200 {
        return Err(Problem::validation("/title", "1 to 200 characters"));
    }
    Ok(())
}

pub async fn teams_create(call: Call) -> Result<Answer> {
    let body: TeamCreate = call.json()?;
    check_team(&body)?;
    let mut tx = call.state.pool().begin().await.db()?;
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM team WHERE handle = $1 OR oidc_group = $2) \
             OR EXISTS (SELECT 1 FROM subject WHERE kind = 'team' AND handle = $1)",
    )
    .bind(&body.handle)
    .bind(&body.oidc_group)
    .fetch_one(&mut *tx)
    .await
    .db()?;
    if taken {
        return Err(Problem::new(Code::KeyTaken).detail("the handle or the OIDC group is taken"));
    }
    let team = TeamRow {
        id: bembel_core::id::to_uuid(call.state.engine.ids.ulid()),
        handle: body.handle.clone(),
        oidc_group: body.oidc_group.clone(),
        title: body.title.clone(),
    };
    // Persons whose last login had the group join the team at once.
    landscape::create_team(&mut tx, &team).await.db()?;
    notify(&mut tx, None).await?;
    let answer = Answer::created(&Team {
        id: SubjectId::new(SubjectKind::Team, from_uuid(team.id)),
        handle: team.handle,
        oidc_group: team.oidc_group,
        title: team.title,
    })?;
    let answer = call.commit(tx, answer).await?;
    crate::access::invalidate();
    Ok(answer)
}

pub async fn services_create(call: Call) -> Result<Answer> {
    let body: ServiceCreate = call.json()?;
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
    if body.sources.iter().any(|s| s.is_empty() || s.len() > 64) {
        return Err(Problem::validation(
            "/sources",
            "each source has 1 to 64 characters",
        ));
    }
    let mut tx = call.state.pool().begin().await.db()?;
    let space = space_id(&mut tx, &body.space).await?;
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM subject WHERE kind = 'service' AND handle = $1)",
    )
    .bind(&body.name)
    .fetch_one(&mut *tx)
    .await
    .db()?;
    if taken {
        return Err(
            Problem::new(Code::KeyTaken).detail(format!("the service {} exists", body.name))
        );
    }
    let id = bembel_core::id::to_uuid(call.state.engine.ids.ulid());
    let created_at: Timestamp = sqlx::query_scalar(
        "INSERT INTO subject (id, kind, handle, description) VALUES ($1, 'service', $2, $3) \
         RETURNING created_at",
    )
    .bind(id)
    .bind(&body.name)
    .bind(&body.description)
    .fetch_one(&mut *tx)
    .await
    .db()?;
    sqlx::query("INSERT INTO service (subject, space, sources) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(space)
        .bind(&body.sources)
        .execute(&mut *tx)
        .await
        .db()?;
    let answer = Answer::created(&Service {
        id: SubjectId::new(SubjectKind::Service, from_uuid(id)),
        name: body.name,
        description: body.description,
        space: body.space,
        sources: body.sources,
        disabled: false,
        created_at,
    })?;
    call.commit(tx, answer).await
}

/// Pseudonymises a person. See `design/data-model#erasure`.
pub async fn subjects_forget(call: Call) -> Result<Answer> {
    let path: SubjectPath = call.path()?;
    let body: ForgetRequest = call.json()?;
    if body.reason.trim().is_empty() {
        return Err(Problem::validation("/reason", "a reason is required"));
    }
    let id = path_subject(&path.subject)?;
    let state = &call.state;
    let now = state.engine.clock.now();
    let mut tx = state.pool().begin().await.db()?;
    let subject = subject_row(&mut tx, id)
        .await?
        .ok_or_else(|| Problem::not_found(format!("no subject {}", path.subject)))?;
    if subject.kind != "person" {
        return Err(Problem::validation(
            "/subject",
            "only a person is forgotten",
        ));
    }
    let pseudonym = format!("former-{}", hex::encode(secret::random_bytes::<4>()));
    sqlx::query(
        "UPDATE subject SET handle = $2, issuer = NULL, external_id = NULL, last_login = NULL, \
           oidc_groups = '{}', disabled = true WHERE id = $1",
    )
    .bind(id)
    .bind(&pseudonym)
    .execute(&mut *tx)
    .await
    .db()?;
    for sql in [
        "DELETE FROM subject_team WHERE subject = $1",
        "DELETE FROM token WHERE subject = $1",
        "DELETE FROM session WHERE subject = $1",
        "DELETE FROM screen WHERE owner = $1 AND owner_kind = 'person'",
        "DELETE FROM saved_query WHERE owner = $1 AND owner_kind = 'person'",
        "UPDATE subject SET disabled = true WHERE kind = 'agent' AND acts_for = $1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await.db()?;
    }
    sqlx::query(
        "UPDATE token SET revoked_at = $2 WHERE revoked_at IS NULL \
         AND subject IN (SELECT id FROM subject WHERE kind = 'agent' AND acts_for = $1)",
    )
    .bind(id)
    .bind(now)
    .execute(&mut *tx)
    .await
    .db()?;
    notify(&mut tx, Some(id)).await?;
    let actor = &call.actor;
    let origin = actor.origin.to_string();
    audit::insert_tx(
        &mut tx,
        &audit::Row {
            table: AuditTable::Audit,
            actor: actor.subject.uuid(),
            acts_for: actor.acts_for.map(|s| s.uuid()),
            origin: &origin,
            operation: "subjects.forget",
            space: None,
            target: Some(SubjectId::new(SubjectKind::Person, from_uuid(id)).to_string()),
            outcome: "ok",
            call_id: &actor.call_id,
            detail: json!({"status": 200, "reason": body.reason}),
        },
    )
    .await
    .db()?;
    let answer = Answer::json(&SubjectInfo {
        id: SubjectId::new(SubjectKind::Person, from_uuid(id)),
        kind: SubjectKind::Person,
        handle: pseudonym,
        disabled: true,
    })?;
    let answer = call.commit(tx, answer).await?;
    crate::access::invalidate();
    Ok(answer)
}

/// A page token of `audit.list`: the last id, a hash of the filter and the
/// time of the page.
#[derive(Debug, Serialize, Deserialize)]
struct AuditCursor {
    last: i64,
    filter: String,
    at: Timestamp,
}

/// A page token lives this long.
const CURSOR_LIFE: SignedDuration = SignedDuration::from_hours(24);

fn filter_hash(query: &AuditQuery) -> String {
    let filter = json!([
        query.table,
        query.actor,
        query.operation,
        query.space,
        query.from,
        query.to
    ]);
    hex::encode(&Sha256::digest(filter.to_string().as_bytes())[..8])
}

#[derive(Debug, FromRow)]
struct AuditDbRow {
    id: i64,
    at: Timestamp,
    actor: Uuid,
    actor_kind: Option<String>,
    acts_for: Option<Uuid>,
    origin: String,
    operation: String,
    space: Option<String>,
    target: Option<String>,
    outcome: String,
    call_id: String,
    detail: Value,
}

macro_rules! select_audit {
    ($table:literal) => {
        concat!(
            "SELECT a.id, a.at, a.actor, sa.kind AS actor_kind, a.acts_for, a.origin, \
               a.operation, sp.name AS space, a.target, a.outcome, a.call_id, a.detail \
             FROM ",
            $table,
            " a LEFT JOIN subject sa ON sa.id = a.actor LEFT JOIN space sp ON sp.id = a.space \
             WHERE ($1::uuid IS NULL OR a.actor = $1) \
               AND ($2::text IS NULL OR a.operation = $2) \
               AND ($3::smallint IS NULL OR a.space = $3) \
               AND ($4::timestamptz IS NULL OR a.at >= $4) \
               AND ($5::timestamptz IS NULL OR a.at < $5) \
               AND ($6::bigint IS NULL OR a.id < $6) \
             ORDER BY a.id DESC LIMIT $7"
        )
    };
}

async fn space_filter(conn: &mut Conn, space: &Option<SpaceName>) -> Result<Option<Option<i16>>> {
    let Some(name) = space else {
        return Ok(Some(None));
    };
    let id: Option<i16> = sqlx::query_scalar("SELECT id FROM space WHERE name = $1")
        .bind(name.as_str())
        .fetch_optional(conn)
        .await
        .db()?;
    // An unknown space holds no rows.
    Ok(id.map(Some))
}

pub async fn audit_list(call: Call) -> Result<Answer> {
    let query: AuditQuery = call.query()?;
    if query.reason.trim().is_empty() {
        return Err(Problem::invalid_request("audit.list needs a reason"));
    }
    let size = PageParams {
        page_size: query.page_size,
        page_token: None,
    }
    .size()?;
    let now = call.state.engine.clock.now();
    let filter = filter_hash(&query);
    let after = match &query.page_token {
        None => None,
        Some(text) => {
            let cursor: AuditCursor = secret::unb64(text)
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .ok_or_else(|| Problem::invalid_request("bad page_token"))?;
            if cursor.filter != filter || cursor.at + CURSOR_LIFE < now {
                return Err(Problem::invalid_request(
                    "the page_token is for another filter or too old",
                ));
            }
            Some(cursor.last)
        }
    };
    let mut conn = call.state.pool().acquire().await.db()?;
    let Some(space) = space_filter(&mut conn, &query.space).await? else {
        return Answer::json(&Page::<AuditRow>::complete(Vec::new()));
    };
    let sql = match query.table {
        AuditTable::Audit => select_audit!("audit"),
        AuditTable::Access => select_audit!("audit_access"),
    };
    let rows: Vec<AuditDbRow> = sqlx::query_as(sql)
        .bind(query.actor.map(|a| a.uuid()))
        .bind(&query.operation)
        .bind(space)
        .bind(query.from)
        .bind(query.to)
        .bind(after)
        .bind(i64::from(size) + 1)
        .fetch_all(&mut *conn)
        .await
        .db()?;
    let more = rows.len() > size as usize;
    let mut items = Vec::with_capacity(rows.len().min(size as usize));
    for row in rows.into_iter().take(size as usize) {
        let kind = row
            .actor_kind
            .as_deref()
            .and_then(|k| k.parse().ok())
            .unwrap_or(SubjectKind::System);
        items.push(AuditRow {
            id: row.id,
            at: row.at,
            actor: SubjectId::new(kind, from_uuid(row.actor)),
            acts_for: row
                .acts_for
                .map(|p| SubjectId::new(SubjectKind::Person, from_uuid(p))),
            origin: row.origin,
            operation: row.operation,
            space: row.space.and_then(|s| s.parse().ok()),
            target: row.target,
            outcome: row.outcome,
            call_id: row.call_id,
            detail: row.detail,
        });
    }
    let next_page_token = match items.last() {
        Some(last) if more => {
            let cursor = AuditCursor {
                last: last.id,
                filter,
                at: now,
            };
            Some(secret::b64(
                &serde_json::to_vec(&cursor).unwrap_or_default(),
            ))
        }
        _ => None,
    };
    Answer::json(&Page {
        items,
        next_page_token,
        count: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_checks() {
        let team = |handle: &str, group: &str| TeamCreate {
            handle: handle.into(),
            oidc_group: group.into(),
            title: "Network".into(),
        };
        assert!(check_team(&team("network", "bembel-network")).is_ok());
        assert!(check_team(&team("N", "x")).is_err());
        assert!(check_team(&team("network", " ")).is_err());
    }

    #[test]
    fn the_filter_hash_follows_the_filter() {
        let a = AuditQuery {
            reason: "a".into(),
            ..Default::default()
        };
        let b = AuditQuery {
            reason: "b".into(),
            ..Default::default()
        };
        let c = AuditQuery {
            operation: Some("grants.create".into()),
            ..Default::default()
        };
        assert_eq!(filter_hash(&a), filter_hash(&b));
        assert_ne!(filter_hash(&a), filter_hash(&c));
    }
}
