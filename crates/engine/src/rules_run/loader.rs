//! The snapshot loader: one query for each relation call, for all records
//! of a depth. See `design/rules#rule-snapshot`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use bembel_core::field::{End, FieldType, Max};
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName, WordRef};
use bembel_core::record::{ObservedValue, Record};
use bembel_core::value::canonical_text;
use bembel_core::word::{Declaration, Word};
use bembel_core::{Problem, Result, Timestamp, Values};
use bembel_rules::{FindValue, Relation, RelationCall, Snapshot};
use bembel_store::landscape;
use bembel_store::state;
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use super::Scope;
use crate::pack::SnapshotScope;
use crate::wordset::WordSet;

/// The most records of a list relation.
const MAX_LIST: usize = 1000;
/// The most parents that `ancestors` follows.
const MAX_TREE: usize = bembel_core::limits::TREE_DEPTH;

/// A record as a branch sees it, with its registry row.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct ViewRow {
    pub thing: Uuid,
    pub id_text: String,
    pub kind: String,
    pub space_name: String,
    pub is_home: bool,
    pub vals: Value,
    pub estimates: Vec<String>,
    pub sketch: bool,
    pub lc_state: Option<String>,
    pub deleted: bool,
    pub seq: i64,
}

impl ViewRow {
    pub fn record(&self) -> Result<Record> {
        let fault = |what: &str| Problem::internal(format!("record {}: bad {what}", self.id_text));
        Ok(Record {
            id: self.id_text.parse().map_err(|_| fault("id"))?,
            space: self.space_name.parse().map_err(|_| fault("space"))?,
            kind: self.kind.parse().map_err(|_| fault("kind"))?,
            state: self.lc_state.clone(),
            sketch: self.sketch,
            seq: self.seq,
            is_home: self.is_home,
            values: serde_json::from_value::<Values>(self.vals.clone())
                .map_err(|_| fault("values"))?,
            estimates: self
                .estimates
                .iter()
                .map(|p| p.parse().map_err(|_| fault("estimates")))
                .collect::<Result<_>>()?,
            observed: BTreeMap::new(),
            fields: BTreeMap::new(),
            allowed: Vec::new(),
            denied: Vec::new(),
        })
    }
}

/// The rows of the things in a space as a branch sees them: the overlay
/// row, else the main row. Tombstones come back with `deleted`.
pub(crate) async fn view_rows(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    main: Uuid,
    space_name: &str,
    things: &[Uuid],
) -> Result<Vec<ViewRow>> {
    if things.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT DISTINCT ON (r.thing) r.thing, t.id_text, t.kind, $5::text AS space_name, \
         r.is_home, r.vals, r.estimates, r.sketch, r.lc_state, r.deleted, r.seq \
         FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND r.branch IN ($2, $3) AND r.thing = ANY($4) \
         ORDER BY r.thing, (r.branch = $2) DESC",
    )
    .bind(space)
    .bind(branch)
    .bind(main)
    .bind(things)
    .bind(space_name)
    .fetch_all(conn)
    .await
    .db()
}

/// The main rows of things in their home spaces.
async fn home_rows(conn: &mut Conn, things: &[Uuid]) -> Result<Vec<ViewRow>> {
    if things.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT r.thing, t.id_text, t.kind, s.name AS space_name, r.is_home, r.vals, \
         r.estimates, r.sketch, r.lc_state, r.deleted, r.seq \
         FROM record r JOIN thing t ON t.ulid = r.thing \
         JOIN branch b ON b.id = r.branch AND b.is_main \
         JOIN space s ON s.id = r.space \
         WHERE r.thing = ANY($1) AND r.space = t.home_space AND NOT r.deleted",
    )
    .bind(things)
    .fetch_all(conn)
    .await
    .db()
}

/// The things of a space that a branch sees, of some kinds or of all
/// kinds.
pub(crate) async fn things_of_kinds(
    conn: &mut Conn,
    scope: &Scope<'_>,
    kinds: Option<&[String]>,
) -> Result<Vec<Uuid>> {
    let rows: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT DISTINCT ON (r.thing) r.thing, r.deleted \
         FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND r.branch IN ($2, $3) \
         AND ($4::text[] IS NULL OR t.kind = ANY($4)) \
         ORDER BY r.thing, (r.branch = $2) DESC",
    )
    .bind(scope.space.id)
    .bind(scope.branch)
    .bind(scope.main)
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
/// `paths` is one of `values`: (thing, path, value).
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

struct Loader<'s, 'a> {
    scope: &'s Scope<'a>,
    records: HashMap<Ulid, Record>,
    /// Things that the view does not hold.
    absent: HashSet<Ulid>,
    relations: HashMap<(Ulid, Relation), Vec<Ulid>>,
    too_large: HashSet<(Ulid, Relation)>,
    found: Vec<(WordRef, FieldPath, String, Vec<Ulid>)>,
    passes: BTreeMap<WordRef, BTreeSet<Ulid>>,
}

