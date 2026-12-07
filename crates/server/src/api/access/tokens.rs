//! `tokens.*`. See `design/access#tokens` and `design/access#node-tokens`.

use std::collections::BTreeSet;

use bembel_core::dto::access::{
    EnrollAnswer, EnrollRequest, EnrollSkip, NewToken, TokenCreate, TokenInfo, TokenList,
    TokenPath, TokensQuery,
};
use bembel_core::dto::commands::SpacePath;
use bembel_core::id::from_uuid;
use bembel_core::time::{SignedDuration, days};
use bembel_core::{
    Actor, Code, Permission, Problem, Result, Role, Scope, SpaceName, SubjectId, SubjectKind,
    ThingId, Timestamp, TokenId, TokenKind, Ulid,
};
use bembel_store::{Conn, DbResultExt};
use sqlx::FromRow;
use uuid::Uuid;

use super::{SubjectRow, can, space_id, space_names, subject_row};
use crate::auth::secret;
use crate::auth::standard::COLLECTOR_HEADER;
use crate::auth::store::{lock_node_record, node_token_state};
use crate::call::{Answer, Call};
use crate::state::AppState;

/// An old token stays valid this long after `tokens.rotate`.
pub const ROTATE_GRACE: SignedDuration = days(7);
/// The life states of a host that `tokens.enroll` accepts.
pub const ENROLL_STATES: &[&str] = bembel_core::access::NODE_TOKEN_STATES;

#[derive(Debug, Clone, FromRow)]
struct TokenRow {
    id: Uuid,
    subject: Uuid,
    subject_kind: String,
    kind: String,
    name: String,
    scopes: Vec<String>,
    spaces: Option<Vec<i16>>,
    record: Option<String>,
    created_at: Timestamp,
    expires_at: Timestamp,
    last_used_at: Option<Timestamp>,
    revoked_at: Option<Timestamp>,
}

macro_rules! select_tokens {
    ($tail:literal) => {
        concat!(
            "SELECT t.id, t.subject, s.kind AS subject_kind, t.kind, t.name, \
               t.scopes, t.spaces, t.record, t.created_at, t.expires_at, t.last_used_at, \
               t.revoked_at \
             FROM token t JOIN subject s ON s.id = t.subject ",
            $tail
        )
    };
}

async fn info(conn: &mut Conn, row: &TokenRow) -> Result<TokenInfo> {
    let kind: SubjectKind = row.subject_kind.parse().map_err(Problem::internal)?;
    let spaces = match &row.spaces {
        Some(ids) => Some(space_names(conn, ids).await?),
        None => None,
    };
    Ok(TokenInfo {
        id: TokenId::from_uuid(row.id),
        subject: SubjectId::new(kind, from_uuid(row.subject)),
        kind: row.kind.parse().map_err(Problem::internal)?,
        name: row.name.clone(),
        scopes: row.scopes.iter().filter_map(|s| s.parse().ok()).collect(),
        spaces,
        record: row
            .record
            .as_deref()
            .map(str::parse::<ThingId>)
            .transpose()
            .map_err(Problem::internal)?,
        created_at: row.created_at,
        expires_at: row.expires_at,
        last_used_at: row.last_used_at,
        revoked_at: row.revoked_at,
    })
}

/// The input of [`insert`].
struct Mint<'a> {
    subject: Uuid,
    kind: TokenKind,
    name: &'a str,
    scopes: &'a [Scope],
    spaces: Option<&'a [i16]>,
    record: Option<&'a ThingId>,
    expires_at: Timestamp,
}

