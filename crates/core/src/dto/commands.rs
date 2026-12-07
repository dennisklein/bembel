//! Request and answer types of the command, event and hold operations.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::branch::BranchSel;
use crate::event::CloudEvent;
use crate::id::SpaceName;

/// The path of an operation of one space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SpacePath {
    pub space: SpaceName,
}

/// The path of an operation of one branch. `main` names the main branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BranchPath {
    pub space: SpaceName,
    pub branch: BranchSel,
}

/// The query of `events.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventsQuery {
    /// The `seq` of the last event that the client has. Default 0.
    #[serde(default)]
    pub after: i64,
    /// `main`, or a branch id. Default: all branches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchSel>,
    /// Event types, separated by commas. `record.*` names a group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub types: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
}

/// The answer of `events.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventList {
    pub items: Vec<CloudEvent>,
    /// The cursor for the next call.
    pub next_after: i64,
}
