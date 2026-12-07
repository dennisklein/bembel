//! Branches, change sets, holds, the forecast and the join as the contract
//! returns them. See `design/branch-and-join`.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::access::SubjectId;
use crate::id::{
    BranchId, ChangeSetId, EvidenceId, FieldPath, HoldId, IdError, SpaceName, ThingId, WordName,
    WordRef,
};
use crate::macros::{string_form, text_enum};
use crate::record::{Finding, FindingKey, ProfileGap};
use crate::time::Timestamp;
use crate::value::Values;
use crate::word::Declaration;

text_enum! {
    /// The state of a branch.
    BranchState, "branch state" {
        Open => "open",
        Review => "review",
        Approved => "approved",
        Joined => "joined",
        Closed => "closed",
    }
}

impl BranchState {
    /// True while the branch takes commands. A command on a branch in
    /// `review` or `approved` sets it back to `open`.
    pub fn takes_commands(self) -> bool {
        matches!(
            self,
            BranchState::Open | BranchState::Review | BranchState::Approved
        )
    }

    /// True when the state has no way out.
    pub fn is_final(self) -> bool {
        matches!(self, BranchState::Joined | BranchState::Closed)
    }
}

text_enum! {
    /// Who sees a branch.
    Visibility, "visibility" {
        Space => "space",
        Private => "private",
    }
}

/// The branch of a call path: `main`, or a branch id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BranchSel {
    Main,
    Id(BranchId),
}

impl fmt::Display for BranchSel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BranchSel::Main => f.write_str("main"),
            BranchSel::Id(id) => id.fmt(f),
        }
    }
}

impl FromStr for BranchSel {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        if s == "main" {
            Ok(BranchSel::Main)
        } else {
            s.parse().map(BranchSel::Id)
        }
    }
}
string_form!(BranchSel, "BranchSel", "^(main|br_[0-9A-HJKMNP-TV-Z]{26})$");

/// A branch of a space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Branch {
    pub id: BranchId,
    pub space: SpaceName,
    pub name: String,
    pub is_main: bool,
    /// The subject that opened it. `None` for main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<SubjectId>,
    /// The person, when the author is an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acts_for: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_set: Option<ChangeSetId>,
    pub visibility: Visibility,
    pub state: BranchState,
    /// The `seq` of the space when the branch opened.
    pub opened_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_seq: Option<i64>,
}

text_enum! {
    /// The derived state of a change set.
    ChangeSetState, "change set state" {
        Open => "open",
        Joining => "joining",
        Joined => "joined",
        Stopped => "stopped",
    }
}

impl ChangeSetState {
    /// Derives the state from the branches of the set.
    pub fn derive(stopped: bool, branches: &[BranchState]) -> Self {
        let joined = branches
            .iter()
            .filter(|s| **s == BranchState::Joined)
            .count();
        if stopped {
            ChangeSetState::Stopped
        } else if joined == 0 {
            ChangeSetState::Open
        } else if branches.iter().all(|s| s.is_final()) {
            ChangeSetState::Joined
        } else {
            ChangeSetState::Joining
        }
    }
}

/// A change set: one id, one branch in each space that it touches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChangeSet {
    pub id: ChangeSetId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<String>,
    pub author: SubjectId,
    pub state: ChangeSetState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<Timestamp>,
    /// The branches that the actor may read.
    pub branches: Vec<Branch>,
    pub holds: Vec<Hold>,
}

text_enum! {
    /// The state of a hold.
    HoldState, "hold state" {
        Active => "active",
        Converted => "converted",
        Released => "released",
        Expired => "expired",
    }
}

/// A span of a pool on main that an open branch or a change set takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Hold {
    pub id: HoldId,
    pub space: SpaceName,
    /// `thing#name`.
    pub pool: String,
    /// The span, in the form of the pool.
    pub span: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_set: Option<ChangeSetId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchId>,
    /// `None` for a branch hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    pub state: HoldState,
}

text_enum! {
    /// The type of a conflict of the forecast.
    ConflictType, "conflict type" {
        FieldBothChanged => "field.both-changed",
        RecordDeletedOnMain => "record.deleted-on-main",
        RecordChangedOnMain => "record.changed-on-main",
        KeyTaken => "key.taken",
        GraphEndFull => "graph.end-full",
        TreeCycle => "tree.cycle",
        RefRetired => "ref.retired",
        RefProposed => "ref.proposed",
        RefUnknown => "ref.unknown",
        LifecycleTransition => "lifecycle.transition",
        WordBothChanged => "word.both-changed",
        WordRetired => "word.retired",
    }
}

/// One conflict of the forecast. It names a record or a word.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Conflict {
    #[serde(rename = "type")]
    pub ctype: ConflictType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing: Option<ThingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word: Option<WordName>,
    /// The field path of a record, or the JSON pointer into a word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theirs: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

text_enum! {
    /// What a join does to a record or a word.
    ChangeKind, "change kind" {
        Created => "created",
        Changed => "changed",
        Retired => "retired",
        Deleted => "deleted",
    }
}

