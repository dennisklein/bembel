//! Events of the space logs and their CloudEvents envelope.
//! See `design/contract#events`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::access::{Origin, SubjectId};
use crate::id::{ChangeSetId, CommandId, EventId, SpaceName, ThingId, WordName};
use crate::macros::text_enum;
use crate::time::Timestamp;

text_enum! {
    /// The type of an event, without the CloudEvents prefix `bembel.`.
    EventType, "event type" {
        RecordCreated => "record.created",
        RecordUpdated => "record.updated",
        RecordStateChanged => "record.state-changed",
        RecordRetired => "record.retired",
        RecordDeleted => "record.deleted",
        PoolAllocated => "pool.allocated",
        PoolReleased => "pool.released",
        WordChanged => "word.changed",
        WordDeprecated => "word.deprecated",
        WordRetired => "word.retired",
        WordPublished => "word.published",
        BranchOpened => "branch.opened",
        BranchReviewRequested => "branch.review-requested",
        BranchApproved => "branch.approved",
        BranchRejected => "branch.rejected",
        BranchJoined => "branch.joined",
        BranchClosed => "branch.closed",
        ConflictResolved => "conflict.resolved",
        ChangeSetOpened => "change-set.opened",
        ChangeSetStopped => "change-set.stopped",
        HoldCreated => "hold.created",
        HoldExtended => "hold.extended",
        HoldConverted => "hold.converted",
        HoldReleased => "hold.released",
        HoldExpired => "hold.expired",
        DriftDetected => "drift.detected",
        DriftCleared => "drift.cleared",
        TaskOpened => "task.opened",
        TaskClosed => "task.closed",
        ExportBuilt => "export.built",
        ExportFailed => "export.failed",
        ExportDeployed => "export.deployed",
        RequestCreated => "request.created",
        WebhookDisabled => "webhook.disabled",
        SpaceRestored => "space.restored",
    }
}

impl EventType {
    /// True when a type filter matches. A trailing `*` matches a prefix.
    pub fn matches(self, filter: &str) -> bool {
        match filter.strip_suffix('*') {
            Some(prefix) => self.as_str().starts_with(prefix),
            None => self.as_str() == filter,
        }
    }
}

/// One event of a space log, as the engine appends it.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub space: SpaceName,
    /// Gap-free and in commit order inside a space.
    pub seq: i64,
    /// `main`, or the id of the branch.
    pub branch: String,
    /// `None` for join and system events.
    pub command: Option<CommandId>,
    pub etype: EventType,
    pub thing: Option<ThingId>,
    pub word: Option<WordName>,
    /// The data of the event. The member `v` is the format version.
    pub payload: Value,
    pub actor: SubjectId,
    pub acts_for: Option<SubjectId>,
    pub origin: Origin,
    pub change_set: Option<ChangeSetId>,
    pub call_id: Option<String>,
    /// The `last_at` of the space in the transaction of the event.
    pub at: Timestamp,
}

impl Event {
    /// The CloudEvents form. `public_url` is the base URL of the instance.
    pub fn to_cloud_event(&self, instance: &str, public_url: &str) -> CloudEvent {
        CloudEvent {
            specversion: "1.0".into(),
            id: EventId {
                instance: instance.to_owned(),
                space: self.space.clone(),
                seq: self.seq,
            },
            source: format!(
                "{}/v1/spaces/{}",
                public_url.trim_end_matches('/'),
                self.space
            ),
            etype: format!("bembel.{}", self.etype),
            subject: self
                .thing
                .as_ref()
                .map(ToString::to_string)
                .or_else(|| self.word.as_ref().map(ToString::to_string)),
            time: self.at,
            datacontenttype: "application/json".into(),
            bembelspace: self.space.clone(),
            bembelbranch: self.branch.clone(),
            bembelseq: self.seq,
            bembelactor: self.actor,
            bembelactsfor: self.acts_for,
            bembelorigin: self.origin.clone(),
            bembelchangeset: self.change_set,
            data: self.payload.clone(),
        }
    }
}

/// An event in an answer and in the outbox: CloudEvents 1.0 in JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CloudEvent {
    pub specversion: String,
    pub id: EventId,
    pub source: String,
    /// `bembel.` plus the event type.
    #[serde(rename = "type")]
    pub etype: String,
    /// The thing id or the word name of the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub time: Timestamp,
    pub datacontenttype: String,
    pub bembelspace: SpaceName,
    pub bembelbranch: String,
    pub bembelseq: i64,
    /// The subject kind and id, never a handle.
    pub bembelactor: SubjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bembelactsfor: Option<SubjectId>,
    pub bembelorigin: Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bembelchangeset: Option<ChangeSetId>,
    pub data: Value,
}

impl CloudEvent {
    /// The event type without the prefix, when the engine knows it.
    pub fn event_type(&self) -> Option<EventType> {
        self.etype.strip_prefix("bembel.")?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::SubjectKind;
    use serde_json::json;

    #[test]
    fn envelope_of_the_design_example() {
        let event = Event {
            space: "net".parse().unwrap(),
            seq: 48213,
            branch: "main".into(),
            command: None,
            etype: EventType::PoolAllocated,
            thing: Some(
                "dc1/net:address/01JF5C8M2Q9W4X6Y1B0C3D7T5K"
                    .parse()
                    .unwrap(),
            ),
            word: None,
            payload: json!({"v": 1, "span": "192.0.2.17/32"}),
            actor: SubjectId::new(
                SubjectKind::Person,
                "01JF5D2K8M7N6P5Q4R3S2T1V0W".parse().unwrap(),
            ),
            acts_for: None,
            origin: Origin::Ui,
            change_set: Some("cs_01JF4A7T5K8M2Q9W4X6Y1B0C3D".parse().unwrap()),
            call_id: None,
            at: "2026-11-04T18:02:41.213Z".parse().unwrap(),
        };
        let json = serde_json::to_value(event.to_cloud_event("dc1", "https://bembel.example.org/"))
            .unwrap();
        assert_eq!(json["specversion"], "1.0");
        assert_eq!(json["id"], "dc1/net/48213");
        assert_eq!(json["source"], "https://bembel.example.org/v1/spaces/net");
        assert_eq!(json["type"], "bembel.pool.allocated");
        assert_eq!(
            json["subject"],
            "dc1/net:address/01JF5C8M2Q9W4X6Y1B0C3D7T5K"
        );
        assert_eq!(json["time"], "2026-11-04T18:02:41.213Z");
        assert_eq!(json["bembelactor"], "person:01JF5D2K8M7N6P5Q4R3S2T1V0W");
        assert_eq!(json["bembelorigin"], "ui");
        assert_eq!(json["bembelchangeset"], "cs_01JF4A7T5K8M2Q9W4X6Y1B0C3D");
        let back: CloudEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back.event_type(), Some(EventType::PoolAllocated));
    }

    #[test]
    fn type_filters() {
        assert!(EventType::BranchJoined.matches("branch.joined"));
        assert!(EventType::BranchJoined.matches("branch.*"));
        assert!(!EventType::BranchJoined.matches("record.*"));
        assert_eq!(EventType::ALL.len(), 35);
    }
}
