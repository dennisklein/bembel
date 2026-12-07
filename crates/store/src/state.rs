//! Rows of the state tables that commands, the join and reads share:
//! branches, things, records and words with their history, and events.
//! See `design/data-model#state-per-branch`.

use bembel_core::time::Timestamp;
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::pool::Conn;

/// A row of `branch`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct BranchRow {
    pub id: Uuid,
    pub space: i16,
    pub name: String,
    pub is_main: bool,
    pub author: Option<Uuid>,
    pub acts_for: Option<Uuid>,
    pub change_set: Option<Uuid>,
    pub visibility: String,
    pub state: String,
    pub opened_seq: i64,
    pub joined_seq: Option<i64>,
    pub head_seq: i64,
    pub head_at: Option<Timestamp>,
}

macro_rules! branch_columns {
    () => {
        "id, space, name, is_main, author, acts_for, change_set, visibility, state, opened_seq, joined_seq, head_seq, head_at"
    };
}

pub async fn branch(conn: &mut Conn, id: Uuid) -> Result<Option<BranchRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT ",
        branch_columns!(),
        " FROM branch WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// The main branch of a space.
pub async fn main_branch(conn: &mut Conn, space: i16) -> Result<BranchRow, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT ",
        branch_columns!(),
        " FROM branch WHERE space = $1 AND is_main"
    ))
    .bind(space)
    .fetch_one(conn)
    .await
}

pub async fn insert_branch(conn: &mut Conn, row: &BranchRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO branch (id, space, name, is_main, author, acts_for, change_set, visibility, \
         state, opened_seq, joined_seq, head_seq, head_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(row.id)
    .bind(row.space)
    .bind(&row.name)
    .bind(row.is_main)
    .bind(row.author)
    .bind(row.acts_for)
    .bind(row.change_set)
    .bind(&row.visibility)
    .bind(&row.state)
    .bind(row.opened_seq)
    .bind(row.joined_seq)
    .bind(row.head_seq)
    .bind(row.head_at)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Moves the head of a branch to the `seq` and time of its last event.
pub async fn set_branch_head(
    conn: &mut Conn,
    id: Uuid,
    head_seq: i64,
    head_at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE branch SET head_seq = $2, head_at = $3 WHERE id = $1")
        .bind(id)
        .bind(head_seq)
        .bind(head_at)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A row of `thing`: the registry.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ThingRow {
    pub ulid: Uuid,
    pub id_text: String,
    pub home_space: i16,
    pub kind: String,
    pub state: String,
    pub branch: Option<Uuid>,
    pub merged_into: Option<Uuid>,
}

pub async fn thing(conn: &mut Conn, ulid: Uuid) -> Result<Option<ThingRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT ulid, id_text, home_space, kind, state, branch, merged_into FROM thing WHERE ulid = $1",
    )
    .bind(ulid)
    .fetch_optional(conn)
    .await
}

pub async fn insert_thing(conn: &mut Conn, row: &ThingRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO thing (ulid, id_text, home_space, kind, state, branch, merged_into) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(row.ulid)
    .bind(&row.id_text)
    .bind(row.home_space)
    .bind(&row.kind)
    .bind(&row.state)
    .bind(row.branch)
    .bind(row.merged_into)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Sets the state of a thing. Only `proposed` keeps the branch. A thing
/// that ends (`retired`, `discarded`, `merged`) loses its record-bound
/// tokens in the same transaction. See `design/access#node-tokens`.
pub async fn set_thing_state(conn: &mut Conn, ulid: Uuid, state: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE thing SET state = $2, \
         branch = CASE WHEN $2 = 'proposed' THEN branch ELSE NULL END WHERE ulid = $1",
    )
    .bind(ulid)
    .bind(state)
    .execute(&mut *conn)
    .await?;
    if matches!(state, "retired" | "discarded" | "merged") {
        revoke_record_tokens(conn, ulid).await?;
    }
    Ok(())
}

/// Revokes the record-bound tokens of a thing.
pub async fn revoke_record_tokens(conn: &mut Conn, ulid: Uuid) -> Result<u64, sqlx::Error> {
    sqlx::query(
        "UPDATE token SET revoked_at = now() WHERE revoked_at IS NULL \
         AND record = (SELECT id_text FROM thing WHERE ulid = $1)",
    )
    .bind(ulid)
    .execute(conn)
    .await
    .map(|done| done.rows_affected())
}

/// A row of `record`: the values of one thing on one branch. On a branch
/// the row is an overlay with `base` and `base_seq`.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct RecordRow {
    pub space: i16,
    pub branch: Uuid,
    pub thing: Uuid,
    pub is_home: bool,
    pub vals: Value,
    pub estimates: Vec<String>,
    pub sketch: bool,
    pub lc_state: Option<String>,
    /// A tombstone on a branch.
    pub deleted: bool,
    pub base: Option<Value>,
    pub base_seq: Option<i64>,
    pub seq: i64,
}

