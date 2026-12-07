//! The CLI tree of the registry: `bembel <group> <verb>` with clap.
//! See `design/contract#cli`.
//!
//! Flags come from the flat input (see [`crate::openapi::input`]): path and
//! query parameters, headers and the top-level body properties. `--json`
//! or `--file` give the full body; flags go over it.

use std::collections::BTreeSet;
use std::sync::Mutex;

use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::{Map, Value};

use crate::groups;
use crate::openapi::input::{Field, Input, Location, Upload, resolve};
use crate::operation::{Client, Operation};
use crate::registry::Registry;

/// The id of the flag with the full JSON body.
pub const JSON: &str = "json";
/// The id of the flag with a file: the JSON body, or the file to upload.
pub const FILE: &str = "file";
/// The id of the output form flag.
pub const OUTPUT: &str = "output";
/// The id of the server URL flag.
pub const URL: &str = "url";
/// The id of the token flag.
pub const TOKEN: &str = "token";

/// The fixed flags of each verb.
const FIXED: &[&str] = &[JSON, FILE, OUTPUT, URL, TOKEN];

/// One command for each group, with one subcommand for each verb that has
/// `cli` in `clients`.
pub fn commands(registry: &Registry) -> Vec<Command> {
    let mut groups: Vec<(&'static str, Vec<Command>)> = Vec::new();
    for op in registry.for_client(Client::Cli) {
        let verb = verb(op);
        match groups.iter_mut().find(|(g, _)| *g == op.group()) {
            Some((_, verbs)) => verbs.push(verb),
            None => groups.push((op.group(), vec![verb])),
        }
    }
    groups
        .into_iter()
        .map(|(group, verbs)| {
            Command::new(group)
                .about(groups::about(group).unwrap_or_default())
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommands(verbs)
        })
        .collect()
}

/// The subcommand of one operation.
fn verb(op: &Operation) -> Command {
    let input = Input::of(op);
    let defs = input.schema.get("$defs").and_then(Value::as_object);
    let empty = Map::new();
    let defs = defs.unwrap_or(&empty);
    let mut command = Command::new(op.verb())
        .about(op.summary)
        .after_help(format!(
            "Operation {}: {} /v1{}",
            op.name,
            op.method.as_str(),
            op.route
        ));
    if !op.description.is_empty() {
        command = command.long_about(format!("{}\n\n{}", op.summary, op.description));
    }
    for field in flag_fields(&input) {
        command = command.arg(field_arg(field, defs));
    }
    let whole = input
        .fields
        .iter()
        .any(|f| f.location == Location::WholeBody);
    let flat = input.fields.iter().any(|f| f.location == Location::Body);
    match input.upload {
        Some(upload) => {
            let what = match upload {
                Upload::Multipart => "The command file to upload.".to_owned(),
                Upload::Stream(media) => format!("The file to send, of type {media}."),
            };
            command = command.arg(
                Arg::new(FILE)
                    .long(FILE)
                    .value_name("PATH")
                    .required(true)
                    .help(what),
            );
        }
        None if whole || flat => {
            command = command
                .arg(
                    Arg::new(JSON)
                        .long(JSON)
                        .value_name("JSON")
                        .conflicts_with(FILE)
                        .help("The full request body as JSON text. Flags go over it."),
                )
                .arg(
                    Arg::new(FILE)
                        .long(FILE)
                        .value_name("PATH")
                        .help("A file with the full request body (JSON). Flags go over it."),
                );
        }
        None => {}
    }
    command
        .arg(
            Arg::new(OUTPUT)
                .long(OUTPUT)
                .short('o')
                .value_name("FORM")
                .value_parser(["table", "json", "yaml"])
                .help("The output form. Default: table on a terminal, else json."),
        )
        .arg(
            Arg::new(URL)
                .long(URL)
                .env("BEMBEL_URL")
                .hide_env_values(true)
                .value_name("URL")
                .help("The base URL of the server, for example https://bembel.example.org."),
        )
        .arg(
            Arg::new(TOKEN)
                .long(TOKEN)
                .env("BEMBEL_TOKEN")
                .hide_env_values(true)
                .value_name("TOKEN")
                .help("A bmb_* token."),
        )
}

/// The fields that get a flag: all but the whole body.
fn flag_fields(input: &Input) -> impl Iterator<Item = &Field> {
    input
        .fields
        .iter()
        .filter(|f| f.location != Location::WholeBody)
}

/// The flag id of a field. A field with the name of a fixed flag gets the
/// suffix `_id`: the path parameter `token` of `tokens.revoke` is
/// `--token-id`, and `--token` stays the bearer token.
fn flag_id(field: &Field) -> String {
    if FIXED.contains(&field.name.as_str()) {
        format!("{}_id", field.name)
    } else {
        field.name.clone()
    }
}

/// The value form of a field.
#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Bool,
    Integer,
    Number,
    Text(Option<Vec<String>>),
    List(Box<Kind>),
    Json,
}

