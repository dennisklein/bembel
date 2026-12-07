//! Subjects, permissions, roles, scopes and the actor of a call.
//! See `design/access`.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ulid::Ulid;
use uuid::Uuid;

use crate::id::{IdError, SpaceName, ThingId, to_uuid};
use crate::macros::{string_form, text_enum};

text_enum! {
    /// The kind of a subject.
    SubjectKind, "subject kind" {
        Person => "person",
        Team => "team",
        Service => "service",
        Agent => "agent",
        System => "system",
    }
}

/// A subject as events, history and audit rows store it: `kind:ULID`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubjectId {
    pub kind: SubjectKind,
    pub id: Ulid,
}

impl SubjectId {
    pub fn new(kind: SubjectKind, id: Ulid) -> Self {
        Self { kind, id }
    }

    /// The storage form.
    pub fn uuid(&self) -> Uuid {
        to_uuid(self.id)
    }
}

impl fmt::Display for SubjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind, self.id)
    }
}

impl FromStr for SubjectId {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let err = || IdError::new("subject id", s);
        let (kind, id) = s.split_once(':').ok_or_else(err)?;
        Ok(Self {
            kind: kind.parse().map_err(|_| err())?,
            id: Ulid::from_string(id).map_err(|_| err())?,
        })
    }
}
string_form!(
    SubjectId,
    "SubjectId",
    "^(person|team|service|agent|system):[0-9A-HJKMNP-TV-Z]{26}$"
);

/// A subject in a request: `kind:ULID`, or a team as `team:<handle>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SubjectRef {
    Id(SubjectId),
    Team(String),
}

impl fmt::Display for SubjectRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SubjectRef::Id(id) => id.fmt(f),
            SubjectRef::Team(handle) => write!(f, "team:{handle}"),
        }
    }
}

impl FromStr for SubjectRef {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        // A handle has lower case letters; a ULID has none.
        match s.strip_prefix("team:") {
            Some(handle) if crate::id::is_team_handle(handle) => {
                Ok(SubjectRef::Team(handle.to_owned()))
            }
            _ => s.parse().map(SubjectRef::Id),
        }
    }
}
string_form!(
    SubjectRef,
    "SubjectRef",
    "^((person|team|service|agent|system):[0-9A-HJKMNP-TV-Z]{26}|team:[a-z][a-z0-9-]{1,31})$"
);

text_enum! {
    /// A permission that an operation requires.
    Permission, "permission" {
        SpaceRead => "space.read",
        BranchWrite => "branch.write",
        WordWrite => "word.write",
        JoinRequest => "join.request",
        JoinApprove => "join.approve",
        ExportAdmin => "export.admin",
        SpaceAdmin => "space.admin",
        MainWrite => "main.write",
        ObserveWrite => "observe.write",
        ExportPull => "export.pull",
        TokenEnroll => "token.enroll",
        LandscapeAdmin => "landscape.admin",
        AuditRead => "audit.read",
    }
}

impl Permission {
    /// The permissions that an agent never has.
    pub const FORBIDDEN_FOR_AGENTS: &'static [Permission] = &[
        Permission::JoinApprove,
        Permission::MainWrite,
        Permission::SpaceAdmin,
        Permission::ExportAdmin,
        Permission::LandscapeAdmin,
        Permission::AuditRead,
        Permission::TokenEnroll,
    ];

    /// The subject kind rule: `join.approve` only for persons, `main.write`
    /// only for services.
    pub fn allowed_for(self, kind: SubjectKind) -> bool {
        match self {
            Permission::JoinApprove => kind == SubjectKind::Person,
            Permission::MainWrite => kind == SubjectKind::Service,
            _ => true,
        }
    }
}

text_enum! {
    /// A role of a grant.
    Role, "role" {
        Viewer => "viewer",
        Editor => "editor",
        Owner => "owner",
        Admin => "admin",
        Observer => "observer",
        Writer => "writer",
        Puller => "puller",
        Enroller => "enroller",
    }
}

impl Role {
    /// The permissions of the role in the space of its grant. `admin` gives
    /// them in every space.
    pub fn permissions(self) -> &'static [Permission] {
        use Permission::*;
        match self {
            Role::Viewer => &[SpaceRead],
            Role::Editor => &[SpaceRead, BranchWrite, WordWrite, JoinRequest],
            Role::Owner => &[
                SpaceRead,
                BranchWrite,
                WordWrite,
                JoinRequest,
                JoinApprove,
                ExportAdmin,
                SpaceAdmin,
            ],
            Role::Admin => &[
                SpaceRead,
                BranchWrite,
                WordWrite,
                JoinRequest,
                JoinApprove,
                ExportAdmin,
                SpaceAdmin,
                LandscapeAdmin,
                AuditRead,
            ],
            Role::Observer => &[SpaceRead, ObserveWrite],
            Role::Writer => &[SpaceRead, ObserveWrite, MainWrite],
            Role::Puller => &[ExportPull],
            Role::Enroller => &[TokenEnroll],
        }
    }

    /// Service roles have no effect for a person or a team.
    pub fn is_service_role(self) -> bool {
        matches!(
            self,
            Role::Observer | Role::Writer | Role::Puller | Role::Enroller
        )
    }

    /// Only `admin` and `viewer` can have a landscape grant.
    pub fn allowed_on_landscape(self) -> bool {
        matches!(self, Role::Admin | Role::Viewer)
    }
}