/// Stores a new token and gives its secret one time.
async fn insert(state: &AppState, conn: &mut Conn, mint: &Mint<'_>) -> Result<NewToken> {
    let token = secret::new_token(mint.kind);
    let id = bembel_core::id::to_uuid(state.engine.ids.ulid());
    let now = state.engine.clock.now();
    let scopes: Vec<&str> = mint.scopes.iter().map(|s| s.as_str()).collect();
    sqlx::query(
        "INSERT INTO token (id, subject, kind, name, hash, scopes, spaces, record, created_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(id)
    .bind(mint.subject)
    .bind(mint.kind.as_str())
    .bind(mint.name)
    .bind(secret::hash(&token))
    .bind(&scopes)
    .bind(mint.spaces)
    .bind(mint.record.map(ThingId::to_string))
    .bind(now)
    .bind(mint.expires_at)
    .execute(&mut *conn)
    .await
    .db()?;
    let row: TokenRow = sqlx::query_as(select_tokens!("WHERE t.id = $1"))
        .bind(id)
        .fetch_one(&mut *conn)
        .await
        .db()?;
    Ok(NewToken {
        info: info(conn, &row).await?,
        token,
    })
}

/// The permissions that the grants of a service give in some space.
async fn service_permissions(conn: &mut Conn, service: Uuid) -> Result<BTreeSet<Permission>> {
    let roles: Vec<String> = sqlx::query_scalar("SELECT role FROM grant_row WHERE subject = $1")
        .bind(service)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(roles
        .iter()
        .filter_map(|r| r.parse::<Role>().ok())
        .flat_map(|r| r.permissions().iter().copied())
        .collect())
}

/// The scopes of a new token: the default `read`, only the allowed scopes
/// of the kind, never a session scope.
pub fn token_scopes(kind: TokenKind, asked: Option<&[Scope]>) -> Result<Vec<Scope>> {
    let scopes: BTreeSet<Scope> = asked.map_or_else(
        || [Scope::Read].into_iter().collect(),
        |list| list.iter().copied().collect(),
    );
    if scopes.is_empty() {
        return Err(Problem::validation("/scopes", "at least one scope"));
    }
    for scope in &scopes {
        if !kind.allowed_scopes().contains(scope) {
            return Err(Problem::validation(
                "/scopes",
                format!("a {kind} token cannot have the scope {scope}"),
            ));
        }
    }
    Ok(scopes.into_iter().collect())
}

/// The end of a new token: the default and upper limit is the longest life
/// of the kind.
pub fn token_end(kind: TokenKind, asked: Option<Timestamp>, now: Timestamp) -> Result<Timestamp> {
    let longest = now + days(kind.max_life_days());
    match asked {
        None => Ok(longest),
        Some(end) if end <= now => Err(Problem::validation("/expires_at", "must be in the future")),
        Some(end) if end > longest => Err(Problem::validation(
            "/expires_at",
            format!("a {kind} token lives at most {} days", kind.max_life_days()),
        )),
        Some(end) => Ok(end),
    }
}

pub async fn create(call: Call) -> Result<Answer> {
    let body: TokenCreate = call.json()?;
    let state = &call.state;
    let actor = &call.actor;
    let now = state.engine.clock.now();
    let scopes = token_scopes(body.kind, body.scopes.as_deref())?;
    let expires_at = token_end(body.kind, body.expires_at, now)?;
    if body.name.chars().count() > 200 {
        return Err(Problem::validation("/name", "at most 200 characters"));
    }
    if body.record.is_some() && body.kind != TokenKind::Service {
        return Err(Problem::validation(
            "/record",
            "only a service token is record-bound",
        ));
    }
    let mut tx = state.pool().begin().await.db()?;
    let mut spaces = Vec::new();
    for name in body.spaces.iter().flatten() {
        let id: Option<i16> = sqlx::query_scalar("SELECT id FROM space WHERE name = $1")
            .bind(name.as_str())
            .fetch_optional(&mut *tx)
            .await
            .db()?;
        spaces.push(id.ok_or_else(|| Problem::validation("/spaces", format!("no space {name}")))?);
    }
    let person = actor
        .person()
        .filter(|_| actor.kind() == SubjectKind::Person);
    let mut record = None;
    let subject = match body.kind {
        TokenKind::Personal => {
            let person = person.ok_or_else(|| {
                Problem::new(Code::PermissionDenied).detail("only a person has personal tokens")
            })?;
            if body.subject.is_some_and(|s| s != person) {
                return Err(Problem::new(Code::PermissionDenied)
                    .detail("a personal token is for the actor only"));
            }
            person.uuid()
        }
        TokenKind::Agent => {
            let id = body
                .subject
                .filter(|s| s.kind == SubjectKind::Agent)
                .ok_or_else(|| Problem::validation("/subject", "an agent token names the agent"))?;
            let row = subject_row(&mut tx, id.uuid())
                .await?
                .filter(|row| row.kind == "agent" && row.acts_for == person.map(|p| p.uuid()))
                .ok_or_else(|| Problem::not_found(format!("no agent {id}")))?;
            if row.disabled {
                return Err(Problem::validation("/subject", "the agent is disabled"));
            }
            row.id
        }
        TokenKind::Service => {
            let id = body
                .subject
                .filter(|s| s.kind == SubjectKind::Service)
                .ok_or_else(|| {
                    Problem::validation("/subject", "a service token names the service")
                })?;
            let home: Option<String> = sqlx::query_scalar(
                "SELECT sp.name FROM service v JOIN space sp ON sp.id = v.space WHERE v.subject = $1",
            )
            .bind(id.uuid())
            .fetch_optional(&mut *tx)
            .await
            .db()?;
            let home: SpaceName = home
                .ok_or_else(|| Problem::not_found(format!("no service {id}")))?
                .parse()
                .map_err(Problem::internal)?;
            if let Some(asked) = &body.record {
                record = Some(own_record(&mut tx, asked, &home).await?);
            }
            let mut needed = vec![home];
            needed.extend(body.spaces.iter().flatten().cloned());
            for space in &needed {
                if !can(state, &mut tx, actor, Some(space), Permission::SpaceAdmin).await? {
                    return Err(Problem::denied(Permission::SpaceAdmin)
                        .detail(format!("a service token needs space.admin in {space}")));
                }
            }
            let granted = service_permissions(&mut tx, id.uuid()).await?;
            for scope in &scopes {
                if !scope.permissions().iter().any(|p| granted.contains(p)) {
                    return Err(Problem::validation(
                        "/scopes",
                        format!("the grants of the service do not allow the scope {scope}"),
                    ));
                }
            }
            id.uuid()
        }
    };
    let new = insert(
        state,
        &mut tx,
        &Mint {
            subject,
            kind: body.kind,
            name: &body.name,
            scopes: &scopes,
            spaces: body.spaces.is_some().then_some(spaces.as_slice()),
            record: record.as_ref(),
            expires_at,
        },
    )
    .await?;
    tx.commit().await.db()?;
    Answer::created(&new)
}

/// The reason of a record that is in no state of node tokens.
const NOT_NODE_STATE: &str = "the host is not provisioning, active or in maintenance";

/// The record of a record-bound token: a live thing whose home is the
/// space of the service, and whose record on main is in a state of node
/// tokens. The answer is the stored id of the thing.
async fn own_record(conn: &mut Conn, asked: &ThingId, home: &SpaceName) -> Result<ThingId> {
    let found: Option<(String, String)> = sqlx::query_as(
        "SELECT t.id_text, s.name FROM thing t JOIN space s ON s.id = t.home_space \
         WHERE t.ulid = $1 AND t.state = 'active'",
    )
    .bind(asked.uuid())
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let id = match found {
        Some((id, space)) if space == home.as_str() => id,
        Some(_) => {
            return Err(Problem::validation(
                "/record",
                format!("the record is not in {home}, the space of the service"),
            ));
        }
        None => return Err(Problem::validation("/record", "no such live thing")),
    };
    let state = lock_node_record(conn, asked.uuid()).await.db()?;
    if !node_token_state(state.flatten().as_deref()) {
        return Err(Problem::validation("/record", NOT_NODE_STATE));
    }
    id.parse().map_err(Problem::internal)
}

pub async fn enroll(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let body: EnrollRequest = call.json()?;
    let state = &call.state;
    let actor = &call.actor;
    if actor.kind() != SubjectKind::Service {
        return Err(Problem::new(Code::PermissionDenied).detail("only a service enrolls hosts"));
    }
    if body.records.is_empty() == body.query.is_none() {
        return Err(Problem::validation("", "give records or query"));
    }
    let mut tx = state.pool().begin().await.db()?;
    let space = space_id(&mut tx, &path.space).await?;
    let main = bembel_store::state::main_branch(&mut tx, space)
        .await
        .db()?
        .id;
    // (thing ulid, id text, life state)
    type Thing = (Uuid, String, Option<String>);
    // (asked text, thing)
    let mut found: Vec<(String, Option<Thing>)> = Vec::new();
    for text in &body.records {
        let ulid = text
            .parse::<ThingId>()
            .map(|t| t.ulid)
            .or_else(|_| Ulid::from_string(text));
        let row: Option<Thing> = match ulid {
            Ok(ulid) => sqlx::query_as(
                "SELECT t.ulid, t.id_text, r.lc_state FROM thing t \
                 LEFT JOIN record r ON r.thing = t.ulid AND r.branch = $3 AND NOT r.deleted \
                 WHERE t.ulid = $1 AND t.home_space = $2",
            )
            .bind(bembel_core::id::to_uuid(ulid))
            .bind(space)
            .bind(main)
            .fetch_optional(&mut *tx)
            .await
            .db()?,
            Err(_) => None,
        };
        found.push((text.clone(), row));
    }
    if let Some(query) = &body.query {
        let rows: Vec<Thing> = sqlx::query_as(
            "SELECT t.ulid, t.id_text, r.lc_state FROM thing t \
             JOIN record r ON r.thing = t.ulid AND r.branch = $3 AND NOT r.deleted \
             WHERE t.home_space = $1 AND t.kind = $2 AND r.lc_state = ANY ($4) \
             ORDER BY t.ulid LIMIT 1000",
        )
        .bind(space)
        .bind(query.of.to_string())
        .bind(main)
        .bind(ENROLL_STATES)
        .fetch_all(&mut *tx)
        .await
        .db()?;
        found.extend(rows.into_iter().map(|row| (row.1.clone(), Some(row))));
    }
    let now = state.engine.clock.now();
    let (mut items, mut skipped) = (Vec::new(), Vec::new());
    for (asked, row) in found {
        let Some((_, id_text, lc_state)) = row else {
            skipped.push(EnrollSkip {
                record: asked,
                reason: "no such record in the space".into(),
            });
            continue;
        };
        let record: ThingId = id_text.parse().map_err(Problem::internal)?;
        // The state again, under a share lock: a command or a join that
        // changes it waits for this transaction. Its revoke then sees the
        // new token.
        let locked = if node_token_state(lc_state.as_deref()) {
            lock_node_record(&mut tx, record.uuid())
                .await
                .db()?
                .flatten()
        } else {
            None
        };
        if !node_token_state(locked.as_deref()) {
            skipped.push(EnrollSkip {
                record: id_text,
                reason: NOT_NODE_STATE.into(),
            });
            continue;
        }
        let new = insert(
            state,
            &mut tx,
            &Mint {
                subject: actor.subject.uuid(),
                kind: TokenKind::Service,
                name: &format!("node {}", record.ulid),
                scopes: &[Scope::Read, Scope::Observe],
                spaces: None,
                record: Some(&record),
                expires_at: now + days(TokenKind::Service.max_life_days()),
            },
        )
        .await?;
        items.push(new);
    }
    tx.commit().await.db()?;
    Answer::created(&EnrollAnswer { items, skipped })
}

/// The token text of the call: the bearer token or the data collector
/// token.
fn call_token(call: &Call) -> Option<&str> {
    let bearer = call
        .header(http::header::AUTHORIZATION.as_str())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim());
    bearer
        .or_else(|| call.header(COLLECTOR_HEADER))
        .filter(|t| TokenKind::of_token(t).is_some())
}

