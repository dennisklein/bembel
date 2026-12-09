//! The rows of subjects, tokens and sessions that authentication reads and
//! writes. See `design/access#tables`.

use bembel_core::Timestamp;
use bembel_store::Conn;
use sqlx::FromRow;
use uuid::Uuid;

/// A token with its holder, for one call.
#[derive(Debug, Clone, FromRow)]
pub struct TokenAuth {
    pub id: Uuid,
    pub subject: Uuid,
    pub kind: String,
    pub scopes: Vec<String>,
    /// Space names. `None`: no limit.
    pub spaces: Option<Vec<String>>,
    pub record: Option<String>,
    /// The state of the thing of `record`. `None`: no such thing.
    pub record_state: Option<String>,
    /// The life-cycle state of the record of `record` on main. `None`: no
    /// record, or a record without a state.
    pub record_lc_state: Option<String>,
    pub expires_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
    pub last_used_at: Option<Timestamp>,
    pub subject_kind: String,
    pub subject_handle: String,
    pub subject_disabled: bool,
    pub acts_for: Option<Uuid>,
    /// The person of a personal or agent token.
    pub person_disabled: Option<bool>,
    pub person_last_login: Option<Timestamp>,
}

/// True for a life-cycle state in which a record keeps its record-bound
/// tokens. See `design/access#node-tokens`.
pub fn node_token_state(state: Option<&str>) -> bool {
    state.is_some_and(|s| bembel_core::access::NODE_TOKEN_STATES.contains(&s))
}

/// The life-cycle state of the record on main of a live thing, read with
/// a share lock on the thing and the record. A command or a join that
/// changes the state of the record, or ends the thing, then waits for the
/// transaction of a new token, and its revoke sees the token. `None`: the
/// thing is not live or has no record on main.
pub async fn lock_node_record(
    conn: &mut Conn,
    thing: Uuid,
) -> Result<Option<Option<String>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT r.lc_state FROM thing t \
         JOIN branch b ON b.space = t.home_space AND b.is_main \
         JOIN record r ON r.space = t.home_space AND r.branch = b.id AND r.thing = t.ulid \
         WHERE t.ulid = $1 AND t.state = 'active' AND NOT r.deleted \
         FOR SHARE OF t, r",
    )
    .bind(thing)
    .fetch_optional(conn)
    .await
}

/// The token with this hash.
pub async fn token_by_hash(conn: &mut Conn, hash: &[u8]) -> Result<Option<TokenAuth>, sqlx::Error> {
    sqlx::query_as(
        "SELECT t.id, t.subject, t.kind, t.scopes, \
           CASE WHEN t.spaces IS NULL THEN NULL ELSE COALESCE( \
             (SELECT array_agg(sp.name ORDER BY sp.name) FROM space sp WHERE sp.id = ANY (t.spaces)), \
             '{}') END AS spaces, \
           t.record, (SELECT th.state FROM thing th WHERE th.id_text = t.record) AS record_state, \
           (SELECT r.lc_state FROM thing th \
              JOIN branch b ON b.space = th.home_space AND b.is_main \
              JOIN record r ON r.space = th.home_space AND r.branch = b.id AND r.thing = th.ulid \
              WHERE th.id_text = t.record AND NOT r.deleted) AS record_lc_state, \
           t.expires_at, t.revoked_at, t.last_used_at, \
           s.kind AS subject_kind, s.handle AS subject_handle, s.disabled AS subject_disabled, \
           s.acts_for, p.disabled AS person_disabled, p.last_login AS person_last_login \
         FROM token t JOIN subject s ON s.id = t.subject \
         LEFT JOIN subject p ON p.id = COALESCE(s.acts_for, CASE WHEN s.kind = 'person' THEN s.id END) \
         WHERE t.hash = $1",
    )
    .bind(hash)
    .fetch_optional(conn)
    .await
}

/// Notes the use of a token. The caller calls it at most once a minute
/// per token.
pub async fn token_used(conn: &mut Conn, id: Uuid, now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE token SET last_used_at = $2 WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A session with its person, for one call.
#[derive(Debug, Clone, FromRow)]
pub struct SessionAuth {
    pub id: Uuid,
    pub subject: Uuid,
    pub kind: String,
    pub csrf: String,
    pub oidc_tokens: Option<Vec<u8>>,
    pub groups_at: Timestamp,
    pub last_seen_at: Timestamp,
    pub idle_end: Timestamp,
    pub total_end: Timestamp,
    pub subject_kind: String,
    pub subject_disabled: bool,
}

pub async fn session_by_hash(
    conn: &mut Conn,
    hash: &[u8],
) -> Result<Option<SessionAuth>, sqlx::Error> {
    sqlx::query_as(
        "SELECT se.id, se.subject, se.kind, se.csrf, se.oidc_tokens, se.groups_at, \
           se.last_seen_at, se.idle_end, se.total_end, \
           s.kind AS subject_kind, s.disabled AS subject_disabled \
         FROM session se JOIN subject s ON s.id = se.subject WHERE se.hash = $1",
    )
    .bind(hash)
    .fetch_optional(conn)
    .await
}

/// Moves the idle end of a session. The total end stays.
pub async fn touch_session(
    conn: &mut Conn,
    id: Uuid,
    now: Timestamp,
    idle_end: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE session SET last_seen_at = $2, idle_end = least($3, total_end) WHERE id = $1",
    )
    .bind(id)
    .bind(now)
    .bind(idle_end)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The input of [`create_session`].
#[derive(Debug, Clone)]
pub struct NewSession<'a> {
    pub id: Uuid,
    pub hash: &'a [u8],
    pub subject: Uuid,
    /// `browser` or `cli`.
    pub kind: &'a str,
    pub csrf: &'a str,
    pub oidc_tokens: Option<&'a [u8]>,
    pub now: Timestamp,
    pub idle_end: Timestamp,
    pub total_end: Timestamp,
}

