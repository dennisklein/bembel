//! Request and answer types of the query, search, observation, screen and inventory operations.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::access::SubjectId;
use crate::branch::BranchSel;
use crate::context::{Context, ReadAt};
use crate::field::FieldDef;
use crate::id::{
    FieldPath, IdError, QueryId, RequestId, ScreenId, SpaceName, ThingId, Ulid, WordName, WordRef,
};
use crate::macros::{string_form, text_enum};
use crate::problem::Problem;
use crate::record::{ObservedValue, Record};
use crate::time::Timestamp;

/// The bare ULID of a thing in a path, for example `01JF3Z7T5K8M2Q9W4X6Y1B0C3D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThingUlid(pub Ulid);

impl fmt::Display for ThingUlid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for ThingUlid {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        if s.len() != ulid::ULID_LEN {
            return Err(IdError::new("thing", s));
        }
        Ulid::from_string(s)
            .map(Self)
            .map_err(|_| IdError::new("thing", s))
    }
}
string_form!(ThingUlid, "ThingUlid", "^[0-9A-HJKMNP-TV-Z]{26}$");

/// The path of an operation on one record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecordPath {
    /// The name of the space.
    pub space: SpaceName,
    /// The ULID of the thing.
    pub thing: ThingUlid,
}

/// The path of `things.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThingPath {
    /// The ULID of the thing.
    pub thing: ThingUlid,
}

/// The context of a read. See `design/data-model#contexts-and-as-of`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextParams {
    /// `main` (default), `branch:<id>` or `changeset:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// RFC 3339. Works on main only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
    /// The `seq` of an earlier answer. It repeats that read exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_seq: Option<i64>,
}

impl ContextParams {
    pub fn read_at(&self) -> ReadAt {
        ReadAt {
            context: self.context.unwrap_or_default(),
            as_of: self.as_of,
        }
    }
}

/// The query of `records.get`. `fields` may repeat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordGetQuery {
    /// `main` (default), `branch:<id>` or `changeset:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// RFC 3339. Works on main only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
    /// The `seq` of an earlier answer. It repeats that read exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_seq: Option<i64>,
    /// Field paths and CEL expressions. Each gives a member of `fields`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
}

/// A record with the `seq` of each space that an `as_of` read used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecordView {
    #[serde(flatten)]
    pub record: Record,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub as_of_seq: BTreeMap<SpaceName, i64>,
}

text_enum! {
    /// The kind of total that a list adds.
    CountMode, "count mode" {
        Estimate => "estimate",
        Exact => "exact",
    }
}

/// The body of `records.query`. See `design/contract#pagination`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordQuery {
    /// The kind: `team/name`, or a pin of a published kind of another space.
    pub of: WordRef,
    /// A CEL filter over `self` and `params`.
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// The values of the parameters of the filter, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    /// Field paths and CEL expressions. Each gives a member of `fields`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// Field paths. A leading `-` sorts down. The id ends each sort.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<String>,
    /// `main` (default), `branch:<id>` or `changeset:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// RFC 3339. Works on main only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
    /// The `seq` of an earlier answer. It repeats that read exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_seq: Option<i64>,
    /// Add a total to the answer: `estimate` or `exact`. Default: no total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<CountMode>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// One page of records.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RecordPage {
    pub items: Vec<Record>,
    /// Only `null` ends the list.
    pub next_page_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub as_of_seq: BTreeMap<SpaceName, i64>,
}

/// The query of `records.history`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    /// `main`, or a branch id. Default: main and the branches that the
    /// actor can read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchSel>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// The query of `things.lookup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookupQuery {
    /// `<name>:<value>` of a landscape key, for example `serial:CZ2D1A0B7`.
    pub key: String,
}

/// The query of `search.run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchQuery {
    /// The text to find, 1 to 256 characters.
    pub q: String,
    /// Space names, separated by commas. Default: all readable spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spaces: Option<String>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// One value that matches the search text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchMatch {
    /// A field path, `id`, or `key:<name>`.
    pub field: String,
    pub value: String,
}

/// One record of main that matches the search text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchHit {
    pub thing: ThingId,
    pub space: SpaceName,
    pub kind: WordName,
    pub matches: Vec<SearchMatch>,
}

/// The query of `observations.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationsQuery {
    /// Only values of this field path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<FieldPath>,
    /// Only values of this source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// RFC 3339. The values as they were at this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
}

/// One observed value of one field from one source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ObservationEntry {
    pub field: FieldPath,
    pub source: String,
    pub value: Value,
    pub as_of: Timestamp,
    pub received_at: Timestamp,
    /// True for the effective observed value of the field.
    #[serde(default)]
    pub effective: bool,
}

/// The answer of `observations.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ObservationList {
    pub thing: ThingId,
    /// The latest value of each field and source.
    pub latest: Vec<ObservationEntry>,
    /// Raw observations within the retention, newest first.
    pub raw: Vec<ObservationEntry>,
}

