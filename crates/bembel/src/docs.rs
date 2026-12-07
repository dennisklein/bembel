//! The generated parts of the reference pages. The CLI page comes from the
//! command tree, the operation rows of the API page from the registry, the
//! defaults of `bembel.yaml` from the config struct, the metrics table from
//! the metrics of the server and the Helm values from the chart. Each test
//! compares a page with the code.
//! With `BEMBEL_DOCS_WRITE=1` the tests write the pages instead
//! (`mise run docs:gen`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Arg, ArgAction, Command};
use serde_json::{Map, Value};

use bembel_contract::openapi::input::{Input, Location};
use bembel_contract::{Client, Idempotency, Registry};
use bembel_core::{Code, Config, Problem};

use crate::cmd::Failure;

/// The variable that makes the tests write the pages.
const WRITE: &str = "BEMBEL_DOCS_WRITE";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn reference(name: &str) -> PathBuf {
    repo().join("docs/src/content/docs/reference").join(name)
}

/// Compares the page with the text, or writes the text when `WRITE` is set.
fn check(path: &Path, text: &str) {
    if std::env::var_os(WRITE).is_some() {
        std::fs::write(path, text).expect("write the page");
        return;
    }
    let current = std::fs::read_to_string(path).unwrap_or_default();
    if current != text {
        let line = current
            .lines()
            .zip(text.lines())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| current.lines().count().min(text.lines().count()));
        panic!(
            "{} differs from the code at line {}: run `mise run docs:gen`",
            path.strip_prefix(repo()).unwrap_or(path).display(),
            line + 1
        );
    }
}

/// Puts the body between the markers `<!-- generated: id -->` and
/// `<!-- end: id -->` of the page.
fn splice(page: &str, id: &str, body: &str) -> String {
    let begin = format!("<!-- generated: {id} -->\n");
    let end = format!("<!-- end: {id} -->");
    let start = page.find(&begin).expect("begin marker") + begin.len();
    let stop = page.find(&end).expect("end marker");
    format!("{}{body}{}", &page[..start], &page[stop..])
}

/// Escapes text for Markdown outside code spans: `<` and `>` become
/// entities. In a table cell `|` is escaped too.
fn escape(text: &str, cell: bool) -> String {
    let mut out = String::new();
    let mut code = false;
    for c in text.chars() {
        match c {
            '`' => {
                code = !code;
                out.push(c);
            }
            '|' if cell => out.push_str("\\|"),
            '<' if !code => out.push_str("&lt;"),
            '>' if !code => out.push_str("&gt;"),
            '\n' if cell => out.push(' '),
            _ => out.push(c),
        }
    }
    out
}

