//! The handlers of `bembel_contract::ops::observations`.

use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::read::{
    ChefNodeQuery, DriftQuery, HostPath, InventoryQuery, ObservationsQuery, RecordPath,
};
use bembel_core::record::ObservationBatch;
use bembel_core::{Problem, Result};

use crate::call::{Answer, Call, Route, route};
use crate::dispatch;

/// Runs an engine call on a blocking thread with its own `block_on`.
// Send workaround: see Engine::write
pub(crate) async fn blocking<T, F>(work: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(Problem::internal)?
}

pub fn routes() -> Vec<Route> {
    vec![
        route("observations.post", post),
        route("observations.list", list),
        route("drift.list", drift),
        route("inventory.ansible", ansible),
        route("inventory.ansible-host", ansible_host),
        route("inventory.chef-node", chef_node),
        route("chef.data-collector", data_collector),
    ]
}

async fn post(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let batch: ObservationBatch = call.json()?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    let result = blocking(move || {
        tokio::runtime::Handle::current()
            .block_on(async move { engine.observations_post(&actor, &path.space, &batch).await })
    })
    .await?;
    Answer::json(&result)
}

async fn list(call: Call) -> Result<Answer> {
    let path: RecordPath = call.path()?;
    let query: ObservationsQuery = call.query()?;
    let list = call
        .state
        .engine
        .observations_list(&call.actor, &path.space, path.thing.0, &query)
        .await?;
    Answer::json(&list)
}

async fn drift(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: DriftQuery = call.query()?;
    let page = call
        .state
        .engine
        .drift_list(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&page)
}

async fn ansible(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let query: InventoryQuery = call.query()?;
    let inventory = call
        .state
        .engine
        .inventory_ansible(&call.actor, &path.space, &query)
        .await?;
    Answer::json(&inventory)
}

async fn ansible_host(call: Call) -> Result<Answer> {
    let path: HostPath = call.path()?;
    let query: InventoryQuery = call.query()?;
    let vars = call
        .state
        .engine
        .inventory_ansible_host(&call.actor, &path.space, &path.name, &query)
        .await?;
    Answer::json(&vars)
}

async fn chef_node(call: Call) -> Result<Answer> {
    let path: HostPath = call.path()?;
    let query: ChefNodeQuery = call.query()?;
    let node = call
        .state
        .engine
        .inventory_chef_node(&call.actor, &path.space, &path.name, &query)
        .await?;
    Answer::json(&node)
}

/// Reads the run message up to `limits.collector_body_bytes` before it
/// touches the database. A longer body gives `413`.
async fn data_collector(mut call: Call) -> Result<Answer> {
    let stream = call
        .stream
        .take()
        .ok_or_else(|| Problem::internal("the collector has no body stream"))?;
    let limit = call.state.config().limits.collector_body_bytes;
    let body = dispatch::read(stream, limit).await?;
    let (engine, actor) = (call.state.engine.clone(), call.actor.clone());
    // Send workaround: see Engine::write
    blocking(move || {
        tokio::runtime::Handle::current()
            .block_on(async move { engine.chef_data_collector(&actor, &body).await })
    })
    .await?;
    Ok(Answer::no_content())
}
