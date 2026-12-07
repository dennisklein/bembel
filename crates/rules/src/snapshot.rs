//! The rule snapshot: the records of one run in memory.
//! See `design/rules#rule-snapshot`.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bembel_core::field::{FieldDef, FieldType};
use bembel_core::id::{FieldPath, SpaceName, Ulid, WordRef};
use bembel_core::record::Record;

/// The variable `ctx` of an expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleContext {
    pub space: SpaceName,
    /// `main`, or the branch id.
    pub branch: String,
    pub change_set: Option<String>,
}

/// One relation that a relation function reads from a record.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Relation {
    /// `ref(r, 'alias.field')`.
    Ref(FieldPath),
    /// `parent(r)`. `ancestors(r)` follows it.
    Parent,
    /// `children(r, 'team/kind')`.
    Children(WordRef),
    /// `backrefs(r, 'alias.field')`.
    Backrefs(FieldPath),
    /// `edges(r, 'team/kind')`.
    Edges(WordRef),
    /// `peer(edge, r)`: the ends of an edge.
    Ends,
    /// `members(group)`.
    Members,
    /// `groups(r)`.
    Groups,
    /// `find('space:team/kind', 'alias.field', value)`. The loader computes
    /// the value for each record that the call starts from.
    Find {
        kind: WordRef,
        field: FieldPath,
        value: FindValue,
    },
    /// `observed(r, 'alias.field')` and `drift(r, 'alias.field')`: the
    /// observed values of the field.
    Observed(FieldPath),
    /// `passes(r, 'team/profile')`: the profile result of the record.
    Passes(WordRef),
}

/// Where the value of a `find` call comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FindValue {
    /// A literal, in canonical text.
    Literal(String),
    /// A field of `self`.
    Field(FieldPath),
    /// A member of `params`.
    Param(String),
}

/// What the evaluation knows of a field of the records of a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldMeta {
    pub ty: FieldType,
    /// True for a `sensitive` or `secret-ref` field: an agent never reads
    /// its values.
    pub redacted: bool,
}

/// The records that one run reads, as the run sees them: main, plus the
/// branch overlay, plus the merge result in a forecast.
///
/// The engine loads it: one SQL query for each relation call of the rules,
/// for all records of the run. A lookup that misses gives `rule.error`.
#[derive(Default)]
pub struct Snapshot {
    records: HashMap<Ulid, Arc<Record>>,
    relations: HashMap<(Ulid, Relation), Vec<Ulid>>,
    /// `find`: (kind, field, canonical value) to things.
    found: HashMap<(WordRef, FieldPath, String), Vec<Ulid>>,
    /// `passes`: (thing, profile) to the result.
    passes: HashMap<(Ulid, WordRef), bool>,
    /// Relations whose result is larger than the maximum size.
    too_large: HashSet<(Ulid, Relation)>,
    /// Data that a pack loads for its functions, by pack name.
    pack_data: HashMap<&'static str, Box<dyn Any + Send + Sync>>,
    /// The fields of the values of the records, from the words of their
    /// spaces.
    fields: HashMap<FieldPath, FieldMeta>,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("records", &self.records.len())
            .field("relations", &self.relations.len())
            .finish_non_exhaustive()
    }
}

impl Snapshot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, record: Arc<Record>) {
        self.records.insert(record.id.ulid, record);
    }

    pub fn record(&self, thing: Ulid) -> Option<&Arc<Record>> {
        self.records.get(&thing)
    }

    pub fn records(&self) -> impl Iterator<Item = &Arc<Record>> {
        self.records.values()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Stores the loaded result of one relation of one record.
    pub fn relate(&mut self, from: Ulid, relation: Relation, to: Vec<Ulid>) {
        self.relations.insert((from, relation), to);
    }

    /// The loaded result of a relation. `None`: the loader did not load it.
    pub fn related(&self, from: Ulid, relation: &Relation) -> Option<&[Ulid]> {
        self.relations
            .get(&(from, relation.clone()))
            .map(Vec::as_slice)
    }

    /// Stores the loaded result of one `find` call.
    pub fn found(&mut self, kind: WordRef, field: FieldPath, value: String, things: Vec<Ulid>) {
        self.found.insert((kind, field, value), things);
    }

    pub fn find(&self, kind: &WordRef, field: &FieldPath, value: &str) -> Option<&[Ulid]> {
        self.found
            .get(&(kind.clone(), field.clone(), value.to_owned()))
            .map(Vec::as_slice)
    }

    /// Stores the profile result of a record.
    pub fn set_passes(&mut self, thing: Ulid, profile: WordRef, passes: bool) {
        self.passes.insert((thing, profile), passes);
    }

    /// The profile result of a record. `None`: the loader did not load it.
    pub fn passes(&self, thing: Ulid, profile: &WordRef) -> Option<bool> {
        self.passes.get(&(thing, profile.clone())).copied()
    }

    /// Marks a relation whose result is larger than its maximum size. A
    /// lookup then gives an evaluation error.
    pub fn mark_too_large(&mut self, from: Ulid, relation: Relation) {
        self.too_large.insert((from, relation));
    }

    pub fn is_too_large(&self, from: Ulid, relation: &Relation) -> bool {
        self.too_large.contains(&(from, relation.clone()))
    }

    /// Stores the data of a pack, for example the taken units of each rack.
    pub fn set_pack_data<T: Any + Send + Sync>(&mut self, pack: &'static str, data: T) {
        self.pack_data.insert(pack, Box::new(data));
    }

    pub fn pack_data<T: Any + Send + Sync>(&self, pack: &str) -> Option<&T> {
        self.pack_data.get(pack)?.downcast_ref()
    }

    /// Describes a field of the values of the records. The evaluation
    /// gives the values of a record of any kind their type with it, and
    /// hides redacted values from an expression of an agent. A field that
    /// two spaces describe is redacted when one of them redacts it.
    pub fn describe(&mut self, path: FieldPath, def: &FieldDef) {
        let meta = FieldMeta {
            ty: def.ty,
            redacted: def.is_redacted_for_agents(),
        };
        self.fields
            .entry(path)
            .and_modify(|old| old.redacted |= meta.redacted)
            .or_insert(meta);
    }

    /// The description of a field. `None`: the loader did not describe it.
    pub fn field(&self, path: &FieldPath) -> Option<&FieldMeta> {
        self.fields.get(path)
    }
}