macro_rules! record_columns {
    () => {
        "space, branch, thing, is_home, vals, estimates, sketch, lc_state, deleted, base, base_seq, seq"
    };
}

/// The row of exactly this branch.
pub async fn record(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    thing: Uuid,
) -> Result<Option<RecordRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT ",
        record_columns!(),
        " FROM record WHERE space = $1 AND branch = $2 AND thing = $3"
    ))
    .bind(space)
    .bind(branch)
    .bind(thing)
    .fetch_optional(conn)
    .await
}

/// The record as a branch sees it: the overlay row if one exists, else the
/// main row. A tombstone comes back with `deleted = true`.
pub async fn record_on_branch(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    main: Uuid,
    thing: Uuid,
) -> Result<Option<RecordRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT ",
        record_columns!(),
        " FROM record WHERE space = $1 AND thing = $4 AND branch IN ($2, $3) ",
        "ORDER BY (branch = $2) DESC LIMIT 1"
    ))
    .bind(space)
    .bind(branch)
    .bind(main)
    .bind(thing)
    .fetch_optional(conn)
    .await
}

/// All overlay rows of a branch, in thing order.
pub async fn records_of_branch(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
) -> Result<Vec<RecordRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT ",
        record_columns!(),
        " FROM record WHERE space = $1 AND branch = $2 ORDER BY thing"
    ))
    .bind(space)
    .bind(branch)
    .fetch_all(conn)
    .await
}

