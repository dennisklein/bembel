//! The MCP tool list of the registry: names, input and output schemas. See `design/contract#mcp`.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::openapi::input::{Input, output_schema};
use crate::operation::{Auth, Body, Client, Operation, Response};
use crate::registry::Registry;

/// One MCP tool, in the form of `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub title: String,
    pub description: String,
    pub input_schema: Map<String, Value>,
    pub output_schema: Map<String, Value>,
    pub annotations: Annotations,
}

/// Hints for the client.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotations {
    /// True for a read.
    pub read_only_hint: bool,
    /// False: the tool only adds.
    pub destructive_hint: bool,
    pub open_world_hint: bool,
}

/// True when the entry is an MCP tool: `mcp` in `clients`, a JSON or empty
/// answer, no file body and agent tokens in `auth`.
pub fn is_tool(op: &Operation) -> bool {
    op.has_client(Client::Mcp)
        && op.agents
        && op.auth.contains(&Auth::Agent)
        && !matches!(op.body, Body::Multipart | Body::Stream(_))
        && !matches!(op.response, Response::Bytes(_))
}

/// The tools of the registry, in its order. The list is the same for all
/// actors.
pub fn tools(registry: &Registry) -> Vec<Tool> {
    registry.iter().filter(|op| is_tool(op)).map(tool).collect()
}

/// The tool of one entry.
pub fn tool(op: &Operation) -> Tool {
    let input = Input::of(op);
    let (output, _) = output_schema(op);
    let description = if op.description.is_empty() {
        op.summary.to_owned()
    } else {
        format!("{}\n\n{}", op.summary, op.description)
    };
    let read = op.method == crate::operation::Method::Get;
    Tool {
        name: op.tool_name(),
        title: op.summary.trim_end_matches('.').to_owned(),
        description,
        input_schema: input.schema,
        output_schema: output,
        annotations: Annotations {
            read_only_hint: read,
            destructive_hint: matches!(op.method, crate::operation::Method::Delete),
            open_world_hint: false,
        },
    }
}

/// The entry of a tool name.
pub fn operation_of<'a>(registry: &'a Registry, tool: &str) -> Option<&'a Operation> {
    registry
        .iter()
        .find(|op| is_tool(op) && op.tool_name() == tool)
}

/// True when a tool name has the allowed form `^[a-zA-Z0-9_-]{1,64}$`.
pub fn is_tool_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_tools_have_good_names() {
        let registry = Registry::standard();
        let tools = tools(&registry);
        assert!(!tools.is_empty());
        let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.iter().all(|n| is_tool_name(n)));
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), tools.len());
        for tool in &tools {
            assert_eq!(tool.input_schema["type"], "object");
            assert_eq!(tool.output_schema["type"], "object");
            assert!(operation_of(&registry, &tool.name).is_some());
        }
        assert!(!is_tool_name(""));
        assert!(!is_tool_name("records.get"));
    }
}
