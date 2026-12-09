//! Ids and their text forms. See `design/data-model#ids`.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;
pub use ulid::Ulid;
use uuid::Uuid;

use crate::macros::string_form;

/// An id text that does not match its form.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {what}: {text:?}")]
pub struct IdError {
    pub what: &'static str,
    pub text: String,
}

impl IdError {
    pub(crate) fn new(what: &'static str, text: &str) -> Self {
        Self {
            what,
            text: text.to_owned(),
        }
    }
}

/// PostgreSQL stores a ULID as `uuid`.
pub fn to_uuid(ulid: Ulid) -> Uuid {
    Uuid::from(ulid)
}

/// The ULID of a stored `uuid`.
pub fn from_uuid(uuid: Uuid) -> Ulid {
    Ulid::from(uuid)
}

fn is_lower_name(s: &str, max: usize) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some('a'..='z'))
        && s.len() <= max
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-'))
}

/// True for `^[a-z][a-z0-9-]{0,15}$`: space and instance names.
pub fn is_space_name(s: &str) -> bool {
    is_lower_name(s, 16)
}

/// True for `^[a-z][a-z0-9-]{1,31}$`: team handles.
pub fn is_team_handle(s: &str) -> bool {
    s.len() >= 2 && is_lower_name(s, 32)
}

/// True for `^[a-z][a-z0-9-]{0,47}$`: word, field, key and pool names.
pub fn is_short_name(s: &str) -> bool {
    is_lower_name(s, 48)
}

/// True for `^[a-z0-9][a-z0-9._/-]{0,63}$`: branch names.
pub fn is_branch_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some('a'..='z' | '0'..='9'))
        && s.len() <= 64
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '/' | '-'))
}

/// The name of a space, for example `phy`. It is part of each id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceName(String);

impl SpaceName {
    /// The system space that every instance has.
    pub const LANDSCAPE: &'static str = "landscape";

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SpaceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SpaceName {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        if is_space_name(s) {
            Ok(Self(s.to_owned()))
        } else {
            Err(IdError::new("space name", s))
        }
    }
}
string_form!(SpaceName, "SpaceName", "^[a-z][a-z0-9-]{0,15}$");

/// The full name of a word inside its space: `team/name`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WordName {
    pub team: String,
    pub name: String,
}

impl WordName {
    pub fn new(team: &str, name: &str) -> Result<Self, IdError> {
        if is_team_handle(team) && is_short_name(name) {
            Ok(Self {
                team: team.to_owned(),
                name: name.to_owned(),
            })
        } else {
            Err(IdError::new("word name", &format!("{team}/{name}")))
        }
    }

    /// The alias that expressions use by default: the last segment.
    pub fn alias(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for WordName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.team, self.name)
    }
}

impl FromStr for WordName {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let (team, name) = s.split_once('/').ok_or(IdError::new("word name", s))?;
        Self::new(team, name).map_err(|_| IdError::new("word name", s))
    }
}
string_form!(
    WordName,
    "WordName",
    "^[a-z][a-z0-9-]{1,31}/[a-z][a-z0-9-]{0,47}$"
);

/// A word as another word names it: `team/name`, or the pin
/// `space:team/name@release` for a published word of another space.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WordRef {
    pub space: Option<SpaceName>,
    pub name: WordName,
    pub release: Option<u32>,
}

impl WordRef {
    /// A word of the same space.
    pub fn local(name: WordName) -> Self {
        Self {
            space: None,
            name,
            release: None,
        }
    }

    /// True when the reference names another space and a release.
    pub fn is_pin(&self) -> bool {
        self.space.is_some() && self.release.is_some()
    }
}

impl From<WordName> for WordRef {
    fn from(name: WordName) -> Self {
        Self::local(name)
    }
}

impl fmt::Display for WordRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(space) = &self.space {
            write!(f, "{space}:")?;
        }
        write!(f, "{}", self.name)?;
        if let Some(release) = self.release {
            write!(f, "@{release}")?;
        }
        Ok(())
    }
}

