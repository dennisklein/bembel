//! The OpenAPI 3.1 document of the registry. See `design/contract#operation-registry`.
//!
//! Inputs use the deserialize view of the types and answers the serialize
//! view. A type whose two views differ gets a second schema with the suffix
//! `Output`.

use std::collections::BTreeMap;

use bembel_core::Problem;
use serde_json::{Map, Value, json};

use crate::groups;
use crate::operation::{
    Access, Auth, Body, Client, From, Header, Idempotency, Operation, Response, schema_of,
};
use crate::registry::Registry;

pub mod input;

use input::{Prop, input_generator, output_generator, parts};

/// The definitions path of the document.
const SCHEMAS: &str = "/components/schemas";

/// The text of the OpenAPI file of the release: the document as pretty
/// JSON with a final new line.
pub fn file(registry: &Registry) -> String {
    let mut text = serde_json::to_string_pretty(&document(registry)).unwrap_or_default();
    text.push('\n');
    text
}

/// The OpenAPI 3.1 document of all entries with `rest` in `clients`, in
/// the order of the registry.
pub fn document(registry: &Registry) -> Value {
    let mut inputs = input_generator(SCHEMAS);
    let mut outputs = output_generator(SCHEMAS);
    let problem = schema_of::<Problem>(&mut outputs).to_value();

    let mut paths: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for op in registry.for_client(Client::Rest) {
        let item = operation(op, &mut inputs, &mut outputs);
        let path = op.route.to_owned();
        if !paths.contains_key(&path) {
            order.push(path.clone());
        }
        paths
            .entry(path)
            .or_default()
            .insert(op.method.as_str().to_lowercase(), Value::Object(item));
    }

    let input_defs = inputs.take_definitions(true);
    let output_defs = outputs.take_definitions(true);
    let mut schemas = input_defs.clone();
    // An output schema gets its own name when its text differs from the
    // input schema, or when it points to a renamed schema.
    let mut renamed: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let before = renamed.len();
        for (name, schema) in &output_defs {
            let differs = input_defs.get(name).is_some_and(|same| {
                same != schema
                    || input::reachable(&[schema], &output_defs)
                        .iter()
                        .any(|n| renamed.contains_key(n))
            });
            if differs && !renamed.contains_key(name) {
                renamed.insert(name.clone(), format!("{name}Output"));
            }
        }
        if renamed.len() == before {
            break;
        }
    }
    for (name, schema) in output_defs {
        let name = renamed.get(&name).cloned().unwrap_or(name);
        let mut schema = schema;
        rename_refs(&mut schema, &renamed);
        schemas.insert(name, schema);
    }
    let mut ordered = Map::new();
    let mut names: Vec<&String> = schemas.keys().collect();
    names.sort();
    for name in names {
        ordered.insert(name.clone(), schemas[name].clone());
    }

    let mut tags: Vec<Value> = Vec::new();
    for op in registry.for_client(Client::Rest) {
        let group = op.group();
        if !tags.iter().any(|t| t["name"] == group) {
            let mut tag = json!({"name": group});
            if let Some(about) = groups::about(group) {
                tag["description"] = about.into();
            }
            tags.push(tag);
        }
    }

    let mut path_items = Map::new();
    for path in order {
        let mut item = Value::Object(paths.remove(&path).unwrap_or_default());
        rename_output_refs(&mut item, &renamed);
        path_items.insert(path, item);
    }
    let mut problem = problem;
    rename_refs(&mut problem, &renamed);

    json!({
        "openapi": "3.1.0",
        "jsonSchemaDialect": "https://json-schema.org/draft/2020-12/schema",
        "info": {
            "title": "Bembel",
            "version": env!("CARGO_PKG_VERSION"),
            "summary": "The contract of Bembel: the source of truth for the records of an IT department.",
            "license": {"name": "Apache-2.0", "identifier": "Apache-2.0"},
        },
        "servers": [{"url": "/v1"}],
        "tags": tags,
        "paths": path_items,
        "components": {
            "schemas": ordered,
            "responses": {
                "Problem": {
                    "description": "A problem document (RFC 9457) with a stable `code`.",
                    "content": {"application/problem+json": {"schema": problem}},
                },
            },
            "securitySchemes": {
                "bearer": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "A `bmb_*` token or a JWT of a trusted issuer.",
                },
                "session": {
                    "type": "apiKey",
                    "in": "cookie",
                    "name": "bembel_session",
                    "description": "The browser session. Writes also send `X-Bembel-Csrf`.",
                },
                "collector": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "x-data-collector-token",
                    "description": "The token of the Chef data collector.",
                },
            },
        },
    })
}

