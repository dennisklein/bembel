//! The handlers of `bembel_contract::ops::webhooks`.

use bembel_core::Result;
use bembel_core::dto::webhooks::{
    DeliveryPath, NewWebhook, WebhookPatch, WebhookPath, WebhooksQuery,
};
use bembel_core::page::PageParams;
use bembel_store::DbResultExt;

use crate::call::{Answer, Call, Route, route};
use crate::webhooks;

pub fn routes() -> Vec<Route> {
    vec![
        route("webhooks.list", list),
        route("webhooks.create", create),
        route("webhooks.update", update),
        route("webhooks.delete", delete),
        route("webhooks.rotate-secret", rotate),
        route("webhooks.deliveries", deliveries),
        route("webhooks.redeliver", redeliver),
    ]
}

async fn list(call: Call) -> Result<Answer> {
    let query: WebhooksQuery = call.query()?;
    let page = webhooks::list(&call.state, &call.actor, query.space.as_ref()).await?;
    Answer::json(&page)
}

async fn create(call: Call) -> Result<Answer> {
    let body: NewWebhook = call.json()?;
    let created = webhooks::create(&call.state, &call.actor, body).await?;
    Answer::created(&created)
}

async fn update(call: Call) -> Result<Answer> {
    let path: WebhookPath = call.path()?;
    let patch: WebhookPatch = call.json()?;
    let mut tx = call.state.pool().begin().await.db()?;
    let hook = webhooks::update(&call.state, &mut tx, &call.actor, path.hook, patch).await?;
    call.commit(tx, Answer::json(&hook)?).await
}

async fn delete(call: Call) -> Result<Answer> {
    let path: WebhookPath = call.path()?;
    webhooks::delete(&call.state, &call.actor, path.hook).await?;
    Ok(Answer::no_content())
}

async fn rotate(call: Call) -> Result<Answer> {
    let path: WebhookPath = call.path()?;
    let rotated = webhooks::rotate(&call.state, &call.actor, path.hook).await?;
    Answer::json(&rotated)
}

async fn deliveries(call: Call) -> Result<Answer> {
    let path: WebhookPath = call.path()?;
    let page: PageParams = call.query()?;
    let list = webhooks::deliveries(&call.state, &call.actor, path.hook, &page).await?;
    Answer::json(&list)
}

async fn redeliver(call: Call) -> Result<Answer> {
    let path: DeliveryPath = call.path()?;
    let mut tx = call.state.pool().begin().await.db()?;
    let delivery =
        webhooks::redeliver(&call.state, &mut tx, &call.actor, path.hook, path.delivery).await?;
    call.commit(tx, Answer::json(&delivery)?).await
}