pub async fn rotate(call: Call) -> Result<Answer> {
    let state = &call.state;
    let token = call_token(&call)
        .ok_or_else(|| Problem::new(Code::AuthSessionRequired).detail("only a token rotates"))?;
    let now = state.engine.clock.now();
    let mut tx = state.pool().begin().await.db()?;
    let hash = secret::hash(token);
    let invalid = |detail: &str| Problem::new(Code::AuthInvalidToken).detail(detail);
    let record: Option<String> =
        sqlx::query_scalar("SELECT record FROM token WHERE hash = $1 AND subject = $2")
            .bind(&hash)
            .bind(call.actor.subject.uuid())
            .fetch_optional(&mut *tx)
            .await
            .db()?
            .ok_or_else(|| Problem::new(Code::AuthInvalidToken))?;
    // The record before the token, in the order of a command that
    // changes the record and then revokes its tokens.
    if let Some(record) = &record {
        let thing: ThingId = record.parse().map_err(Problem::internal)?;
        let locked = lock_node_record(&mut tx, thing.uuid()).await.db()?;
        if !node_token_state(locked.flatten().as_deref()) {
            return Err(invalid(
                "the record of the token is not provisioning, active or in maintenance",
            ));
        }
    }
    let row: TokenRow = sqlx::query_as(select_tokens!("WHERE t.hash = $1 FOR UPDATE OF t"))
        .bind(&hash)
        .fetch_optional(&mut *tx)
        .await
        .db()?
        .filter(|row: &TokenRow| row.subject == call.actor.subject.uuid())
        .ok_or_else(|| Problem::new(Code::AuthInvalidToken))?;
    // A revoke or an end can come between the authentication of the call
    // and the lock of the row.
    if row.revoked_at.is_some() {
        return Err(invalid("the token is revoked"));
    }
    if row.expires_at <= now {
        return Err(invalid("the token expired"));
    }
    let kind: TokenKind = row.kind.parse().map_err(Problem::internal)?;
    let life = (row.expires_at - row.created_at).min(days(kind.max_life_days()));
    let scopes: Vec<Scope> = row.scopes.iter().filter_map(|s| s.parse().ok()).collect();
    let record = row
        .record
        .as_deref()
        .map(str::parse::<ThingId>)
        .transpose()
        .map_err(Problem::internal)?;
    sqlx::query("UPDATE token SET expires_at = least(expires_at, $2) WHERE id = $1")
        .bind(row.id)
        .bind(now + ROTATE_GRACE)
        .execute(&mut *tx)
        .await
        .db()?;
    let new = insert(
        state,
        &mut tx,
        &Mint {
            subject: row.subject,
            kind,
            name: &row.name,
            scopes: &scopes,
            spaces: row.spaces.as_deref(),
            record: record.as_ref(),
            expires_at: now + life.max(days(1)),
        },
    )
    .await?;
    tx.commit().await.db()?;
    Answer::created(&new)
}

