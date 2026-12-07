//! The flat input of an operation: the path parameters, the query
//! parameters, the headers and the top-level body properties as one JSON
//! object. MCP tools and CLI flags use it; [`Input::split`] turns a flat
//! object back into the parts of an HTTP request.
//! See `design/contract#mcp` and `design/contract#cli`.

use schemars::SchemaGenerator;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

use crate::operation::{Body, Header, Operation, Response};

/// Where the value of a flat property goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Path,
    Query,
    Header(Header),
    /// A top-level property of the JSON body.
    Body,
    /// The whole JSON body, as the property `body`.
    WholeBody,
}

/// One property of the flat input.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// The property name: snake case, as in the request.
    pub name: String,
    pub location: Location,
    pub required: bool,
    /// The schema of the value. A `$ref` points into the `$defs` of
    /// [`Input::schema`].
    pub schema: Value,
    pub description: Option<String>,
}

/// The body of an operation that is no JSON object of known properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upload {
    /// `multipart/form-data` with one file part.
    Multipart,
    /// A byte stream of this media type.
    Stream(&'static str),
}

/// The flat input of one operation.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub fields: Vec<Field>,
    /// A file body that no flat property holds.
    pub upload: Option<Upload>,
    /// The JSON Schema of the flat object, with its own `$defs`.
    pub schema: Map<String, Value>,
}

/// The parts of a request that [`Input::split`] gives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Request {
    /// The path below `/v1`, with the parameters percent-encoded.
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(Header, String)>,
    pub body: Option<Value>,
}

/// The name of a header property.
pub fn header_field(header: Header) -> &'static str {
    match header {
        Header::IdempotencyKey => "idempotency_key",
        Header::IfMatch => "if_match",
        Header::IfNoneMatch => "if_none_match",
    }
}

/// A generator for input schemas (the deserialize view) with the given
/// definitions path.
pub fn input_generator(definitions: &str) -> SchemaGenerator {
    let path = definitions.to_owned();
    SchemaSettings::draft2020_12()
        .for_deserialize()
        .with(|s| s.definitions_path = path.into())
        .into_generator()
}

/// A generator for answer schemas (the serialize view).
pub fn output_generator(definitions: &str) -> SchemaGenerator {
    let path = definitions.to_owned();
    SchemaSettings::draft2020_12()
        .for_serialize()
        .with(|s| s.definitions_path = path.into())
        .into_generator()
}

/// One parameter or body property before the flat form.
#[derive(Debug, Clone)]
pub(crate) struct Prop {
    pub name: String,
    pub schema: Value,
    pub required: bool,
    pub description: Option<String>,
}

/// The request parts of an operation, from one generator.
pub(crate) struct Parts {
    pub path: Vec<Prop>,
    pub query: Vec<Prop>,
    /// The schema of a JSON body, as the generator gives it.
    pub body: Option<Value>,
}

/// The request parts of an operation. Path parameters keep the order of
/// the route.
pub(crate) fn parts(op: &Operation, generator: &mut SchemaGenerator) -> Parts {
    let mut path = op
        .path
        .map(|f| props(&f(generator).to_value(), generator.definitions()))
        .unwrap_or_default();
    let order = op.path_params();
    path.sort_by_key(|p| order.iter().position(|n| *n == p.name));
    for prop in &mut path {
        prop.required = true;
    }
    let query = op
        .query
        .map(|f| props(&f(generator).to_value(), generator.definitions()))
        .unwrap_or_default();
    let body = match op.body {
        Body::Json(f) => Some(f(generator).to_value()),
        _ => None,
    };
    Parts { path, query, body }
}

