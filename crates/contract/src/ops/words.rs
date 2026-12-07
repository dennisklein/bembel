//! The word operations and `declarations.check`.
//! See `reference/api#words`.

use bembel_core::Permission;
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::words::{
    DeclarationCheck, DeclarationReport, SchemaQuery, WordGetQuery, WordHit, WordPath, WordSearch,
    WordsQuery,
};
use bembel_core::page::Page;
use bembel_core::word::{Word, WordUse};
use serde_json::Value;

use crate::operation::{
    Access, Body, Client, From, Header, Method, Operation, Response, schema_of,
};

const READ: Access = Access::Space(Permission::SpaceRead, From::Path);

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<WordsQuery>),
            summary: "List the words of a space.",
            description: "The words as a context sees them, in name order. Filter by type, \
                          state and the front door.",
            ..Operation::new(
                "words.list",
                Method::Get,
                "/spaces/{space}/words",
                READ,
                Response::Json(200, schema_of::<Page<Word>>),
            )
        },
        Operation {
            path: Some(schema_of::<WordPath>),
            query: Some(schema_of::<WordGetQuery>),
            clients: Client::ALL,
            summary: "Get one word of a space.",
            description: "The declaration with its release, revision and state. `release` \
                          gives an earlier release of main.",
            ..Operation::new(
                "words.get",
                Method::Get,
                "/spaces/{space}/words/{team}/{name}",
                READ,
                Response::Json(200, schema_of::<Word>),
            )
        },
        Operation {
            path: Some(schema_of::<WordPath>),
            clients: Client::ALL,
            summary: "Get the use counts of a word in main.",
            description: "Records, fill rates, the last value, and the rules and screens \
                          that use the word.",
            ..Operation::new(
                "words.use",
                Method::Get,
                "/spaces/{space}/words/{team}/{name}/use",
                READ,
                Response::Json(200, schema_of::<WordUse>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<SchemaQuery>),
            headers: &[Header::IfNoneMatch],
            summary: "Get the JSON Schema of the records of a space.",
            description: "JSON Schema 2020-12 with one definition per kind and list. The \
                          `ETag` is the words version and the last word `seq` of the \
                          branch; `If-None-Match` with it gives `304`.",
            ..Operation::new(
                "words.schema",
                Method::Get,
                "/spaces/{space}/schema",
                READ,
                Response::Json(200, schema_of::<Value>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<WordSearch>),
            clients: Client::ALL,
            summary: "Find words in front doors and readable spaces.",
            description: "Matches names, descriptions, fields, labels and list values. A \
                          space that the caller cannot read gives only its published \
                          words. Each hit has the pin that another space uses.",
            ..Operation::new(
                "words.search",
                Method::Post,
                "/words/search",
                Access::Filter(Permission::SpaceRead),
                Response::Json(200, schema_of::<Page<WordHit>>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<DeclarationCheck>),
            clients: Client::ALL,
            summary: "Check a word declaration without a write.",
            description: "Checks shape, limits, references and CEL as `word.put` does. The \
                          answer lists each error with a JSON pointer and gives the static \
                          CEL cost.",
            ..Operation::new(
                "declarations.check",
                Method::Post,
                "/declarations/check",
                Access::Space(Permission::SpaceRead, From::Body("/space")),
                Response::Json(200, schema_of::<DeclarationReport>),
            )
        },
    ]
}
