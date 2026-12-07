//! The snapshot loader of rule runs and reads: one query for each relation
//! call, for all records of a depth. See `design/rules#rule-snapshot`.
//!
//! A [`Reader`] gives the view of each space. A rule run reads its branch
//! in its own space and main in the other spaces. A read call reads the
//! views of its context, with its access checks and its `as_of` seq.
//! [`load`] fills the relations, derives the values of `from` fields,
//! computes the members of computed groups and the `passes()` results.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use bembel_core::field::{End, FieldType, Max};
use bembel_core::id::{FieldPath, SpaceName, ThingId, Ulid, WordName, WordRef, from_uuid, to_uuid};
use bembel_core::record::{ObservedValue, Record};
use bembel_core::value::canonical_text;
use bembel_core::word::{Declaration, Word, WordState};
use bembel_core::{Code, Result, Timestamp};
use bembel_rules::{
    CheckEnv, Checked, EvalInput, FindValue, Relation, RelationCall, Snapshot, Usage,
    Value as RuleValue, WordLookup,
};
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::engine::Engine;
use crate::pack::SnapshotScope;
use crate::read::{ReadCx, ReadRow, SpaceView, observed_rows, order_by_sources, record_of_row};
use crate::wordset::WordSet;

/// The most records of a list relation.
const MAX_LIST: usize = 1000;
/// The most parents that `ancestors` follows.
const MAX_TREE: usize = bembel_core::limits::TREE_DEPTH;
/// The most nested evaluations: a `passes()` call in a rule of a profile,
/// and the filter of a computed group, each add one level.
pub(crate) const MAX_NESTING: u8 = 3;

/// Gives the view of each space that a snapshot reads.
pub(crate) struct Reader<'r, 'a> {
    pub engine: &'r Engine,
    /// `now` of the expressions.
    pub now: Timestamp,
    /// A read call. `None`: a rule run, which reads main of other spaces.
    rx: Option<&'r mut ReadCx<'a>>,
    /// The views of a rule run, by space.
    runs: HashMap<SpaceName, Option<Arc<SpaceView>>>,
    /// The `params` of a query, for `find()`.
    params: BTreeMap<String, RuleValue>,
}

impl<'r, 'a> Reader<'r, 'a> {
    /// The reader of a rule run in `home`.
    pub fn run(engine: &'r Engine, home: &Arc<SpaceView>, now: Timestamp) -> Self {
        let mut runs = HashMap::new();
        runs.insert(home.name.clone(), Some(home.clone()));
        Self {
            engine,
            now,
            rx: None,
            runs,
            params: BTreeMap::new(),
        }
    }

    /// The reader of a read call.
    pub fn read(engine: &'r Engine, rx: &'r mut ReadCx<'a>, now: Timestamp) -> Self {
        Self {
            engine,
            now,
            rx: Some(rx),
            runs: HashMap::new(),
            params: BTreeMap::new(),
        }
    }

    pub fn with_params(mut self, params: Option<&BTreeMap<String, RuleValue>>) -> Self {
        self.params = params.cloned().unwrap_or_default();
        self
    }

    /// The view of a space. `None`: the space does not exist, or the
    /// reader cannot read it.
    pub async fn view(
        &mut self,
        conn: &mut Conn,
        space: &SpaceName,
    ) -> Result<Option<Arc<SpaceView>>> {
        if let Some(rx) = self.rx.as_deref_mut() {
            return match self.engine.view(conn, rx, space).await {
                Ok(view) => Ok(view),
                Err(problem) if problem.is(Code::NotFound) => Ok(None),
                Err(problem) => Err(problem),
            };
        }
        if let Some(view) = self.runs.get(space) {
            return Ok(view.clone());
        }
        let view = match bembel_store::landscape::space_by_name(conn, space.as_str())
            .await
            .db()?
        {
            Some(row) => {
                let (main, words) = self.engine.main_words(conn, space, &row).await?;
                Some(Arc::new(SpaceView {
                    row,
                    name: space.clone(),
                    main,
                    branch: None,
                    as_of_seq: None,
                    words,
                }))
            }
            None => None,
        };
        self.runs.insert(space.clone(), view.clone());
        Ok(view)
    }

    /// The time of observed values: the `as_of` time of a read, else now.
    fn observed_at(&self) -> Option<Timestamp> {
        self.rx.as_ref().and_then(|rx| rx.params.as_of)
    }
}

/// The `parent: true` field of a kind.
pub(crate) fn parent_path(words: &WordSet, kind: &WordName) -> Option<FieldPath> {
    let word = words.get(kind)?;
    let (name, _) = word
        .declaration
        .fields()?
        .iter()
        .find(|(_, def)| def.parent && def.ty == FieldType::Ref)?;
    FieldPath::new(kind.clone(), name).ok()
}

/// The end fields `a` and `b` of an edge kind.
pub(crate) fn end_paths(word: &Word) -> Option<(FieldPath, FieldPath)> {
    let fields = word.declaration.fields()?;
    let end = |which: End| {
        fields
            .iter()
            .find(|(_, def)| def.end == Some(which) && def.ty == FieldType::Ref)
            .and_then(|(name, _)| FieldPath::new(word.name.clone(), name).ok())
    };
    Some((end(End::A)?, end(End::B)?))
}