pub async fn create_session(conn: &mut Conn, new: &NewSession<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO session (id, hash, subject, kind, csrf, oidc_tokens, groups_at, \
           created_at, last_seen_at, idle_end, total_end) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $7, $7, $8, $9)",
    )
    .bind(new.id)
    .bind(new.hash)
    .bind(new.subject)
    .bind(new.kind)
    .bind(new.csrf)
    .bind(new.oidc_tokens)
    .bind(new.now)
    .bind(new.idle_end)
    .bind(new.total_end)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Deletes one session. It gives its person, when the session existed.
pub async fn delete_session(
    conn: &mut Conn,
    hash: &[u8],
) -> Result<Option<SessionAuth>, sqlx::Error> {
    let Some(session) = session_by_hash(&mut *conn, hash).await? else {
        return Ok(None);
    };
    sqlx::query("DELETE FROM session WHERE id = $1")
        .bind(session.id)
        .execute(conn)
        .await?;
    Ok(Some(session))
}

/// Stores new OIDC tokens and the time of the groups read.
pub async fn refresh_session(
    conn: &mut Conn,
    id: Uuid,
    oidc_tokens: Option<&[u8]>,
    groups_at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE session SET oidc_tokens = coalesce($2, oidc_tokens), groups_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(oidc_tokens)
    .bind(groups_at)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A person after a login.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct PersonRow {
    pub id: Uuid,
    pub handle: String,
    pub disabled: bool,
}

/// Finds or creates the person of an OIDC `sub` and notes the login. A new
/// person gets the handle from `preferred_username`; a taken handle gets a
/// suffix.
pub async fn login_person(
    conn: &mut Conn,
    new_id: Uuid,
    issuer: &str,
    sub: &str,
    username: &str,
    now: Timestamp,
) -> Result<PersonRow, sqlx::Error> {
    let found: Option<PersonRow> = sqlx::query_as(
        "UPDATE subject SET last_login = $3 \
         WHERE kind = 'person' AND issuer = $1 AND external_id = $2 \
         RETURNING id, handle, disabled",
    )
    .bind(issuer)
    .bind(sub)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(person) = found {
        return Ok(person);
    }
    let base = handle_of(username);
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM subject WHERE kind = 'person' AND handle = $1)",
    )
    .bind(&base)
    .fetch_one(&mut *conn)
    .await?;
    let handle = if taken {
        format!("{base}-{}", &new_id.simple().to_string()[..6])
    } else {
        base
    };
    sqlx::query_as(
        "INSERT INTO subject (id, kind, handle, issuer, external_id, last_login) \
         VALUES ($1, 'person', $2, $3, $4, $5) RETURNING id, handle, disabled",
    )
    .bind(new_id)
    .bind(&handle)
    .bind(issuer)
    .bind(sub)
    .bind(now)
    .fetch_one(conn)
    .await
}

/// A handle from a user name: lower case, and only `a-z`, `0-9`, `.`, `_`
/// and `-`.
pub fn handle_of(username: &str) -> String {
    let handle: String = username
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if handle.is_empty() {
        "person".into()
    } else {
        handle
    }
}

/// Sets the teams of a person from the groups claim and keeps the groups
/// for teams that are made later. It gives the team ids.
pub async fn set_teams(
    conn: &mut Conn,
    person: Uuid,
    groups: &[String],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query("UPDATE subject SET oidc_groups = $2 WHERE id = $1")
        .bind(person)
        .bind(groups)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM subject_team WHERE subject = $1")
        .bind(person)
        .execute(&mut *conn)
        .await?;
    sqlx::query_scalar(
        "INSERT INTO subject_team (subject, team) \
         SELECT $1, id FROM team WHERE oidc_group = ANY ($2) RETURNING team",
    )
    .bind(person)
    .bind(groups)
    .fetch_all(conn)
    .await
}

/// Tells all replicas that the grants of a subject changed. `None` means
/// all subjects. See `design/access#evaluation`.
pub async fn notify_access(conn: &mut Conn, subject: Option<Uuid>) -> Result<(), sqlx::Error> {
    let payload = subject.map_or_else(|| "*".to_owned(), |s| s.to_string());
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(crate::access::CHANNEL)
        .bind(payload)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The handle and kind of a service subject by name.
pub async fn service_by_name(
    conn: &mut Conn,
    name: &str,
) -> Result<Option<(Uuid, bool)>, sqlx::Error> {
    sqlx::query_as("SELECT id, disabled FROM subject WHERE kind = 'service' AND handle = $1")
        .bind(name)
        .fetch_optional(conn)
        .await
}

/// Deletes ended sessions and expired tokens, at most 500 rows of each.
/// Revoked tokens stay 7 days for `tokens.list`.
pub async fn sweep(conn: &mut Conn, now: Timestamp) -> Result<(u64, u64), sqlx::Error> {
    let sessions = sqlx::query(
        "DELETE FROM session WHERE id IN ( \
           SELECT id FROM session WHERE least(idle_end, total_end) < $1 \
           LIMIT 500 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    let tokens = sqlx::query(
        "DELETE FROM token WHERE id IN ( \
           SELECT id FROM token WHERE expires_at < $1 \
             OR revoked_at < $1 - interval '7 days' \
           LIMIT 500 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now)
    .execute(conn)
    .await?
    .rows_affected();
    Ok((sessions, tokens))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_from_user_names() {
        assert_eq!(handle_of("Alice.Smith"), "alice.smith");
        assert_eq!(handle_of("bob smith@example.org"), "bob-smith-example.org");
        assert_eq!(handle_of(""), "person");
    }
}