/// The text as one or more sentences: trimmed, with a final full stop.
fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() || text.ends_with(['.', ':', '?', '!']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

// ---------------------------------------------------------------------------
// CLI

const CLI_HEAD: &str = r#"---
title: CLI
description: All commands and flags of the bembel binary, with the exit codes.
sidebar:
  order: 2
tableOfContents:
  maxHeadingLevel: 2
---

<!-- This page is generated from the command tree. Run `mise run docs:gen` after a change. -->

The binary `bembel` holds the server, the migrations, the helpers of the operator and a client for each operation of the [API](/bembel/reference/api/). The [contract](/bembel/design/contract/#cli) gives the rules of the CLI. Use [`bembel login`](#bembel-login) or a token to call the API.

"#;

/// The global flags that each API verb has. They are listed one time.
const COMMON: &[&str] = &["json", "file", "output", "url", "token"];

fn visible(command: &Command) -> impl Iterator<Item = &Command> {
    command
        .get_subcommands()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help")
}

fn about(command: &Command) -> String {
    command
        .get_long_about()
        .or(command.get_about())
        .map(ToString::to_string)
        .unwrap_or_default()
}

fn short_about(command: &Command) -> String {
    command
        .get_about()
        .map(ToString::to_string)
        .unwrap_or_default()
}

fn usage(command: &Command) -> String {
    let usage = command.clone().render_usage().to_string();
    usage.trim_start_matches("Usage: ").trim().to_owned()
}

fn arg_label(arg: &Arg) -> String {
    let names: Vec<String> = match arg.get_value_names() {
        Some(names) => names.iter().map(|n| format!("<{n}>")).collect(),
        None => vec![format!("<{}>", arg.get_id().as_str().to_uppercase())],
    };
    let many = matches!(arg.get_action(), ArgAction::Append);
    let optional = arg.get_num_args().is_some_and(|n| n.min_values() == 0);
    let takes = arg.get_action().takes_values();
    let mut label = String::new();
    if arg.is_positional() {
        label.push_str(&names.join(" "));
    } else {
        if let Some(short) = arg.get_short() {
            let _ = write!(label, "-{short}, ");
        }
        let _ = write!(label, "--{}", arg.get_long().unwrap_or_default());
        if takes {
            let value = names.join(" ");
            if optional {
                let _ = write!(label, " [{value}]");
            } else {
                let _ = write!(label, " {value}");
            }
        }
    }
    if many {
        label.push_str("...");
    }
    label
}

fn arg_meaning(arg: &Arg) -> String {
    let mut parts = Vec::new();
    let help = arg
        .get_long_help()
        .or(arg.get_help())
        .map(ToString::to_string)
        .unwrap_or_default();
    if !help.trim().is_empty() {
        parts.push(sentence(&help));
    }
    if arg.is_required_set() {
        parts.push("Required.".to_owned());
    }
    if arg.get_action().takes_values() {
        let values: Vec<String> = arg
            .get_possible_values()
            .iter()
            .filter(|v| !v.is_hide_set())
            .map(|v| format!("`{}`", v.get_name()))
            .collect();
        if !values.is_empty() {
            parts.push(format!("Values: {}.", values.join(", ")));
        }
        let defaults: Vec<String> = arg
            .get_default_values()
            .iter()
            .map(|v| format!("`{}`", v.to_string_lossy()))
            .collect();
        if !defaults.is_empty() {
            parts.push(format!("Default: {}.", defaults.join(", ")));
        }
    }
    if let Some(env) = arg.get_env() {
        parts.push(format!("Environment: `{}`.", env.to_string_lossy()));
    }
    let text = parts.join(" ");
    if text.is_empty() {
        "—".to_owned()
    } else {
        escape(&text, true)
    }
}

/// True for the flags `--help` and `--version`, and for a global flag that
/// the parent holds.
fn skip(arg: &Arg, parent: Option<&Command>) -> bool {
    if arg.is_hide_set() || matches!(arg.get_id().as_str(), "help" | "version") {
        return true;
    }
    arg.is_global_set()
        && parent.is_some_and(|p| p.get_arguments().any(|a| a.get_id() == arg.get_id()))
}

/// True for a fixed flag of an API verb with its usual help.
fn is_common(arg: &Arg, common: &[Arg]) -> bool {
    common.iter().any(|c| {
        c.get_id() == arg.get_id()
            && c.get_help().map(|h| h.to_string()) == arg.get_help().map(|h| h.to_string())
    })
}

/// The operation of an API verb from its after help: `Operation <name>:
/// <method> <path>`.
fn operation(command: &Command) -> Option<(String, String)> {
    let text = command.get_after_help()?.to_string();
    let rest = text.strip_prefix("Operation ")?;
    let (name, route) = rest.split_once(": ")?;
    Some((name.to_owned(), route.to_owned()))
}

fn command_section(
    out: &mut String,
    command: &Command,
    parent: Option<&Command>,
    level: usize,
    common: &[Arg],
) {
    let name = command
        .get_bin_name()
        .unwrap_or(command.get_name())
        .to_owned();
    let _ = writeln!(out, "{} {name}\n", "#".repeat(level.min(4)));
    for paragraph in about(command).split("\n\n") {
        let _ = writeln!(out, "{}\n", escape(&sentence(paragraph), false));
    }
    let subcommands: Vec<&Command> = visible(command).collect();
    let args: Vec<&Arg> = command
        .get_arguments()
        .filter(|a| !skip(a, parent))
        .collect();
    let own: Vec<&Arg> = args
        .iter()
        .copied()
        .filter(|a| !is_common(a, common))
        .collect();
    let shared: Vec<String> = args
        .iter()
        .filter(|a| is_common(a, common))
        .map(|a| format!("`--{}`", a.get_long().unwrap_or_default()))
        .collect();
    if subcommands.is_empty() || !own.is_empty() {
        let _ = writeln!(out, "```text\n{}\n```\n", usage(command));
    }
    if let Some((op, route)) = operation(command) {
        let _ = writeln!(out, "Operation `{op}`: `{route}`.\n");
    }
    if !own.is_empty() {
        let what = if subcommands.is_empty() {
            "Flag"
        } else {
            "Flag (all subcommands)"
        };
        let _ = writeln!(out, "| {what} | Meaning |\n|---|---|");
        for arg in &own {
            let _ = writeln!(
                out,
                "| `{}` | {} |",
                arg_label(arg).replace('|', "\\|"),
                arg_meaning(arg)
            );
        }
        out.push('\n');
    }
    if !shared.is_empty() {
        let _ = writeln!(
            out,
            "[Common flags](#common-flags): {}.\n",
            shared.join(", ")
        );
    }
    for sub in subcommands {
        command_section(out, sub, Some(command), level + 1, common);
    }
}

/// The fixed flags of the API verbs, from the first verb that has them.
fn common_args(root: &Command) -> Vec<Arg> {
    for group in visible(root) {
        for verb in visible(group) {
            if verb.get_after_help().is_none() {
                continue;
            }
            let found: Vec<Arg> = COMMON
                .iter()
                .filter_map(|id| verb.get_arguments().find(|a| a.get_id() == *id).cloned())
                .collect();
            if found.len() == COMMON.len() {
                return found;
            }
        }
    }
    Vec::new()
}

/// The exit codes: each status of a problem with its code.
fn exit_codes() -> String {
    let mut rows = vec![
        (0u8, "The command worked.".to_owned()),
        (
            Failure::usage("").code,
            "Usage error: a bad flag, a bad configuration or a bad file.".to_owned(),
        ),
    ];
    for code in [
        Code::AuthRequired,
        Code::PermissionDenied,
        Code::NotFound,
        Code::KeyTaken,
    ] {
        let problem = Problem::new(code);
        rows.push((
            Failure::from(&problem).code,
            format!("The server answers `{}`.", problem.status),
        ));
    }
    rows.push((
        Failure::from(&Problem::new(Code::ValidationFailed)).code,
        "Any other failure.".to_owned(),
    ));
    rows.sort_by_key(|(code, _)| *code);
    let mut out = String::from("| Code | Meaning |\n|---|---|\n");
    for (code, meaning) in rows {
        let _ = writeln!(out, "| `{code}` | {meaning} |");
    }
    out
}

fn cli_page() -> String {
    let mut root = crate::cli::command(&Registry::standard());
    root.build();
    let mut out = String::from(CLI_HEAD);
    out.push_str("## Commands\n\n| Command | Purpose |\n|---|---|\n");
    for sub in visible(&root) {
        let name = sub.get_bin_name().unwrap_or(sub.get_name());
        let _ = writeln!(
            out,
            "| [`{name}`](#{}) | {} |",
            name.replace(' ', "-"),
            escape(&sentence(&short_about(sub)), true)
        );
    }
    out.push_str("\n## Exit codes\n\n");
    out.push_str(&exit_codes());
    let common = common_args(&root);
    out.push_str(
        "\n## Common flags\n\nEach verb of an API group has these flags. \
         Flags of a verb go over the body of `--json` or `--file`.\n\n\
         | Flag | Meaning |\n|---|---|\n",
    );
    for arg in &common {
        let _ = writeln!(out, "| `{}` | {} |", arg_label(arg), arg_meaning(arg));
    }
    out.push('\n');
    for sub in visible(&root) {
        command_section(&mut out, sub, Some(&root), 2, &common);
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

// ---------------------------------------------------------------------------
// Configuration

/// The keys of the config struct with their defaults, as dotted paths.
fn flatten(value: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, child) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(child, &path, out);
            }
        }
        _ => out.push((prefix.to_owned(), value.clone())),
    }
}

