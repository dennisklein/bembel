//! Rows of long-running operations: `202` answers with
//! `Location: /v1/operations/{op}`. See `design/contract#conventions`.

use bembel_core::dto::exports::{OperationAnswer, OperationState};
use bembel_core::id::OperationId;
use bembel_core::{Problem, Result};
use bembel_store::sqlx::{self, FromRow};
use bembel_store::{Conn, DbResultExt, Pool};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Clone, FromRow)]
struct OperationRow {
    id: Uuid,
    state: String,
    progress: Value,
    result: Option<Value>,
    problem: Option<Value>,
}

impl OperationRow {
    fn answer(self) -> Result<OperationAnswer> {
        Ok(OperationAnswer {
            id: OperationId::from_uuid(self.id),
            state: self.state.parse().map_err(Problem::internal)?,
            progress: self.progress,
            result: self.result,
            problem: self
                .problem
                .map(serde_json::from_value)
                .transpose()
                .map_err(Problem::internal)?,
        })
    }
}

/// Writes a new operation in state `pending`.
pub async fn create(
    conn: &mut Conn,
    id: OperationId,
    owner: Uuid,
    name: &str,
    space: Option<i16>,
) -> Result<OperationAnswer> {
    sqlx::query(
        "INSERT INTO operation (id, owner, name, space, state) VALUES ($1, $2, $3, $4, 'pending')",
    )
    .bind(id.uuid())
    .bind(owner)
    .bind(name)
    .bind(space)
    .execute(conn)
    .await
    .db()?;
    Ok(OperationAnswer {
        id,
        state: OperationState::Pending,
        progress: json!({}),
        result: None,
        problem: None,
    })
}

/// Sets the state `running` and the progress of an open operation.
pub async fn progress(pool: &Pool, id: OperationId, progress: &Value) -> Result<()> {
    sqlx::query(
        "UPDATE operation SET state = 'running', progress = $2, updated_at = now() \
         WHERE id = $1 AND state IN ('pending', 'running')",
    )
    .bind(id.uuid())
    .bind(progress)
    .execute(pool)
    .await
    .db()
    .map(|_| ())
}

/// Ends an operation with its result or its problem.
pub async fn finish(pool: &Pool, id: OperationId, outcome: &Result<Value>) -> Result<()> {
    let (state, result, problem) = match outcome {
        Ok(value) => ("done", Some(value.clone()), None),
        Err(problem) => {
            let mut problem = problem.clone();
            if problem.status >= 500 {
                tracing::warn!(%problem, "an operation fails");
                problem.detail = None;
            }
            (
                "failed",
                None,
                Some(serde_json::to_value(problem).map_err(Problem::internal)?),
            )
        }
    };
    sqlx::query(
        "UPDATE operation SET state = $2, result = $3, problem = $4, updated_at = now() \
         WHERE id = $1",
    )
    .bind(id.uuid())
    .bind(state)
    .bind(result)
    .bind(problem)
    .execute(pool)
    .await
    .db()
    .map(|_| ())
}

/// An operation by id, for its owner.
pub async fn get(conn: &mut Conn, id: Uuid, owner: Uuid) -> Result<Option<OperationAnswer>> {
    let row: Option<OperationRow> = sqlx::query_as(
        "SELECT id, state, progress, result, problem FROM operation WHERE id = $1 AND owner = $2",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(OperationRow::answer).transpose()
}
