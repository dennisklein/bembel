//! Request and answer types of the access and admin operations, and of the
//! login paths below `/auth`. See `design/access` and
//! `reference/api#access-and-admin`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::access::{
    AuthKind, Permission, Role, Scope, SubjectId, SubjectKind, SubjectRef, TokenKind,
};
use crate::id::{GrantId, SpaceName, ThingId, TokenId, WordName};
use crate::space::Team;
use crate::time::Timestamp;

/// A subject in an answer. Names come from the `subject` table at read
/// time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubjectInfo {
    pub id: SubjectId,
    pub kind: SubjectKind,
    /// `former-<8 hex>` after `subjects.forget`.
    pub handle: String,
    pub disabled: bool,
}

/// The answer of `me.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Me {
    pub subject: SubjectInfo,
    /// The person that an agent acts for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acts_for: Option<SubjectInfo>,
    /// The teams of the person at the last login.
    pub teams: Vec<Team>,
    /// The grants of the subject and of its teams. An agent shows the
    /// grants of its person.
    pub grants: Vec<Grant>,
    pub auth: AuthKind,
    pub scopes: Vec<Scope>,
    /// The spaces of the token. `null` means no limit.
    pub spaces: Option<Vec<SpaceName>>,
    /// The value of the header `X-Bembel-Csrf` for writes of a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csrf: Option<String>,
    /// The ends of the browser session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionInfo>,
    /// The links of the web UI, from the `ui` settings.
    #[serde(default)]
    pub ui: UiLinks,
}

/// The ends of a browser session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionInfo {
    /// The end of the session.
    pub expires_at: Timestamp,
    /// The end when no call comes.
    pub idle_expires_at: Timestamp,
    /// The time without a call that ends the session: an ISO 8601
    /// duration.
    pub idle_timeout: String,
}

/// The links of the web UI. An empty text means no link.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UiLinks {
    #[serde(default)]
    pub help_url: String,
    #[serde(default)]
    pub accessibility_statement_url: String,
    #[serde(default)]
    pub feedback_url: String,
}

/// The query of `me.permissions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PermissionsQuery {
    /// The space. Without it, the answer holds the landscape permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
}

/// The answer of `me.permissions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Permissions {
    /// `null` for the landscape.
    pub space: Option<SpaceName>,
    pub permissions: Vec<Permission>,
}

/// The answer of `teams.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamList {
    pub items: Vec<Team>,
}

/// The body of `teams.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamCreate {
    /// `^[a-z][a-z0-9-]{1,31}$`.
    pub handle: String,
    /// The group of the OIDC provider. Unique.
    pub oidc_group: String,
    /// The display title of the team.
    pub title: String,
}

/// A grant of a role to a subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Grant {
    pub id: GrantId,
    pub subject: SubjectInfo,
    pub role: Role,
    /// `null` for the landscape.
    pub space: Option<SpaceName>,
    /// For `puller`: the export targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// The query of `grants.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GrantsQuery {
    /// The space. Without it, the answer holds the landscape grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
    /// Only the grants of this subject.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<SubjectId>,
}

/// The answer of `grants.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GrantList {
    pub items: Vec<Grant>,
}

/// The body of `grants.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GrantCreate {
    /// A person, a team or a service. A team can have the form
    /// `team:<handle>`.
    pub subject: SubjectRef,
    /// The role to grant.
    pub role: Role,
    /// `null` for the landscape: only `admin` and `viewer`.
    #[serde(default)]
    pub space: Option<SpaceName>,
    /// For `puller`: the export targets. Required for `puller`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<String>>,
    /// RFC 3339. The grant ends at this time. Default: no end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

/// The path of `grants.delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GrantPath {
    /// The id of the grant.
    pub grant: GrantId,
}

/// The body of `services.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServiceCreate {
    /// `^[a-z][a-z0-9-]{0,47}$`. The handle is `service:<name>`.
    pub name: String,
    /// What the service does. Default: empty.
    #[serde(default)]
    pub description: String,
    /// The space of the service.
    pub space: SpaceName,
    /// The sources that the service may report in `observations.post`.
    #[serde(default)]
    pub sources: Vec<String>,
}

/// A service subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Service {
    pub id: SubjectId,
    pub name: String,
    pub description: String,
    pub space: SpaceName,
    pub sources: Vec<String>,
    pub disabled: bool,
    pub created_at: Timestamp,
}

/// The body of `agents.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentCreate {
    /// `^[a-z][a-z0-9-]{0,47}$`. The handle is `agent:<person>/<name>`.
    pub name: String,
    /// What the agent does. Default: empty.
    #[serde(default)]
    pub description: String,
}

/// An agent that acts for one person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Agent {
    pub id: SubjectId,
    pub name: String,
    /// `<person>/<name>`.
    pub handle: String,
    pub description: String,
    /// The person that the agent acts for.
    pub person: SubjectId,
    pub disabled: bool,
    pub created_at: Timestamp,
}

/// The answer of `agents.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentList {
    pub items: Vec<Agent>,
}

/// The path of an operation of one agent. The agent id or its bare ULID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentPath {
    /// The agent id or its bare ULID.
    pub agent: String,
}

/// The body of `tokens.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TokenCreate {
    /// The holder. Default: the actor. An agent token names the agent; a
    /// service token names the service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<SubjectId>,
    /// The kind of the token. It sets the prefix and the longest life.
    pub kind: TokenKind,
    /// Default: `read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<Scope>>,
    /// The token works only in these spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spaces: Option<Vec<SpaceName>>,
    /// A record-bound service token: one host record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<ThingId>,
    /// Default and upper limit: the longest life of the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    /// A name that helps you find the token. Default: empty.
    #[serde(default)]
    pub name: String,
}

