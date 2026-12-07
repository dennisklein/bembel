//! Request and answer types of the branch, review, join and change set
//! operations. See `reference/api#branches-and-joins` and
//! `reference/api#change-sets-and-holds`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::branch::{BranchState, ChangeSetState, Visibility};
use crate::id::{BranchId, ChangeSetId, SpaceName};
use crate::record::FindingKey;

/// The body of `branches.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BranchCreate {
    /// `^[a-z0-9][a-z0-9._/-]{0,63}$`, unique in the space.
    pub name: String,
    /// Default `space`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    /// The change set that the branch joins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_set: Option<ChangeSetId>,
}

/// The path of `branches.get-by-id`: a branch id without its space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BranchIdPath {
    pub branch: BranchId,
}

/// The only author filter of `branches.list`: the actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum AuthorFilter {
    #[serde(rename = "me")]
    Me,
}

/// The query of `branches.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BranchesQuery {
    /// Only branches in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<BranchState>,
    /// `me`: only the branches of the actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<AuthorFilter>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// The body of `branches.evidence-add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceAdd {
    /// A short title of the evidence.
    pub title: String,
    /// `text/plain`, `application/json` or `text/uri-list`.
    pub media: String,
    /// At most 1 MiB.
    pub body: String,
}

/// The body of `branches.request-review`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewRequest {
    /// A note for the reviewers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The body of `branches.close`, `branches.reject` and `change-sets.stop`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reason {
    /// The reason for the close, the reject or the stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The body of `branches.approve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApproveRequest {
    /// The hash of the forecast that the approval binds to.
    pub forecast_hash: String,
    /// The new warnings of the forecast that the approver accepts. Each
    /// new warning must be in the list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<FindingKey>,
    /// A note of the approver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The body of `branches.join`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JoinRequest {
    /// The approved hash. Under the policy `owner` on a branch without an
    /// approval: the hash of the forecast to approve and join.
    pub forecast_hash: String,
}

/// The path of a change set operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangeSetPath {
    /// The id of the change set.
    pub cs: ChangeSetId,
}

/// The body of `change-sets.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeSetCreate {
    /// A short title of the change set.
    pub title: String,
    /// A link, for example to the issue that opened the change set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<String>,
    /// The spaces that get a new branch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<SpaceName>,
    /// Open branches that join the set. At most one branch per space.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<BranchId>,
}

/// The query of `change-sets.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeSetsQuery {
    /// Only change sets in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ChangeSetState>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// The body of `change-sets.add-space`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeSetAddSpace {
    /// The space that gets a new branch in the change set.
    pub space: SpaceName,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bodies_refuse_unknown_members() {
        let create: BranchCreate =
            serde_json::from_value(json!({"name": "dns/fix-1", "visibility": "private"})).unwrap();
        assert_eq!(create.visibility, Some(Visibility::Private));
        assert!(serde_json::from_value::<BranchCreate>(json!({"name": "a", "x": 1})).is_err());
        let approve: ApproveRequest = serde_json::from_value(json!({
            "forecast_hash": "ab",
            "accept": [{"thing": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D", "rule": "config/ok@1"}]
        }))
        .unwrap();
        assert_eq!(approve.accept.len(), 1);
        let query: BranchesQuery = serde_urlencoded_like(json!({"author": "me"}));
        assert_eq!(query.author, Some(AuthorFilter::Me));
        assert!(serde_json::from_value::<BranchesQuery>(json!({"author": "ada"})).is_err());
    }

    fn serde_urlencoded_like(value: serde_json::Value) -> BranchesQuery {
        serde_json::from_value(value).unwrap()
    }
}
