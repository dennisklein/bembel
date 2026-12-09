//! The space operations.
//! See `reference/api#access-and-admin`.

use bembel_core::Permission;
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::contract::OperationStatus;
use bembel_core::dto::words::{SpaceCreate, SpaceUpdate};
use bembel_core::page::Page;
use bembel_core::space::Space;

use crate::operation::{
    Access, Body, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            summary: "List the spaces that the caller can read.",
            ..Operation::new(
                "spaces.list",
                Method::Get,
                "/spaces",
                Access::Filter(Permission::SpaceRead),
                Response::Json(200, schema_of::<Page<Space>>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            summary: "Get one space.",
            ..Operation::new(
                "spaces.get",
                Method::Get,
                "/spaces/{space}",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Space>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<SpaceCreate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Create a space with the words of its packs.",
            description: "The space gets its main branch, the role `owner` for its owner \
                          team, and the words of each pack, published.",
            ..Operation::new(
                "spaces.create",
                Method::Post,
                "/spaces",
                Access::Space(Permission::LandscapeAdmin, From::Landscape),
                Response::Json(201, schema_of::<Space>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            body: Body::Json(schema_of::<SpaceUpdate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Optional,
            agents: false,
            summary: "Change the title or the settings of a space.",
            description: "Each member of `settings` replaces the member of that name. \
                          Words that the settings name must be in main.",
            ..Operation::new(
                "spaces.update",
                Method::Patch,
                "/spaces/{space}",
                Access::Space(Permission::SpaceAdmin, From::Path),
                Response::Json(200, schema_of::<Space>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Replay the event log of a space and compare it with the state tables.",
            description: "The answer is a long-running operation. Its result is a rebuild \
                          report: the replay of the log of main in empty state, compared \
                          with the tables `record`, `word` and `word_release`. The \
                          operation reads one snapshot and writes nothing. A difference \
                          names the table, the key and the column, never a value.",
            ..Operation::new(
                "spaces.rebuild",
                Method::Post,
                "/spaces/{space}/rebuild",
                Access::Space(Permission::LandscapeAdmin, From::Landscape),
                Response::Json(202, schema_of::<OperationStatus>),
            )
        },
    ]
}