fn kind(schema: &Value, defs: &Map<String, Value>) -> Kind {
    let schema = resolve(schema, defs);
    for key in ["anyOf", "oneOf"] {
        if let Some(options) = schema[key].as_array() {
            let real: Vec<&Value> = options.iter().filter(|o| o["type"] != "null").collect();
            return match real.as_slice() {
                [one] => kind(one, defs),
                _ => Kind::Json,
            };
        }
    }
    let types: Vec<&str> = match &schema["type"] {
        Value::String(t) => vec![t.as_str()],
        Value::Array(list) => list
            .iter()
            .filter_map(Value::as_str)
            .filter(|t| *t != "null")
            .collect(),
        _ => Vec::new(),
    };
    let values = schema["enum"].as_array().map(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    match types.as_slice() {
        ["boolean"] => Kind::Bool,
        ["integer"] => Kind::Integer,
        ["number"] => Kind::Number,
        ["string"] => Kind::Text(values),
        ["array"] => Kind::List(Box::new(kind(&schema["items"], defs))),
        [] if values.is_some() => Kind::Text(values),
        _ => Kind::Json,
    }
}

fn field_arg(field: &Field, defs: &Map<String, Value>) -> Arg {
    let name = flag_id(field);
    let id = intern(&name);
    let long = intern(&name.replace('_', "-"));
    let kind = kind(&field.schema, defs);
    let mut arg = Arg::new(id).long(long);
    let mut help = match (&field.description, field.location) {
        (Some(text), _) => text.split("\n\n").next().unwrap_or("").replace('\n', " "),
        (None, Location::Path) => format!("The {} in the path.", field.name.replace('_', " ")),
        (None, _) => String::new(),
    };
    arg = match &kind {
        Kind::Bool => arg
            .value_name("BOOL")
            .num_args(0..=1)
            .default_missing_value("true")
            .value_parser(["true", "false"]),
        Kind::Integer | Kind::Number => arg.value_name("NUMBER"),
        Kind::Text(Some(values)) => {
            let values: Vec<&'static str> = values.iter().map(|v| intern(v)).collect();
            arg.value_name("VALUE")
                .value_parser(PossibleValuesParser::new(values))
        }
        Kind::Text(None) => arg.value_name(value_name(&name)),
        Kind::List(item) => {
            let arg = arg.action(ArgAction::Append).value_name("VALUE");
            // Only a list of fixed values splits at commas: a free text,
            // for example a CEL expression, can hold a comma.
            match item.as_ref() {
                Kind::Text(Some(_)) => arg.value_delimiter(','),
                _ => arg,
            }
        }
        Kind::Json => arg.value_name("JSON"),
    };
    match &kind {
        Kind::Json => help = format!("{help} A JSON value.").trim().to_owned(),
        Kind::List(item) if matches!(item.as_ref(), Kind::Json) => {
            help = format!("{help} One JSON value for each flag.")
                .trim()
                .to_owned();
        }
        Kind::List(item) if matches!(item.as_ref(), Kind::Text(Some(_))) => {
            help = format!("{help} Separate values with commas.")
                .trim()
                .to_owned();
        }
        Kind::List(_) => {
            help = format!("{help} Repeat the flag for each value.")
                .trim()
                .to_owned();
        }
        _ => {}
    }
    let required = field.required && matches!(field.location, Location::Path | Location::Query);
    arg.required(required).help(help)
}

fn value_name(name: &str) -> &'static str {
    intern(&name.to_uppercase())
}

/// The flat input of a call from the matches of its subcommand: only the
/// fields that the flags set. The caller adds the body of `--json` or
/// `--file`.
pub fn arguments(op: &Operation, matches: &ArgMatches) -> Result<Map<String, Value>, String> {
    let input = Input::of(op);
    let defs = input.schema.get("$defs").and_then(Value::as_object);
    let empty = Map::new();
    let defs = defs.unwrap_or(&empty);
    let mut args = Map::new();
    for field in flag_fields(&input) {
        let id = flag_id(field);
        let Ok(Some(raw)) = matches.try_get_raw(&id) else {
            continue;
        };
        let texts: Vec<String> = raw.map(|t| t.to_string_lossy().into_owned()).collect();
        let kind = kind(&field.schema, defs);
        let value = match &kind {
            Kind::List(item) => Value::Array(
                texts
                    .iter()
                    .map(|t| parse(t, item, &id))
                    .collect::<Result<_, _>>()?,
            ),
            other => match texts.last() {
                Some(text) => parse(text, other, &id)?,
                None => continue,
            },
        };
        args.insert(field.name.clone(), value);
    }
    Ok(args)
}

fn parse(text: &str, kind: &Kind, name: &str) -> Result<Value, String> {
    let bad = |what: &str| format!("--{}: {text:?} is no {what}", name.replace('_', "-"));
    match kind {
        Kind::Bool => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(bad("boolean")),
        },
        Kind::Integer => text
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| bad("integer")),
        Kind::Number => serde_json::from_str::<serde_json::Number>(text)
            .map(Value::Number)
            .map_err(|_| bad("number")),
        Kind::Text(_) => Ok(Value::String(text.to_owned())),
        Kind::List(_) | Kind::Json => serde_json::from_str(text).map_err(|_| bad("JSON text")),
    }
}