/// A duration in its largest exact unit: `365d`, `2m`, `50ms`.
fn compact_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    for (unit, size) in [
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
    ] {
        if ms > 0 && ms.is_multiple_of(size) {
            return format!("{}{unit}", ms / size);
        }
    }
    format!("{ms}ms")
}

fn config_defaults() -> String {
    let yaml = bembel_core::yaml::to_string(&Config::default()).expect("YAML");
    let mut out = String::from("```yaml\n# bembel.yaml with all defaults\n");
    for line in yaml.lines() {
        let duration = line
            .split_once(": ")
            .filter(|(_, v)| v.chars().any(|c| c.is_ascii_alphabetic()))
            .and_then(|(k, v)| Some((k, bembel_core::time::parse_duration(v).ok()?)));
        match duration {
            Some((key, duration)) => {
                let _ = writeln!(out, "{key}: {}", compact_duration(duration));
            }
            None => {
                let _ = writeln!(out, "{line}");
            }
        }
    }
    out.push_str("```\n");
    out
}

/// The keys in the first column of the tables of the page, each with the
/// text of the second column.
fn table_keys(page: &str) -> Vec<(String, String)> {
    page.lines()
        .filter_map(|line| {
            let cells: Vec<&str> = line.split(" | ").collect();
            let key = cells.first()?.strip_prefix("| `")?.split('`').next()?;
            let default = cells.get(1)?.trim();
            Some((key.to_owned(), default.to_owned()))
        })
        .collect()
}

