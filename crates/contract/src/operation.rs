//! The entry type of the operation registry.

use std::time::Duration;

use bembel_core::Permission;
use schemars::{JsonSchema, Schema, SchemaGenerator};

/// Gives the JSON Schema of a request part or an answer.
pub type SchemaFn = fn(&mut SchemaGenerator) -> Schema;

/// The [`SchemaFn`] of a type: `schema_of::<Record>`.
pub fn schema_of<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<T>()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// The body of a request.
#[derive(Clone, Copy)]
pub enum Body {
    None,
    Json(SchemaFn),
    /// `multipart/form-data` with one file part.
    Multipart,
    /// A byte stream of this media type that the handler reads in pieces.
    Stream(&'static str),
}

/// A header from the fixed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Header {
    IdempotencyKey,
    IfMatch,
    IfNoneMatch,
}

impl Header {
    pub fn as_str(self) -> &'static str {
        match self {
            Header::IdempotencyKey => "Idempotency-Key",
            Header::IfMatch => "If-Match",
            Header::IfNoneMatch => "If-None-Match",
        }
    }
}

/// The answer of an operation.
#[derive(Clone, Copy)]
pub enum Response {
    /// A JSON body with this success status.
    Json(u16, SchemaFn),
    /// A body of this media type.
    Bytes(&'static str),
    /// No body, with this status.
    Empty(u16),
}

/// Where the access check finds the space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// The path parameter `space`.
    Path,
    /// A query parameter.
    Query(&'static str),
    /// A JSON pointer into the body.
    Body(&'static str),
    /// A stored object that a path parameter names, for example `thing`.
    Object(&'static str),
    /// No space: the permission is a landscape permission.
    Landscape,
}

/// The access rule of an operation. See `design/access#evaluation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Space(Permission, From),
    /// The permission in each space of a body array.
    EachSpace(Permission, &'static str),
    /// The answer drops the spaces without the permission.
    Filter(Permission),
    /// Own objects of the actor, with no grant. Names the object type.
    Own(&'static str),
    AnyOf(&'static [Access]),
    /// `branch.write` on a branch or `main.write` on main, plus
    /// `word.write` for word ops.
    PerCommand,
}

/// An authenticator that an operation accepts.
/// See `design/access#authenticators`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Auth {
    /// The browser session cookie or a CLI session.
    Session,
    /// A personal token.
    Personal,
    /// A service token.
    Service,
    /// An agent token.
    Agent,
    /// A JWT of a trusted issuer.
    Jwt,
    /// `x-data-collector-token`.
    Collector,
}

impl Auth {
    /// All authenticators with a bearer credential and the session.
    pub const DEFAULT: &'static [Auth] = &[
        Auth::Session,
        Auth::Personal,
        Auth::Service,
        Auth::Agent,
        Auth::Jwt,
    ];
    /// Only a browser or CLI session.
    pub const SESSION: &'static [Auth] = &[Auth::Session];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Idempotency {
    Required,
    Optional,
    None,
}

/// A generator that includes an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Client {
    Rest,
    Mcp,
    Cli,
    Ui,
}

impl Client {
    pub const ALL: &'static [Client] = &[Client::Rest, Client::Mcp, Client::Cli, Client::Ui];
    /// All generators but MCP.
    pub const NO_MCP: &'static [Client] = &[Client::Rest, Client::Cli, Client::Ui];
    pub const REST: &'static [Client] = &[Client::Rest];
}

/// One operation of the contract.
#[derive(Clone, Copy)]
pub struct Operation {
    /// `group.verb`. Unique.
    pub name: &'static str,
    pub method: Method,
    /// The path template below `/v1`, for example
    /// `/spaces/{space}/records/{thing}`.
    pub route: &'static str,
    /// The type of the path parameters.
    pub path: Option<SchemaFn>,
    /// The type of the query parameters.
    pub query: Option<SchemaFn>,
    pub body: Body,
    pub headers: &'static [Header],
    pub response: Response,
    pub access: Access,
    pub auth: &'static [Auth],
    pub idempotency: Idempotency,
    /// The call limit.
    pub timeout: Duration,
    /// True when agents may call it.
    pub agents: bool,
    pub clients: &'static [Client],
    pub summary: &'static str,
    pub description: &'static str,
}

impl Operation {
    /// The default call limit.
    pub const TIMEOUT: Duration = Duration::from_secs(30);

    /// An entry with the defaults: no input, no key, all bearer
    /// authenticators and the session, open to agents, all generators but
    /// MCP. Change the rest with struct update syntax.
    pub const fn new(
        name: &'static str,
        method: Method,
        route: &'static str,
        access: Access,
        response: Response,
    ) -> Self {
        Self {
            name,
            method,
            route,
            path: None,
            query: None,
            body: Body::None,
            headers: &[],
            response,
            access,
            auth: Auth::DEFAULT,
            idempotency: Idempotency::None,
            timeout: Self::TIMEOUT,
            agents: true,
            clients: Client::NO_MCP,
            summary: "",
            description: "",
        }
    }

    /// The group of `group.verb`.
    pub fn group(&self) -> &'static str {
        self.name.split_once('.').map_or(self.name, |(g, _)| g)
    }

    /// The verb of `group.verb`.
    pub fn verb(&self) -> &'static str {
        self.name.split_once('.').map_or("", |(_, v)| v)
    }

    /// The MCP tool name: `.` and `-` become `_`.
    pub fn tool_name(&self) -> String {
        self.name.replace(['.', '-'], "_")
    }

    /// The names of the path parameters, in order.
    pub fn path_params(&self) -> Vec<&'static str> {
        self.route
            .split('/')
            .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
            .collect()
    }

    pub fn has_client(&self, client: Client) -> bool {
        self.clients.contains(&client)
    }

    /// True when the operation needs a browser or CLI session.
    pub fn session_only(&self) -> bool {
        self.auth == Auth::SESSION
    }
}

impl std::fmt::Debug for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.name, self.method.as_str(), self.route)
    }
}