impl FromStr for WordRef {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let err = || IdError::new("word reference", s);
        let (space, rest) = match s.split_once(':') {
            Some((space, rest)) => (Some(space.parse().map_err(|_| err())?), rest),
            None => (None, s),
        };
        let (name, release) = match rest.split_once('@') {
            Some((name, release)) => {
                let release: u32 = release.parse().map_err(|_| err())?;
                if release == 0 {
                    return Err(err());
                }
                (name, Some(release))
            }
            None => (rest, None),
        };
        Ok(Self {
            space,
            name: name.parse().map_err(|_| err())?,
            release,
        })
    }
}
string_form!(
    WordRef,
    "WordRef",
    "^([a-z][a-z0-9-]{0,15}:)?[a-z][a-z0-9-]{1,31}/[a-z][a-z0-9-]{0,47}(@[1-9][0-9]*)?$"
);

/// A field of a word: `team/name.field`. It is the key of a record value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldPath {
    pub word: WordName,
    pub field: String,
}

impl FieldPath {
    pub fn new(word: WordName, field: &str) -> Result<Self, IdError> {
        if is_short_name(field) {
            Ok(Self {
                word,
                field: field.to_owned(),
            })
        } else {
            Err(IdError::new("field path", field))
        }
    }
}

impl fmt::Display for FieldPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.word, self.field)
    }
}

impl FromStr for FieldPath {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let err = || IdError::new("field path", s);
        let (word, field) = s.rsplit_once('.').ok_or_else(err)?;
        Self::new(word.parse().map_err(|_| err())?, field).map_err(|_| err())
    }
}
string_form!(
    FieldPath,
    "FieldPath",
    "^[a-z][a-z0-9-]{1,31}/[a-z][a-z0-9-]{0,47}\\.[a-z][a-z0-9-]{0,47}$"
);

/// The id of a thing: `instance/space:kind/ULID`.
///
/// The kind segment is the short name of the kind at creation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThingId {
    pub instance: String,
    pub space: SpaceName,
    pub kind: String,
    pub ulid: Ulid,
}

impl ThingId {
    pub fn new(instance: &str, space: SpaceName, kind: &str, ulid: Ulid) -> Result<Self, IdError> {
        if is_space_name(instance) && is_short_name(kind) {
            Ok(Self {
                instance: instance.to_owned(),
                space,
                kind: kind.to_owned(),
                ulid,
            })
        } else {
            Err(IdError::new("thing id", &format!("{instance}/…/{kind}")))
        }
    }

    /// The storage form of the ULID.
    pub fn uuid(&self) -> Uuid {
        to_uuid(self.ulid)
    }
}

impl fmt::Display for ThingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}/{}:{}/{}",
            self.instance, self.space, self.kind, self.ulid
        )
    }
}

impl FromStr for ThingId {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let err = || IdError::new("thing id", s);
        let (instance, rest) = s.split_once('/').ok_or_else(err)?;
        let (space, rest) = rest.split_once(':').ok_or_else(err)?;
        let (kind, ulid) = rest.split_once('/').ok_or_else(err)?;
        if ulid.len() != ulid::ULID_LEN {
            return Err(err());
        }
        Self::new(
            instance,
            space.parse().map_err(|_| err())?,
            kind,
            Ulid::from_string(ulid).map_err(|_| err())?,
        )
        .map_err(|_| err())
    }
}
string_form!(
    ThingId,
    "ThingId",
    "^[a-z][a-z0-9-]{0,15}/[a-z][a-z0-9-]{0,15}:[a-z][a-z0-9-]{0,47}/[0-9A-HJKMNP-TV-Z]{26}$"
);

/// A thing in a command: a thing id, or `$n` for the thing that command `n`
/// of the same batch creates.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThingRef {
    Thing(ThingId),
    Batch(u32),
}

impl fmt::Display for ThingRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Thing(id) => id.fmt(f),
            Self::Batch(n) => write!(f, "${n}"),
        }
    }
}

impl FromStr for ThingRef {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        match s.strip_prefix('$') {
            Some(n) => n
                .parse()
                .map(Self::Batch)
                .map_err(|_| IdError::new("thing reference", s)),
            None => s.parse().map(Self::Thing),
        }
    }
}

