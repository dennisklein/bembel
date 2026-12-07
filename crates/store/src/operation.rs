//! The rows of long-running operations: work that runs longer than a call
//! answers `202` with `Location: /v1/operations/{op}`. This module holds
//! all SQL of the table `operation`. See `design/contract#conventions`.

use std::time::Duration;

use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::pool::Conn;

/// One row of `operation`, without its input.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct OperationRow {
    pub id: Uuid,
    /// The subject that started the operation.
    pub owner: Uuid,
    /// The registry name of the call that started it.
    pub name: String,
    pub space: Option<i16>,
    /// `pending`, `running`, `done` or `failed`.
    pub state: String,
    pub progress: Value,
    pub result: Option<Value>,
    pub problem: Option<Value>,
}

/// Rows of one reaper step.
const REAP_BATCH: i64 = 500;

/// Adds an operation in state `pending`.
pub async fn insert(
    conn: &mut Conn,
    id: Uuid,
    owner: Uuid,
    name: &str,
    space: Option<i16>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO operation (id, owner, name, space, state) VALUES ($1, $2, $3, $4, 'pending')",
    )
    .bind(id)
    .bind(owner)
    .bind(name)
    .bind(space)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Sets the state `running` and the progress of an open operation. An
/// ended operation stays as it is.
pub async fn set_progress(conn: &mut Conn, id: Uuid, progress: &Value) -> Result<(), sqlx::Error> {
    sqlx::query(concat!(
        "UPDATE operation SET state = 'running', progress = $2, updated_at = now() ",
        "WHERE id = $1 AND state IN ('pending', 'running')"
    ))
    .bind(id)
    .bind(progress)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Ends an operation: `done` with its result, or `failed` with its
/// problem. The input is not kept.
pub async fn finish(
    conn: &mut Conn,
    id: Uuid,
    outcome: Result<&Value, &Value>,
) -> Result<(), sqlx::Error> {
    let (state, result, problem) = match outcome {
        Ok(result) => ("done", Some(result), None),
        Err(problem) => ("failed", None, Some(problem)),
    };
    sqlx::query(concat!(
        "UPDATE operation SET state = $2, result = $3, problem = $4, input = NULL, ",
        "updated_at = now() WHERE id = $1"
    ))
    .bind(id)
    .bind(state)
    .bind(result)
    .bind(problem)
    .execute(conn)
    .await
    .map(|_| ())
}

/// An operation by id.
pub async fn get(conn: &mut Conn, id: Uuid) -> Result<Option<OperationRow>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT id, owner, name, space, state, progress, result, problem ",
        "FROM operation WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Marks open operations without an update for `lost_after` as `failed`
/// with `problem`: their replica stopped. One step changes at most 500
/// rows; it returns their number.
pub async fn fail_lost(
    conn: &mut Conn,
    lost_after: Duration,
    problem: &Value,
) -> Result<u64, sqlx::Error> {
    sqlx::query(concat!(
        "UPDATE operation SET state = 'failed', problem = $2, input = NULL, updated_at = now() ",
        "WHERE id IN (SELECT id FROM operation WHERE state IN ('pending', 'running') ",
        "AND updated_at < now() - make_interval(secs => $1) LIMIT $3 FOR UPDATE SKIP LOCKED)"
    ))
    .bind(lost_after.as_secs_f64())
    .bind(problem)
    .bind(REAP_BATCH)
    .execute(conn)
    .await
    .map(|done| done.rows_affected())
}

/// Removes ended operations older than `keep`. One step removes at most
/// 500 rows; it returns their number.
pub async fn remove_ended(conn: &mut Conn, keep: Duration) -> Result<u64, sqlx::Error> {
    sqlx::query(concat!(
        "DELETE FROM operation WHERE id IN (SELECT id FROM operation ",
        "WHERE state IN ('done', 'failed') AND updated_at < now() - make_interval(secs => $1) ",
        "LIMIT $2 FOR UPDATE SKIP LOCKED)"
    ))
    .bind(keep.as_secs_f64())
    .bind(REAP_BATCH)
    .execute(conn)
    .await
    .map(|done| done.rows_affected())
}
