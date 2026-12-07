//! The registry: all entries, with the checks that hold for the set.

use std::collections::BTreeMap;

use crate::groups;
use crate::operation::{Body, Client, Header, Idempotency, Method, Operation};
use crate::ops;

/// The most entries with `mcp` in `clients`.
pub const MCP_TOOLS_MAX: usize = bembel_core::limits::MCP_TOOLS_MAX;

/// All operations of the contract, in a fixed order.
#[derive(Debug, Clone)]
pub struct Registry {
    operations: Vec<Operation>,
}

impl Registry {
    /// The registry of the binary.
    pub fn standard() -> Self {
        Self::of(ops::all())
    }

    pub fn of(operations: Vec<Operation>) -> Self {
        Self { operations }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Operation> {
        self.operations.iter()
    }

    pub fn len(&self) -> usize {
        self.operations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Operation> {
        self.operations.iter().find(|op| op.name == name)
    }

    /// The entries of one generator, in the fixed order.
    pub fn for_client(&self, client: Client) -> impl Iterator<Item = &Operation> {
        self.operations
            .iter()
            .filter(move |op| op.has_client(client))
    }

    /// The faults of the set. An empty list means the registry is sound.
    pub fn faults(&self) -> Vec<String> {
        let mut faults = Vec::new();
        let mut names = BTreeMap::new();
        let mut routes = BTreeMap::new();
        for op in &self.operations {
            let mut fault = |text: &str| faults.push(format!("{}: {text}", op.name));
            if !is_name(op.name) {
                fault("the name is not group.verb");
            }
            if names.insert(op.name, ()).is_some() {
                fault("the name is not unique");
            }
            if routes
                .insert((op.method.as_str(), shape(op.route)), ())
                .is_some()
            {
                fault("the method and route are not unique");
            }
            if !op.route.starts_with('/') || op.route.ends_with('/') {
                fault("the route must start with / and not end with /");
            }
            if op.path.is_some() == op.path_params().is_empty() {
                fault("the path type and the route parameters do not agree");
            }
            let has_body = !matches!(op.body, Body::None);
            if has_body && matches!(op.method, Method::Get | Method::Delete) {
                fault("a GET or DELETE has no body");
            }
            let key_header = op.headers.contains(&Header::IdempotencyKey);
            if key_header != (op.idempotency != Idempotency::None) {
                fault("the Idempotency-Key header and the key rule do not agree");
            }
            if op.idempotency != Idempotency::None && op.method == Method::Get {
                fault("a GET takes no idempotency key");
            }
            if op.auth.is_empty() || op.clients.is_empty() {
                fault("no authenticator or no generator");
            }
            if op.has_client(Client::Mcp) && !op.agents {
                fault("an MCP tool must be open to agents");
            }
            if op.summary.is_empty() {
                fault("no summary");
            }
            if groups::about(op.group()).is_none() {
                fault("the group has no purpose line");
            }
        }
        if self.for_client(Client::Mcp).count() > MCP_TOOLS_MAX {
            faults.push(format!("more than {MCP_TOOLS_MAX} MCP tools"));
        }
        faults
    }
}

fn is_name(name: &str) -> bool {
    let ok = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    name.split_once('.').is_some_and(|(g, v)| ok(g) && ok(v))
}

/// The route with parameter names removed: two routes with the same shape
/// collide in the router.
fn shape(route: &str) -> String {
    route
        .split('/')
        .map(|s| if s.starts_with('{') { "{}" } else { s })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::{Access, From, Response, schema_of};
    use bembel_core::{Permission, Record};

    fn entry() -> Operation {
        Operation {
            path: Some(schema_of::<serde_json::Value>),
            summary: "Read one record.",
            ..Operation::new(
                "records.get",
                Method::Get,
                "/spaces/{space}/records/{thing}",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Record>),
            )
        }
    }

    #[test]
    fn the_standard_registry_is_sound() {
        let registry = Registry::standard();
        assert_eq!(registry.faults(), Vec::<String>::new());
    }

    #[test]
    fn entry_names_and_parameters() {
        let op = entry();
        assert_eq!((op.group(), op.verb()), ("records", "get"));
        assert_eq!(op.path_params(), ["space", "thing"]);
        assert_eq!(op.tool_name(), "records_get");
        assert!(!op.session_only());
        assert!(Registry::of(vec![op]).faults().is_empty());
    }

    #[test]
    fn faults_of_a_bad_set() {
        let twin = Operation {
            route: "/spaces/{s}/records/{t}",
            ..entry()
        };
        let keyed = Operation {
            name: "records.touch",
            idempotency: Idempotency::Required,
            ..entry()
        };
        let faults = Registry::of(vec![entry(), twin, keyed]).faults();
        assert!(faults.iter().any(|f| f.contains("name is not unique")));
        assert!(faults.iter().any(|f| f.contains("route are not unique")));
        assert!(faults.iter().any(|f| f.contains("Idempotency-Key")));
    }
}