/// A `&'static str` for clap. Each text is stored one time for the life
/// of the process.
fn intern(text: &str) -> &'static str {
    static TEXTS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut texts = TEXTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = texts.get(text) {
        return found;
    }
    let leaked: &'static str = Box::leak(text.to_owned().into_boxed_str());
    texts.insert(leaked);
    leaked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submit(args: &[&str]) -> Result<ArgMatches, clap::Error> {
        let registry = Registry::standard();
        let commands = Command::new("bembel").subcommands(commands(&registry));
        commands
            .try_get_matches_from(args)
            .map(|m| m.subcommand_matches("commands").cloned().unwrap())
            .map(|m| m.subcommand_matches("submit").cloned().unwrap())
    }

    #[test]
    fn the_tree_is_sound() {
        let registry = Registry::standard();
        Command::new("bembel")
            .subcommands(commands(&registry))
            .debug_assert();
    }

    #[test]
    fn flags_give_the_flat_input() {
        let registry = Registry::standard();
        let op = registry.get("commands.submit").unwrap();
        let matches = submit(&[
            "bembel",
            "commands",
            "submit",
            "--space",
            "cfg",
            "--branch",
            "main",
            "--dry-run",
            "--commands",
            r#"{"op": "record.create"}"#,
        ])
        .unwrap();
        let args = arguments(op, &matches).unwrap();
        assert_eq!(
            Value::Object(args),
            serde_json::json!({"space": "cfg", "branch": "main",
                               "commands": [{"op": "record.create"}], "dry_run": true})
        );
        assert!(submit(&["bembel", "commands", "submit", "--space", "cfg"]).is_err());
    }

    #[test]
    fn a_text_list_keeps_its_commas() {
        let registry = Registry::standard();
        let commands = Command::new("bembel").subcommands(commands(&registry));
        let expression = "ref(self, 'host.device').device.rack";
        let matches = commands
            .try_get_matches_from([
                "bembel",
                "records",
                "get",
                "--space",
                "cfg",
                "--thing",
                "01JF5D2K8M7N6P5Q4R3S2T1V0W",
                "--fields",
                expression,
                "--fields",
                "config/host.fqdn",
            ])
            .unwrap();
        let matches = matches
            .subcommand_matches("records")
            .and_then(|m| m.subcommand_matches("get"))
            .unwrap();
        let op = registry.get("records.get").unwrap();
        let args = arguments(op, matches).unwrap();
        assert_eq!(
            args["fields"],
            serde_json::json!([expression, "config/host.fqdn"])
        );
        // A list of fixed values still splits at commas.
        let matches = Command::new("bembel")
            .subcommands(super::commands(&registry))
            .try_get_matches_from([
                "bembel",
                "tokens",
                "create",
                "--kind",
                "personal",
                "--name",
                "laptop",
                "--scopes",
                "read,write",
            ])
            .unwrap();
        let matches = matches
            .subcommand_matches("tokens")
            .and_then(|m| m.subcommand_matches("create"))
            .unwrap();
        let op = registry.get("tokens.create").unwrap();
        let args = arguments(op, matches).unwrap();
        assert_eq!(args["scopes"], serde_json::json!(["read", "write"]));
    }

    #[test]
    fn a_field_with_the_name_of_a_fixed_flag_gets_the_suffix_id() {
        let registry = Registry::standard();
        let op = registry.get("tokens.revoke").unwrap();
        let matches = Command::new("bembel")
            .subcommands(commands(&registry))
            .try_get_matches_from([
                "bembel",
                "tokens",
                "revoke",
                "--token-id",
                "tok_01JF5C2M8N7P6Q5R4S3T2V1W0X",
                "--token",
                "bmb_pat_1",
            ])
            .unwrap();
        let verb = matches
            .subcommand_matches("tokens")
            .and_then(|m| m.subcommand_matches("revoke"))
            .unwrap();
        let args = arguments(op, verb).unwrap();
        assert_eq!(args["token"], "tok_01JF5C2M8N7P6Q5R4S3T2V1W0X");
        assert_eq!(verb.get_one::<String>(TOKEN).unwrap(), "bmb_pat_1");
    }

    #[test]
    fn interned_texts_are_shared() {
        let a = intern("page_size");
        let b = intern(&String::from("page_size"));
        assert!(std::ptr::eq(a, b));
    }

    #[test]
    fn kinds_of_schemas() {
        let defs = Map::new();
        let k = |v: Value| kind(&v, &defs);
        assert_eq!(
            k(serde_json::json!({"type": ["integer", "null"]})),
            Kind::Integer
        );
        assert_eq!(
            k(serde_json::json!({"anyOf": [{"type": "boolean"}, {"type": "null"}]})),
            Kind::Bool
        );
        assert_eq!(
            k(serde_json::json!({"type": "array", "items": {"type": "string"}})),
            Kind::List(Box::new(Kind::Text(None)))
        );
        assert_eq!(
            k(serde_json::json!({"enum": ["a", "b"]})),
            Kind::Text(Some(vec!["a".into(), "b".into()]))
        );
        assert_eq!(k(serde_json::json!({"type": "object"})), Kind::Json);
    }
}