impl From<ThingId> for ThingRef {
    fn from(id: ThingId) -> Self {
        Self::Thing(id)
    }
}
string_form!(
    ThingRef,
    "ThingRef",
    "^(\\$[0-9]+|[a-z][a-z0-9-]{0,15}/[a-z][a-z0-9-]{0,15}:[a-z][a-z0-9-]{0,47}/[0-9A-HJKMNP-TV-Z]{26})$"
);

/// A pool: `thing#name`, or `thing` for the unnamed pool of a thing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PoolRef {
    pub thing: ThingRef,
    /// Empty for the unnamed pool.
    pub name: String,
}

impl fmt::Display for PoolRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.name.is_empty() {
            self.thing.fmt(f)
        } else {
            write!(f, "{}#{}", self.thing, self.name)
        }
    }
}

impl FromStr for PoolRef {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let err = || IdError::new("pool reference", s);
        match s.split_once('#') {
            Some((thing, name)) if is_short_name(name) => Ok(Self {
                thing: thing.parse().map_err(|_| err())?,
                name: name.to_owned(),
            }),
            Some(_) => Err(err()),
            None => Ok(Self {
                thing: s.parse().map_err(|_| err())?,
                name: String::new(),
            }),
        }
    }
}
string_form!(PoolRef, "PoolRef", "^[^#]+(#[a-z][a-z0-9-]{0,47})?$");

/// The id of an event: `instance/space/seq`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventId {
    pub instance: String,
    pub space: SpaceName,
    pub seq: i64,
}

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.instance, self.space, self.seq)
    }
}

impl FromStr for EventId {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let err = || IdError::new("event id", s);
        let mut parts = s.split('/');
        let (Some(instance), Some(space), Some(seq), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(err());
        };
        if !is_space_name(instance) {
            return Err(err());
        }
        Ok(Self {
            instance: instance.to_owned(),
            space: space.parse().map_err(|_| err())?,
            seq: seq.parse().ok().filter(|n| *n >= 0).ok_or_else(err)?,
        })
    }
}
string_form!(
    EventId,
    "EventId",
    "^[a-z][a-z0-9-]{0,15}/[a-z][a-z0-9-]{0,15}/[0-9]+$"
);

/// Defines the id of an engine object: `prefix_ULID`.
macro_rules! prefixed_id {
    ($(#[$doc:meta])* $ty:ident, $prefix:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $ty(pub Ulid);

        impl $ty {
            pub const PREFIX: &'static str = $prefix;

            /// The storage form.
            pub fn uuid(&self) -> Uuid {
                to_uuid(self.0)
            }

            pub fn from_uuid(uuid: Uuid) -> Self {
                Self(from_uuid(uuid))
            }
        }

        impl From<Ulid> for $ty {
            fn from(ulid: Ulid) -> Self {
                Self(ulid)
            }
        }

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "_{}"), self.0)
            }
        }

        impl FromStr for $ty {
            type Err = IdError;

            fn from_str(s: &str) -> Result<Self, IdError> {
                s.strip_prefix(concat!($prefix, "_"))
                    .filter(|rest| rest.len() == ulid::ULID_LEN)
                    .and_then(|rest| Ulid::from_string(rest).ok())
                    .map(Self)
                    .ok_or(IdError::new(concat!($prefix, " id"), s))
            }
        }

        string_form!(
            $ty,
            stringify!($ty),
            concat!("^", $prefix, "_[0-9A-HJKMNP-TV-Z]{26}$")
        );
    };
}