/// May the actor see and revoke tokens of this holder? Own tokens, the
/// tokens of own agents, service tokens with `space.admin` in the space of
/// the service, and all with `landscape.admin`.
async fn may_manage(
    state: &AppState,
    actor: &Actor,
    conn: &mut Conn,
    holder: &SubjectRow,
) -> Result<bool> {
    if holder.id == actor.subject.uuid() {
        return Ok(true);
    }
    if holder.kind == "agent" && holder.acts_for == actor.person().map(|p| p.uuid()) {
        return Ok(true);
    }
    if can(state, conn, actor, None, Permission::LandscapeAdmin).await? {
        return Ok(true);
    }
    if holder.kind == "service" {
        let home: Option<String> = sqlx::query_scalar(
            "SELECT sp.name FROM service v JOIN space sp ON sp.id = v.space WHERE v.subject = $1",
        )
        .bind(holder.id)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        if let Some(home) = home.and_then(|h| h.parse::<SpaceName>().ok()) {
            return can(state, conn, actor, Some(&home), Permission::SpaceAdmin).await;
        }
    }
    Ok(false)
}

pub async fn list(call: Call) -> Result<Answer> {
    let query: TokensQuery = call.query()?;
    let actor = &call.actor;
    let mut conn = call.state.pool().acquire().await.db()?;
    let rows: Vec<TokenRow> = match query.subject {
        None => sqlx::query_as(select_tokens!(
            "WHERE t.subject = $1 OR s.acts_for = $2 ORDER BY t.created_at, t.id"
        ))
        .bind(actor.subject.uuid())
        .bind(actor.person().map(|p| p.uuid()))
        .fetch_all(&mut *conn)
        .await
        .db()?,
        Some(subject) => {
            let holder = subject_row(&mut conn, subject.uuid())
                .await?
                .ok_or_else(|| Problem::not_found(format!("no subject {subject}")))?;
            if !may_manage(&call.state, actor, &mut conn, &holder).await? {
                return Err(Problem::denied(Permission::LandscapeAdmin));
            }
            sqlx::query_as(select_tokens!(
                "WHERE t.subject = $1 ORDER BY t.created_at, t.id"
            ))
            .bind(holder.id)
            .fetch_all(&mut *conn)
            .await
            .db()?
        }
    };
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(info(&mut conn, row).await?);
    }
    Answer::json(&TokenList { items })
}

