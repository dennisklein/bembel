//! Request and answer types of the command, event and hold operations.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::branch::{BranchSel, HoldState};
use crate::command::PoolSize;
use crate::event::CloudEvent;
use crate::id::{ChangeSetId, HoldId, PoolRef, SpaceName};
use crate::time::Timestamp;

/// The path of an operation of one space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SpacePath {
    /// The name of the space.
    pub space: SpaceName,
}

/// The path of an operation of one branch. `main` names the main branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BranchPath {
    /// The name of the space.
    pub space: SpaceName,
    /// `main`, or a branch id.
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
    /// The items on one page: 100 by default, at most 1000.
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

/// The path of an operation of one hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HoldPath {
    /// The name of the space.
    pub space: SpaceName,
    /// The id of the hold.
    pub hold: HoldId,
}

/// The body of `holds.create`: a span of a pool for a change set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldCreate {
    /// `thing#name` of the pool. The thing is a thing id.
    pub pool: PoolRef,
    /// The size of the span: a count, or a pack form such as `"/26"`.
    /// Give `size` or `span`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<PoolSize>,
    /// The exact span, in the form of the pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Value>,
    /// The change set that the hold is for.
    pub change_set: ChangeSetId,
    /// Default: now plus 14 days. At most now plus 90 days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

/// The body of `holds.extend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldExtend {
    /// At most now plus 90 days.
    pub expires_at: Timestamp,
}

/// The query of `holds.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldsQuery {
    /// Only the holds of this change set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_set: Option<ChangeSetId>,
    /// Only holds in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<HoldState>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_bodies() {
        let body: HoldCreate = serde_json::from_value(serde_json::json!({
            "pool": "dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W#front",
            "size": 2,
            "change_set": "cs_01JF4A7T5K8M2Q9W4X6Y1B0C3D"
        }))
        .unwrap();
        assert_eq!(body.pool.name, "front");
        assert_eq!(body.size, Some(PoolSize::Count(2)));
        let query: HoldsQuery =
            serde_json::from_value(serde_json::json!({"state": "active"})).unwrap();
        assert_eq!(query.state, Some(HoldState::Active));
        let bad = serde_json::json!({"expires_at": "2030-01-02T00:00:00Z", "span": 3});
        assert!(serde_json::from_value::<HoldExtend>(bad).is_err());
    }
}