prefixed_id!(
    /// A branch.
    BranchId,
    "br"
);
prefixed_id!(
    /// A change set.
    ChangeSetId,
    "cs"
);
prefixed_id!(
    /// A hold on a pool.
    HoldId,
    "hold"
);
prefixed_id!(
    /// One command of a batch.
    CommandId,
    "cmd"
);
prefixed_id!(
    /// A screen.
    ScreenId,
    "scr"
);
prefixed_id!(
    /// A saved query. It is stable across revisions.
    QueryId,
    "qry"
);
prefixed_id!(
    /// A token.
    TokenId,
    "tok"
);
prefixed_id!(
    /// A request to the engineers.
    RequestId,
    "req"
);
prefixed_id!(
    /// A task.
    TaskId,
    "task"
);
prefixed_id!(
    /// A grant.
    GrantId,
    "grant"
);
prefixed_id!(
    /// An evidence item of a branch.
    EvidenceId,
    "evd"
);
prefixed_id!(
    /// A long-running operation.
    OperationId,
    "op"
);
prefixed_id!(
    /// A build of an export target.
    BuildId,
    "build"
);
prefixed_id!(
    /// A webhook.
    WebhookId,
    "hook"
);
prefixed_id!(
    /// One delivery of an event to a webhook.
    DeliveryId,
    "dlv"
);
prefixed_id!(
    /// One call. Logs, audit rows and problems carry it.
    CallId,
    "call"
);

#[cfg(test)]
mod tests {
    use super::*;

    const ULID: &str = "01JF3Z7T5K8M2Q9W4X6Y1B0C3D";

    #[test]
    fn thing_id_round_trip() {
        let text = format!("dc1/phy:device/{ULID}");
        let id: ThingId = text.parse().unwrap();
        assert_eq!(id.instance, "dc1");
        assert_eq!(id.space.as_str(), "phy");
        assert_eq!(id.kind, "device");
        assert_eq!(id.to_string(), text);
        assert_eq!(from_uuid(id.uuid()), id.ulid);
    }

    #[test]
    fn thing_id_refuses_bad_forms() {
        for text in [
            "",
            ULID,
            "dc1/phy:device",
            "dc1/phy/device/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
            "DC1/phy:device/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
            "dc1/phy:device/01JF3Z7T5K8M2Q9W4X6Y1B0C3",
        ] {
            assert!(text.parse::<ThingId>().is_err(), "{text}");
        }
    }

    #[test]
    fn word_forms() {
        let name: WordName = "facility/cooling".parse().unwrap();
        assert_eq!(name.alias(), "cooling");
        let pin: WordRef = "phy:facility/cooling@2".parse().unwrap();
        assert!(pin.is_pin());
        assert_eq!(pin.name, name);
        assert_eq!(pin.to_string(), "phy:facility/cooling@2");
        let local: WordRef = "facility/cooling".parse().unwrap();
        assert!(!local.is_pin());
        let path: FieldPath = "facility/cooling.airflow".parse().unwrap();
        assert_eq!(path.word, name);
        assert_eq!(path.field, "airflow");
        assert!("facility/cooling".parse::<FieldPath>().is_err());
        assert!("cooling".parse::<WordName>().is_err());
        assert!("phy:facility/cooling@0".parse::<WordRef>().is_err());
    }

    #[test]
    fn batch_and_pool_references() {
        assert_eq!("$0".parse::<ThingRef>().unwrap(), ThingRef::Batch(0));
        let pool: PoolRef = format!("dc1/phy:rack/{ULID}#front").parse().unwrap();
        assert_eq!(pool.name, "front");
        assert_eq!(pool.to_string(), format!("dc1/phy:rack/{ULID}#front"));
        let unnamed: PoolRef = "$3".parse().unwrap();
        assert_eq!(unnamed.thing, ThingRef::Batch(3));
        assert!(unnamed.name.is_empty());
    }

    #[test]
    fn prefixed_ids() {
        let id: BranchId = format!("br_{ULID}").parse().unwrap();
        assert_eq!(id.to_string(), format!("br_{ULID}"));
        assert_eq!(BranchId::from_uuid(id.uuid()), id);
        assert!(format!("cs_{ULID}").parse::<BranchId>().is_err());
        assert!("br_123".parse::<BranchId>().is_err());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<BranchId>(&json).unwrap(), id);
    }

    #[test]
    fn event_id_and_names() {
        let id: EventId = "dc1/phy/48213".parse().unwrap();
        assert_eq!(id.seq, 48213);
        assert!("dc1/phy/-1".parse::<EventId>().is_err());
        assert!(is_branch_name("fix/rack-7.b"));
        assert!(!is_branch_name("Fix"));
        assert!(is_team_handle("ab"));
        assert!(!is_team_handle("a"));
        assert!(!is_space_name("abcdefghijklmnopq"));
    }
}