/// The membership kinds: edge kinds with `max: none` on both ends.
pub(crate) fn memberships(words: &WordSet) -> Vec<(FieldPath, FieldPath)> {
    words
        .iter()
        .filter(|w| matches!(w.declaration, Declaration::Kind(_)))
        .filter_map(|w| {
            let (a, b) = end_paths(w)?;
            let open = |p: &FieldPath| {
                w.declaration
                    .fields()
                    .and_then(|f| f.get(&p.field))
                    .is_some_and(|d| d.max == Some(Max::None))
            };
            (open(&a) && open(&b)).then_some((a, b))
        })
        .collect()
}

/// The filter fields of computed groups of a kind: `text` fields with
/// `members`, and the kind of the members.
pub(crate) fn group_fields(words: &WordSet, kind: &WordName) -> Vec<(FieldPath, WordRef)> {
    words
        .fields_of(kind)
        .into_iter()
        .filter(|(_, def)| def.ty == FieldType::Text)
        .filter_map(|(path, def)| Some((path, def.members.clone()?)))
        .collect()
}

/// The kinds of the words with computed groups: kind, filter field and
/// the kind of the members.
pub(crate) fn group_kinds(words: &WordSet) -> Vec<(WordName, FieldPath, WordRef)> {
    words
        .iter()
        .filter(|w| w.state != WordState::Retired && matches!(w.declaration, Declaration::Kind(_)))
        .flat_map(|w| {
            group_fields(words, &w.name)
                .into_iter()
                .map(|(path, member)| (w.name.clone(), path, member))
        })
        .collect()
}

/// The space of a word that a field path names: the space of the words,
/// or the space of a pin with that name.
fn space_of_word(words: &WordSet, word: &WordName) -> SpaceName {
    if words.get(word).is_some() {
        return words.space().clone();
    }
    words
        .pins()
        .find(|(pin, _)| pin.name == *word)
        .and_then(|(pin, _)| pin.space.clone())
        .unwrap_or_else(|| words.space().clone())
}

/// The thing that a value names, when it is a thing id.
pub(crate) fn thing_of(value: &Value) -> Option<Ulid> {
    value.as_str()?.parse::<ThingId>().ok().map(|id| id.ulid)
}

/// The thing ids that the values of a record name.
pub(crate) fn named_things(vals: &Value) -> Vec<Ulid> {
    let mut out = Vec::new();
    if let Value::Object(map) = vals {
        for value in map.values() {
            match value {
                Value::Array(items) => out.extend(items.iter().filter_map(thing_of)),
                other => out.extend(thing_of(other)),
            }
        }
    }
    out
}

/// The things of a space that a branch sees, of some kinds or of all
/// kinds. The impact set uses it.
pub(crate) async fn things_of_kinds(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    main: Uuid,
    kinds: Option<&[String]>,
) -> Result<Vec<Uuid>> {
    let rows: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT DISTINCT ON (r.thing) r.thing, r.deleted \
         FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND r.branch IN ($2, $3) \
         AND ($4::text[] IS NULL OR t.kind = ANY($4)) \
         ORDER BY r.thing, (r.branch = $2) DESC",
    )
    .bind(space)
    .bind(branch)
    .bind(main)
    .bind(kinds)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .filter(|(_, deleted)| !deleted)
        .map(|(thing, _)| thing)
        .collect())
}

/// The records of a space, as a branch sees them, whose value at one of
/// `paths` is one of `values`: (thing, path, value). The impact set uses
/// it.
pub(crate) async fn referring(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    main: Uuid,
    paths: &[String],
    values: &[String],
) -> Result<Vec<(Uuid, String, String)>> {
    if paths.is_empty() || values.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "WITH hit AS ( \
           SELECT DISTINCT r.thing FROM record r CROSS JOIN unnest($4::text[]) AS p(path) \
           WHERE r.space = $1 AND r.branch IN ($2, $3) AND r.vals ->> p.path = ANY($5) \
         ), view AS ( \
           SELECT DISTINCT ON (r.thing) r.thing, r.vals, r.deleted \
           FROM record r JOIN hit USING (thing) \
           WHERE r.space = $1 AND r.branch IN ($2, $3) \
           ORDER BY r.thing, (r.branch = $2) DESC \
         ) \
         SELECT v.thing, p.path, v.vals ->> p.path \
         FROM view v CROSS JOIN unnest($4::text[]) AS p(path) \
         WHERE NOT v.deleted AND v.vals ->> p.path = ANY($5)",
    )
    .bind(space)
    .bind(branch)
    .bind(main)
    .bind(paths)
    .bind(values)
    .fetch_all(conn)
    .await
    .db()
}

/// A record of a view whose value at `path` names `target`.
#[derive(Debug, Clone, FromRow)]
struct PointRow {
    #[sqlx(flatten)]
    row: ReadRow,
    path: String,
    target: String,
}

