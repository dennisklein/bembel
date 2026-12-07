//! The change set operations.
//! See `reference/api#change-sets-and-holds`.

use bembel_core::Permission;
use bembel_core::branch::{Branch, ChangeSet};
use bembel_core::dto::branches::{
    ChangeSetAddSpace, ChangeSetCreate, ChangeSetPath, ChangeSetsQuery, Reason,
};
use bembel_core::page::Page;

use crate::operation::{
    Access, Body, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

const KEY: &[Header] = &[Header::IdempotencyKey];

/// `change-sets.stop`: the author, or `landscape.admin`.
const STOP: &[Access] = &[
    Access::Own("change_set"),
    Access::Space(Permission::LandscapeAdmin, From::Landscape),
];

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            body: Body::Json(schema_of::<ChangeSetCreate>),
            headers: KEY,
            idempotency: Idempotency::Required,
            summary: "Open a change set across spaces.",
            description: "Each space of spaces gets a new branch; each of branches joins the \
                          set. At most one branch for each space.",
            ..Operation::new(
                "change-sets.create",
                Method::Post,
                "/change-sets",
                Access::EachSpace(Permission::BranchWrite, "/spaces"),
                Response::Json(201, schema_of::<ChangeSet>),
            )
        },
        Operation {
            query: Some(schema_of::<ChangeSetsQuery>),
            summary: "List the change sets.",
            ..Operation::new(
                "change-sets.list",
                Method::Get,
                "/change-sets",
                Access::Filter(Permission::SpaceRead),
                Response::Json(200, schema_of::<Page<ChangeSet>>),
            )
        },
        Operation {
            path: Some(schema_of::<ChangeSetPath>),
            summary: "Get a change set with its branches and holds.",
            description: "The state derives from the branches: open, joining, joined or \
                          stopped.",
            ..Operation::new(
                "change-sets.get",
                Method::Get,
                "/change-sets/{cs}",
                Access::Filter(Permission::SpaceRead),
                Response::Json(200, schema_of::<ChangeSet>),
            )
        },
        Operation {
            path: Some(schema_of::<ChangeSetPath>),
            body: Body::Json(schema_of::<ChangeSetAddSpace>),
            headers: KEY,
            idempotency: Idempotency::Required,
            summary: "Add a space to a change set with a new branch.",
            ..Operation::new(
                "change-sets.add-space",
                Method::Post,
                "/change-sets/{cs}/branches",
                Access::Space(Permission::BranchWrite, From::Body("/space")),
                Response::Json(201, schema_of::<Branch>),
            )
        },
        Operation {
            path: Some(schema_of::<ChangeSetPath>),
            body: Body::Json(schema_of::<Reason>),
            headers: KEY,
            idempotency: Idempotency::Required,
            summary: "Stop a change set.",
            description: "Closes all open branches of the set and releases its holds.",
            ..Operation::new(
                "change-sets.stop",
                Method::Post,
                "/change-sets/{cs}/stop",
                Access::AnyOf(STOP),
                Response::Json(200, schema_of::<ChangeSet>),
            )
        },
    ]
}
