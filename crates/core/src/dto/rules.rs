//! Request and answer types of the finding, task and profile operations.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::branch::BranchSel;
use crate::context::Context;
use crate::id::{SpaceName, TaskId, ThingId, WordRef};
use crate::record::{Level, TaskState};

/// The query of `findings.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindingsQuery {
    /// `main`, or a branch id. Default `main`. A branch sees its own
    /// findings for the records that it checked, else those of main.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchSel>,
    /// Only findings at this level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    /// Only findings of this thing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing: Option<ThingId>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// The query of `tasks.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TasksQuery {
    /// Only tasks in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TaskState>,
    /// Only tasks of the team with this handle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// The path of `tasks.close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskPath {
    /// The name of the space.
    pub space: SpaceName,
    /// The id of the task.
    pub task: TaskId,
}

/// The body of `tasks.close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskClose {
    /// `done` or `dismissed`.
    pub state: TaskState,
    /// A note on the close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The path of `records.profile-gap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProfileGapPath {
    /// The name of the space.
    pub space: SpaceName,
    /// The ULID of the thing.
    pub thing: ThingId,
    /// `team/name` of the profile.
    pub profile: WordRef,
}

/// The query of `records.profile-gap`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileGapQuery {
    /// `main` (default), `branch:<id>` or `changeset:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_from_json() {
        let query: FindingsQuery =
            serde_json::from_str(r#"{"branch": "main", "level": "stop", "page_size": 10}"#)
                .unwrap();
        assert_eq!(query.level, Some(Level::Stop));
        assert_eq!(query.page_size, Some(10));
        let tasks: TasksQuery =
            serde_json::from_str(r#"{"state": "open", "team": "infra"}"#).unwrap();
        assert_eq!(tasks.state, Some(TaskState::Open));
        let gap: ProfileGapQuery = serde_json::from_str(r#"{"context": "main"}"#).unwrap();
        assert_eq!(gap.context, Some(Context::Main));
        let close: TaskClose = serde_json::from_str(r#"{"state": "done", "note": "ok"}"#).unwrap();
        assert_eq!(close.state, TaskState::Done);
        assert!(serde_json::from_str::<TaskClose>(r#"{"state": "done", "x": 1}"#).is_err());
    }
}