/// The operation object of one entry.
fn operation(
    op: &Operation,
    inputs: &mut schemars::SchemaGenerator,
    outputs: &mut schemars::SchemaGenerator,
) -> Map<String, Value> {
    let parts = parts(op, inputs);
    let mut parameters: Vec<Value> = Vec::new();
    let mut add = |props: &[Prop], place: &str| {
        for prop in props {
            let mut parameter = json!({
                "name": prop.name,
                "in": place,
                "required": prop.required,
                "schema": prop.schema,
            });
            if let Some(text) = &prop.description {
                parameter["description"] = text.clone().into();
            }
            parameters.push(parameter);
        }
    };
    add(&parts.path, "path");
    add(&parts.query, "query");
    for header in op.headers {
        let required = *header == Header::IdempotencyKey && op.idempotency == Idempotency::Required;
        let mut schema = json!({"type": "string"});
        if *header == Header::IdempotencyKey {
            schema = json!({"type": "string", "minLength": 8, "maxLength": 255});
        }
        parameters.push(json!({
            "name": header.as_str(),
            "in": "header",
            "required": required,
            "schema": schema,
        }));
    }

    let mut item = Map::new();
    item.insert("operationId".into(), op.name.into());
    item.insert("tags".into(), json!([op.group()]));
    item.insert("summary".into(), op.summary.into());
    if !op.description.is_empty() {
        item.insert("description".into(), op.description.into());
    }
    if !parameters.is_empty() {
        item.insert("parameters".into(), Value::Array(parameters));
    }
    let body = match op.body {
        Body::None => None,
        Body::Json(_) => Some(json!({
            "required": true,
            "content": {"application/json": {"schema": parts.body.unwrap_or(json!({}))}},
        })),
        Body::Multipart => Some(json!({
            "required": true,
            "content": {"multipart/form-data": {"schema": {
                "type": "object",
                "properties": {"file": {"type": "string", "contentMediaType": "application/octet-stream"}},
                "required": ["file"],
            }}},
        })),
        Body::Stream(media) => Some(json!({
            "required": true,
            "content": {media: {"schema": {}}},
        })),
    };
    if let Some(body) = body {
        item.insert("requestBody".into(), body);
    }

    let mut responses = Map::new();
    match op.response {
        Response::Json(status, f) => {
            let schema = f(outputs).to_value();
            responses.insert(
                status.to_string(),
                json!({
                    "description": status_text(status),
                    "content": {"application/json": {"schema": schema}},
                }),
            );
        }
        Response::Bytes(media) => {
            responses.insert(
                "200".into(),
                json!({"description": "OK", "content": {media: {"schema": {}}}}),
            );
        }
        Response::Empty(status) => {
            responses.insert(
                status.to_string(),
                json!({"description": status_text(status)}),
            );
        }
    }
    if op.headers.contains(&Header::IfNoneMatch) {
        responses.insert("304".into(), json!({"description": "Not Modified"}));
    }
    responses.insert(
        "default".into(),
        json!({"$ref": "#/components/responses/Problem"}),
    );
    item.insert("responses".into(), Value::Object(responses));
    item.insert("security".into(), security(op.auth));
    item.insert("x-bembel-access".into(), access(&op.access));
    item.insert("x-bembel-agents".into(), op.agents.into());
    item.insert("x-bembel-auth".into(), json!(auth_names(op.auth)));
    item.insert(
        "x-bembel-idempotency".into(),
        match op.idempotency {
            Idempotency::Required => "required",
            Idempotency::Optional => "optional",
            Idempotency::None => "none",
        }
        .into(),
    );
    item.insert("x-bembel-timeout".into(), op.timeout.as_secs().into());
    item.insert(
        "x-bembel-clients".into(),
        json!(
            op.clients
                .iter()
                .map(|c| client_name(*c))
                .collect::<Vec<_>>()
        ),
    );
    item
}