/// Closes the open history row of a state row at `seq`. A row that opened
/// at the same `seq` goes away. `delete` and `close` are the statements of
/// the history table, with the binds space, branch, key, seq.
async fn close_history<K>(
    conn: &mut Conn,
    delete: &'static str,
    close: &'static str,
    space: i16,
    branch: Uuid,
    key: K,
    seq: i64,
) -> Result<(), sqlx::Error>
where
    K: for<'q> sqlx::Encode<'q, sqlx::Postgres>
        + sqlx::Type<sqlx::Postgres>
        + Clone
        + Send
        + 'static,
{
    for statement in [delete, close] {
        sqlx::query(statement)
            .bind(space)
            .bind(branch)
            .bind(key.clone())
            .bind(seq)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

const RECORD_HISTORY_DELETE: &str = "DELETE FROM record_history WHERE space = $1 AND branch = $2 \
     AND thing = $3 AND upper_inf(seqs) AND lower(seqs) = $4";
const RECORD_HISTORY_CLOSE: &str = "UPDATE record_history SET seqs = int8range(lower(seqs), $4) \
     WHERE space = $1 AND branch = $2 AND thing = $3 AND upper_inf(seqs)";
const WORD_HISTORY_DELETE: &str = "DELETE FROM word_history WHERE space = $1 AND branch = $2 \
     AND name = $3 AND upper_inf(seqs) AND lower(seqs) = $4";
const WORD_HISTORY_CLOSE: &str = "UPDATE word_history SET seqs = int8range(lower(seqs), $4) \
     WHERE space = $1 AND branch = $2 AND name = $3 AND upper_inf(seqs)";

/// Writes a record row at `row.seq`: it closes the open history row and
/// inserts a new one, in the transaction of the caller.
pub async fn put_record(conn: &mut Conn, row: &RecordRow) -> Result<(), sqlx::Error> {
    close_history(
        conn,
        RECORD_HISTORY_DELETE,
        RECORD_HISTORY_CLOSE,
        row.space,
        row.branch,
        row.thing,
        row.seq,
    )
    .await?;
    sqlx::query(
        "INSERT INTO record_history (space, branch, thing, is_home, vals, estimates, sketch, \
         lc_state, deleted, seqs) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, int8range($10, NULL))",
    )
    .bind(row.space)
    .bind(row.branch)
    .bind(row.thing)
    .bind(row.is_home)
    .bind(&row.vals)
    .bind(&row.estimates)
    .bind(row.sketch)
    .bind(&row.lc_state)
    .bind(row.deleted)
    .bind(row.seq)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO record (space, branch, thing, is_home, vals, estimates, sketch, lc_state, \
         deleted, base, base_seq, seq) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         ON CONFLICT (space, branch, thing) DO UPDATE SET is_home = EXCLUDED.is_home, \
         vals = EXCLUDED.vals, estimates = EXCLUDED.estimates, sketch = EXCLUDED.sketch, \
         lc_state = EXCLUDED.lc_state, deleted = EXCLUDED.deleted, base = EXCLUDED.base, \
         base_seq = EXCLUDED.base_seq, seq = EXCLUDED.seq",
    )
    .bind(row.space)
    .bind(row.branch)
    .bind(row.thing)
    .bind(row.is_home)
    .bind(&row.vals)
    .bind(&row.estimates)
    .bind(row.sketch)
    .bind(&row.lc_state)
    .bind(row.deleted)
    .bind(&row.base)
    .bind(row.base_seq)
    .bind(row.seq)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Removes a record row at `seq` and closes its history. Main uses it for
/// a retired or deleted record; old values stay in the history.
pub async fn remove_record(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    thing: Uuid,
    seq: i64,
) -> Result<(), sqlx::Error> {
    close_history(
        conn,
        RECORD_HISTORY_DELETE,
        RECORD_HISTORY_CLOSE,
        space,
        branch,
        thing,
        seq,
    )
    .await?;
    sqlx::query("DELETE FROM record WHERE space = $1 AND branch = $2 AND thing = $3")
        .bind(space)
        .bind(branch)
        .bind(thing)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The record of main as of a `seq`, from the history.
pub async fn record_as_of(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    thing: Uuid,
    seq: i64,
) -> Result<Option<RecordRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT space, branch, thing, is_home, vals, estimates, sketch, lc_state, deleted, \
         NULL::jsonb AS base, NULL::bigint AS base_seq, lower(seqs) AS seq FROM record_history \
         WHERE space = $1 AND branch = $2 AND thing = $3 AND seqs @> $4::bigint",
    )
    .bind(space)
    .bind(main)
    .bind(thing)
    .bind(seq)
    .fetch_optional(conn)
    .await
}

/// A row of `word`: one word on one branch. `body` is the declaration.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct WordRow {
    pub space: i16,
    pub branch: Uuid,
    pub name: String,
    pub wtype: String,
    pub release: i32,
    pub revision: i32,
    pub state: String,
    pub published: bool,
    pub body: Value,
    pub base: Option<Value>,
    pub base_seq: Option<i64>,
    pub seq: i64,
}

macro_rules! word_columns {
    () => {
        "space, branch, name, wtype, release, revision, state, published, body, base, base_seq, seq"
    };
}

/// The word rows of exactly this branch, in name order.
pub async fn words_of_branch(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
) -> Result<Vec<WordRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT ",
        word_columns!(),
        " FROM word WHERE space = $1 AND branch = $2 ORDER BY name"
    ))
    .bind(space)
    .bind(branch)
    .fetch_all(conn)
    .await
}