text_enum! {
    /// A scope of a token or a session.
    Scope, "scope" {
        Read => "read",
        Write => "write",
        Observe => "observe",
        Main => "main",
        Pull => "pull",
        Enroll => "enroll",
        Join => "join",
        Admin => "admin",
    }
}

impl Scope {
    /// The permissions that the scope allows.
    pub fn permissions(self) -> &'static [Permission] {
        use Permission::*;
        match self {
            Scope::Read => &[SpaceRead],
            Scope::Write => &[BranchWrite, WordWrite, JoinRequest],
            Scope::Observe => &[ObserveWrite],
            Scope::Main => &[MainWrite],
            Scope::Pull => &[ExportPull],
            Scope::Enroll => &[TokenEnroll],
            Scope::Join => &[JoinApprove],
            Scope::Admin => &[SpaceAdmin, ExportAdmin, LandscapeAdmin, AuditRead],
        }
    }

    /// `join` and `admin` work only through a session.
    pub fn session_only(self) -> bool {
        matches!(self, Scope::Join | Scope::Admin)
    }

    /// True when one of the scopes allows the permission.
    pub fn any_allows(scopes: &BTreeSet<Scope>, permission: Permission) -> bool {
        scopes.iter().any(|s| s.permissions().contains(&permission))
    }
}

/// The life-cycle states in which a record can hold record-bound tokens.
/// `tokens.enroll` accepts only these states. A record of main that leaves
/// them loses its tokens. A host in `maintenance` keeps its token: its
/// configuration runs go on and report facts. See `design/access#node-tokens`.
pub const NODE_TOKEN_STATES: &[&str] = &["provisioning", "active", "maintenance"];

text_enum! {
    /// The kind of a token.
    TokenKind, "token kind" {
        Personal => "personal",
        Service => "service",
        Agent => "agent",
    }
}

impl TokenKind {
    /// The text that starts a token of this kind.
    pub fn prefix(self) -> &'static str {
        match self {
            TokenKind::Personal => "bmb_pat_",
            TokenKind::Service => "bmb_svc_",
            TokenKind::Agent => "bmb_agt_",
        }
    }

    /// The longest life of a token, in days.
    pub fn max_life_days(self) -> i64 {
        match self {
            TokenKind::Personal => 90,
            TokenKind::Service => 365,
            TokenKind::Agent => 30,
        }
    }

    pub fn allowed_scopes(self) -> &'static [Scope] {
        match self {
            TokenKind::Personal | TokenKind::Agent => &[Scope::Read, Scope::Write],
            TokenKind::Service => &[
                Scope::Read,
                Scope::Write,
                Scope::Observe,
                Scope::Main,
                Scope::Pull,
                Scope::Enroll,
            ],
        }
    }

    /// The kind of a token text, by its prefix.
    pub fn of_token(token: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|k| token.starts_with(k.prefix()))
    }
}

/// Where a change comes from: the header `Bembel-Origin`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    Ui,
    Cli,
    Mcp,
    Chat,
    /// `adapter:<name>`.
    Adapter(String),
    /// A built-in worker.
    System,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::Ui => f.write_str("ui"),
            Origin::Cli => f.write_str("cli"),
            Origin::Mcp => f.write_str("mcp"),
            Origin::Chat => f.write_str("chat"),
            Origin::Adapter(name) => write!(f, "adapter:{name}"),
            Origin::System => f.write_str("system"),
        }
    }
}

impl FromStr for Origin {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        match s {
            "ui" => Ok(Origin::Ui),
            "cli" => Ok(Origin::Cli),
            "mcp" => Ok(Origin::Mcp),
            "chat" => Ok(Origin::Chat),
            "system" => Ok(Origin::System),
            _ => match s.strip_prefix("adapter:") {
                Some(name) if crate::id::is_short_name(name) => {
                    Ok(Origin::Adapter(name.to_owned()))
                }
                _ => Err(IdError::new("origin", s)),
            },
        }
    }
}
string_form!(
    Origin,
    "Origin",
    "^(ui|cli|mcp|chat|system|adapter:[a-z][a-z0-9-]{0,47})$"
);