const POINTING: &str = "WITH hit AS ( \
       SELECT DISTINCT r.thing FROM record r CROSS JOIN unnest($4::text[]) AS p(path) \
       WHERE r.space = $1 AND r.branch IN ($2, $3) AND r.vals ->> p.path = ANY($5) \
     ), view AS ( \
       SELECT DISTINCT ON (r.thing) r.* FROM record r JOIN hit USING (thing) \
       WHERE r.space = $1 AND r.branch IN ($2, $3) ORDER BY r.thing, (r.branch = $2) DESC \
     ) \
     SELECT v.thing, t.id_text, t.kind, v.is_home, v.vals, v.estimates, v.sketch, v.lc_state, \
     v.seq, v.deleted, p.path, v.vals ->> p.path AS target \
     FROM view v JOIN thing t ON t.ulid = v.thing CROSS JOIN unnest($4::text[]) AS p(path) \
     WHERE NOT v.deleted AND v.vals ->> p.path = ANY($5)";

const POINTING_AS_OF: &str = "SELECT r.thing, t.id_text, t.kind, r.is_home, r.vals, \
     r.estimates, r.sketch, r.lc_state, lower(r.seqs) AS seq, r.deleted, p.path, \
     r.vals ->> p.path AS target \
     FROM record_history r JOIN thing t ON t.ulid = r.thing \
     CROSS JOIN unnest($3::text[]) AS p(path) \
     WHERE r.space = $1 AND r.branch = $2 AND r.seqs @> $5::bigint AND NOT r.deleted \
     AND r.vals ->> p.path = ANY($4)";

/// The records of a view whose value at one of `paths` is one of `values`.
async fn pointing_rows(
    conn: &mut Conn,
    view: &SpaceView,
    paths: &[String],
    values: &[String],
) -> Result<Vec<PointRow>> {
    if paths.is_empty() || values.is_empty() {
        return Ok(Vec::new());
    }
    match view.as_of_seq {
        Some(seq) => sqlx::query_as(POINTING_AS_OF)
            .bind(view.id())
            .bind(view.main)
            .bind(paths)
            .bind(values)
            .bind(seq)
            .fetch_all(conn)
            .await
            .db(),
        None => sqlx::query_as(POINTING)
            .bind(view.id())
            .bind(view.overlay())
            .bind(view.main)
            .bind(paths)
            .bind(values)
            .fetch_all(conn)
            .await
            .db(),
    }
}

const KIND_ROWS: &str = "SELECT DISTINCT ON (r.thing) r.thing, t.id_text, t.kind, r.is_home, \
     r.vals, r.estimates, r.sketch, r.lc_state, r.seq, r.deleted \
     FROM record r JOIN thing t ON t.ulid = r.thing \
     WHERE r.space = $1 AND r.branch IN ($2, $3) AND t.kind = $4 \
     ORDER BY r.thing, (r.branch = $2) DESC";

const KIND_ROWS_AS_OF: &str = "SELECT r.thing, t.id_text, t.kind, r.is_home, r.vals, \
     r.estimates, r.sketch, r.lc_state, lower(r.seqs) AS seq, r.deleted \
     FROM record_history r JOIN thing t ON t.ulid = r.thing \
     WHERE r.space = $1 AND r.branch = $2 AND r.seqs @> $4::bigint AND t.kind = $3 \
     ORDER BY r.thing";

/// The records of a kind in a view.
async fn kind_rows(conn: &mut Conn, view: &SpaceView, kind: &WordName) -> Result<Vec<ReadRow>> {
    let rows: Vec<ReadRow> = match view.as_of_seq {
        Some(seq) => {
            sqlx::query_as(KIND_ROWS_AS_OF)
                .bind(view.id())
                .bind(view.main)
                .bind(kind.to_string())
                .bind(seq)
                .fetch_all(conn)
                .await
        }
        None => {
            sqlx::query_as(KIND_ROWS)
                .bind(view.id())
                .bind(view.overlay())
                .bind(view.main)
                .bind(kind.to_string())
                .fetch_all(conn)
                .await
        }
    }
    .db()?;
    Ok(rows.into_iter().filter(|r| !r.deleted).collect())
}

/// A computed group of the home space: the group, its filter and the kind
/// of its members.
#[derive(Debug, Clone)]
struct Group {
    thing: Ulid,
    member: WordRef,
    filter: String,
}

/// The pairs of a membership relation, and the things whose relation
/// failed.
#[derive(Debug, Default)]
struct Pairs {
    pairs: Vec<(Ulid, Ulid)>,
    failed: HashSet<Ulid>,
}

struct Loader<'l, 'r, 'a> {
    reader: &'l mut Reader<'r, 'a>,
    /// The space of the expressions.
    home: Arc<SpaceView>,
    nested: u8,
    records: HashMap<Ulid, Record>,
    /// The view of each space that holds a record of the snapshot.
    views: HashMap<SpaceName, Arc<SpaceView>>,
    /// Things that no view holds.
    absent: HashSet<Ulid>,
    relations: HashMap<(Ulid, Relation), Vec<Ulid>>,
    too_large: HashSet<(Ulid, Relation)>,
    found: Vec<(WordRef, FieldPath, String, Vec<Ulid>)>,
    passes: BTreeMap<WordRef, BTreeSet<Ulid>>,
    /// The records of a kind in a space, for computed groups.
    kinds: HashMap<(SpaceName, WordName), Option<Vec<Record>>>,
    /// The computed groups of the home space.
    groups: Option<Vec<Group>>,
}