/// True when the text of a table cell shows the default value.
fn same_default(cell: &str, value: &Value) -> bool {
    let Some(text) = cell.strip_prefix('`').and_then(|c| c.strip_suffix('`')) else {
        // `none` or a word: an empty default.
        return match value {
            Value::String(s) => s.is_empty(),
            Value::Number(n) => n.as_u64() == Some(0),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        };
    };
    match value {
        Value::String(s) if s == text => true,
        Value::String(s) => match (
            bembel_core::time::parse_duration(s),
            bembel_core::time::parse_duration(text),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        },
        Value::Array(list) => {
            let items: Vec<String> = list.iter().map(text_of).collect();
            format!("[{}]", items.join(", ")) == text
        }
        other => serde_json::from_str::<Value>(text).ok().as_ref() == Some(other),
    }
}

/// The metrics table: each metric of the server with type, labels and
/// meaning.
fn metrics_table() -> String {
    let mut out = String::from("| Metric | Type | Labels | Meaning |\n|---|---|---|---|\n");
    for about in bembel_server::metrics::about() {
        let labels: Vec<String> = about.labels.iter().map(|l| format!("`{l}`")).collect();
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} |",
            about.name,
            about.kind,
            labels.join(", "),
            escape(&sentence(about.help), true)
        );
    }
    out
}

// ---------------------------------------------------------------------------
// API

/// The header of each operation table of the API page.
const OPS_HEADER: &str = "| Operation | Method and path | Input | Output | Access | Key |";

/// The `Key` word of an idempotency rule.
fn key_word(rule: Idempotency) -> &'static str {
    match rule {
        Idempotency::Required => "required",
        Idempotency::Optional => "optional",
        Idempotency::None => "none",
    }
}