/// One merged record of the forecast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MergedRecord {
    pub thing: ThingId,
    pub change: ChangeKind,
    pub values: Values,
    pub estimates: Vec<FieldPath>,
    pub sketch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// One merged word of the forecast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MergedWord {
    pub name: WordName,
    pub change: ChangeKind,
    /// The merged declaration. `None` when the word step gives a conflict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration: Option<Declaration>,
}

/// The result of the rules step against the findings of main.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ForecastFindings {
    pub new: Vec<Finding>,
    pub cleared: Vec<FindingKey>,
    /// New warnings that an approval of this forecast accepts.
    #[serde(default)]
    pub accepted: Vec<FindingKey>,
}

/// The result of one gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GateResult {
    /// `profile` in the first release.
    pub gtype: String,
    /// The profile of a profile gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<WordRef>,
    pub passes: bool,
    /// The records that fail, with their gap.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing: Vec<GateFailure>,
}

/// A record that keeps a gate closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GateFailure {
    pub thing: ThingId,
    pub gap: ProfileGap,
}

/// Counts of the records that a join changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ForecastCounts {
    pub created: u64,
    pub changed: u64,
    pub retired: u64,
    pub deleted: u64,
}

/// What the hash of a forecast covers: the result of the join steps. It
/// holds no `seq`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ForecastResult {
    pub words: Vec<MergedWord>,
    pub records: Vec<MergedRecord>,
    pub conflicts: Vec<Conflict>,
    pub findings: ForecastFindings,
    pub gates: Vec<GateResult>,
}

/// The answer of `branches.forecast`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Forecast {
    pub branch: BranchId,
    /// SHA-256 over the RFC 8785 form of `result`, in hex.
    pub hash: String,
    pub result: ForecastResult,
    pub counts: ForecastCounts,
    /// True when the `four-eyes` policy applies to this forecast.
    pub four_eyes: bool,
    /// The `seq` of each record, word, pack row and gate input that the
    /// forecast read.
    pub read_set: Value,
    pub created_at: Timestamp,
}

impl Forecast {
    /// True when nothing blocks the join: no conflict, no new `stop`
    /// finding, no closed gate.
    pub fn is_clean(&self) -> bool {
        self.result.conflicts.is_empty()
            && self.result.gates.iter().all(|g| g.passes)
            && !self
                .result
                .findings
                .new
                .iter()
                .any(|f| f.level == crate::record::Level::Stop)
    }
}

/// An approval. It binds to the forecast hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Approval {
    pub branch: BranchId,
    pub forecast_hash: String,
    pub approver: SubjectId,
    /// The accepted warnings.
    pub accepted: Vec<FindingKey>,
    pub at: Timestamp,
}

/// The answer of `branches.join`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinResult {
    pub branch: BranchId,
    /// The first and the last `seq` of the join in the event log of the
    /// space. They are contiguous.
    pub first_seq: i64,
    pub last_seq: i64,
    pub words_version: i64,
}

/// A file or a link on a branch. The review shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Evidence {
    pub id: EvidenceId,
    pub branch: BranchId,
    pub title: String,
    /// `text/plain`, `application/json` or `text/uri-list`.
    pub media: String,
    pub body: String,
    pub author: SubjectId,
    pub at: Timestamp,
}

/// The media types of evidence.
pub const EVIDENCE_MEDIA: &[&str] = &["text/plain", "application/json", "text/uri-list"];

/// One changed record of `branches.diff`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecordDiff {
    pub thing: ThingId,
    pub kind: WordName,
    /// Main at the first touch. `None` for a record that the branch created.
    pub base: Option<Values>,
    /// The branch. `None` for a record that the branch deleted.
    pub ours: Option<Values>,
    /// Main now. `None` when main does not hold the record.
    pub theirs: Option<Values>,
}

/// One changed word of `branches.diff`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WordDiff {
    pub name: WordName,
    pub base: Option<Declaration>,
    pub ours: Option<Declaration>,
    pub theirs: Option<Declaration>,
}

/// One item of `branches.diff`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DiffItem {
    Record(RecordDiff),
    Word(WordDiff),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_set_state_is_derived() {
        use BranchState::*;
        assert_eq!(
            ChangeSetState::derive(false, &[Open, Review]),
            ChangeSetState::Open
        );
        assert_eq!(
            ChangeSetState::derive(false, &[Joined, Open]),
            ChangeSetState::Joining
        );
        assert_eq!(
            ChangeSetState::derive(false, &[Joined, Closed]),
            ChangeSetState::Joined
        );
        assert_eq!(
            ChangeSetState::derive(false, &[Closed]),
            ChangeSetState::Open
        );
        assert_eq!(
            ChangeSetState::derive(true, &[Joined, Closed]),
            ChangeSetState::Stopped
        );
    }

    #[test]
    fn branch_selectors_and_states() {
        assert_eq!("main".parse::<BranchSel>().unwrap(), BranchSel::Main);
        assert!("br_01JF40Q8V2M7N6P5Q4R3S2T1V0".parse::<BranchSel>().is_ok());
        assert!("feature/x".parse::<BranchSel>().is_err());
        assert!(BranchState::Approved.takes_commands());
        assert!(!BranchState::Joined.takes_commands());
        assert_eq!(ConflictType::ALL.len(), 12);
    }
}
