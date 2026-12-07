//! The rule snapshot: the records of one run in memory.
//! See `design/rules#rule-snapshot`.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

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
    /// Data that a pack loads for its functions, by pack name.
    pack_data: HashMap<&'static str, Box<dyn Any + Send + Sync>>,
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

    /// Stores the data of a pack, for example the taken units of each rack.
    pub fn set_pack_data<T: Any + Send + Sync>(&mut self, pack: &'static str, data: T) {
        self.pack_data.insert(pack, Box::new(data));
    }

    pub fn pack_data<T: Any + Send + Sync>(&self, pack: &str) -> Option<&T> {
        self.pack_data.get(pack)?.downcast_ref()
    }
}
