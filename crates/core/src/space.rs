//! Spaces, their settings and teams. See `design/data-model#landscape-and-spaces`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::access::SubjectId;
use crate::id::{SpaceName, WordRef};
use crate::macros::text_enum;

text_enum! {
    /// The kind of a space.
    SpaceKind, "space kind" {
        Native => "native",
        Foreign => "foreign",
        System => "system",
    }
}

text_enum! {
    /// Who can approve a join. See `design/branch-and-join#review`.
    JoinPolicy, "join policy" {
        Owner => "owner",
        FourEyes => "four-eyes",
    }
}

/// One entry of the direct-main policy: a service that may send commands on
/// main for the named kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DirectMain {
    /// The name of the service.
    pub service: String,
    pub kinds: Vec<WordRef>,
}

/// A profile gate: each record that a branch creates or changes, of the
/// named kinds, must pass the profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileGate {
    pub profile: WordRef,
    pub kinds: Vec<WordRef>,
}

fn default_languages() -> Vec<String> {
    vec!["en".into()]
}

/// The settings of a space. Only `space.admin` changes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpaceSettings {
    #[serde(default = "SpaceSettings::default_policy")]
    pub join_policy: JoinPolicy,
    #[serde(default)]
    pub direct_main: Vec<DirectMain>,
    #[serde(default)]
    pub profile_gates: Vec<ProfileGate>,
    /// BCP 47 tags in the order of fallback.
    #[serde(default = "default_languages")]
    pub languages: Vec<String>,
    /// `false` turns the chat off for the space.
    #[serde(default = "SpaceSettings::default_chat")]
    pub chat: bool,
}

impl SpaceSettings {
    fn default_policy() -> JoinPolicy {
        JoinPolicy::Owner
    }

    fn default_chat() -> bool {
        true
    }
}

impl Default for SpaceSettings {
    fn default() -> Self {
        Self {
            join_policy: JoinPolicy::Owner,
            direct_main: Vec::new(),
            profile_gates: Vec::new(),
            languages: default_languages(),
            chat: true,
        }
    }
}

/// A space of the landscape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Space {
    pub name: SpaceName,
    pub title: String,
    pub kind: SpaceKind,
    /// The handle of the team that owns the space.
    pub owner_team: String,
    /// The packs of the space, for example `network`.
    pub packs: Vec<String>,
    pub settings: SpaceSettings,
    /// Goes up by 1 with each join that changes words in main.
    pub words_version: i64,
    /// The `seq` of the last event.
    pub last_seq: i64,
}

/// A team: a group of people with a handle. It maps to one OIDC group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Team {
    /// The subject of the team: `team:<ULID>`.
    pub id: SubjectId,
    pub handle: String,
    pub oidc_group: String,
    pub title: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_defaults() {
        let settings: SpaceSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, SpaceSettings::default());
        assert_eq!(settings.join_policy, JoinPolicy::Owner);
        assert!(settings.chat);
        let quiet: SpaceSettings = serde_json::from_str(r#"{"chat": false}"#).unwrap();
        assert!(!quiet.chat);
        let strict: SpaceSettings = serde_json::from_str(
            r#"{"join_policy": "four-eyes", "profile_gates": [
                {"profile": "config/ready-to-provision", "kinds": ["config/host"]}]}"#,
        )
        .unwrap();
        assert_eq!(strict.join_policy, JoinPolicy::FourEyes);
        assert!(serde_json::from_str::<SpaceSettings>(r#"{"colour": 1}"#).is_err());
    }
}