impl<'s, 'a> Loader<'s, 'a> {
    fn uuid(thing: Ulid) -> Uuid {
        bembel_core::id::to_uuid(thing)
    }

    async fn fetch(
        &mut self,
        conn: &mut Conn,
        things: impl IntoIterator<Item = Ulid>,
    ) -> Result<()> {
        let missing: Vec<Uuid> = things
            .into_iter()
            .filter(|t| !self.records.contains_key(t) && !self.absent.contains(t))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(Self::uuid)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let scope = self.scope;
        let rows = view_rows(
            conn,
            scope.space.id,
            scope.branch,
            scope.main,
            scope.space_name.as_str(),
            &missing,
        )
        .await?;
        let mut seen: HashSet<Uuid> = HashSet::new();
        for row in &rows {
            seen.insert(row.thing);
            if !row.deleted {
                let record = row.record()?;
                self.records.insert(record.id.ulid, record);
            }
        }
        let others: Vec<Uuid> = missing
            .iter()
            .copied()
            .filter(|t| !seen.contains(t))
            .collect();
        for row in home_rows(conn, &others).await? {
            seen.insert(row.thing);
            let record = row.record()?;
            self.records.insert(record.id.ulid, record);
        }
        for thing in missing {
            let ulid = bembel_core::id::from_uuid(thing);
            if !self.records.contains_key(&ulid) {
                self.absent.insert(ulid);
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

    fn id_texts(&self, things: &[Ulid]) -> (Vec<String>, HashMap<String, Ulid>) {
        let mut texts = Vec::new();
        let mut by_text = HashMap::new();
        for thing in things {
            if let Some(record) = self.records.get(thing) {
                let text = record.id.to_string();
                by_text.insert(text.clone(), *thing);
                texts.push(text);
            }
        }
        (texts, by_text)
    }

    /// The records of this space that point to the frontier at one of
    /// `paths`, by frontier thing.
    async fn pointing(
        &mut self,
        conn: &mut Conn,
        frontier: &[Ulid],
        paths: &[FieldPath],
    ) -> Result<HashMap<Ulid, Vec<(Ulid, FieldPath)>>> {
        let (texts, by_text) = self.id_texts(frontier);
        let path_texts: Vec<String> = paths.iter().map(ToString::to_string).collect();
        let rows = referring(
            conn,
            self.scope.space.id,
            self.scope.branch,
            self.scope.main,
            &path_texts,
            &texts,
        )
        .await?;
        let things: Vec<Ulid> = rows
            .iter()
            .map(|(t, _, _)| bembel_core::id::from_uuid(*t))
            .collect();
        self.fetch(conn, things).await?;
        let mut out: HashMap<Ulid, Vec<(Ulid, FieldPath)>> = HashMap::new();
        for (thing, path, target) in rows {
            let (Some(target), Ok(path)) = (by_text.get(&target), path.parse::<FieldPath>()) else {
                continue;
            };
            let thing = bembel_core::id::from_uuid(thing);
            if self.records.contains_key(&thing) {
                out.entry(*target).or_default().push((thing, path));
            }
        }
        Ok(out)
    }

    fn value_thing(&self, thing: Ulid, path: &FieldPath) -> Option<Ulid> {
        self.records
            .get(&thing)?
            .values
            .get(path)
            .and_then(thing_of)
    }

    /// Loads one relation for the frontier and returns the new records.
    async fn apply(
        &mut self,
        conn: &mut Conn,
        relation: &Relation,
        frontier: &[Ulid],
    ) -> Result<Vec<Ulid>> {
        let words = self.scope.words;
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
                            let kind = self.records.get(t).map(|r| r.kind.clone());
                            let parent = kind
                                .and_then(|k| parent_path(words, &k))
                                .and_then(|p| self.value_thing(*t, &p));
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
                let path = parent_path(words, &kind.name);
                let found = match &path {
                    Some(path) => {
                        self.pointing(conn, frontier, std::slice::from_ref(path))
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
                let found = self
                    .pointing(conn, frontier, std::slice::from_ref(path))
                    .await?;
                for from in frontier {
                    let to = self.present(found.get(from).into_iter().flatten().map(|(t, _)| *t));
                    reached.extend(to.iter().copied());
                    self.relate(*from, relation, to, MAX_LIST);
                }
            }
            Relation::Edges(kind) => {
                let ends = words.get(&kind.name).and_then(end_paths);
                let found = match &ends {
                    Some((a, b)) => {
                        self.pointing(conn, frontier, &[a.clone(), b.clone()])
                            .await?
                    }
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
                        let kind = self.records.get(edge).map(|r| r.kind.clone());
                        let paths = kind.and_then(|k| words.get(&k)).and_then(end_paths);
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
                let kinds = memberships(words);
                let (near, far): (Vec<FieldPath>, Vec<FieldPath>) =
                    if *relation == Relation::Members {
                        kinds.iter().map(|(a, b)| (b.clone(), a.clone())).unzip()
                    } else {
                        kinds.iter().map(|(a, b)| (a.clone(), b.clone())).unzip()
                    };
                let found = self.pointing(conn, frontier, &near).await?;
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
                for from in frontier {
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
                    FindValue::Param(_) => BTreeSet::new(),
                };
                let values: Vec<String> = values.into_iter().collect();
                let own = kind
                    .space
                    .as_ref()
                    .is_none_or(|s| s == self.scope.space_name);
                let (space, branch, main) = if own {
                    (self.scope.space.id, self.scope.branch, self.scope.main)
                } else {
                    let Some(space) = kind.space.as_ref() else {
                        return Ok(reached);
                    };
                    match landscape::space_by_name(conn, space.as_str()).await.db()? {
                        Some(row) => {
                            let main = state::main_branch(conn, row.id).await.db()?.id;
                            (row.id, main, main)
                        }
                        None => (0, Uuid::nil(), Uuid::nil()),
                    }
                };
                let rows =
                    referring(conn, space, branch, main, &[field.to_string()], &values).await?;
                let things: Vec<Ulid> = rows
                    .iter()
                    .map(|(t, _, _)| bembel_core::id::from_uuid(*t))
                    .collect();
                self.fetch(conn, things).await?;
                for value in values {
                    let to = self.present(
                        rows.iter()
                            .filter(|(_, _, v)| *v == value)
                            .map(|(t, _, _)| bembel_core::id::from_uuid(*t))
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

    /// Loads the observed values of the fields for all records.
    async fn observed(&mut self, conn: &mut Conn, paths: &BTreeSet<FieldPath>) -> Result<()> {
        if paths.is_empty() || self.records.is_empty() {
            return Ok(());
        }
        let things: Vec<Uuid> = self.records.keys().map(|t| Self::uuid(*t)).collect();
        let fields: Vec<String> = paths.iter().map(ToString::to_string).collect();
        let rows: Vec<(Uuid, String, String, Option<Value>, Timestamp)> = sqlx::query_as(
            "SELECT thing, field, source, value, as_of FROM observed_value \
             WHERE thing = ANY($1) AND field = ANY($2)",
        )
        .bind(&things)
        .bind(&fields)
        .fetch_all(conn)
        .await
        .db()?;
        for (thing, field, source, value, as_of) in rows {
            let (Ok(path), Some(record)) = (
                field.parse::<FieldPath>(),
                self.records.get_mut(&bembel_core::id::from_uuid(thing)),
            ) else {
                continue;
            };
            record
                .observed
                .entry(path)
                .or_default()
                .push(ObservedValue {
                    value: value.unwrap_or(Value::Null),
                    source,
                    as_of,
                });
        }
        // The priority order of the sources of each field.
        let words = self.scope.words;
        for record in self.records.values_mut() {
            for (path, values) in &mut record.observed {
                let sources = bembel_rules::WordLookup::field(words, path)
                    .map(|d| d.sources.clone())
                    .unwrap_or_default();
                values.sort_by_key(|v| {
                    (
                        sources
                            .iter()
                            .position(|s| *s == v.source)
                            .unwrap_or(usize::MAX),
                        std::cmp::Reverse(v.as_of),
                    )
                });
            }
        }
        Ok(())
    }
}

/// Loads the snapshot for the targets: the targets, then for each depth
/// one query for each relation call of that depth. `nested` is 1 inside a
/// `passes()` evaluation, which loads no further profiles.
pub(crate) async fn load(
    conn: &mut Conn,
    scope: &Scope<'_>,
    calls: &[RelationCall],
    targets: &[Ulid],
    nested: u8,
) -> Result<Snapshot> {
    let mut loader = Loader {
        scope,
        records: HashMap::new(),
        absent: HashSet::new(),
        relations: HashMap::new(),
        too_large: HashSet::new(),
        found: Vec::new(),
        passes: BTreeMap::new(),
    };
    loader.fetch(conn, targets.iter().copied()).await?;
    let mut frontier: Vec<Ulid> = loader.present(targets.iter().copied());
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
    let observed: BTreeSet<FieldPath> = calls
        .iter()
        .filter_map(|c| match &c.relation {
            Relation::Observed(path) => Some(path.clone()),
            _ => None,
        })
        .collect();
    loader.observed(conn, &observed).await?;
    let mut snapshot = Snapshot::new();
    if nested == 0 {
        let passes = std::mem::take(&mut loader.passes);
        for (profile, things) in passes {
            let things: Vec<Ulid> = things.into_iter().collect();
            let results =
                Box::pin(crate::profiles::passes_of(conn, scope, &profile, &things)).await?;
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
        snapshot.insert(Arc::new(record));
    }
    let packs: Vec<_> = scope
        .engine
        .packs
        .of_space(&scope.space.packs)
        .cloned()
        .collect();
    let pack_scope = SnapshotScope {
        space: scope.space.id,
        branch: scope.branch,
        main: scope.main,
        things: &all,
    };
    for pack in packs {
        pack.load_snapshot(conn, &pack_scope, &mut snapshot).await?;
    }
    Ok(snapshot)
}
