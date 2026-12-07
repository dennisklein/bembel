//! The contract: one registry entry for each operation. The REST routes,
//! the OpenAPI document, the MCP tools, the CLI tree and the UI client come
//! from the registry. See `design/contract#operation-registry`.

pub mod cli;
pub mod groups;
pub mod mcp;
pub mod openapi;
pub mod operation;
pub mod ops;
pub mod registry;

pub use operation::{
    Access, Auth, Body, Client, From, Header, Idempotency, Method, Operation, Response, SchemaFn,
    schema_of,
};
pub use registry::Registry;
