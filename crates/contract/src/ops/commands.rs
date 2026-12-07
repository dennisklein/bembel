//! `commands.submit` and `events.list`.
//! See `reference/api#commands` and `reference/api#events`.

use bembel_core::dto::commands::{BranchPath, EventList, EventsQuery, SpacePath};
use bembel_core::{CommandBatch, CommandResult, Permission};

use crate::operation::{
    Access, Body, Client, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<BranchPath>),
            body: Body::Json(schema_of::<CommandBatch>),
            headers: &[Header::IdempotencyKey],
            // `dry_run` needs no key; the handler checks it.
            idempotency: Idempotency::Optional,
            clients: Client::ALL,
            summary: "Run a batch of commands on a branch.",
            description: "All commands commit, or none. The answer holds the events and the \
                          findings that the batch adds or clears.",
            ..Operation::new(
                "commands.submit",
                Method::Post,
                "/spaces/{space}/branches/{branch}/commands",
                Access::PerCommand,
                Response::Json(200, schema_of::<CommandResult>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<EventsQuery>),
            summary: "List the events of a space after a cursor.",
            ..Operation::new(
                "events.list",
                Method::Get,
                "/spaces/{space}/events",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<EventList>),
            )
        },
    ]
}
