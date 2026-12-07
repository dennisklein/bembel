//! Things, records, observed values, findings and tasks as the contract
//! returns them. See `design/data-model` and `design/rules#findings-and-tasks`.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::id::{BranchId, FieldPath, SpaceName, TaskId, ThingId, WordName, WordRef};
use crate::macros::text_enum;
use crate::time::Timestamp;
use crate::value::Values;

text_enum! {
    /// The level of a rule and of a finding. The order is the severity.
    Level, "level" {
        Info => "info",
        Warning => "warning",
        Stop => "stop",
    }
}

text_enum! {
    /// The state of a thing in the registry.
    ThingState, "thing state" {
        Proposed => "proposed",
        Active => "active",
        Retired => "retired",
        Discarded => "discarded",
        Merged => "merged",
    }
}

/// A row of the registry: id, kind, keys and home of a thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Thing {
    pub id: ThingId,
    pub home_space: SpaceName,
    /// The full name of the kind in the home.
    pub kind: WordName,
    /// Landscape keys, for example `serial`.
    pub keys: BTreeMap<String, String>,
    pub state: ThingState,
    /// The branch that proposed the thing. Set only in state `proposed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_into: Option<ThingId>,
    /// The readable spaces that hold a record of the thing on main: the
    /// home first, then the spaces of the facets by name.
    #[serde(default)]
    pub spaces: Vec<SpaceName>,
}

/// One observed value of a field, from one source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ObservedValue {
    pub value: Value,
    pub source: String,
    pub as_of: Timestamp,
}

/// A record in an answer. See `design/contract#operations`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Record {
    pub id: ThingId,
    pub space: SpaceName,
    pub kind: WordName,
    /// The life-cycle state of the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub sketch: bool,
    /// The sequence number of the last change.
    pub seq: i64,
    /// True in the home space of the thing.
    pub is_home: bool,
    pub values: Values,
    /// The field paths whose values are estimates.
    pub estimates: Vec<FieldPath>,
    /// Observed values per field, in the priority order of the sources.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub observed: BTreeMap<FieldPath, Vec<ObservedValue>>,
    /// Computed columns of the call, keyed by their expression.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, Value>,
    /// The command ops that the actor may send for this record.
    #[serde(default)]
    pub allowed: Vec<String>,
    /// The paths of `fields` that cross into a space the actor cannot read.
    #[serde(default)]
    pub denied: Vec<String>,
}

/// Findings that the engine makes without a rule word.
pub mod finding_rule {
    /// An evaluation error. Level `warning`.
    pub const RULE_ERROR: &str = "rule.error";
    /// An exceeded budget or deadline. Level `warning`.
    pub const RULE_COST_EXCEEDED: &str = "rule.cost-exceeded";
    /// The home retired the thing of a facet.
    pub const FACET_ORPHAN: &str = "facet.orphan";
    /// A reference points to a retired thing.
    pub const REF_RETIRED: &str = "ref.retired";
    /// Intended and observed values differ.
    pub const DRIFT: &str = "drift";
}

/// A finding of a rule for one record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    pub thing: ThingId,
    /// `team/name@release`, or a name of [`finding_rule`] or of a pack.
    pub rule: String,
    pub level: Level,
    pub message: String,
    /// The `seq` at which the finding appeared.
    pub first_seq: i64,
}

impl Finding {
    pub fn key(&self) -> FindingKey {
        FindingKey {
            thing: self.thing.clone(),
            rule: self.rule.clone(),
        }
    }
}

/// What names a finding: the approver accepts a warning by this pair.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct FindingKey {
    pub thing: ThingId,
    pub rule: String,
}

/// The findings that a command batch adds or clears.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FindingsDelta {
    pub added: Vec<Finding>,
    pub cleared: Vec<FindingKey>,
}

text_enum! {
    /// The state of a task.
    TaskState, "task state" {
        Open => "open",
        Done => "done",
        Dismissed => "dismissed",
    }
}

/// A finding that persists. A team works on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Task {
    pub id: TaskId,
    pub space: SpaceName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing: Option<ThingId>,
    /// `drift`, `facet.orphan`, `ref.retired` or `signal`.
    pub cause: String,
    /// The handle of the owner team.
    pub owner_team: String,
    pub title: String,
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// One failing rule of a profile gap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GapRule {
    pub rule: WordRef,
    pub message: String,
}

/// The gap of a record to a profile: missing fields and failing rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProfileGap {
    pub profile: WordRef,
    /// True when the record passes the profile.
    pub passes: bool,
    pub missing: Vec<FieldPath>,
    pub failing: Vec<GapRule>,
    /// True when `no_sketch` fails.
    pub sketch: bool,
    /// The estimates that `no_estimates` refuses.
    pub estimates: Vec<FieldPath>,
}

/// A reference to a thing from a record of some space. Computed, read only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Backlink {
    pub space: SpaceName,
    pub thing: ThingId,
    pub field: FieldPath,
}

/// One item of `observations.post`. It names the thing by id or by a key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationItem {
    /// The thing id. Give `thing` or `key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing: Option<ThingId>,
    /// `<name>:<value>` of a landscape key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The `name` of an interface of the thing: a record that refers to
    /// the thing and has this name. The item goes to that record, for
    /// example `config/interface.mac` by the interface name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// The field path, for example `config/host.os`.
    pub field: FieldPath,
    /// The observed value.
    pub value: Value,
    /// RFC 3339. When the source saw the value.
    pub as_of: Timestamp,
}

/// The body of `observations.post`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationBatch {
    /// The source of the values, for example `ansible`. A service may
    /// report only the `sources` of its declaration.
    pub source: String,
    /// The observed values. Each names a thing, a field, a value and its
    /// `as_of`.
    pub items: Vec<ObservationItem>,
}

/// One refused item of `observations.post`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RejectedObservation {
    /// The index in `items`.
    pub index: usize,
    pub reason: String,
}

/// The answer of `observations.post`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ObservationResult {
    pub accepted: usize,
    pub rejected: Vec<RejectedObservation>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_order_by_severity() {
        assert!(Level::Info < Level::Warning);
        assert!(Level::Warning < Level::Stop);
        assert_eq!("stop".parse::<Level>().unwrap(), Level::Stop);
    }

    #[test]
    fn record_answer_form() {
        let json = serde_json::json!({
            "id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
            "space": "cfg", "kind": "config/host", "state": "active", "sketch": false,
            "seq": 48213, "is_home": true,
            "values": {"config/host.fqdn": "cn-017.example.org"},
            "estimates": [],
            "observed": {"config/host.os-image": [
                {"value": "rocky-9.4", "source": "ansible", "as_of": "2026-11-04T18:02:41Z"}
            ]},
            "allowed": ["record.update"], "denied": []
        });
        let record: Record = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(record.kind.to_string(), "config/host");
        assert_eq!(serde_json::to_value(&record).unwrap(), json);
    }
}
