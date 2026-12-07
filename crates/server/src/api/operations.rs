//! The handlers of `bembel_contract::ops::operations`, and the helpers of
//! long-running operations: work that runs longer than a call answers
//! `202` with `Location: /v1/operations/{op}`.
//! See `design/contract#conventions`.

use std::future::Future;
use std::time::Duration;

use bembel_core::dto::contract::{OperationPath, OperationState, OperationStatus};
use bembel_core::{Actor, Code, OperationId, Problem, Result};
use bembel_store::{DbResultExt, Pool, sqlx};
use http::header;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::call::{Answer, Call, Route, route};
use crate::state::AppState;

/// An operation without an update for this long is lost: its replica
/// stopped. The reaper marks it `failed`.
pub const LOST_AFTER: Duration = Duration::from_secs(3600);
/// An ended operation stays readable this long.
pub const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);

pub fn routes() -> Vec<Route> {
    vec![route("operations.get", get), route("openapi.get", openapi)]
}

async fn openapi(call: Call) -> Result<Answer> {
    Answer::json(&bembel_contract::openapi::document(&call.state.registry))
}

async fn get(call: Call) -> Result<Answer> {
    let path: OperationPath = call.path()?;
    let missing = || Problem::not_found(format!("no operation {}", path.op));
    let (owner, status) = load(call.state.pool(), path.op)
        .await?
        .ok_or_else(missing)?;
    if !owns(&call.actor, owner) {
        return Err(missing());
    }
    Answer::json(&status)
}

/// True when the actor started the operation, or acts for the person who
/// started it.
fn owns(actor: &Actor, owner: Uuid) -> bool {
    actor.subject.uuid() == owner || actor.person().is_some_and(|p| p.uuid() == owner)
}

#[derive(sqlx::FromRow)]
struct OperationRow {
    owner: Uuid,
    state: String,
    progress: Value,
    result: Option<Value>,
    problem: Option<Value>,
}

/// The owner and the state of an operation.
pub async fn load(pool: &Pool, id: OperationId) -> Result<Option<(Uuid, OperationStatus)>> {
    let row: Option<OperationRow> = sqlx::query_as(
        "SELECT owner, state, progress, result, problem FROM operation WHERE id = $1",
    )
    .bind(id.uuid())
    .fetch_optional(pool)
    .await
    .db()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let problem = row
        .problem
        .map(serde_json::from_value::<Problem>)
        .transpose()
        .map_err(Problem::internal)?;
    let status = OperationStatus {
        id,
        state: row.state.parse().map_err(Problem::internal)?,
        progress: row.progress,
        result: row.result,
        problem,
    };
    Ok(Some((row.owner, status)))
}

/// Adds a `pending` operation of the actor. `name` is the registry name
/// of the call that starts it.
pub async fn start(
    state: &AppState,
    actor: &Actor,
    name: &str,
    space: Option<i16>,
) -> Result<OperationId> {
    let id = OperationId::from(state.engine.ids.ulid());
    sqlx::query(
        "INSERT INTO operation (id, owner, name, space, state) VALUES ($1, $2, $3, $4, 'pending')",
    )
    .bind(id.uuid())
    .bind(actor.subject.uuid())
    .bind(name)
    .bind(space)
    .execute(state.pool())
    .await
    .db()?;
    Ok(id)
}

/// Writes the progress of a running operation.
#[derive(Clone)]
pub struct Progress {
    pool: Pool,
    id: OperationId,
}

impl Progress {
    pub fn new(pool: Pool, id: OperationId) -> Self {
        Self { pool, id }
    }

    pub fn id(&self) -> OperationId {
        self.id
    }

    /// Sets the state to `running` and stores the progress data.
    pub async fn set(&self, progress: Value) -> Result<()> {
        sqlx::query(concat!(
            "UPDATE operation SET state = 'running', progress = $2, updated_at = now() ",
            "WHERE id = $1 AND state IN ('pending', 'running')"
        ))
        .bind(self.id.uuid())
        .bind(progress)
        .execute(&self.pool)
        .await
        .db()
        .map(|_| ())
    }

