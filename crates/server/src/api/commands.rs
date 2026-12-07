//! The handlers of `bembel_contract::ops::commands`.

use std::future::Future;

use bembel_core::dto::commands::{BranchPath, EventsQuery, SpacePath};
use bembel_core::{CommandBatch, Problem, Result};

use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("commands.submit", submit),
        route("events.list", events_list),
    ]
}

/// Runs an engine call on a thread of its own and waits for it. A join
/// error is a fault.
// Send workaround: see Engine::write
pub(crate) async fn detached<T, F, Fut>(make: F) -> Result<T>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T>>,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || tokio::runtime::Handle::current().block_on(make()))
        .await
        .map_err(Problem::internal)?
}

/// A batch needs an `Idempotency-Key` of 8 to 255 characters; a dry run
/// needs none.
fn check_key(call: &Call, batch: &CommandBatch) -> Result<()> {
    match call.header("idempotency-key") {
        Some(key) if (8..=255).contains(&key.len()) => Ok(()),
        Some(_) => Err(Problem::invalid_request(
            "an Idempotency-Key has 8 to 255 characters",
        )),
        None if batch.dry_run => Ok(()),
        None => Err(Problem::invalid_request(
            "commands.submit needs an Idempotency-Key; a dry run needs none",
        )),
    }
}

async fn submit(call: Call) -> Result<Answer> {
    let path: BranchPath = call.path()?;
    let batch: CommandBatch = call.json()?;
    batch.check_shape()?;
    check_key(&call, &batch)?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let result = detached(move || async move {
        engine
            .submit(&actor, &path.space, &path.branch, batch)
            .await
    })
    .await?;
    Answer::json(&result)
}

async fn events_list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: EventsQuery = call.query()?;
    let list = call
        .state
        .engine
        .events_list(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&list)
}