/// The API page with the registry columns of each operation row written
/// from the registry: the name with `†` for an entry that is closed to
/// agents, the method and path, and the key rule. The input, output and
/// access cells stay as written; a key cell keeps a note after `;`. A row
/// without a registry entry must say `(Later)`, or its section must have
/// the aside `:::note[Later]`. The faults are the rows
/// that disagree with the registry in a way that only a person can fix.
fn api_page(page: &str, registry: &Registry) -> (String, Vec<String>) {
    let mut faults = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    let mut out = String::new();
    let mut in_table = false;
    // A section with the aside `:::note[Later]` holds only later rows.
    let mut later = false;
    for line in page.lines() {
        if line.starts_with("## ") {
            later = false;
        } else if line.starts_with(":::note[Later]") {
            later = true;
        }
        if line == OPS_HEADER {
            in_table = true;
        } else if !line.starts_with('|') {
            in_table = false;
        }
        let row = in_table && line.starts_with("| `");
        let Some(row) = row.then(|| api_row(line, later, registry, &mut seen, &mut faults)) else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        out.push_str(&row);
        out.push('\n');
    }
    for op in registry.for_client(Client::Rest) {
        if !seen.contains(&op.name) {
            faults.push(format!("{}: no row on the page", op.name));
        }
    }
    (out, faults)
}

/// One operation row of the API page, written again from the registry.
fn api_row<'r>(
    line: &str,
    later_section: bool,
    registry: &'r Registry,
    seen: &mut Vec<&'r str>,
    faults: &mut Vec<String>,
) -> String {
    let cells: Vec<&str> = line
        .trim_start_matches("| ")
        .trim_end_matches(" |")
        .split(" | ")
        .collect();
    let name = cells[0].split('`').nth(1).unwrap_or_default();
    let later = later_section || cells[0].contains("(Later)");
    let Some(op) = registry.for_client(Client::Rest).find(|op| op.name == name) else {
        if !later {
            faults.push(format!("{name}: no registry entry and no (Later) mark"));
        }
        return line.to_owned();
    };
    if later {
        faults.push(format!("{name}: in the registry, but marked (Later)"));
    }
    if cells.len() != 6 {
        faults.push(format!("{name}: the row has {} cells, not 6", cells.len()));
        return line.to_owned();
    }
    if seen.contains(&op.name) {
        faults.push(format!("{name}: more than one row"));
    }
    seen.push(op.name);
    let (input, access) = (cells[2], cells[4]);
    if access.contains("session only") != op.session_only() {
        faults.push(format!(
            "{name}: the access cell must say `session only` exactly when the entry takes only sessions"
        ));
    }
    for field in Input::of(op).fields {
        if field.location != Location::Query {
            continue;
        }
        let shown = match field.name.as_str() {
            "page_size" | "page_token" => {
                input.contains("page") || input.contains(&format!("`{}`", field.name))
            }
            other => input.contains(&format!("`{other}`")),
        };
        if !shown {
            faults.push(format!(
                "{name}: the input cell lacks the query parameter `{}`",
                field.name
            ));
        }
    }
    let dagger = if op.agents { "" } else { " †" };
    let note = cells[5].split_once(';').map(|(_, n)| n).unwrap_or_default();
    let key = match note {
        "" => key_word(op.idempotency).to_owned(),
        note => format!("{};{note}", key_word(op.idempotency)),
    };
    format!(
        "| `{name}`{dagger} | `{} /v1{}` | {} | {} | {} | {key} |",
        op.method.as_str(),
        op.route,
        cells[2],
        cells[3],
        cells[4]
    )
}

// ---------------------------------------------------------------------------
// Helm values