impl Loader<'_, '_, '_> {
    fn insert(&mut self, view: &Arc<SpaceView>, record: Record) {
        self.views
            .entry(view.name.clone())
            .or_insert_with(|| view.clone());
        self.records.entry(record.id.ulid).or_insert(record);
    }

    /// Loads the records of things: the record of the home space, else the
    /// record of the home space of the thing.
    async fn fetch(
        &mut self,
        conn: &mut Conn,
        things: impl IntoIterator<Item = Ulid>,
    ) -> Result<()> {
        let missing: Vec<Ulid> = things
            .into_iter()
            .filter(|t| !self.records.contains_key(t) && !self.absent.contains(t))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let engine = self.reader.engine;
        let home = self.home.clone();
        let uuids: Vec<Uuid> = missing.iter().map(|t| to_uuid(*t)).collect();
        let mut seen: HashSet<Uuid> = HashSet::new();
        for row in engine.view_rows(conn, &home, &uuids).await? {
            seen.insert(row.thing);
            if !row.deleted {
                let record = record_of_row(&home, &row)?;
                self.insert(&home, record);
            }
        }
        let others: Vec<Uuid> = uuids
            .iter()
            .copied()
            .filter(|t| !seen.contains(t))
            .collect();
        if !others.is_empty() {
            let homes: Vec<(Uuid, String)> = sqlx::query_as(
                "SELECT t.ulid, s.name FROM thing t JOIN space s ON s.id = t.home_space \
                 WHERE t.ulid = ANY($1)",
            )
            .bind(&others)
            .fetch_all(&mut *conn)
            .await
            .db()?;
            let mut by_space: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
            for (thing, space) in homes {
                by_space.entry(space).or_default().push(thing);
            }
            for (space, things) in by_space {
                let Ok(space) = space.parse::<SpaceName>() else {
                    continue;
                };
                if space == home.name {
                    continue;
                }
                let Some(view) = self.reader.view(conn, &space).await? else {
                    continue;
                };
                for row in engine.view_rows(conn, &view, &things).await? {
                    if !row.deleted {
                        let record = record_of_row(&view, &row)?;
                        self.insert(&view, record);
                    }
                }
            }
        }
        for thing in missing {
            if !self.records.contains_key(&thing) {
                self.absent.insert(thing);
            }
        }
        Ok(())
    }

    fn present(&self, things: impl IntoIterator<Item = Ulid>) -> Vec<Ulid> {
        let mut seen = HashSet::new();
        things
            .into_iter()
            .filter(|t| self.records.contains_key(t) && seen.insert(*t))
            .collect()
    }

    fn relate(&mut self, from: Ulid, relation: &Relation, to: Vec<Ulid>, max: usize) {
        if to.len() > max {
            self.too_large.insert((from, relation.clone()));
        }
        self.relations.insert((from, relation.clone()), to);
    }

    fn view_of(&self, thing: Ulid) -> Option<Arc<SpaceView>> {
        let record = self.records.get(&thing)?;
        self.views.get(&record.space).cloned()
    }

    fn value_thing(&self, thing: Ulid, path: &FieldPath) -> Option<Ulid> {
        self.records
            .get(&thing)?
            .values
            .get(path)
            .and_then(thing_of)
    }

    /// The records of a view that point to the frontier at one of
    /// `paths`, by frontier thing.
    async fn pointing(
        &mut self,
        conn: &mut Conn,
        view: &Arc<SpaceView>,
        frontier: &[Ulid],
        paths: &[FieldPath],
    ) -> Result<HashMap<Ulid, Vec<(Ulid, FieldPath)>>> {
        let mut texts = Vec::new();
        let mut by_text = HashMap::new();
        for thing in frontier {
            if let Some(record) = self.records.get(thing) {
                let text = record.id.to_string();
                by_text.insert(text.clone(), *thing);
                texts.push(text);
            }
        }
        let path_texts: Vec<String> = paths.iter().map(ToString::to_string).collect();
        let rows = pointing_rows(conn, view, &path_texts, &texts).await?;
        let mut out: HashMap<Ulid, Vec<(Ulid, FieldPath)>> = HashMap::new();
        for point in rows {
            let (Some(target), Ok(path)) = (by_text.get(&point.target), point.path.parse()) else {
                continue;
            };
            let thing = from_uuid(point.row.thing);
            if !self.records.contains_key(&thing) {
                let record = record_of_row(view, &point.row)?;
                self.insert(view, record);
            }
            out.entry(*target).or_default().push((thing, path));
        }
        Ok(out)
    }

    /// The records of a kind in a space. `None`: the reader cannot read
    /// the space.
    async fn kind_records(
        &mut self,
        conn: &mut Conn,
        space: &SpaceName,
        kind: &WordName,
    ) -> Result<Option<Vec<Record>>> {
        let key = (space.clone(), kind.clone());
        if let Some(found) = self.kinds.get(&key) {
            return Ok(found.clone());
        }
        let found = match self.reader.view(conn, space).await? {
            Some(view) => {
                self.views
                    .entry(view.name.clone())
                    .or_insert_with(|| view.clone());
                let rows = kind_rows(conn, &view, kind).await?;
                Some(
                    rows.iter()
                        .map(|row| record_of_row(&view, row))
                        .collect::<Result<Vec<_>>>()?,
                )
            }
            None => None,
        };
        self.kinds.insert(key, found.clone());
        Ok(found)
    }

    /// The candidates that pass the filter of a computed group. `None`:
    /// the filter does not check, or it nests too deep.
    async fn filter(
        &mut self,
        conn: &mut Conn,
        view: &Arc<SpaceView>,
        member: &WordRef,
        filter: &str,
        candidates: &[Record],
    ) -> Result<Option<Vec<Record>>> {
        if self.nested >= MAX_NESTING {
            return Ok(None);
        }
        let engine = self.reader.engine;
        let checked: Checked = {
            let none = BTreeMap::new();
            let params = BTreeMap::new();
            let env = CheckEnv {
                words: &view.words,
                on: member,
                usage: Usage::Filter,
                uses: &none,
                params: &params,
                agent: false,
            };
            match engine.rules.check(filter, &env) {
                Ok(checked) => checked,
                Err(_) => return Ok(None),
            }
        };
        if candidates.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let snapshot = Box::pin(load(
            conn,
            self.reader,
            view,
            &checked.relations,
            &[],
            candidates.to_vec(),
            self.nested + 1,
        ))
        .await?;
        let (ctx, now) = (view.rule_context(), self.reader.now);
        let rules = engine.rules.clone();
        let things: Vec<Ulid> = candidates.iter().map(|c| c.id.ulid).collect();
        let hits = crate::rules_run::blocking(move || {
            let params = BTreeMap::new();
            things
                .iter()
                .filter_map(|thing| {
                    let this = snapshot.record(*thing)?;
                    let input = EvalInput {
                        this,
                        now,
                        ctx: &ctx,
                        params: Some(&params),
                        snapshot: &snapshot,
                    };
                    matches!(rules.eval(&checked, &input), Ok(RuleValue::Bool(true)))
                        .then(|| Record::clone(this))
                })
                .collect()
        })
        .await?;
        Ok(Some(hits))
    }

    /// The computed groups of the home space, with their records.
    async fn home_groups(&mut self, conn: &mut Conn) -> Result<Vec<Group>> {
        if let Some(groups) = &self.groups {
            return Ok(groups.clone());
        }
        let home = self.home.clone();
        let mut groups = Vec::new();
        for (kind, path, member) in group_kinds(&home.words) {
            let records = self
                .kind_records(conn, &home.name, &kind)
                .await?
                .unwrap_or_default();
            for record in records {
                let Some(filter) = record.values.get(&path).and_then(Value::as_str) else {
                    continue;
                };
                groups.push(Group {
                    thing: record.id.ulid,
                    member: member.clone(),
                    filter: filter.to_owned(),
                });
                self.insert(&home, record);
            }
        }
        self.groups = Some(groups.clone());
        Ok(groups)
    }

    /// The members of computed groups in the frontier: (group, member).
    async fn computed_members(&mut self, conn: &mut Conn, frontier: &[Ulid]) -> Result<Pairs> {
        let mut out = Pairs::default();
        for group in frontier {
            let (Some(view), Some(record)) = (self.view_of(*group), self.records.get(group)) else {
                continue;
            };
            let filters: Vec<(WordRef, String)> = group_fields(&view.words, &record.kind)
                .into_iter()
                .filter_map(|(path, member)| {
                    let filter = record.values.get(&path)?.as_str()?.to_owned();
                    Some((member, filter))
                })
                .collect();
            for (member, filter) in filters {
                let space = member.space.clone().unwrap_or_else(|| view.name.clone());
                let candidates = self.kind_records(conn, &space, &member.name).await?;
                let (Some(candidates), Some(members_view)) =
                    (candidates, self.views.get(&space).cloned())
                else {
                    out.failed.insert(*group);
                    continue;
                };
                match self
                    .filter(conn, &view, &member, &filter, &candidates)
                    .await?
                {
                    Some(hits) => {
                        for hit in hits {
                            out.pairs.push((*group, hit.id.ulid));
                            self.insert(&members_view, hit);
                        }
                    }
                    None => {
                        out.failed.insert(*group);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The computed groups of the home space that the frontier records
    /// are members of: (member, group).
    async fn computed_groups(&mut self, conn: &mut Conn, frontier: &[Ulid]) -> Result<Pairs> {
        let mut out = Pairs::default();
        let groups = self.home_groups(conn).await?;
        let home = self.home.clone();
        for group in groups {
            let space = group
                .member
                .space
                .clone()
                .unwrap_or_else(|| home.name.clone());
            let targets: Vec<Record> = frontier
                .iter()
                .filter_map(|t| self.records.get(t))
                .filter(|r| r.kind == group.member.name && r.space == space)
                .cloned()
                .collect();
            if targets.is_empty() {
                continue;
            }
            match self
                .filter(conn, &home, &group.member, &group.filter, &targets)
                .await?
            {
                Some(hits) => out
                    .pairs
                    .extend(hits.iter().map(|hit| (hit.id.ulid, group.thing))),
                None => out.failed.extend(targets.iter().map(|t| t.id.ulid)),
            }
        }
        Ok(out)
    }

    /// Loads one relation for the frontier and returns the new records.
    async fn apply(
        &mut self,
        conn: &mut Conn,
        relation: &Relation,
        frontier: &[Ulid],
    ) -> Result<Vec<Ulid>> {
        let mut reached = Vec::new();
        match relation {
            Relation::Ref(path) => {
                let targets: Vec<(Ulid, Option<Ulid>)> = frontier
                    .iter()
                    .map(|t| (*t, self.value_thing(*t, path)))
                    .collect();
                self.fetch(conn, targets.iter().filter_map(|(_, to)| *to))
                    .await?;
                for (from, to) in targets {
                    let to = self.present(to);
                    reached.extend(to.iter().copied());
                    self.relate(from, relation, to, 1);
                }
            }
            Relation::Parent => {
                let mut current: Vec<Ulid> = frontier.to_vec();
                for _ in 0..=MAX_TREE {
                    let pending: Vec<Ulid> = current
                        .iter()
                        .copied()
                        .filter(|t| !self.relations.contains_key(&(*t, Relation::Parent)))
                        .collect();
                    if pending.is_empty() {
                        break;
                    }
                    let parents: Vec<(Ulid, Option<Ulid>)> = pending
                        .iter()
                        .map(|t| {
                            let parent = self.view_of(*t).and_then(|view| {
                                let kind = &self.records.get(t)?.kind;
                                let path = parent_path(&view.words, kind)?;
                                self.value_thing(*t, &path)
                            });
                            (*t, parent)
                        })
                        .collect();
                    self.fetch(conn, parents.iter().filter_map(|(_, p)| *p))
                        .await?;
                    let mut next = Vec::new();
                    for (from, to) in parents {
                        let to = self.present(to);
                        next.extend(to.iter().copied());
                        self.relate(from, relation, to, 1);
                    }
                    reached.extend(next.iter().copied());
                    current = next;
                }
            }
            Relation::Children(kind) => {
                let space = kind.space.clone().unwrap_or_else(|| self.home.name.clone());
                let Some(view) = self.reader.view(conn, &space).await? else {
                    return Ok(reached);
                };
                let found = match parent_path(&view.words, &kind.name) {
                    Some(path) => {
                        self.pointing(conn, &view, frontier, std::slice::from_ref(&path))
                            .await?
                    }
                    None => HashMap::new(),
                };
                for from in frontier {
                    let to: Vec<Ulid> = found
                        .get(from)
                        .into_iter()
                        .flatten()
                        .filter(|(t, _)| self.records.get(t).is_some_and(|r| r.kind == kind.name))
                        .map(|(t, _)| *t)
                        .collect();
                    let to = self.present(to);
                    reached.extend(to.iter().copied());
                    self.relate(*from, relation, to, MAX_LIST);
                }
            }
            Relation::Backrefs(path) => {
                let space = space_of_word(&self.home.words, &path.word);
                let Some(view) = self.reader.view(conn, &space).await? else {
                    return Ok(reached);
                };
                let found = self
                    .pointing(conn, &view, frontier, std::slice::from_ref(path))
                    .await?;
                for from in frontier {
                    let to = self.present(found.get(from).into_iter().flatten().map(|(t, _)| *t));
                    reached.extend(to.iter().copied());
                    self.relate(*from, relation, to, MAX_LIST);
                }
            }
            Relation::Edges(kind) => {
                let space = kind.space.clone().unwrap_or_else(|| self.home.name.clone());
                let Some(view) = self.reader.view(conn, &space).await? else {
                    return Ok(reached);
                };
                let found = match view.words.get(&kind.name).and_then(end_paths) {
                    Some((a, b)) => self.pointing(conn, &view, frontier, &[a, b]).await?,
                    None => HashMap::new(),
                };
                for from in frontier {
                    let to = self.present(found.get(from).into_iter().flatten().map(|(t, _)| *t));
                    reached.extend(to.iter().copied());
                    self.relate(*from, relation, to, MAX_LIST);
                }
            }
            Relation::Ends => {
                let ends: Vec<(Ulid, Vec<Ulid>)> = frontier
                    .iter()
                    .map(|edge| {
                        let paths = self.view_of(*edge).and_then(|view| {
                            let kind = &self.records.get(edge)?.kind;
                            view.words.get(kind).and_then(end_paths)
                        });
                        let things = paths
                            .map(|(a, b)| {
                                [a, b]
                                    .iter()
                                    .filter_map(|p| self.value_thing(*edge, p))
                                    .collect()
                            })
                            .unwrap_or_default();
                        (*edge, things)
                    })
                    .collect();
                self.fetch(conn, ends.iter().flat_map(|(_, t)| t.iter().copied()))
                    .await?;
                for (edge, things) in ends {
                    let to: Vec<Ulid> = things
                        .into_iter()
                        .filter(|t| self.records.contains_key(t))
                        .collect();
                    reached.extend(to.iter().copied());
                    self.relate(edge, relation, to, 2);
                }
            }
            Relation::Members | Relation::Groups => {
                let home = self.home.clone();
                let kinds = memberships(&home.words);
                let (near, far): (Vec<FieldPath>, Vec<FieldPath>) =
                    if *relation == Relation::Members {
                        kinds.iter().map(|(a, b)| (b.clone(), a.clone())).unzip()
                    } else {
                        kinds.iter().map(|(a, b)| (a.clone(), b.clone())).unzip()
                    };
                let found = self.pointing(conn, &home, frontier, &near).await?;
                let mut pairs: Vec<(Ulid, Ulid)> = Vec::new();
                for from in frontier {
                    for (edge, path) in found.get(from).into_iter().flatten() {
                        let Some(index) = near.iter().position(|p| p == path) else {
                            continue;
                        };
                        if let Some(other) = self.value_thing(*edge, &far[index]) {
                            pairs.push((*from, other));
                        }
                    }
                }
                self.fetch(conn, pairs.iter().map(|(_, t)| *t)).await?;
                let computed = if *relation == Relation::Members {
                    self.computed_members(conn, frontier).await?
                } else {
                    self.computed_groups(conn, frontier).await?
                };
                pairs.extend(computed.pairs);
                for from in frontier {
                    if computed.failed.contains(from) {
                        continue;
                    }
                    let to = self.present(pairs.iter().filter(|(f, _)| f == from).map(|(_, t)| *t));
                    reached.extend(to.iter().copied());
                    self.relate(*from, relation, to, MAX_LIST);
                }
            }
            Relation::Find { kind, field, value } => {
                let values: BTreeSet<String> = match value {
                    FindValue::Literal(text) => BTreeSet::from([text.clone()]),
                    FindValue::Field(path) => frontier
                        .iter()
                        .filter_map(|t| self.records.get(t)?.values.get(path))
                        .map(canonical_text)
                        .collect(),
                    FindValue::Param(name) => self
                        .reader
                        .params
                        .get(name)
                        .map(|v| match v.to_json() {
                            Value::String(text) => text,
                            other => canonical_text(&other),
                        })
                        .into_iter()
                        .collect(),
                };
                let values: Vec<String> = values.into_iter().collect();
                let space = kind.space.clone().unwrap_or_else(|| self.home.name.clone());
                let Some(view) = self.reader.view(conn, &space).await? else {
                    return Ok(reached);
                };
                let rows = pointing_rows(conn, &view, &[field.to_string()], &values).await?;
                for point in &rows {
                    if !self.records.contains_key(&from_uuid(point.row.thing)) {
                        let record = record_of_row(&view, &point.row)?;
                        self.insert(&view, record);
                    }
                }
                for value in values {
                    let to = self.present(
                        rows.iter()
                            .filter(|point| point.target == value)
                            .map(|point| from_uuid(point.row.thing))
                            .filter(|t| self.records.get(t).is_some_and(|r| r.kind == kind.name)),
                    );
                    reached.extend(to.iter().copied());
                    self.found.push((kind.clone(), field.clone(), value, to));
                }
            }
            Relation::Observed(_) => {}
            Relation::Passes(profile) => {
                self.passes
                    .entry(profile.clone())
                    .or_default()
                    .extend(frontier.iter().copied());
            }
        }
        Ok(reached)
    }

    /// Fills the fields with `from` that a record does not set: the value
    /// comes from the record that the named `ref` field points to.
    async fn derive(&mut self, conn: &mut Conn) -> Result<()> {
        let mut wanted: Vec<(Ulid, FieldPath, Ulid, String)> = Vec::new();
        for record in self.records.values() {
            let Some(view) = self.views.get(&record.space) else {
                continue;
            };
            for (path, def) in view.words.fields_of(&record.kind) {
                let Some(from) = def.from.as_deref() else {
                    continue;
                };
                if record.values.contains_key(&path) {
                    continue;
                }
                let (field, name) = from.split_once('.').unwrap_or((from, &path.field));
                let target = [
                    FieldPath::new(path.word.clone(), field),
                    FieldPath::new(record.kind.clone(), field),
                ]
                .into_iter()
                .flatten()
                .find_map(|p| record.values.get(&p).and_then(thing_of));
                if let Some(target) = target {
                    wanted.push((record.id.ulid, path.clone(), target, name.to_owned()));
                }
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        self.fetch(conn, wanted.iter().map(|w| w.2)).await?;
        for (thing, path, target, name) in wanted {
            let value = self.records.get(&target).and_then(|source| {
                [
                    FieldPath::new(path.word.clone(), &name),
                    FieldPath::new(source.kind.clone(), &name),
                ]
                .into_iter()
                .flatten()
                .find_map(|p| source.values.get(&p).cloned())
            });
            if let (Some(value), Some(record)) = (value, self.records.get_mut(&thing)) {
                record.values.insert(path, value);
            }
        }
        Ok(())
    }

    /// Adds the observed values of the fields to the records that have
    /// none of them yet.
    async fn observed(&mut self, conn: &mut Conn, paths: &BTreeSet<FieldPath>) -> Result<()> {
        if paths.is_empty() || self.records.is_empty() {
            return Ok(());
        }
        let had: HashSet<(Ulid, FieldPath)> = self
            .records
            .values()
            .flat_map(|r| r.observed.keys().map(|p| (r.id.ulid, p.clone())))
            .collect();
        let mut by_space: BTreeMap<SpaceName, Vec<Uuid>> = BTreeMap::new();
        for record in self.records.values() {
            by_space
                .entry(record.space.clone())
                .or_default()
                .push(record.id.uuid());
        }
        let at = self.reader.observed_at();
        for (space, things) in by_space {
            let Some(view) = self.views.get(&space).cloned() else {
                continue;
            };
            for row in observed_rows(conn, view.id(), &things, at).await? {
                let thing = from_uuid(row.thing);
                let Ok(path) = row.field.parse::<FieldPath>() else {
                    continue;
                };
                if !paths.contains(&path) || had.contains(&(thing, path.clone())) {
                    continue;
                }
                let Some(record) = self.records.get_mut(&thing) else {
                    continue;
                };
                record
                    .observed
                    .entry(path)
                    .or_default()
                    .push(ObservedValue {
                        value: row.value.unwrap_or(Value::Null),
                        source: row.source,
                        as_of: row.as_of,
                    });
            }
            for record in self.records.values_mut() {
                if record.space != space {
                    continue;
                }
                for (path, items) in record.observed.iter_mut() {
                    if paths.contains(path) && !had.contains(&(record.id.ulid, path.clone())) {
                        order_by_sources(&view.words, path, items);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Loads the snapshot of a run or a read in the space `home`: the records
/// of `things` and `given`, then for each depth one query for each
/// relation call of that depth. `nested` counts the evaluations that
/// contain this one; see [`MAX_NESTING`].
pub(crate) async fn load(
    conn: &mut Conn,
    reader: &mut Reader<'_, '_>,
    home: &Arc<SpaceView>,
    calls: &[RelationCall],
    things: &[Ulid],
    given: Vec<Record>,
    nested: u8,
) -> Result<Snapshot> {
    let mut loader = Loader {
        reader,
        home: home.clone(),
        nested,
        records: HashMap::new(),
        views: HashMap::from([(home.name.clone(), home.clone())]),
        absent: HashSet::new(),
        relations: HashMap::new(),
        too_large: HashSet::new(),
        found: Vec::new(),
        passes: BTreeMap::new(),
        kinds: HashMap::new(),
        groups: None,
    };
    let mut start: Vec<Ulid> = Vec::with_capacity(given.len() + things.len());
    for record in given {
        start.push(record.id.ulid);
        let view = match loader.views.get(&record.space).cloned() {
            Some(view) => Some(view),
            None => loader.reader.view(conn, &record.space).await?,
        };
        if let Some(view) = view {
            loader.insert(&view, record);
        }
    }
    loader.fetch(conn, things.iter().copied()).await?;
    start.extend(things.iter().copied());
    let mut frontier: Vec<Ulid> = loader.present(start);
    let deepest = calls.iter().map(|c| c.depth).max().unwrap_or(0);
    for depth in 1..=deepest {
        let mut relations: Vec<&Relation> = Vec::new();
        for call in calls.iter().filter(|c| c.depth == depth) {
            if !relations.contains(&&call.relation) {
                relations.push(&call.relation);
            }
        }
        let mut next: BTreeSet<Ulid> = BTreeSet::new();
        for relation in relations {
            next.extend(loader.apply(conn, relation, &frontier).await?);
        }
        // A deeper call starts from any record of the depth above.
        next.extend(frontier.iter().copied());
        frontier = next.into_iter().collect();
    }
    loader.derive(conn).await?;
    let observed: BTreeSet<FieldPath> = calls
        .iter()
        .filter_map(|c| match &c.relation {
            Relation::Observed(path) => Some(path.clone()),
            _ => None,
        })
        .collect();
    loader.observed(conn, &observed).await?;
    let mut snapshot = Snapshot::new();
    if nested < MAX_NESTING {
        let passes = std::mem::take(&mut loader.passes);
        for (profile, things) in passes {
            let things: Vec<Ulid> = things.into_iter().collect();
            let results = Box::pin(crate::profiles::passes_of(
                conn,
                loader.reader,
                home,
                &profile,
                &things,
                nested + 1,
            ))
            .await?;
            for (thing, passes) in results {
                snapshot.set_passes(thing, profile.clone(), passes);
            }
        }
    }
    for ((from, relation), to) in loader.relations {
        snapshot.relate(from, relation, to);
    }
    for (from, relation) in loader.too_large {
        snapshot.mark_too_large(from, relation);
    }
    for (kind, field, value, things) in loader.found {
        snapshot.found(kind, field, value, things);
    }
    let all: Vec<Ulid> = loader.records.keys().copied().collect();
    for record in loader.records.into_values() {
        // The words of the space of a record describe its values: their
        // types, and which values an agent never reads.
        if let Some(view) = loader.views.get(&record.space) {
            for path in record.values.keys().chain(record.observed.keys()) {
                if let Some(def) = WordLookup::field(&view.words, path) {
                    snapshot.describe(path.clone(), def);
                }
            }
        }
        snapshot.insert(Arc::new(record));
    }
    let engine = loader.reader.engine;
    let packs: Vec<_> = engine.packs.of_space(&home.row.packs).cloned().collect();
    let pack_scope = SnapshotScope {
        space: home.id(),
        branch: home.overlay(),
        main: home.main,
        things: &all,
    };
    for pack in packs {
        pack.load_snapshot(conn, &pack_scope, &mut snapshot).await?;
    }
    Ok(snapshot)
}