pub async fn revoke(call: Call) -> Result<Answer> {
    let path: TokenPath = call.path()?;
    let gone = || Problem::not_found(format!("no token {}", path.token));
    let now = call.state.engine.clock.now();
    let mut tx = call.state.pool().begin().await.db()?;
    let row: TokenRow = sqlx::query_as(select_tokens!("WHERE t.id = $1 FOR UPDATE OF t"))
        .bind(path.token.uuid())
        .fetch_optional(&mut *tx)
        .await
        .db()?
        .ok_or_else(gone)?;
    let holder = subject_row(&mut tx, row.subject).await?.ok_or_else(gone)?;
    if !may_manage(&call.state, &call.actor, &mut tx, &holder).await? {
        return Err(gone());
    }
    let row: TokenRow = if row.revoked_at.is_none() {
        sqlx::query("UPDATE token SET revoked_at = $2 WHERE id = $1")
            .bind(row.id)
            .bind(now)
            .execute(&mut *tx)
            .await
            .db()?;
        sqlx::query_as(select_tokens!("WHERE t.id = $1"))
            .bind(row.id)
            .fetch_one(&mut *tx)
            .await
            .db()?
    } else {
        row
    };
    let answer = Answer::json(&info(&mut tx, &row).await?)?;
    call.commit(tx, answer).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_of_new_tokens() {
        assert_eq!(
            token_scopes(TokenKind::Personal, None).unwrap(),
            [Scope::Read]
        );
        assert!(token_scopes(TokenKind::Personal, Some(&[Scope::Observe])).is_err());
        assert!(token_scopes(TokenKind::Agent, Some(&[Scope::Join])).is_err());
        assert!(token_scopes(TokenKind::Service, Some(&[Scope::Admin])).is_err());
        assert!(token_scopes(TokenKind::Service, Some(&[])).is_err());
        assert_eq!(
            token_scopes(
                TokenKind::Service,
                Some(&[Scope::Pull, Scope::Read, Scope::Pull])
            )
            .unwrap(),
            [Scope::Read, Scope::Pull]
        );
    }

    #[test]
    fn life_of_new_tokens() {
        let now = Timestamp::default();
        assert_eq!(
            token_end(TokenKind::Agent, None, now).unwrap(),
            now + days(30)
        );
        assert!(token_end(TokenKind::Agent, Some(now + days(31)), now).is_err());
        assert!(token_end(TokenKind::Personal, Some(now), now).is_err());
        assert!(token_end(TokenKind::Service, Some(now + days(365)), now).is_ok());
        assert!(token_end(TokenKind::Personal, Some(now + days(91)), now).is_err());
    }
}
