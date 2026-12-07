//! `operations.get`, the state of a long-running operation, and
//! `openapi.get`, the OpenAPI document of the contract.
//! See `reference/api#exports-imports-and-adapters` and
//! `design/contract#operation-registry`.

use bembel_core::dto::contract::{OpenApiDocument, OperationPath, OperationStatus};

use crate::operation::{Access, Client, Method, Operation, Response, schema_of};

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<OperationPath>),
            summary: "Read the state of a long-running operation.",
            description: "A call that runs longer than its time limit answers `202` with \
                          `Location: /v1/operations/{op}`. Only the subject that started the \
                          operation can read it.",
            ..Operation::new(
                "operations.get",
                Method::Get,
                "/operations/{op}",
                Access::Own("operation"),
                Response::Json(200, schema_of::<OperationStatus>),
            )
        },
        Operation {
            clients: &[Client::Rest, Client::Cli],
            summary: "Read the OpenAPI 3.1 document of the contract.",
            description: "The document comes from the operation registry of the server.",
            ..Operation::new(
                "openapi.get",
                Method::Get,
                "/openapi.json",
                Access::Own("document"),
                Response::Json(200, schema_of::<OpenApiDocument>),
            )
        },
    ]
}