    /// Stores the end of the operation: `done` with the result, or
    /// `failed` with the problem.
    pub async fn finish(&self, result: &Result<Value>) -> Result<()> {
        let (state, value, problem) = match result {
            Ok(value) => (OperationState::Done, Some(value.clone()), None),
            Err(problem) => {
                let mut problem = problem.clone();
                if problem.code == Code::ServerError {
                    // The detail of a fault goes to the log, never to the client.
                    tracing::warn!(operation = %self.id, %problem, "the operation fails");
                    problem.detail = None;
                }
                let problem = serde_json::to_value(problem).map_err(Problem::internal)?;
                (OperationState::Failed, None, Some(problem))
            }
        };
        sqlx::query(concat!(
            "UPDATE operation SET state = $2, result = $3, problem = $4, input = NULL, ",
            "updated_at = now() WHERE id = $1"
        ))
        .bind(self.id.uuid())
        .bind(state.as_str())
        .bind(value)
        .bind(problem)
        .execute(&self.pool)
        .await
        .db()
        .map(|_| ())
    }
}

/// The `202` answer of a started operation, with `Location`.
pub fn accepted(id: OperationId) -> Result<Answer> {
    let status = OperationStatus {
        id,
        state: OperationState::Pending,
        progress: json!({}),
        result: None,
        problem: None,
    };
    Ok(Answer::json_status(202, &status)?
        .with_header(header::LOCATION, &format!("/v1/operations/{id}")))
}

/// Runs `work` after the call as a long-running operation of the actor and
/// answers `202`. The work gets a [`Progress`] handle; its result or
/// problem becomes the end state. The future does not borrow the call.
pub fn spawn<F, Fut>(
    call: &Call,
    space: Option<i16>,
    work: F,
) -> impl Future<Output = Result<Answer>> + Send + 'static
where
    F: FnOnce(Progress) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    let (state, actor, name) = (call.state.clone(), call.actor.clone(), call.operation.name);
    async move {
        let id = start(&state, &actor, name, space).await?;
        let progress = Progress::new(state.pool().clone(), id);
        tokio::spawn(async move {
            if let Err(problem) = progress.set(json!({})).await {
                tracing::warn!(operation = %id, %problem, "the operation does not start");
            }
            let result = work(progress.clone()).await;
            if let Err(problem) = progress.finish(&result).await {
                tracing::warn!(operation = %id, %problem, "the end of the operation is not stored");
            }
        });
        accepted(id)
    }
}

/// Marks lost operations `failed` and removes old ended ones. The reaper
/// calls it.
pub async fn reap(state: &AppState) -> Result<()> {
    let lost = serde_json::to_value(
        Problem::new(Code::ServerError).detail("the replica of the operation stopped"),
    )
    .map_err(Problem::internal)?;
    sqlx::query(concat!(
        "UPDATE operation SET state = 'failed', problem = $2, input = NULL, updated_at = now() ",
        "WHERE id IN (SELECT id FROM operation WHERE state IN ('pending', 'running') ",
        "AND updated_at < now() - make_interval(secs => $1) LIMIT 500 FOR UPDATE SKIP LOCKED)"
    ))
    .bind(LOST_AFTER.as_secs_f64())
    .bind(lost)
    .execute(state.pool())
    .await
    .db()?;
    sqlx::query(concat!(
        "DELETE FROM operation WHERE id IN (SELECT id FROM operation ",
        "WHERE state IN ('done', 'failed') AND updated_at < now() - make_interval(secs => $1) ",
        "LIMIT 500 FOR UPDATE SKIP LOCKED)"
    ))
    .bind(KEEP.as_secs_f64())
    .execute(state.pool())
    .await
    .db()?;
    Ok(())
}