/// The security requirement of an `auth` list: one alternative for each
/// scheme.
fn security(auth: &[Auth]) -> Value {
    let mut schemes: Vec<&str> = Vec::new();
    for a in auth {
        let scheme = match a {
            Auth::Session => "session",
            Auth::Personal | Auth::Service | Auth::Agent | Auth::Jwt => "bearer",
            Auth::Collector => "collector",
        };
        if !schemes.contains(&scheme) {
            schemes.push(scheme);
        }
    }
    Value::Array(schemes.into_iter().map(|s| json!({s: []})).collect())
}

pub(crate) fn auth_names(auth: &[Auth]) -> Vec<&'static str> {
    auth.iter()
        .map(|a| match a {
            Auth::Session => "session",
            Auth::Personal => "personal",
            Auth::Service => "service",
            Auth::Agent => "agent",
            Auth::Jwt => "jwt",
            Auth::Collector => "collector",
        })
        .collect()
}

pub(crate) fn client_name(client: Client) -> &'static str {
    match client {
        Client::Rest => "rest",
        Client::Mcp => "mcp",
        Client::Cli => "cli",
        Client::Ui => "ui",
    }
}

/// The access rule as JSON.
pub fn access(rule: &Access) -> Value {
    match rule {
        Access::Space(permission, from) => {
            json!({"permission": permission.as_str(), "space": from_value(from)})
        }
        Access::EachSpace(permission, pointer) => {
            json!({"permission": permission.as_str(), "each_space": pointer})
        }
        Access::Filter(permission) => json!({"permission": permission.as_str(), "filter": true}),
        Access::Own(object) => json!({"own": object}),
        Access::AnyOf(rules) => json!({"any_of": rules.iter().map(access).collect::<Vec<_>>()}),
        Access::PerCommand => json!({"per_command": true}),
    }
}

fn from_value(from: &From) -> Value {
    match from {
        From::Path => json!("path"),
        From::Query(name) => json!({"query": name}),
        From::Body(pointer) => json!({"body": pointer}),
        From::Object(name) => json!({"object": name}),
        From::Landscape => json!("landscape"),
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted: the work goes on; read it with `operations.get`.",
        204 => "No Content",
        _ => "Success",
    }
}

/// Points the references of output schemas to the renamed definitions.
fn rename_refs(value: &mut Value, renamed: &BTreeMap<String, String>) {
    if renamed.is_empty() {
        return;
    }
    match value {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get_mut("$ref")
                && let Some(new) = input::ref_name(reference).and_then(|n| renamed.get(&n))
            {
                *reference = format!("#{SCHEMAS}/{new}");
            }
            map.values_mut().for_each(|v| rename_refs(v, renamed));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| rename_refs(v, renamed)),
        _ => {}
    }
}

/// Renames the references in the `responses` of each operation of a path
/// item. Parameters and request bodies keep the input schemas.
fn rename_output_refs(item: &mut Value, renamed: &BTreeMap<String, String>) {
    if let Value::Object(methods) = item {
        for op in methods.values_mut() {
            if let Some(responses) = op.get_mut("responses") {
                rename_refs(responses, renamed);
            }
        }
    }
}