/// The query of `drift.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DriftQuery {
    /// Only records of this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<WordName>,
    /// Only this field path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<FieldPath>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// One field of a record whose intended value in main and effective
/// observed value differ.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriftItem {
    pub thing: ThingId,
    pub kind: WordName,
    pub field: FieldPath,
    pub intended: Value,
    pub observed: ObservedValue,
    /// When the drift started.
    pub since: Timestamp,
    /// True when the drift gave a finding: `drift.after` passed.
    pub reported: bool,
}

/// The query of `inventory.ansible` and `inventory.ansible-host`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InventoryQuery {
    /// A pinned team query: `name@revision`.
    pub query: String,
    /// `main` (default), `branch:<id>` or `changeset:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// RFC 3339. Works on main only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
}

/// The path of `inventory.ansible-host` and `inventory.chef-node`: a host
/// by its `fqdn` key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HostPath {
    /// The name of the space.
    pub space: SpaceName,
    /// The `fqdn` of the host.
    pub name: String,
}

/// The query of `inventory.chef-node`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChefNodeQuery {
    /// `main` (default), `branch:<id>` or `changeset:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// True: the answer holds `secret_refs`.
    #[serde(default)]
    pub secret_refs: bool,
}

/// The node data of `inventory.chef-node`. See `design/integrations#node-json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChefNode {
    pub bembel: Value,
}

text_enum! {
    /// Who sees a screen or a saved query.
    Reach, "reach" {
        Me => "me",
        Team => "team",
    }
}

// The macro makes the enum; it takes no `#[default]`.
#[allow(clippy::derivable_impls)]
impl Default for Reach {
    fn default() -> Self {
        Reach::Me
    }
}

/// The path of a screen or a saved query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NamePath {
    /// The name of the screen or the query.
    pub name: String,
}

/// A colour setting: a CEL value and a map from values to theme tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Colour {
    pub value: String,
    pub map: BTreeMap<String, String>,
}

/// A label setting of a named part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// `end` or `middle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<String>,
}

/// One panel of a screen: a view type with its settings.
/// See `design/screens#settings`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    pub id: String,
    pub view: String,
    /// A kind, or `selection(<panel>)`.
    pub of: String,
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub uses: BTreeMap<String, WordRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<Colour>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<Label>,
    /// A list of field paths, or `gap(<profile>)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub print: Option<Value>,
    /// Named part to style properties.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub style: BTreeMap<String, BTreeMap<String, Value>>,
}

/// A link: the selection of one panel goes to a parameter or a panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub from: String,
    /// `params.<name>` or a panel id.
    pub selection: String,
}

/// A screen declaration. See `design/screens#screen-declaration`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScreenDecl {
    /// The name. It equals the name in the path.
    pub screen: String,
    /// The title of the screen.
    pub title: String,
    /// Who sees the screen: `me` (default) or `team`.
    #[serde(default)]
    pub reach: Reach,
    /// The screen that this one copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<ScreenId>,
    /// The default context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// The parameters of the screen, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, FieldDef>,
    /// The outer tree of splits and tabs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Value>,
    /// The panels of the screen.
    pub panels: Vec<Panel>,
    /// The links from the selection of a panel to a parameter or a panel.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// The print settings: paper size, orientation and page breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub print: Option<Value>,
}

/// A stored screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Screen {
    pub id: ScreenId,
    pub name: String,
    /// The person of a personal screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<SubjectId>,
    /// The handle of the team of a team default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    pub reach: Reach,
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_from: Option<ScreenId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied_revision: Option<u32>,
    pub declaration: ScreenDecl,
}

/// The body of `screens.share`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShareScreen {
    /// The handle of the team.
    pub team: String,
}

/// A saved query declaration. See `design/screens#saved-queries`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryDecl {
    /// The name. It equals the name in the path.
    pub query: String,
    /// Who sees the query: `me` (default) or `team`.
    #[serde(default)]
    pub reach: Reach,
    /// The handle of the owner team, for `reach: team`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    /// The space of the query. Default: the space of a pinned `of`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
    /// The kind: `team/name`, or a pin of a published kind of another space.
    pub of: WordRef,
    /// A CEL filter over `self` and `params`.
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// The parameters of the query, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, FieldDef>,
    /// Field paths and CEL expressions. Each gives a member of `fields`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// `bembel_<name>` to a field path or a CEL expression.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    /// Field paths. A leading `-` sorts down. The id ends each sort.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<String>,
}

/// One revision of a saved query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SavedQuery {
    /// Stable across revisions.
    pub id: QueryId,
    pub name: String,
    /// The person of a personal query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<SubjectId>,
    /// The handle of the team of a team query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    pub reach: Reach,
    pub space: SpaceName,
    pub revision: u32,
    pub deleted: bool,
    pub created_at: Timestamp,
    pub declaration: QueryDecl,
}

/// The query of `queries.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryListQuery {
    /// Only queries of this space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
}