/// The properties of an object schema, in their order.
pub(crate) fn props(schema: &Value, defs: &Map<String, Value>) -> Vec<Prop> {
    let object = resolve(schema, defs);
    let required: Vec<&str> = object["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    object["properties"]
        .as_object()
        .map(|properties| {
            properties
                .iter()
                .map(|(name, schema)| Prop {
                    name: name.clone(),
                    schema: schema.clone(),
                    required: required.contains(&name.as_str()),
                    description: description(schema, defs),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The description of a schema, or of the definition it points to.
pub(crate) fn description(schema: &Value, defs: &Map<String, Value>) -> Option<String> {
    schema["description"]
        .as_str()
        .or_else(|| resolve(schema, defs)["description"].as_str())
        .map(str::to_owned)
}

/// Follows `$ref` into the definitions. Other schemas stay as they are.
pub fn resolve<'a>(schema: &'a Value, defs: &'a Map<String, Value>) -> &'a Value {
    let mut current = schema;
    for _ in 0..16 {
        match current["$ref"].as_str().and_then(ref_name) {
            Some(name) => match defs.get(&name) {
                Some(next) => current = next,
                None => return current,
            },
            None => return current,
        }
    }
    current
}

/// The definition name of a local `$ref`.
pub fn ref_name(reference: &str) -> Option<String> {
    let name = reference
        .strip_prefix("#/$defs/")
        .or_else(|| reference.strip_prefix("#/components/schemas/"))?;
    Some(name.replace("~1", "/").replace("~0", "~"))
}

/// The names of the definitions that a schema reaches, with their own
/// references, in a fixed order.
pub fn reachable(roots: &[&Value], defs: &Map<String, Value>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut work: Vec<String> = Vec::new();
    for root in roots {
        refs(root, &mut work);
    }
    while let Some(name) = work.pop() {
        if seen.contains(&name) {
            continue;
        }
        if let Some(def) = defs.get(&name) {
            refs(def, &mut work);
        }
        seen.push(name);
    }
    seen.sort();
    seen
}

fn refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(name) = map.get("$ref").and_then(Value::as_str).and_then(ref_name) {
                out.push(name);
            }
            map.values().for_each(|v| refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
        _ => {}
    }
}

/// True when a body schema is an object of known properties that can
/// stand beside the parameters.
fn flat_body(body: &Value, defs: &Map<String, Value>, taken: &[String]) -> bool {
    let object = resolve(body, defs);
    let plain = object["type"] == "object"
        && object["properties"].is_object()
        && ["oneOf", "anyOf", "allOf", "$ref"]
            .iter()
            .all(|k| object.get(k).is_none());
    plain
        && props(body, defs)
            .iter()
            .all(|p| !taken.contains(&p.name) && p.name != "body")
}

impl Input {
    /// The flat input of an operation.
    pub fn of(op: &Operation) -> Self {
        let mut generator = input_generator("/$defs");
        let parts = parts(op, &mut generator);
        let defs = generator.definitions().clone();
        let mut fields: Vec<Field> = Vec::new();
        for (props, location) in [
            (&parts.path, Location::Path),
            (&parts.query, Location::Query),
        ] {
            for prop in props {
                fields.push(Field {
                    name: prop.name.clone(),
                    location,
                    required: prop.required,
                    schema: prop.schema.clone(),
                    description: prop.description.clone(),
                });
            }
        }
        for header in op.headers {
            // The MCP server and the CLI make a key when it is missing.
            // Thus no header field is required.
            let text = match header {
                Header::IdempotencyKey => {
                    "The idempotency key: 8 to 255 characters. A retry with the same key and \
                     input gives the first answer. When it is missing, a new key is made."
                }
                Header::IfMatch => "The ETag that the declaration must have.",
                Header::IfNoneMatch => "The ETag that the client has.",
            };
            fields.push(Field {
                name: header_field(*header).to_owned(),
                location: Location::Header(*header),
                required: false,
                schema: json!({"type": "string"}),
                description: Some(text.to_owned()),
            });
        }
        if let Some(body) = &parts.body {
            let taken: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
            if flat_body(body, &defs, &taken) {
                for prop in props(body, &defs) {
                    fields.push(Field {
                        name: prop.name,
                        location: Location::Body,
                        required: prop.required,
                        schema: prop.schema,
                        description: prop.description,
                    });
                }
            } else {
                fields.push(Field {
                    name: "body".to_owned(),
                    location: Location::WholeBody,
                    required: true,
                    schema: body.clone(),
                    description: Some("The request body.".to_owned()),
                });
            }
        }
        let upload = match op.body {
            Body::Multipart => Some(Upload::Multipart),
            Body::Stream(media) => Some(Upload::Stream(media)),
            Body::None | Body::Json(_) => None,
        };
        let schema = object_schema(&fields, &defs);
        Self {
            fields,
            upload,
            schema,
        }
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The parts of a request from a flat object. Unknown properties and
    /// missing path parameters are errors; the server checks the rest.
    pub fn split(&self, op: &Operation, args: &Map<String, Value>) -> Result<Request, String> {
        for name in args.keys() {
            if self.field(name).is_none() {
                return Err(format!("unknown argument {name}"));
            }
        }
        let mut request = Request::default();
        let mut path = String::new();
        for segment in op.route.split('/').skip(1) {
            path.push('/');
            match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                Some(name) => {
                    let value = args
                        .get(name)
                        .and_then(text)
                        .ok_or_else(|| format!("missing argument {name}"))?;
                    path.push_str(&percent_encode(&value));
                }
                None => path.push_str(segment),
            }
        }
        request.path = path;
        let mut body = Map::new();
        for field in &self.fields {
            let Some(value) = args.get(&field.name).filter(|v| !v.is_null()) else {
                continue;
            };
            match field.location {
                Location::Path => {}
                // An array gives one pair for each item: the server reads
                // a repeated parameter, and an item can hold a comma.
                Location::Query => {
                    let items = match value {
                        Value::Array(items) => items.iter().collect(),
                        one => vec![one],
                    };
                    for item in items {
                        let text =
                            text(item).ok_or_else(|| format!("bad value of {}", field.name))?;
                        request.query.push((field.name.clone(), text));
                    }
                }
                Location::Header(header) => {
                    let text = text(value).ok_or_else(|| format!("bad value of {}", field.name))?;
                    request.headers.push((header, text));
                }
                Location::Body => {
                    body.insert(field.name.clone(), value.clone());
                }
                Location::WholeBody => request.body = Some(value.clone()),
            }
        }
        if matches!(op.body, Body::Json(_)) && request.body.is_none() {
            request.body = Some(Value::Object(body));
        }
        Ok(request)
    }
}

/// The JSON Schema of the flat object.
fn object_schema(fields: &[Field], defs: &Map<String, Value>) -> Map<String, Value> {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for field in fields {
        let mut schema = field.schema.clone();
        if let (Some(text), Value::Object(map)) = (&field.description, &mut schema) {
            map.entry("description").or_insert(text.clone().into());
        }
        properties.insert(field.name.clone(), schema);
        if field.required {
            required.push(Value::String(field.name.clone()));
        }
    }
    let mut schema = Map::new();
    schema.insert("type".into(), "object".into());
    schema.insert("properties".into(), Value::Object(properties.clone()));
    schema.insert("required".into(), Value::Array(required));
    schema.insert("additionalProperties".into(), false.into());
    let roots: Vec<&Value> = properties.values().collect();
    let used = reachable(&roots, defs);
    if !used.is_empty() {
        let kept: Map<String, Value> = used
            .into_iter()
            .filter_map(|n| defs.get(&n).map(|d| (n, d.clone())))
            .collect();
        schema.insert("$defs".into(), Value::Object(kept));
    }
    schema
}

/// The answer schema of an operation as one object schema with its own
/// `$defs`, and true when the answer sits under the property `result`
/// because it is no object.
pub fn output_schema(op: &Operation) -> (Map<String, Value>, bool) {
    let mut generator = output_generator("/$defs");
    let root = match op.response {
        Response::Json(_, f) => f(&mut generator).to_value(),
        Response::Bytes(_) | Response::Empty(_) => json!({"type": "object"}),
    };
    let defs = generator.definitions().clone();
    let resolved = resolve(&root, &defs).clone();
    let is_object = resolved["type"] == "object";
    let mut schema = match (is_object, resolved) {
        (true, Value::Object(map)) => map,
        _ => {
            let mut map = Map::new();
            map.insert("type".into(), "object".into());
            map.insert("properties".into(), json!({"result": root}));
            map.insert("required".into(), json!(["result"]));
            map
        }
    };
    let used = reachable(&[&Value::Object(schema.clone())], &defs);
    if !used.is_empty() {
        let kept: Map<String, Value> = used
            .into_iter()
            .filter_map(|n| defs.get(&n).map(|d| (n, d.clone())))
            .collect();
        schema.insert("$defs".into(), Value::Object(kept));
    }
    (schema, !is_object)
}

/// The text form of a scalar argument. Arrays join with commas; objects
/// become JSON text.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(items) => items
            .iter()
            .map(text)
            .collect::<Option<Vec<_>>>()
            .map(|t| t.join(",")),
        Value::Object(_) => Some(value.to_string()),
        Value::Null => None,
    }
}

/// Percent-encodes a path segment: all bytes but the unreserved ones.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::{Access, Client, From, Idempotency, Method, schema_of};
    use bembel_core::Permission;
    use bembel_core::dto::commands::{BranchPath, EventsQuery, SpacePath};
    use bembel_core::dto::read::{RecordGetQuery, RecordPath};
    use bembel_core::{CommandBatch, CommandResult};

    fn submit() -> Operation {
        Operation {
            path: Some(schema_of::<BranchPath>),
            body: Body::Json(schema_of::<CommandBatch>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Optional,
            clients: Client::ALL,
            summary: "Run a batch.",
            ..Operation::new(
                "commands.submit",
                Method::Post,
                "/spaces/{space}/branches/{branch}/commands",
                Access::PerCommand,
                Response::Json(200, schema_of::<CommandResult>),
            )
        }
    }

    fn events() -> Operation {
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<EventsQuery>),
            summary: "List events.",
            ..Operation::new(
                "events.list",
                Method::Get,
                "/spaces/{space}/events",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<serde_json::Value>),
            )
        }
    }

    #[test]
    fn a_flat_body_stands_beside_the_path() {
        let input = Input::of(&submit());
        let names: Vec<&str> = input.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["space", "branch", "idempotency_key", "commands", "dry_run"]
        );
        assert_eq!(input.field("commands").unwrap().location, Location::Body);
        assert_eq!(
            input.schema["required"],
            json!(["space", "branch", "commands"])
        );
        assert!(
            input.schema["$defs"]
                .as_object()
                .is_some_and(|d| !d.is_empty())
        );
    }

    #[test]
    fn split_gives_the_request_parts() {
        let op = submit();
        let args = json!({"space": "cfg", "branch": "main", "commands": [], "dry_run": true,
                          "idempotency_key": "key-0001"});
        let request = Input::of(&op)
            .split(&op, args.as_object().unwrap())
            .unwrap();
        assert_eq!(request.path, "/spaces/cfg/branches/main/commands");
        assert_eq!(
            request.headers,
            [(Header::IdempotencyKey, "key-0001".to_owned())]
        );
        assert_eq!(request.body, Some(json!({"commands": [], "dry_run": true})));

        let op = events();
        let args = json!({"space": "a b", "after": 5, "types": "record.*"});
        let request = Input::of(&op)
            .split(&op, args.as_object().unwrap())
            .unwrap();
        assert_eq!(request.path, "/spaces/a%20b/events");
        assert_eq!(
            request.query,
            [
                ("after".to_owned(), "5".to_owned()),
                ("types".to_owned(), "record.*".to_owned())
            ]
        );
        assert_eq!(request.body, None);

        let input = Input::of(&op);
        let missing = json!({"after": 5});
        assert!(input.split(&op, missing.as_object().unwrap()).is_err());
        let unknown = json!({"space": "cfg", "colour": "red"});
        assert!(input.split(&op, unknown.as_object().unwrap()).is_err());
    }

    #[test]
    fn a_query_array_repeats_its_parameter() {
        let op = Operation {
            path: Some(schema_of::<RecordPath>),
            query: Some(schema_of::<RecordGetQuery>),
            ..Operation::new(
                "records.get",
                Method::Get,
                "/spaces/{space}/records/{thing}",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<serde_json::Value>),
            )
        };
        let expression = "ref(self, 'host.device').device.rack";
        let args = json!({"space": "cfg", "thing": "01JF5D2K8M7N6P5Q4R3S2T1V0W",
                          "fields": ["config/host.fqdn", expression]});
        let request = Input::of(&op)
            .split(&op, args.as_object().unwrap())
            .unwrap();
        assert_eq!(
            request.query,
            [
                ("fields".to_owned(), "config/host.fqdn".to_owned()),
                ("fields".to_owned(), expression.to_owned())
            ]
        );
    }

    #[test]
    fn output_schemas_are_objects() {
        let (schema, wrapped) = output_schema(&submit());
        assert_eq!(schema["type"], "object");
        assert!(!wrapped);
        let (schema, wrapped) = output_schema(&events());
        assert!(wrapped);
        assert_eq!(schema["required"], json!(["result"]));
    }

    #[test]
    fn references() {
        assert_eq!(
            ref_name("#/$defs/Page_for_Record").unwrap(),
            "Page_for_Record"
        );
        assert_eq!(ref_name("#/components/schemas/a~1b").unwrap(), "a/b");
        assert_eq!(ref_name("https://example.org/x"), None);
        assert_eq!(percent_encode("dc1/cfg:host"), "dc1%2Fcfg%3Ahost");
    }
}
