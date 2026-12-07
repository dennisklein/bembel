//! Screens, saved queries and requests.
//! See `reference/api#screens-queries-and-requests`.

use bembel_core::Page;
use bembel_core::dto::read::{
    NamePath, NewRequest, QueryDecl, QueryGetQuery, QueryListQuery, QueryRun, RecordPage, Request,
    RequestListQuery, RequestPath, RequestUpdate, RequestVote, SavedQuery, Screen, ScreenDecl,
    ShareScreen,
};

use crate::operation::{
    Access, Body, Client, Header, Idempotency, Method, Operation, Response, schema_of,
};

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            summary: "List the own screens and the team defaults.",
            ..Operation::new(
                "screens.list",
                Method::Get,
                "/screens",
                Access::Own("screen"),
                Response::Json(200, schema_of::<Vec<Screen>>),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            summary: "Read a screen: the own one, else the team default.",
            ..Operation::new(
                "screens.get",
                Method::Get,
                "/screens/{name}",
                Access::Own("screen"),
                Response::Json(200, schema_of::<Screen>),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            body: Body::Json(schema_of::<ScreenDecl>),
            headers: &[Header::IdempotencyKey, Header::IfMatch],
            idempotency: Idempotency::Required,
            clients: Client::ALL,
            summary: "Create or change an own screen.",
            description: "The ETag is the revision. A change of a team default makes a personal \
                          copy.",
            ..Operation::new(
                "screens.put",
                Method::Put,
                "/screens/{name}",
                Access::Own("screen"),
                Response::Json(200, schema_of::<Screen>),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            summary: "Delete an own screen.",
            ..Operation::new(
                "screens.delete",
                Method::Delete,
                "/screens/{name}",
                Access::Own("screen"),
                Response::Empty(204),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            body: Body::Json(schema_of::<ShareScreen>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Copy an own screen as the default of a team.",
            ..Operation::new(
                "screens.share",
                Method::Post,
                "/screens/{name}/share",
                Access::Own("screen"),
                Response::Json(200, schema_of::<Screen>),
            )
        },
        Operation {
            query: Some(schema_of::<QueryListQuery>),
            summary: "List the own queries and the team queries of readable spaces.",
            ..Operation::new(
                "queries.list",
                Method::Get,
                "/queries",
                Access::Own("query"),
                Response::Json(200, schema_of::<Vec<SavedQuery>>),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            query: Some(schema_of::<QueryGetQuery>),
            summary: "Read a saved query.",
            ..Operation::new(
                "queries.get",
                Method::Get,
                "/queries/{name}",
                Access::Own("query"),
                Response::Json(200, schema_of::<SavedQuery>),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            body: Body::Json(schema_of::<QueryDecl>),
            headers: &[Header::IdempotencyKey, Header::IfMatch],
            idempotency: Idempotency::Required,
            clients: Client::ALL,
            summary: "Save a new revision of a query.",
            description: "A team query needs `branch.write` in its space. Agents change only \
                          their own queries.",
            ..Operation::new(
                "queries.put",
                Method::Put,
                "/queries/{name}",
                Access::Own("query"),
                Response::Json(200, schema_of::<SavedQuery>),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            query: Some(schema_of::<QueryListQuery>),
            summary: "Delete a saved query. Pinned revisions keep working.",
            ..Operation::new(
                "queries.delete",
                Method::Delete,
                "/queries/{name}",
                Access::Own("query"),
                Response::Empty(204),
            )
        },
        Operation {
            path: Some(schema_of::<NamePath>),
            body: Body::Json(schema_of::<QueryRun>),
            clients: Client::ALL,
            summary: "Run a saved query in a context.",
            ..Operation::new(
                "queries.run",
                Method::Post,
                "/queries/{name}/run",
                Access::Own("query"),
                Response::Json(200, schema_of::<RecordPage>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<NewRequest>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            clients: Client::ALL,
            summary: "Send a request to the engineers.",
            ..Operation::new(
                "requests.create",
                Method::Post,
                "/requests",
                Access::Own("request"),
                Response::Json(201, schema_of::<Request>),
            )
        },
        Operation {
            query: Some(schema_of::<RequestListQuery>),
            summary: "List the requests.",
            ..Operation::new(
                "requests.list",
                Method::Get,
                "/requests",
                Access::Own("request"),
                Response::Json(200, schema_of::<Page<Request>>),
            )
        },
        Operation {
            path: Some(schema_of::<RequestPath>),
            body: Body::Json(schema_of::<RequestVote>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Vote for a request.",
            ..Operation::new(
                "requests.vote",
                Method::Post,
                "/requests/{req}/vote",
                Access::Own("request"),
                Response::Json(200, schema_of::<Request>),
            )
        },
        Operation {
            path: Some(schema_of::<RequestPath>),
            body: Body::Json(schema_of::<RequestUpdate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Optional,
            agents: false,
            summary: "Set the state and the note of a request.",
            ..Operation::new(
                "requests.update",
                Method::Patch,
                "/requests/{req}",
                Access::Space(
                    bembel_core::Permission::LandscapeAdmin,
                    crate::operation::From::Landscape,
                ),
                Response::Json(200, schema_of::<Request>),
            )
        },
    ]
}
