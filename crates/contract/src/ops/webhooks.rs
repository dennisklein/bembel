//! The webhook operations. See `reference/api#webhooks`.

use bembel_core::Permission;
use bembel_core::dto::webhooks::{
    CreatedWebhook, Delivery, DeliveryPath, NewWebhook, RotatedSecret, Webhook, WebhookPatch,
    WebhookPath, WebhooksQuery,
};
use bembel_core::page::{Page, PageParams};

use crate::operation::{Access, Body, Header, Idempotency, Method, Operation, Response, schema_of};

pub fn operations() -> Vec<Operation> {
    // The handler checks `space.admin` in each space of the webhook.
    let admin = Access::Filter(Permission::SpaceAdmin);
    vec![
        Operation {
            query: Some(schema_of::<WebhooksQuery>),
            agents: false,
            summary: "List the webhooks whose spaces the caller administers.",
            ..Operation::new(
                "webhooks.list",
                Method::Get,
                "/webhooks",
                admin,
                Response::Json(200, schema_of::<Page<Webhook>>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<NewWebhook>),
            agents: false,
            summary: "Create a webhook. The answer shows the secret only once.",
            description: "The caller becomes the owner. Each delivery reads the event with \
                          the read rights of the owner. A new webhook sends only events \
                          after its creation.",
            ..Operation::new(
                "webhooks.create",
                Method::Post,
                "/webhooks",
                Access::EachSpace(Permission::SpaceAdmin, "/spaces"),
                Response::Json(201, schema_of::<CreatedWebhook>),
            )
        },
        Operation {
            path: Some(schema_of::<WebhookPath>),
            body: Body::Json(schema_of::<WebhookPatch>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Optional,
            agents: false,
            summary: "Change the URL or the types of a webhook, or enable or disable it.",
            description: "Enabling resumes at the failed event. A new URL from another \
                          subject makes that subject the owner.",
            ..Operation::new(
                "webhooks.update",
                Method::Patch,
                "/webhooks/{hook}",
                admin,
                Response::Json(200, schema_of::<Webhook>),
            )
        },
        Operation {
            path: Some(schema_of::<WebhookPath>),
            agents: false,
            summary: "Delete a webhook with its delivery log.",
            ..Operation::new(
                "webhooks.delete",
                Method::Delete,
                "/webhooks/{hook}",
                admin,
                Response::Empty(204),
            )
        },
        Operation {
            path: Some(schema_of::<WebhookPath>),
            agents: false,
            summary: "Give a webhook a new secret. The answer shows it only once.",
            description: "For one day each delivery also signs with the old secret.",
            ..Operation::new(
                "webhooks.rotate-secret",
                Method::Post,
                "/webhooks/{hook}/rotate-secret",
                admin,
                Response::Json(200, schema_of::<RotatedSecret>),
            )
        },
        Operation {
            path: Some(schema_of::<WebhookPath>),
            query: Some(schema_of::<PageParams>),
            agents: false,
            summary: "List the deliveries of a webhook with their attempts, newest first.",
            ..Operation::new(
                "webhooks.deliveries",
                Method::Get,
                "/webhooks/{hook}/deliveries",
                admin,
                Response::Json(200, schema_of::<Page<Delivery>>),
            )
        },
        Operation {
            path: Some(schema_of::<DeliveryPath>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Send the event of a delivery again.",
            description: "A new delivery with the same body and the same `webhook-id`. It \
                          does not move the cursor of the webhook.",
            ..Operation::new(
                "webhooks.redeliver",
                Method::Post,
                "/webhooks/{hook}/deliveries/{delivery}/redeliver",
                admin,
                Response::Json(200, schema_of::<Delivery>),
            )
        },
    ]
}