/// How the actor of a call proved its identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AuthKind {
    /// The cookie of a browser session.
    BrowserSession,
    /// A session of `bembel login`.
    CliSession,
    /// A `bmb_*` token.
    Token(TokenKind),
    /// A JWT of a trusted issuer.
    Jwt,
    /// A built-in worker.
    System,
}

impl AuthKind {
    pub fn is_session(self) -> bool {
        matches!(self, AuthKind::BrowserSession | AuthKind::CliSession)
    }
}

/// Who acts in a call, and for whom. Authentication builds it; the engine
/// records it on each event and audit row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub subject: SubjectId,
    /// The person, when the subject is an agent.
    pub acts_for: Option<SubjectId>,
    pub auth: AuthKind,
    pub origin: Origin,
    /// The scopes of the session or the token.
    pub scopes: BTreeSet<Scope>,
    /// The spaces of the token. `None` means no limit.
    pub spaces: Option<Vec<SpaceName>>,
    /// The record of a record-bound token.
    pub record: Option<ThingId>,
    pub call_id: String,
}

impl Actor {
    pub fn kind(&self) -> SubjectKind {
        self.subject.kind
    }

    pub fn is_agent(&self) -> bool {
        self.subject.kind == SubjectKind::Agent
    }

    /// The person behind the call: the person, or the person an agent acts for.
    pub fn person(&self) -> Option<SubjectId> {
        match self.subject.kind {
            SubjectKind::Person => Some(self.subject),
            SubjectKind::Agent => self.acts_for,
            _ => None,
        }
    }

    /// A built-in worker with fixed rights.
    pub fn system(worker: Ulid, call_id: impl Into<String>) -> Self {
        Self {
            subject: SubjectId::new(SubjectKind::System, worker),
            acts_for: None,
            auth: AuthKind::System,
            origin: Origin::System,
            scopes: Scope::ALL.iter().copied().collect(),
            spaces: None,
            record: None,
            call_id: call_id.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_build_on_each_other() {
        let has = |role: Role, p: Permission| role.permissions().contains(&p);
        for p in Role::Viewer.permissions() {
            assert!(has(Role::Editor, *p));
        }
        for p in Role::Editor.permissions() {
            assert!(has(Role::Owner, *p));
        }
        for p in Role::Owner.permissions() {
            assert!(has(Role::Admin, *p));
        }
        assert!(has(Role::Admin, Permission::AuditRead));
        assert!(!has(Role::Owner, Permission::MainWrite));
        assert!(!has(Role::Puller, Permission::SpaceRead));
    }

    #[test]
    fn each_permission_has_a_scope_and_a_role() {
        for p in Permission::ALL {
            assert!(
                Scope::ALL.iter().any(|s| s.permissions().contains(p)),
                "{p}"
            );
            assert!(Role::ALL.iter().any(|r| r.permissions().contains(p)), "{p}");
        }
    }

    #[test]
    fn subject_kind_rules() {
        assert!(Permission::JoinApprove.allowed_for(SubjectKind::Person));
        assert!(!Permission::JoinApprove.allowed_for(SubjectKind::Agent));
        assert!(!Permission::MainWrite.allowed_for(SubjectKind::Person));
        assert!(Permission::MainWrite.allowed_for(SubjectKind::Service));
    }

    #[test]
    fn text_forms() {
        let id: SubjectId = "person:01JF5D2K8M7N6P5Q4R3S2T1V0W".parse().unwrap();
        assert_eq!(id.kind, SubjectKind::Person);
        assert_eq!(id.to_string(), "person:01JF5D2K8M7N6P5Q4R3S2T1V0W");
        let by_id: SubjectRef = "team:01JF5D2K8M7N6P5Q4R3S2T1V0W".parse().unwrap();
        assert!(matches!(by_id, SubjectRef::Id(id) if id.kind == SubjectKind::Team));
        let by_handle: SubjectRef = "team:netops".parse().unwrap();
        assert_eq!(by_handle, SubjectRef::Team("netops".into()));
        assert_eq!(by_handle.to_string(), "team:netops");
        assert!("person:ada".parse::<SubjectRef>().is_err());
        assert_eq!(
            "adapter:fnt".parse::<Origin>().unwrap(),
            Origin::Adapter("fnt".into())
        );
        assert!("adapter:".parse::<Origin>().is_err());
        assert_eq!(TokenKind::of_token("bmb_agt_abc"), Some(TokenKind::Agent));
        assert_eq!(TokenKind::of_token("eyJ"), None);
        assert_eq!(
            serde_json::to_value(Permission::SpaceRead).unwrap(),
            "space.read"
        );
    }
}
