//! Snapshots of the generated documents: the OpenAPI document, the MCP
//! tool list and the help of the CLI groups. See `design/testing#contract-tests`.

use std::collections::BTreeSet;

use bembel_contract::openapi::input::{Input, ref_name};
use bembel_contract::{Client, Registry, cli, mcp, openapi};
use clap::Command;
use serde_json::Value;

#[test]
fn openapi_document() {
    let document = openapi::document(&Registry::standard());
    insta::assert_json_snapshot!("openapi", document);
}

/// The OpenAPI 3.1 schema (`https://spec.openapis.org/oas/3.1/schema/2022-10-07`,
/// Apache-2.0, OpenAPI Initiative). A copy keeps the test offline.
const OAS_31_SCHEMA: &str = include_str!("data/openapi-3.1-schema.json");

/// The document is valid OpenAPI 3.1, and each component schema is a
/// valid JSON Schema 2020-12.
#[test]
fn openapi_document_is_valid_openapi_3_1() {
    let document = openapi::document(&Registry::standard());
    let schema: Value = serde_json::from_str(OAS_31_SCHEMA).expect("JSON");
    let validator = jsonschema::draft202012::new(&schema).expect("the OpenAPI schema");
    let errors: Vec<String> = validator
        .iter_errors(&document)
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    // The check finds a broken operation.
    let mut broken = document.clone();
    broken["paths"]["/broken"] = serde_json::json!({"get": {"responses": "none"}});
    assert!(!validator.is_valid(&broken));

    let components = document["components"]["schemas"]
        .as_object()
        .expect("component schemas");
    assert!(!components.is_empty());
    for (name, schema) in components {
        let checked = jsonschema::draft202012::meta::validate(schema);
        assert!(checked.is_ok(), "{name}: {checked:?}");
    }
    assert!(!jsonschema::draft202012::meta::is_valid(
        &serde_json::json!({"type": 5})
    ));
}

#[test]
fn mcp_tool_list() {
    let tools = mcp::tools(&Registry::standard());
    insta::assert_json_snapshot!("mcp_tools", tools);
}

#[test]
fn cli_group_help() {
    let registry = Registry::standard();
    let groups = cli::commands(&registry);
    let tree = Command::new("bembel").subcommands(groups.clone());
    let help = |args: &[&str]| {
        let error = tree
            .clone()
            .try_get_matches_from(args)
            .expect_err("help is an early exit");
        assert_eq!(error.kind(), clap::error::ErrorKind::DisplayHelp);
        error.render().to_string()
    };
    let mut text = String::new();
    for group in &groups {
        let name = group.get_name();
        text.push_str(&format!("$ bembel {name} --help\n"));
        text.push_str(&help(&["bembel", name, "--help"]));
        for verb in group.get_subcommands() {
            let verb = verb.get_name();
            text.push_str(&format!("\n$ bembel {name} {verb} --help\n"));
            text.push_str(&help(&["bembel", name, verb, "--help"]));
        }
        text.push('\n');
    }
    insta::assert_snapshot!("cli_help", text);
}

/// The OpenAPI file of the release. With `BEMBEL_OPENAPI_FILE=<path>` the
/// test writes the file there, for example to `ui/openapi.json`.
#[test]
fn openapi_file() {
    let registry = Registry::standard();
    let text = openapi::file(&registry);
    assert!(text.ends_with("}\n"));
    let parsed: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(parsed, openapi::document(&registry));
    if let Some(path) = std::env::var_os("BEMBEL_OPENAPI_FILE") {
        std::fs::write(&path, text).expect("write the OpenAPI file");
    }
}

/// Each `$ref` of the document names a schema of the document.
#[test]
fn openapi_references_resolve() {
    let document = openapi::document(&Registry::standard());
    let schemas = document["components"]["schemas"]
        .as_object()
        .expect("schemas");
    let mut refs = Vec::new();
    collect_refs(&document, &mut refs);
    assert!(!refs.is_empty());
    for reference in refs {
        if reference == "#/components/responses/Problem" {
            continue;
        }
        let name = ref_name(&reference).unwrap_or_else(|| panic!("{reference}"));
        assert!(schemas.contains_key(&name), "{reference}");
    }
}

/// Each REST entry is in the document once, under its route.
#[test]
fn openapi_has_each_rest_entry() {
    let registry = Registry::standard();
    let document = openapi::document(&registry);
    let mut ids = BTreeSet::new();
    for op in registry.for_client(Client::Rest) {
        let item = &document["paths"][op.route][op.method.as_str().to_lowercase()];
        assert_eq!(item["operationId"], op.name, "{op:?}");
        assert!(ids.insert(op.name));
    }
    assert_eq!(document["openapi"], "3.1.0");
}

/// The tool input schemas are self-contained: each `$ref` points into
/// their own `$defs`.
#[test]
fn tool_schemas_are_self_contained() {
    let registry = Registry::standard();
    for tool in mcp::tools(&registry) {
        for schema in [&tool.input_schema, &tool.output_schema] {
            let schema = Value::Object(schema.clone());
            let mut refs = Vec::new();
            collect_refs(&schema, &mut refs);
            for reference in refs {
                let name = reference.strip_prefix("#/$defs/").expect("local ref");
                assert!(schema["$defs"].get(name).is_some(), "{reference}");
            }
        }
    }
    let op = registry.get("commands.submit").expect("entry");
    assert!(Input::of(op).field("commands").is_some());
}

fn collect_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref") {
                out.push(r.clone());
            }
            map.values().for_each(|v| collect_refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| collect_refs(v, out)),
        _ => {}
    }
}