/// The words as a branch sees them: each overlay row, else the main row.
pub async fn words_on_branch(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    main: Uuid,
) -> Result<Vec<WordRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT DISTINCT ON (name) ",
        word_columns!(),
        " FROM word WHERE space = $1 AND branch IN ($2, $3) ORDER BY name, (branch = $2) DESC"
    ))
    .bind(space)
    .bind(branch)
    .bind(main)
    .fetch_all(conn)
    .await
}

/// Writes a word row at `row.seq`, with history.
pub async fn put_word(conn: &mut Conn, row: &WordRow) -> Result<(), sqlx::Error> {
    close_history(
        conn,
        WORD_HISTORY_DELETE,
        WORD_HISTORY_CLOSE,
        row.space,
        row.branch,
        row.name.clone(),
        row.seq,
    )
    .await?;
    sqlx::query(
        "INSERT INTO word_history (space, branch, name, wtype, release, revision, state, \
         published, body, seqs) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, int8range($10, NULL))",
    )
    .bind(row.space)
    .bind(row.branch)
    .bind(&row.name)
    .bind(&row.wtype)
    .bind(row.release)
    .bind(row.revision)
    .bind(&row.state)
    .bind(row.published)
    .bind(&row.body)
    .bind(row.seq)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO word (space, branch, name, wtype, release, revision, state, published, body, \
         base, base_seq, seq) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         ON CONFLICT (space, branch, name) DO UPDATE SET wtype = EXCLUDED.wtype, \
         release = EXCLUDED.release, revision = EXCLUDED.revision, state = EXCLUDED.state, \
         published = EXCLUDED.published, body = EXCLUDED.body, base = EXCLUDED.base, \
         base_seq = EXCLUDED.base_seq, seq = EXCLUDED.seq",
    )
    .bind(row.space)
    .bind(row.branch)
    .bind(&row.name)
    .bind(&row.wtype)
    .bind(row.release)
    .bind(row.revision)
    .bind(&row.state)
    .bind(row.published)
    .bind(&row.body)
    .bind(&row.base)
    .bind(row.base_seq)
    .bind(row.seq)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// A row of `event`.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct EventRow {
    pub space: i16,
    pub seq: i64,
    pub branch: Uuid,
    pub command: Option<Uuid>,
    #[sqlx(rename = "type")]
    pub etype: String,
    pub thing: Option<Uuid>,
    pub word: Option<String>,
    pub payload: Value,
    pub actor: Uuid,
    pub acts_for: Option<Uuid>,
    pub origin: String,
    pub call_id: Option<String>,
    pub at: Timestamp,
}

macro_rules! event_columns {
    () => {
        "space, seq, branch, command, type, thing, word, payload, actor, acts_for, origin, call_id, at"
    };
}

/// Appends one event. `seq` and `at` come from the sequence lock.
pub async fn append_event(conn: &mut Conn, row: &EventRow) -> Result<(), sqlx::Error> {
    sqlx::query(concat!(
        "INSERT INTO event (",
        event_columns!(),
        ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)"
    ))
    .bind(row.space)
    .bind(row.seq)
    .bind(row.branch)
    .bind(row.command)
    .bind(&row.etype)
    .bind(row.thing)
    .bind(&row.word)
    .bind(&row.payload)
    .bind(row.actor)
    .bind(row.acts_for)
    .bind(&row.origin)
    .bind(&row.call_id)
    .bind(row.at)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The events of a space after a `seq`, in `seq` order.
pub async fn events_after(
    conn: &mut Conn,
    space: i16,
    after: i64,
    limit: i64,
) -> Result<Vec<EventRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT ",
        event_columns!(),
        " FROM event WHERE space = $1 AND seq > $2 ORDER BY seq LIMIT $3"
    ))
    .bind(space)
    .bind(after)
    .bind(limit)
    .fetch_all(conn)
    .await
}

/// Adds a row to the outbox, in the transaction of its event.
pub async fn append_outbox(
    conn: &mut Conn,
    space: i16,
    seq: i64,
    event: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO outbox (space, seq, event) VALUES ($1, $2, $3)")
        .bind(space)
        .bind(seq)
        .bind(event)
        .execute(conn)
        .await
        .map(|_| ())
}