/// The query of `queries.get`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryGetQuery {
    /// The revision of the query. Default: the latest revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    /// The space of the query. Default: the own query, else the team query
    /// of a readable space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
}

/// The body of `queries.run`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryRun {
    /// The revision of the query. Default: the latest revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    /// The space of the query. Default: the own query, else the team query
    /// of a readable space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
    /// `main` (default), `branch:<id>` or `changeset:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// RFC 3339. Works on main only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
    /// The `seq` of an earlier answer. It repeats that read exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_seq: Option<i64>,
    /// The values of the parameters of the query, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    /// Add a total to the answer: `estimate` or `exact`. Default: no total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<CountMode>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

text_enum! {
    /// The state of a request to the engineers.
    RequestState, "request state" {
        Open => "open",
        Accepted => "accepted",
        Done => "done",
        Declined => "declined",
    }
}

/// The body of `requests.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewRequest {
    /// A short title of the request.
    pub title: String,
    /// What the author wants.
    pub wish: String,
    /// Why: the case for the change.
    pub case: String,
}

/// A request to the engineers: the fifth change door.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Request {
    pub id: RequestId,
    pub author: SubjectId,
    pub title: String,
    pub wish: String,
    pub case: String,
    pub state: RequestState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub votes: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The query of `requests.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestListQuery {
    /// Only requests in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<RequestState>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// The body of `requests.vote`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestVote {
    /// A note with the vote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The body of `requests.update`. An absent member stays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestUpdate {
    /// The new state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<RequestState>,
    /// The new note. The author reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The path of `requests.vote` and `requests.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RequestPath {
    /// The id of the request.
    pub req: RequestId,
}

/// Types with the context members of a read.
macro_rules! with_context {
    ($($ty:ty),*) => {$(
        impl $ty {
            /// The context members as one value.
            pub fn context_params(&self) -> ContextParams {
                ContextParams {
                    context: self.context,
                    as_of: self.as_of,
                    as_of_seq: self.as_of_seq,
                }
            }
        }
    )*};
}
with_context!(RecordGetQuery, RecordQuery, QueryRun);

/// The page size of a list call: 100 by default, at most 1000.
pub fn page_size(size: Option<u32>) -> Result<u32, Problem> {
    crate::page::PageParams {
        page_size: size,
        page_token: None,
    }
    .size()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn thing_ulids_in_paths() {
        let ulid: ThingUlid = "01JF3Z7T5K8M2Q9W4X6Y1B0C3D".parse().unwrap();
        assert_eq!(ulid.to_string(), "01JF3Z7T5K8M2Q9W4X6Y1B0C3D");
        assert!("01JF3Z7T5K8M2Q9W4X6Y1B0C3".parse::<ThingUlid>().is_err());
        assert!(
            "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D"
                .parse::<ThingUlid>()
                .is_err()
        );
    }

    #[test]
    fn a_query_body_with_context_and_page() {
        let query: RecordQuery = serde_json::from_value(json!({
            "of": "config/host",
            "where": "self.host.role == params.role",
            "params": {"role": "compute"},
            "sort": ["-config/host.fqdn"],
            "context": "main",
            "as_of": "2026-11-04T18:02:41Z",
            "page_size": 50
        }))
        .unwrap();
        assert_eq!(query.of.to_string(), "config/host");
        assert!(query.context_params().as_of.is_some());
        assert_eq!(query.page_size, Some(50));
        let bad = json!({"of": "config/host", "colour": "red"});
        assert!(serde_json::from_value::<RecordQuery>(bad).is_err());
    }

    #[test]
    fn a_saved_query_declaration() {
        let decl: QueryDecl = serde_json::from_value(json!({
            "query": "ansible-hosts", "reach": "team", "team": "infra",
            "of": "cfg:config/host@1",
            "where": "self.state in ['provisioning', 'active', 'maintenance']",
            "fields": ["host.fqdn", "host.role"],
            "vars": {"bembel_role": "host.role"},
            "sort": ["host.fqdn"]
        }))
        .unwrap();
        assert_eq!(decl.reach, Reach::Team);
        assert!(decl.of.is_pin());
        assert_eq!(decl.vars["bembel_role"], "host.role");
    }

    #[test]
    fn a_screen_declaration() {
        let decl: ScreenDecl = serde_json::from_value(json!({
            "screen": "row-b-readiness", "title": "Row B readiness",
            "params": {"row": {"type": "string"}},
            "panels": [{"id": "racks", "view": "tree", "of": "phy:physical/rack@1",
                        "where": "self.rack.name == params.row"}],
            "links": [{"from": "racks", "selection": "params.rack"}]
        }))
        .unwrap();
        assert_eq!(decl.reach, Reach::Me);
        assert_eq!(
            decl.panels[0].filter.as_deref(),
            Some("self.rack.name == params.row")
        );
        let bad = json!({"screen": "x", "title": "x", "panels": [], "slot": "x"});
        assert!(serde_json::from_value::<ScreenDecl>(bad).is_err());
    }
}
