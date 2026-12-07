//! The handlers of `bembel_contract::ops::operations`, and the helpers of
//! long-running operations: work that runs longer than a call answers
//! `202` with `Location: /v1/operations/{op}`. The SQL of the table is in
//! `bembel_store::operation`. See `design/contract#conventions`.

use std::future::Future;
use std::time::Duration;

use bembel_core::dto::contract::{OperationPath, OperationState, OperationStatus};
use bembel_core::{Actor, Code, OperationId, Problem, Result};
use bembel_store::operation::{self, OperationRow};
use bembel_store::{DbResultExt, Pool};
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

/// The contract form of a row.
fn status_of(row: OperationRow) -> Result<OperationStatus> {
    let problem = row
        .problem
        .map(serde_json::from_value::<Problem>)
        .transpose()
        .map_err(Problem::internal)?;
    Ok(OperationStatus {
        id: OperationId::from_uuid(row.id),
        state: row.state.parse().map_err(Problem::internal)?,
        progress: row.progress,
        result: row.result,
        problem,
    })
}

/// The owner and the state of an operation.
pub async fn load(pool: &Pool, id: OperationId) -> Result<Option<(Uuid, OperationStatus)>> {
    let mut conn = pool.acquire().await.db()?;
    let Some(row) = operation::get(&mut conn, id.uuid()).await.db()? else {
        return Ok(None);
    };
    Ok(Some((row.owner, status_of(row)?)))
}

/// Adds a `pending` operation of a subject. `name` is the registry name
/// of the call that starts it.
pub async fn insert(
    pool: &Pool,
    id: OperationId,
    owner: Uuid,
    name: &str,
    space: Option<i16>,
) -> Result<()> {
    let mut conn = pool.acquire().await.db()?;
    operation::insert(&mut conn, id.uuid(), owner, name, space)
        .await
        .db()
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
    insert(state.pool(), id, actor.subject.uuid(), name, space).await?;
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
        let mut conn = self.pool.acquire().await.db()?;
        operation::set_progress(&mut conn, self.id.uuid(), &progress)
            .await
            .db()
    }

    /// Stores the end of the operation: `done` with the result, or
    /// `failed` with the problem.
    pub async fn finish(&self, result: &Result<Value>) -> Result<()> {
        let mut conn = self.pool.acquire().await.db()?;
        let id = self.id.uuid();
        match result {
            Ok(value) => operation::finish(&mut conn, id, Ok(value)).await.db(),
            Err(problem) => {
                let mut problem = problem.clone();
                if problem.status >= 500 {
                    // The detail of a fault goes to the log, never to the client.
                    tracing::warn!(operation = %self.id, %problem, "the operation fails");
                    problem.detail = None;
                }
                let problem = serde_json::to_value(problem).map_err(Problem::internal)?;
                operation::finish(&mut conn, id, Err(&problem)).await.db()
            }
        }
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
    let mut conn = state.pool().acquire().await.db()?;
    operation::fail_lost(&mut conn, LOST_AFTER, &lost)
        .await
        .db()?;
    operation::remove_ended(&mut conn, KEEP).await.db()?;
    Ok(())
}