/// The comment block above each key of `values.yaml`, by dotted path. An
/// indented comment line is an example and ends the text.
fn values_comments(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut comment: Vec<String> = Vec::new();
    let mut example = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some(rest) = trimmed.strip_prefix('#') {
            if rest.starts_with("   ") {
                example = true;
            } else if !example {
                comment.push(rest.trim().to_owned());
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('-') {
            comment.clear();
            example = false;
            continue;
        }
        let Some((key, _)) = trimmed.split_once(':') else {
            continue;
        };
        while stack.last().is_some_and(|(i, _)| *i >= indent) {
            stack.pop();
        }
        let mut path: Vec<&str> = stack.iter().map(|(_, k)| k.as_str()).collect();
        path.push(key);
        if !comment.is_empty() {
            let mut text = comment.join(" ");
            if let Some(cut) = text.strip_suffix(" Example:") {
                text = cut.to_owned();
            }
            out.push((path.join("."), text));
        }
        stack.push((indent, key.to_owned()));
        comment.clear();
        example = false;
    }
    out
}

fn schema_type(node: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(values) = node["enum"].as_array() {
        let values: Vec<String> = values.iter().map(|v| format!("`{}`", text_of(v))).collect();
        parts.push(format!("one of {}", values.join(", ")));
    } else if let Some(value) = node.get("const") {
        parts.push(format!("always `{}`", text_of(value)));
    } else {
        match &node["type"] {
            Value::String(t) => parts.push(t.clone()),
            Value::Array(list) => parts.push(
                list.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" or "),
            ),
            _ => {}
        }
    }
    if let Some(pattern) = node["pattern"].as_str() {
        parts.push(format!("pattern `{pattern}`"));
    }
    if let Some(pattern) = node["propertyNames"]["pattern"].as_str() {
        parts.push(format!("names `{pattern}`"));
    }
    if node["minLength"].as_u64() == Some(1) {
        parts.push("not empty".to_owned());
    }
    match (node["minimum"].as_i64(), node["maximum"].as_i64()) {
        (Some(min), Some(max)) => parts.push(format!("{min} to {max}")),
        (Some(min), None) => parts.push(format!("at least {min}")),
        (None, Some(max)) => parts.push(format!("at most {max}")),
        _ => {}
    }
    parts.join(", ")
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn helm_default(value: Option<&Value>) -> String {
    match value {
        None => "—".to_owned(),
        Some(Value::Null) => "`null`".to_owned(),
        Some(Value::Object(map)) if !map.is_empty() => "see `values.yaml`".to_owned(),
        Some(Value::Array(list)) if !list.is_empty() => "see `values.yaml`".to_owned(),
        Some(Value::String(s)) if s.is_empty() => "`\"\"`".to_owned(),
        Some(other) => format!("`{}`", text_of(other)),
    }
}

fn helm_rows(
    node: &Value,
    path: &str,
    required: bool,
    values: &Value,
    comments: &[(String, String)],
    out: &mut String,
) {
    let props = node["properties"].as_object();
    let is_parent = props.is_some_and(|p| !p.is_empty());
    if !path.is_empty() {
        let pointer = format!("/{}", path.replace('.', "/"));
        let mut meaning: Vec<String> = Vec::new();
        if let Some(text) = node["description"].as_str() {
            meaning.push(sentence(text));
        } else if let Some((_, text)) = comments.iter().find(|(p, _)| p == path) {
            meaning.push(sentence(text));
        }
        if required {
            meaning.push("Required.".to_owned());
        }
        let default = if is_parent {
            "—".to_owned()
        } else {
            helm_default(values.pointer(&pointer))
        };
        let meaning = if meaning.is_empty() {
            "—".to_owned()
        } else {
            escape(&meaning.join(" "), true)
        };
        let _ = writeln!(
            out,
            "| `{path}` | {} | {default} | {meaning} |",
            escape(&schema_type(node), true)
        );
    }
    let empty = Map::new();
    let required_keys: Vec<&str> = node["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    for (key, child) in props.unwrap_or(&empty) {
        if key == "global" {
            continue;
        }
        let child_path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        let child_required = required_keys.contains(&key.as_str());
        helm_rows(child, &child_path, child_required, values, comments, out);
    }
}

fn helm_table() -> String {
    let chart = repo().join("deploy/helm/bembel");
    let text = std::fs::read_to_string(chart.join("values.yaml")).expect("values.yaml");
    let values: Value = bembel_core::yaml::from_str(&text).expect("values.yaml is YAML");
    let schema: Value = serde_json::from_str(
        &std::fs::read_to_string(chart.join("values.schema.json")).expect("schema"),
    )
    .expect("schema is JSON");
    let comments = values_comments(&text);
    let mut out = String::from("| Value | Type | Default | Meaning |\n|---|---|---|---|\n");
    helm_rows(&schema, "", false, &values, &comments, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_page_follows_the_command_tree() {
        check(&reference("cli.md"), &format!("{}\n", cli_page()));
    }

    #[test]
    fn the_api_page_follows_the_registry() {
        let path = reference("api.md");
        let page = std::fs::read_to_string(&path).expect("api.md");
        let (page, faults) = api_page(&page, &Registry::standard());
        assert!(faults.is_empty(), "api.md:\n{}", faults.join("\n"));
        check(&path, &page);
    }

    #[test]
    fn api_rows_follow_their_entries() {
        let registry = Registry::standard();
        let page = format!(
            "{OPS_HEADER}\n|---|---|---|---|---|---|\n\
             | `records.get` † | `GET /v1/x` | `context` | Record | `space.read` | required; a note |\n\
             | `records.fly` | `GET /v1/fly` | — | — | `space.read` | none |\n\
             | `records.walk` (Later) | `GET /v1/walk` | — | — | `space.read` | none |\n\
             \n## Later\n\n:::note[Later]\nLater.\n:::\n\n{OPS_HEADER}\n|---|---|---|---|---|---|\n\
             | `records.run` | `GET /v1/run` | — | — | `space.read` | none |\n"
        );
        let (out, faults) = api_page(&page, &registry);
        let row = out.lines().nth(2).expect("row");
        assert!(
            row.starts_with("| `records.get` | `GET /v1/spaces/{space}/records/{thing}` |"),
            "{row}"
        );
        assert!(row.ends_with("| none; a note |"), "{row}");
        assert!(out.contains("| `records.walk` (Later) |"));
        let has = |text: &str| faults.iter().any(|f| f.contains(text));
        assert!(has("records.fly: no registry entry"), "{faults:?}");
        assert!(has(
            "records.get: the input cell lacks the query parameter `as_of`"
        ));
        assert!(has("records.query: no row on the page"));
        assert!(!has("records.walk") && !has("records.run"));
    }

    #[test]
    fn the_config_page_follows_the_config_struct() {
        let path = reference("config.md");
        let page = std::fs::read_to_string(&path).expect("config.md");
        let page = splice(&page, "defaults", &config_defaults());
        let page = splice(&page, "metrics", &metrics_table());
        let mut keys = Vec::new();
        flatten(
            &serde_json::to_value(Config::default()).expect("JSON"),
            "",
            &mut keys,
        );
        for (key, cell) in table_keys(&page) {
            if key.starts_with("bembel_") {
                continue;
            }
            let found = keys.iter().find(|(k, _)| *k == key);
            let (_, value) =
                found.unwrap_or_else(|| panic!("config.md names `{key}`: no such key"));
            assert!(
                same_default(&cell, value),
                "config.md: `{key}` has the default {value}, the page says {cell}"
            );
        }
        check(&path, &page);
    }

    #[test]
    fn the_helm_page_follows_the_chart() {
        let path = reference("helm.md");
        let page = std::fs::read_to_string(&path).expect("helm.md");
        check(&path, &splice(&page, "values", &helm_table()));
    }

    #[test]
    fn escape_keeps_code_spans() {
        assert_eq!(escape("a <b> `<c>` |", true), "a &lt;b&gt; `<c>` \\|");
        assert_eq!(sentence("Run the server"), "Run the server.");
        assert_eq!(sentence("Done."), "Done.");
        assert_eq!(compact_duration(Duration::from_secs(365 * 86_400)), "365d");
        assert_eq!(compact_duration(Duration::from_secs(120)), "2m");
        assert_eq!(compact_duration(Duration::from_millis(50)), "50ms");
    }

    #[test]
    fn comments_of_values_follow_the_keys() {
        let text = "# Top.\na:\n  # Inner\n  # text.\n  b: 1\n# Ex. Example:\n#   x: 1\nc: {}\n";
        let found = values_comments(text);
        assert_eq!(
            found,
            [
                ("a".to_owned(), "Top.".to_owned()),
                ("a.b".to_owned(), "Inner text.".to_owned()),
                ("c".to_owned(), "Ex.".to_owned()),
            ]
        );
    }
}