/// A token without its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TokenInfo {
    pub id: TokenId,
    pub subject: SubjectId,
    pub kind: TokenKind,
    pub name: String,
    pub scopes: Vec<Scope>,
    pub spaces: Option<Vec<SpaceName>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<ThingId>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<Timestamp>,
}

/// A new token. The server shows `token` one time only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NewToken {
    #[serde(flatten)]
    pub info: TokenInfo,
    /// The secret: the prefix of the kind and 32 random bytes in base32.
    pub token: String,
}

/// The query of `tokens.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TokensQuery {
    /// Default: the actor and its agents. Other subjects need
    /// `landscape.admin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<SubjectId>,
}

/// The answer of `tokens.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TokenList {
    pub items: Vec<TokenInfo>,
}

/// The path of `tokens.revoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TokenPath {
    /// The id of the token.
    pub token: TokenId,
}

/// The record filter of `tokens.enroll`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnrollQuery {
    /// The kind of the records, for example `config/host`.
    pub of: WordName,
}

/// The body of `tokens.enroll`: `records`, or `query`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnrollRequest {
    /// Thing ids of the space, or their bare ULIDs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub records: Vec<String>,
    /// The records of one kind. Give `records` or `query`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<EnrollQuery>,
}

/// A record that `tokens.enroll` did not enroll.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnrollSkip {
    pub record: String,
    pub reason: String,
}

/// The answer of `tokens.enroll`. The server shows each token one time
/// only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EnrollAnswer {
    pub items: Vec<NewToken>,
    pub skipped: Vec<EnrollSkip>,
}

/// The path of `subjects.forget`. The subject id or its bare ULID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubjectPath {
    /// The subject id or its bare ULID.
    pub subject: String,
}

/// The body of `subjects.forget`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForgetRequest {
    /// Why the subject is forgotten. The audit row keeps it.
    pub reason: String,
}

/// The two audit tables.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditTable {
    /// Command batches, joins, reviews, grants, tokens, agents, settings
    /// and export builds.
    #[default]
    Audit,
    /// Logins, logouts, denied calls and `audit.list` calls.
    Access,
}

impl AuditTable {
    pub fn table(self) -> &'static str {
        match self {
            AuditTable::Audit => "audit",
            AuditTable::Access => "audit_access",
        }
    }
}

/// The query of `audit.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditQuery {
    /// Why the actor reads the log. Required. The `audit_access` row of the
    /// call keeps it.
    pub reason: String,
    /// Default: `audit`.
    #[serde(default)]
    pub table: AuditTable,
    /// Only rows of this actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<SubjectId>,
    /// Only rows of this operation, for example `grants.create`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// Only rows of this space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
    /// Rows at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Timestamp>,
    /// Rows before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Timestamp>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// One row of an audit table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AuditRow {
    pub id: i64,
    pub at: Timestamp,
    pub actor: SubjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acts_for: Option<SubjectId>,
    pub origin: String,
    /// The registry name, for example `branches.join`, or `auth.login`.
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// `ok`, `denied` or `failed`.
    pub outcome: String,
    pub call_id: String,
    pub detail: Value,
}

/// The answer of `POST /auth/login/device`: the start of a device grant.
/// See RFC 8628.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceStart {
    /// An opaque value for the polls.
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_uri_complete: Option<String>,
    /// Seconds.
    pub expires_in: u64,
    /// Seconds between two polls.
    pub interval: u64,
}

/// The body of `POST /auth/login/device/token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DevicePoll {
    pub device_code: String,
}

/// A refusal of a device poll, as in RFC 8628: `authorization_pending`,
/// `slow_down`, `access_denied` or `expired_token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceError {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_description: Option<String>,
}

/// A new CLI session. The CLI sends `session` as the cookie
/// `bembel_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CliSession {
    pub session: String,
    pub csrf: String,
    pub subject: SubjectId,
    pub handle: String,
    pub idle_end: Timestamp,
    pub total_end: Timestamp,
}

/// The answer of `POST /auth/logout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LogoutAnswer {
    /// The end-session endpoint of the provider, when it has one. The UI
    /// opens it.
    pub end_session_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_token_is_flat() {
        let info = TokenInfo {
            id: "tok_01JF5D2K8M7N6P5Q4R3S2T1V0W".parse().unwrap(),
            subject: "person:01JF5D2K8M7N6P5Q4R3S2T1V0W".parse().unwrap(),
            kind: TokenKind::Personal,
            name: "laptop".into(),
            scopes: vec![Scope::Read],
            spaces: None,
            record: None,
            created_at: Timestamp::default(),
            expires_at: Timestamp::default(),
            last_used_at: None,
            revoked_at: None,
        };
        let json = serde_json::to_value(NewToken {
            info,
            token: "bmb_pat_x".into(),
        })
        .unwrap();
        assert_eq!(json["token"], "bmb_pat_x");
        assert_eq!(json["kind"], "personal");
        assert_eq!(json["scopes"][0], "read");
        assert!(json.get("record").is_none());
    }

    #[test]
    fn audit_queries_need_a_reason() {
        let query: AuditQuery =
            serde_json::from_str(r#"{"reason": "incident-42", "table": "access"}"#).unwrap();
        assert_eq!(query.reason, "incident-42");
        assert_eq!(query.table, AuditTable::Access);
        assert!(serde_json::from_str::<AuditQuery>("{}").is_err());
    }
}
