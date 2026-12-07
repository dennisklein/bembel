//! The merge of words and records: pure code without a database. See
//! `design/branch-and-join#the-join`.
//!
//! The store loads the input: for each word and each record of the branch
//! overlay, `base` (main at the first touch), `ours` (the branch) and
//! `theirs` (main now). The functions here give the merged state, the
//! change kind and the conflicts. They read nothing else.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::Values;
use bembel_core::branch::{ChangeKind, Conflict, ConflictType, ForecastCounts};
use bembel_core::field::{FieldDef, FieldType, Max};
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName, WordRef};
use bembel_core::record::ThingState;
use bembel_core::value::{canonical_text, escape_pointer};
use bembel_core::word::{Declaration, LifeCycle, Word, WordState};
use bembel_rules::WordLookup;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::declare::{self, Change};
use crate::pack::RecordState;

/// The three versions of one word of the overlay.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WordSides {
    /// Main at the first touch. `None`: main did not hold the word then.
    pub base: Option<Word>,
    /// The branch.
    pub ours: Option<Word>,
    /// Main now. `None`: main does not hold the word.
    pub theirs: Option<Word>,
}

/// The words step for one word.
#[derive(Debug, Clone, PartialEq)]
pub struct WordMerge {
    pub name: WordName,
    /// `None`: main stays as it is.
    pub change: Option<ChangeKind>,
    /// The word after the join. `None` with a conflict.
    pub word: Option<Word>,
    pub conflicts: Vec<Conflict>,
}

impl WordMerge {
    fn unchanged(name: &WordName, word: Option<Word>) -> Self {
        Self {
            name: name.clone(),
            change: None,
            word,
            conflicts: Vec::new(),
        }
    }

    fn conflict(name: &WordName, conflicts: Vec<Conflict>) -> Self {
        Self {
            name: name.clone(),
            change: None,
            word: None,
            conflicts,
        }
    }
}

fn word_conflict(
    ctype: ConflictType,
    name: &WordName,
    path: &str,
    sides: [Option<&Value>; 3],
) -> Conflict {
    let [base, ours, theirs] = sides.map(|v| v.cloned());
    Conflict {
        ctype,
        thing: None,
        word: Some(name.clone()),
        path: Some(path.to_owned()),
        base,
        ours,
        theirs,
        detail: None,
    }
}

/// The words step: each word of the overlay, and the words that the
/// changed values of the branch use (`used`). `main` holds all words of
/// main now.
pub fn merge_words(
    overlay: &BTreeMap<WordName, WordSides>,
    main: &BTreeMap<WordName, Word>,
    used: &BTreeSet<WordName>,
) -> Vec<WordMerge> {
    let mut out: Vec<WordMerge> = overlay
        .iter()
        .map(|(name, sides)| merge_word(name, sides, used.contains(name)))
        .collect();
    for name in used.difference(&overlay.keys().cloned().collect()) {
        if main
            .get(name)
            .is_some_and(|w| w.state == WordState::Retired)
        {
            out.push(WordMerge::conflict(
                name,
                vec![Conflict {
                    detail: Some("main retired the word; the branch writes its values".into()),
                    ..word_conflict(ConflictType::WordRetired, name, "", [None, None, None])
                }],
            ));
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The words step for one word. `used`: the branch writes values of it.
pub fn merge_word(name: &WordName, sides: &WordSides, used: bool) -> WordMerge {
    let Some(ours) = &sides.ours else {
        return WordMerge::unchanged(name, sides.theirs.clone());
    };
    let Some(theirs) = &sides.theirs else {
        // Only on the branch: added. A draft becomes active.
        if ours.state == WordState::Retired {
            return WordMerge::unchanged(name, None);
        }
        let mut word = ours.clone();
        if word.state == WordState::Draft {
            word.state = WordState::Active;
        }
        return WordMerge {
            name: name.clone(),
            change: Some(ChangeKind::Created),
            word: Some(word),
            conflicts: Vec::new(),
        };
    };
    let base = sides.base.as_ref();
    let retired_after = base.is_none_or(|b| b.state != WordState::Retired);
    if theirs.state == WordState::Retired
        && retired_after
        && ours.state != WordState::Retired
        && (used || base.is_none_or(|b| !same_word(b, ours)))
    {
        return WordMerge::conflict(
            name,
            vec![Conflict {
                detail: Some("main retired the word; the branch still uses it".into()),
                ..word_conflict(ConflictType::WordRetired, name, "", [None, None, None])
            }],
        );
    }
    if same_word(ours, theirs) {
        return WordMerge::unchanged(name, Some(theirs.clone()));
    }
    let json = |w: &Word| serde_json::to_value(&w.declaration).unwrap_or(Value::Null);
    let (base_json, ours_json, theirs_json) = (base.map(json), json(ours), json(theirs));
    let mut found = Vec::new();
    let merged = merge_json(base_json.as_ref(), &ours_json, &theirs_json, "", &mut found);
    if !found.is_empty() {
        let conflicts = found
            .into_iter()
            .map(|(path, b, o, t)| {
                word_conflict(
                    ConflictType::WordBothChanged,
                    name,
                    &path,
                    [b.as_ref(), o.as_ref(), t.as_ref()],
                )
            })
            .collect();
        return WordMerge::conflict(name, conflicts);
    }
    let declaration: Declaration = match serde_json::from_value(merged) {
        Ok(declaration) => declaration,
        Err(error) => {
            return WordMerge::conflict(
                name,
                vec![Conflict {
                    detail: Some(format!("the union is no valid declaration: {error}")),
                    ..word_conflict(
                        ConflictType::WordBothChanged,
                        name,
                        "",
                        [base_json.as_ref(), Some(&ours_json), Some(&theirs_json)],
                    )
                }],
            );
        }
    };
    // Main never takes a breaking change; see `design/words#breaking-changes`.
    if let Change::Breaking(items) = declare::classify(&theirs.declaration, &declaration) {
        let at = |pointer: &str| word_path_get(&ours_json, pointer).cloned();
        let conflicts = items
            .into_iter()
            .map(|item| Conflict {
                detail: Some(format!("the merged word breaks main: {}", item.reason)),
                ..word_conflict(
                    ConflictType::WordBothChanged,
                    name,
                    &item.pointer,
                    [
                        base_json
                            .as_ref()
                            .and_then(|b| word_path_get(b, &item.pointer)),
                        at(&item.pointer).as_ref(),
                        word_path_get(&theirs_json, &item.pointer),
                    ],
                )
            })
            .collect();
        return WordMerge::conflict(name, conflicts);
    }
    // The life of a word only goes forward: take the later state.
    let mut state = pick(base.map(|b| b.state), ours.state, theirs.state, |o, t| {
        o.max(t)
    });
    if state == WordState::Draft {
        state = WordState::Active;
    }
    let published = pick(
        base.map(|b| b.published),
        ours.published,
        theirs.published,
        |o, t| o || t,
    );
    let revision = if declaration == theirs.declaration {
        theirs.revision
    } else if declaration == ours.declaration {
        ours.revision.max(theirs.revision)
    } else {
        ours.revision.max(theirs.revision) + 1
    };
    let word = Word {
        name: name.clone(),
        wtype: theirs.wtype,
        release: ours.release.max(theirs.release),
        revision,
        state,
        published,
        seq: theirs.seq,
        declaration,
    };
    let change = if word.state == WordState::Retired && theirs.state != WordState::Retired {
        Some(ChangeKind::Retired)
    } else if same_word(&word, theirs) && word.revision == theirs.revision {
        None
    } else {
        Some(ChangeKind::Changed)
    };
    WordMerge {
        name: name.clone(),
        change,
        word: Some(word),
        conflicts: Vec::new(),
    }
}

/// Equal declaration, state and front door.
fn same_word(a: &Word, b: &Word) -> bool {
    a.declaration == b.declaration && a.state == b.state && a.published == b.published
}

/// The three-way rule for one value: an unchanged side takes the other.
/// `both` decides when both sides changed.
fn pick<T: PartialEq + Copy>(base: Option<T>, ours: T, theirs: T, both: impl Fn(T, T) -> T) -> T {
    if Some(ours) == base || ours == theirs {
        theirs
    } else if Some(theirs) == base {
        ours
    } else {
        both(ours, theirs)
    }
}

/// One conflict of a JSON merge: path, base, ours, theirs.
type JsonConflict = (String, Option<Value>, Option<Value>, Option<Value>);

/// The identity of an item of a JSON array: the member `value` of a list
/// value, else the item.
fn item_key(item: &Value) -> Value {
    match item.get("value") {
        Some(Value::String(text)) => Value::String(text.clone()),
        _ => item.clone(),
    }
}

/// The path segment of an array item: the text of a list value, else its
/// JSON text.
fn item_segment(item: &Value) -> String {
    match item_key(item) {
        Value::String(text) => escape_pointer(&text),
        other => escape_pointer(&other.to_string()),
    }
}

/// The three-way merge of two JSON values. Objects merge member by
/// member; arrays are a union with the main order first; other values
/// follow the three-way rule. A member that both sides add with other
/// values is a conflict.
pub fn merge_json(
    base: Option<&Value>,
    ours: &Value,
    theirs: &Value,
    path: &str,
    conflicts: &mut Vec<JsonConflict>,
) -> Value {
    if ours == theirs || base == Some(ours) {
        return theirs.clone();
    }
    if base == Some(theirs) {
        return ours.clone();
    }
    match (ours, theirs) {
        (Value::Object(o), Value::Object(t)) if base.is_some() => {
            let b = base.and_then(Value::as_object);
            let mut out = Map::new();
            let keys = t.keys().chain(o.keys().filter(|k| !t.contains_key(*k)));
            for key in keys {
                let at = format!("{path}/{}", escape_pointer(key));
                let bv = b.and_then(|b| b.get(key));
                match (o.get(key), t.get(key)) {
                    (Some(ov), Some(tv)) => {
                        if bv.is_none() && ov != tv {
                            conflicts.push((at, None, Some(ov.clone()), Some(tv.clone())));
                        } else {
                            out.insert(key.clone(), merge_json(bv, ov, tv, &at, conflicts));
                        }
                    }
                    (Some(ov), None) => match bv {
                        None => {
                            out.insert(key.clone(), ov.clone());
                        }
                        Some(bv) if bv == ov => {}
                        Some(bv) => {
                            conflicts.push((at, Some(bv.clone()), Some(ov.clone()), None));
                        }
                    },
                    (None, Some(tv)) => match bv {
                        None => {
                            out.insert(key.clone(), tv.clone());
                        }
                        Some(bv) if bv == tv => {}
                        Some(bv) => {
                            conflicts.push((at, Some(bv.clone()), None, Some(tv.clone())));
                        }
                    },
                    (None, None) => {}
                }
            }
            Value::Object(out)
        }
        (Value::Array(o), Value::Array(t)) => {
            let b = base.and_then(Value::as_array).cloned().unwrap_or_default();
            let keys = |items: &[Value]| items.iter().map(item_key).collect::<Vec<_>>();
            let (bk, ok, tk) = (keys(&b), keys(o), keys(t));
            let mut out = Vec::new();
            for item in t {
                let key = item_key(item);
                let removed_by_ours = bk.contains(&key) && !ok.contains(&key);
                if removed_by_ours {
                    continue;
                }
                match o.iter().find(|i| item_key(i) == key) {
                    Some(mine) if mine != item => {
                        let at = format!("{path}/{}", item_segment(item));
                        let bi = b.iter().find(|i| item_key(i) == key);
                        out.push(merge_json(bi, mine, item, &at, conflicts));
                    }
                    _ => out.push(item.clone()),
                }
            }
            for item in o {
                let key = item_key(item);
                if !bk.contains(&key) && !tk.contains(&key) {
                    out.push(item.clone());
                }
            }
            Value::Array(out)
        }
        _ => {
            conflicts.push((
                path.to_owned(),
                base.cloned(),
                Some(ours.clone()),
                Some(theirs.clone()),
            ));
            theirs.clone()
        }
    }
}

/// Reads the value at a word path: a JSON pointer whose segment names the
/// value of a list item where the array holds list values.
pub fn word_path_get<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut node = root;
    for segment in segments(path) {
        node = match node {
            Value::Object(map) => map.get(&segment)?,
            Value::Array(items) => items.iter().find(|i| item_segment_raw(i) == segment)?,
            _ => return None,
        };
    }
    Some(node)
}

/// Sets or removes (`None`) the value at a word path. False when the
/// parent of the path does not exist.
pub fn word_path_set(root: &mut Value, path: &str, value: Option<Value>) -> bool {
    let parts = segments(path);
    let Some((last, parents)) = parts.split_last() else {
        return match value {
            Some(value) => {
                *root = value;
                true
            }
            None => false,
        };
    };
    let mut node = root;
    for segment in parents {
        node = match node {
            Value::Object(map) => match map.get_mut(segment) {
                Some(next) => next,
                None => return false,
            },
            Value::Array(items) => match items.iter_mut().find(|i| item_segment_raw(i) == *segment)
            {
                Some(next) => next,
                None => return false,
            },
            _ => return false,
        };
    }
    match (node, value) {
        (Value::Object(map), Some(value)) => {
            map.insert(last.clone(), value);
            true
        }
        (Value::Object(map), None) => {
            map.shift_remove(last);
            true
        }
        (Value::Array(items), value) => {
            let at = items.iter().position(|i| item_segment_raw(i) == *last);
            match (at, value) {
                (Some(at), Some(value)) => items[at] = value,
                (Some(at), None) => {
                    items.remove(at);
                }
                (None, Some(value)) => items.push(value),
                (None, None) => {}
            }
            true
        }
        _ => false,
    }
}

fn item_segment_raw(item: &Value) -> String {
    match item_key(item) {
        Value::String(text) => text,
        other => other.to_string(),
    }
}

fn segments(path: &str) -> Vec<String> {
    path.split('/')
        .skip(1)
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect()
}

/// One record of the overlay with its three versions.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordInput {
    pub thing: ThingId,
    /// The kind of the thing in its home.
    pub kind: WordName,
    pub is_home: bool,
    /// Main at the first touch. `None`: the branch created the record.
    pub base: Option<RecordState>,
    /// The branch. `None`: the branch deleted or retired the record.
    pub ours: Option<RecordState>,
    /// Main now. `None`: main does not hold the record.
    pub theirs: Option<RecordState>,
}

/// The data step for one record.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordMerge {
    /// `None`: main stays as it is.
    pub change: Option<ChangeKind>,
    /// The record after the join. `None` when it goes away or with a
    /// conflict.
    pub merged: Option<RecordState>,
    pub conflicts: Vec<Conflict>,
}

impl RecordMerge {
    fn none(merged: Option<RecordState>) -> Self {
        Self {
            change: None,
            merged,
            conflicts: Vec::new(),
        }
    }
}

fn record_conflict(ctype: ConflictType, thing: &ThingId, path: Option<String>) -> Conflict {
    Conflict {
        ctype,
        thing: Some(thing.clone()),
        word: None,
        path,
        base: None,
        ours: None,
        theirs: None,
        detail: None,
    }
}

/// The data step for one record, field by field. `words` are the merged
/// words: they give the field types and the life cycle.
pub fn merge_record(input: &RecordInput, words: &dyn WordLookup) -> RecordMerge {
    let thing = &input.thing;
    match (&input.base, &input.ours, &input.theirs) {
        (_, None, None) | (None, None, Some(_)) => RecordMerge::none(input.theirs.clone()),
        (Some(base), None, Some(theirs)) => {
            if base == theirs {
                let change = if input.is_home {
                    ChangeKind::Retired
                } else {
                    ChangeKind::Deleted
                };
                RecordMerge {
                    change: Some(change),
                    merged: None,
                    conflicts: Vec::new(),
                }
            } else {
                RecordMerge {
                    change: None,
                    merged: None,
                    conflicts: vec![Conflict {
                        detail: Some("the branch removes a record that main changed".into()),
                        ..record_conflict(ConflictType::RecordChangedOnMain, thing, None)
                    }],
                }
            }
        }
        (Some(base), Some(ours), None) => {
            if base == ours {
                RecordMerge::none(None)
            } else {
                RecordMerge {
                    change: None,
                    merged: None,
                    conflicts: vec![Conflict {
                        detail: Some("main retired or deleted the record".into()),
                        ..record_conflict(ConflictType::RecordDeletedOnMain, thing, None)
                    }],
                }
            }
        }
        (None, Some(ours), None) => RecordMerge {
            change: Some(ChangeKind::Created),
            merged: Some(normal(ours.clone())),
            conflicts: Vec::new(),
        },
        (base, Some(ours), Some(theirs)) => {
            let empty = RecordState::default();
            let base = base.as_ref().unwrap_or(&empty);
            let life_cycle = life_cycle_of(words, &input.kind);
            let (merged, conflicts) =
                merge_fields(thing, base, ours, theirs, words, life_cycle.as_ref());
            if !conflicts.is_empty() {
                return RecordMerge {
                    change: None,
                    merged: None,
                    conflicts,
                };
            }
            if merged == normal(theirs.clone()) {
                RecordMerge::none(Some(merged))
            } else {
                RecordMerge {
                    change: Some(ChangeKind::Changed),
                    merged: Some(merged),
                    conflicts: Vec::new(),
                }
            }
        }
    }
}

/// The life cycle of a kind in the merged words.
fn life_cycle_of(words: &dyn WordLookup, kind: &WordName) -> Option<LifeCycle> {
    match &words.word(&WordRef::local(kind.clone()))?.declaration {
        Declaration::Kind(decl) => decl.life_cycle.clone(),
        _ => None,
    }
}

/// Sorted estimates without doubles.
fn normal(mut state: RecordState) -> RecordState {
    state.estimates.sort();
    state.estimates.dedup();
    state
}

fn is_set(words: &dyn WordLookup, path: &FieldPath) -> bool {
    words
        .field(path)
        .is_some_and(|def| def.ty == FieldType::Set)
}

fn merge_fields(
    thing: &ThingId,
    base: &RecordState,
    ours: &RecordState,
    theirs: &RecordState,
    words: &dyn WordLookup,
    life_cycle: Option<&LifeCycle>,
) -> (RecordState, Vec<Conflict>) {
    let mut conflicts = Vec::new();
    let mut values = Values::new();
    let paths: BTreeSet<&FieldPath> = base
        .values
        .keys()
        .chain(ours.values.keys())
        .chain(theirs.values.keys())
        .collect();
    for path in paths {
        let (b, o, t) = (
            base.values.get(path),
            ours.values.get(path),
            theirs.values.get(path),
        );
        let value = if o == b {
            t.cloned()
        } else if t == b || o == t {
            o.cloned()
        } else if is_set(words, path) {
            set_merge(b, o, t)
        } else {
            conflicts.push(Conflict {
                base: b.cloned(),
                ours: o.cloned(),
                theirs: t.cloned(),
                ..record_conflict(
                    ConflictType::FieldBothChanged,
                    thing,
                    Some(path.to_string()),
                )
            });
            continue;
        };
        if let Some(value) = value {
            values.insert(path.clone(), value);
        }
    }
    let state = match (&base.state, &ours.state, &theirs.state) {
        (b, o, t) if o == b => t.clone(),
        (b, o, t) if t == b || o == t => o.clone(),
        (b, o, t) => {
            let allowed = match (life_cycle, t, o) {
                (Some(lc), Some(from), Some(to)) => lc.allows(from, to),
                _ => false,
            };
            if allowed {
                o.clone()
            } else {
                let text = |s: &Option<String>| s.clone().map(Value::String);
                conflicts.push(Conflict {
                    base: text(b),
                    ours: text(o),
                    theirs: text(t),
                    detail: Some("the merged state change is not an allowed transition".into()),
                    ..record_conflict(ConflictType::LifecycleTransition, thing, None)
                });
                t.clone()
            }
        }
    };
    let sketch = if ours.sketch == base.sketch {
        theirs.sketch
    } else {
        ours.sketch
    };
    let set = |list: &[FieldPath]| list.iter().cloned().collect::<BTreeSet<_>>();
    let (be, oe, te) = (
        set(&base.estimates),
        set(&ours.estimates),
        set(&theirs.estimates),
    );
    let estimates: Vec<FieldPath> = be
        .iter()
        .filter(|p| oe.contains(*p) && te.contains(*p))
        .chain(oe.difference(&be))
        .chain(te.difference(&be))
        .filter(|p| values.contains_key(*p))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let merged = RecordState {
        values,
        state,
        sketch,
        estimates,
    };
    (merged, conflicts)
}

/// The set merge: `base − removed(ours) − removed(theirs) + added(ours) +
/// added(theirs)`, sorted. An absent value is the empty set.
pub fn set_merge(
    base: Option<&Value>,
    ours: Option<&Value>,
    theirs: Option<&Value>,
) -> Option<Value> {
    let items = |v: Option<&Value>| -> BTreeSet<String> {
        v.and_then(Value::as_array)
            .map(|a| a.iter().map(canonical_text).collect())
            .unwrap_or_default()
    };
    let (b, o, t) = (items(base), items(ours), items(theirs));
    let kept = b.iter().filter(|i| o.contains(*i) && t.contains(*i));
    let added = o.difference(&b).chain(t.difference(&b));
    let out: BTreeSet<&String> = kept.chain(added).collect();
    if out.is_empty() && (ours.is_none() || theirs.is_none()) {
        return None;
    }
    Some(Value::Array(
        out.into_iter().map(|s| Value::String(s.clone())).collect(),
    ))
}

/// Removes the values and the estimates of retired words from a record.
/// True when a value went.
pub fn drop_words(state: &mut RecordState, retired: &BTreeSet<WordName>) -> bool {
    let before = state.values.len();
    state.values.retain(|path, _| !retired.contains(&path.word));
    state.estimates.retain(|path| !retired.contains(&path.word));
    state.values.len() != before
}

/// The counts of a forecast.
pub fn counts(changes: impl IntoIterator<Item = ChangeKind>) -> ForecastCounts {
    let mut counts = ForecastCounts::default();
    for change in changes {
        match change {
            ChangeKind::Created => counts.created += 1,
            ChangeKind::Changed => counts.changed += 1,
            ChangeKind::Retired => counts.retired += 1,
            ChangeKind::Deleted => counts.deleted += 1,
        }
    }
    counts
}

/// What the checks of the merged records read from main and the registry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lookups {
    /// Active landscape keys: (name, value) to the thing.
    pub keys: BTreeMap<(String, String), Ulid>,
    /// Main values of `unique: space` fields: (field, value) to the thing.
    pub unique: BTreeMap<(FieldPath, String), Ulid>,
    /// Edges of main at an end: (edge kind, end) to the edges.
    pub ends: BTreeMap<(WordName, Ulid), BTreeSet<Ulid>>,
    /// The registry row of each referenced thing and of each thing of a
    /// facet. A thing that the registry does not hold is missing.
    pub things: BTreeMap<Ulid, ThingLook>,
}

/// What the checks read of a thing in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThingLook {
    /// The id text.
    pub id: String,
    /// The full name of the kind in the home.
    pub kind: String,
    pub state: ThingState,
    /// The branch that proposes the thing.
    pub branch: Option<Uuid>,
}

/// The keys of [`Lookups`] that the checks of the merged records read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub keys: BTreeSet<(String, String)>,
    pub unique: BTreeSet<(FieldPath, String)>,
    pub ends: BTreeSet<(WordName, Ulid)>,
    pub things: BTreeSet<Ulid>,
}

/// One merged record for the checks: the input and the merge.
#[derive(Debug, Clone, Copy)]
pub struct Merged<'a> {
    pub input: &'a RecordInput,
    pub merge: &'a RecordMerge,
}

impl Merged<'_> {
    /// The merged state of a record that main holds after the join.
    fn live(&self) -> Option<&RecordState> {
        match self.merge.change {
            Some(ChangeKind::Created | ChangeKind::Changed) => self.merge.merged.as_ref(),
            _ => None,
        }
    }

    /// True when the value at the path is new against main.
    fn is_new(&self, path: &FieldPath, value: &Value) -> bool {
        self.input.theirs.as_ref().and_then(|t| t.values.get(path)) != Some(value)
    }

    /// The live merged state of a facet that comes to main or that gets a
    /// new value. Its thing must be active after the join.
    fn writes_facet(&self) -> Option<&RecordState> {
        let state = self.live().filter(|_| !self.input.is_home)?;
        let new =
            self.input.theirs.is_none() || state.values.iter().any(|(p, v)| self.is_new(p, v));
        new.then_some(state)
    }
}

/// The checked fields of a record: keys, unique fields, edge ends and
/// references, with their values.
struct Checked<'a> {
    path: &'a FieldPath,
    value: &'a Value,
    def: &'a FieldDef,
}

fn checked<'a>(state: &'a RecordState, words: &'a dyn WordLookup) -> Vec<Checked<'a>> {
    state
        .values
        .iter()
        .filter_map(|(path, value)| {
            let def = words.field(path)?;
            let relevant = def.key.is_some()
                || def.unique.is_some()
                || def.end.is_some()
                || def.ty == FieldType::Ref;
            relevant.then_some(Checked { path, value, def })
        })
        .collect()
}

fn ulid_of(value: &Value) -> Option<Ulid> {
    value.as_str()?.parse::<ThingId>().ok().map(|id| id.ulid)
}

/// The limit of edges at an end. `None`: no limit.
fn end_limit(def: &FieldDef) -> Option<usize> {
    match def.max {
        None => Some(1),
        Some(Max::N(n)) => Some(usize::try_from(n.max(0)).unwrap_or(usize::MAX)),
        Some(Max::None) => None,
    }
}

/// The lookups that [`check_records`] needs.
pub fn wanted(records: &[Merged<'_>], words: &dyn WordLookup) -> Wanted {
    let mut wanted = Wanted::default();
    for record in records {
        let Some(state) = record.live() else {
            continue;
        };
        if record.writes_facet().is_some() {
            wanted.things.insert(record.input.thing.ulid);
        }
        for field in checked(state, words) {
            if !record.is_new(field.path, field.value) {
                continue;
            }
            let text = canonical_text(field.value);
            if let Some(key) = &field.def.key {
                wanted.keys.insert((key.clone(), text.clone()));
            }
            if field.def.unique.is_some() {
                wanted.unique.insert((field.path.clone(), text));
            }
            if let Some(target) = ulid_of(field.value).filter(|_| field.def.ty == FieldType::Ref) {
                wanted.things.insert(target);
                if field.def.end.is_some() {
                    wanted.ends.insert((record.input.kind.clone(), target));
                }
            }
        }
    }
    wanted
}

/// The conflict of a thing that a reference or a facet needs, by its
/// registry row: `ref.unknown`, `ref.retired` or `ref.proposed`. `target`
/// is the kind that the reference names.
fn thing_conflict(
    look: Option<&ThingLook>,
    text: &str,
    target: Option<&WordRef>,
    branch: Uuid,
) -> Option<(ConflictType, &'static str)> {
    let Some(look) = look.filter(|l| l.id == text) else {
        return Some((ConflictType::RefUnknown, "the registry holds no such thing"));
    };
    if target.is_some_and(|t| t.name.to_string() != look.kind) {
        return Some((ConflictType::RefUnknown, "the thing is of another kind"));
    }
    match (look.state, look.branch) {
        (ThingState::Retired | ThingState::Discarded | ThingState::Merged, _) => {
            Some((ConflictType::RefRetired, "the thing is gone"))
        }
        (ThingState::Proposed, proposer) if proposer != Some(branch) => Some((
            ConflictType::RefProposed,
            "another branch still proposes the thing",
        )),
        _ => None,
    }
}

/// The checks of the merged records against main: `key.taken`,
/// `graph.end-full`, `ref.unknown`, `ref.retired` and `ref.proposed`. A
/// facet that comes to main or gets a new value needs an active thing.
/// `branch` is the branch of the join.
pub fn check_records(
    records: &[Merged<'_>],
    words: &dyn WordLookup,
    lookups: &Lookups,
    branch: Uuid,
) -> Vec<Conflict> {
    let ulid = |m: &Merged<'_>| m.input.thing.ulid;
    // The things whose merged record leaves main, or changes a field.
    let in_merge: BTreeMap<Ulid, Option<&RecordState>> = records
        .iter()
        .filter(|m| m.merge.change.is_some())
        .map(|m| (ulid(m), m.live()))
        .collect();
    // A holder in main still holds a value after the join when the merge
    // does not touch it, or its merged record keeps the value.
    let still_holds =
        |holder: Ulid, path: Option<&FieldPath>, key: Option<&str>, value: &str| match in_merge
            .get(&holder)
        {
            None => true,
            Some(None) => false,
            Some(Some(state)) => state.values.iter().any(|(p, v)| {
                canonical_text(v) == value
                    && (path == Some(p)
                        || key.is_some_and(|k| {
                            words.field(p).and_then(|d| d.key.as_deref()) == Some(k)
                        }))
            }),
        };
    let mut conflicts = Vec::new();
    let mut seen_keys: BTreeMap<(String, String), Ulid> = BTreeMap::new();
    let mut seen_unique: BTreeMap<(FieldPath, String), Ulid> = BTreeMap::new();
    let mut seen_ends: BTreeMap<(WordName, Ulid), BTreeSet<Ulid>> = BTreeMap::new();
    for record in records {
        let Some(state) = record.live() else {
            continue;
        };
        let me = ulid(record);
        let thing = &record.input.thing;
        if record.writes_facet().is_some()
            && let Some((ctype, detail)) =
                thing_conflict(lookups.things.get(&me), &thing.to_string(), None, branch)
        {
            conflicts.push(Conflict {
                detail: Some(format!("a facet of a thing that is not active: {detail}")),
                ..record_conflict(ctype, thing, None)
            });
        }
        for field in checked(state, words) {
            if !record.is_new(field.path, field.value) {
                continue;
            }
            let text = canonical_text(field.value);
            let at = Some(field.path.to_string());
            let taken = |detail: String| Conflict {
                ours: Some(field.value.clone()),
                detail: Some(detail),
                ..record_conflict(ConflictType::KeyTaken, thing, at.clone())
            };
            if let Some(key) = &field.def.key {
                let entry = (key.clone(), text.clone());
                let main_holder = lookups
                    .keys
                    .get(&entry)
                    .filter(|h| **h != me && still_holds(**h, None, Some(key), &text));
                let merge_holder = seen_keys.get(&entry).filter(|h| **h != me);
                if main_holder.or(merge_holder).is_some() {
                    conflicts.push(taken(format!("the key {key} {text:?} is taken")));
                }
                seen_keys.insert(entry, me);
            }
            if field.def.unique.is_some() {
                let entry = (field.path.clone(), text.clone());
                let main_holder = lookups
                    .unique
                    .get(&entry)
                    .filter(|h| **h != me && still_holds(**h, Some(field.path), None, &text));
                let merge_holder = seen_unique.get(&entry).filter(|h| **h != me);
                if main_holder.or(merge_holder).is_some() {
                    conflicts.push(taken(format!("the value {text:?} is taken")));
                }
                seen_unique.insert(entry, me);
            }
            let Some(target) = ulid_of(field.value).filter(|_| field.def.ty == FieldType::Ref)
            else {
                continue;
            };
            if field.def.end.is_some()
                && let Some(limit) = end_limit(field.def)
            {
                let entry = (record.input.kind.clone(), target);
                let mut holders: BTreeSet<Ulid> = lookups
                    .ends
                    .get(&entry)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|h| *h != me && still_holds(*h, Some(field.path), None, &text))
                    .collect();
                holders.extend(seen_ends.get(&entry).into_iter().flatten().copied());
                holders.remove(&me);
                if holders.len() >= limit {
                    conflicts.push(Conflict {
                        ours: Some(field.value.clone()),
                        detail: Some(format!("the end holds {} edges", holders.len())),
                        ..record_conflict(ConflictType::GraphEndFull, thing, at.clone())
                    });
                }
                seen_ends.entry(entry).or_default().insert(me);
            }
            let target_kind = field.def.target.as_ref();
            if let Some((ctype, detail)) =
                thing_conflict(lookups.things.get(&target), &text, target_kind, branch)
            {
                conflicts.push(Conflict {
                    ours: Some(field.value.clone()),
                    detail: Some(format!("the reference: {detail}")),
                    ..record_conflict(ctype, thing, at.clone())
                });
            }
        }
    }
    conflicts
}

/// Sorts conflicts into a fixed order: by word, thing, path and type.
pub fn sort_conflicts(conflicts: &mut [Conflict]) {
    conflicts.sort_by(|a, b| {
        let key = |c: &Conflict| {
            (
                c.word.as_ref().map(ToString::to_string),
                c.thing.as_ref().map(ToString::to_string),
                c.path.clone(),
                c.ctype,
            )
        };
        key(a).cmp(&key(b))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wordset::WordSet;
    use bembel_core::word::WordType;
    use serde_json::json;

    const HOST: &str = r#"{"word": "kind", "name": "config/host", "description": "A host.",
        "keys": ["fqdn"],
        "fields": {"fqdn": {"type": "string", "key": "fqdn"}, "role": {"type": "string"},
                   "tags": {"type": "set"}, "name": {"type": "string", "unique": "space"},
                   "group": {"type": "ref", "target": "config/group"}},
        "life_cycle": {"states": ["planned", "active", "retired"], "initial": "planned",
                       "transitions": {"planned": ["active", "retired"], "active": ["retired"]}}}"#;
    const LINK: &str = r#"{"word": "kind", "name": "config/link", "description": "A link.",
        "fields": {"a": {"type": "ref", "target": "config/host", "end": "a"},
                   "b": {"type": "ref", "target": "config/host", "end": "b", "max": "none"}}}"#;

    fn word(json: &str) -> Word {
        let declaration: Declaration = serde_json::from_str(json).unwrap();
        Word {
            name: declaration.name().clone(),
            wtype: declaration.word_type(),
            release: 1,
            revision: 1,
            state: WordState::Active,
            published: false,
            seq: 1,
            declaration,
        }
    }

    fn words() -> WordSet {
        WordSet::new("cfg".parse().unwrap(), [word(HOST), word(LINK)])
    }

    fn id(n: u128) -> ThingId {
        ThingId::new("dc1", "cfg".parse().unwrap(), "host", Ulid(n)).unwrap()
    }

    fn state(values: Value) -> RecordState {
        RecordState {
            values: serde_json::from_value(values).unwrap(),
            state: Some("planned".into()),
            ..RecordState::default()
        }
    }

    fn input(base: Option<Value>, ours: Option<Value>, theirs: Option<Value>) -> RecordInput {
        RecordInput {
            thing: id(1),
            kind: "config/host".parse().unwrap(),
            is_home: true,
            base: base.map(state),
            ours: ours.map(state),
            theirs: theirs.map(state),
        }
    }

    #[test]
    fn the_rows_of_the_data_step() {
        let w = words();
        // ours = base: take theirs.
        let m = merge_record(
            &input(
                Some(json!({"config/host.role": "a"})),
                Some(json!({"config/host.role": "a", "config/host.fqdn": "x"})),
                Some(json!({"config/host.role": "b"})),
            ),
            &w,
        );
        assert_eq!(m.change, Some(ChangeKind::Changed));
        let values = &m.merged.as_ref().unwrap().values;
        assert_eq!(values[&"config/host.role".parse().unwrap()], "b");
        assert_eq!(values[&"config/host.fqdn".parse().unwrap()], "x");
        // ours = theirs: take it, no change.
        let m = merge_record(
            &input(
                Some(json!({"config/host.role": "a"})),
                Some(json!({"config/host.role": "c"})),
                Some(json!({"config/host.role": "c"})),
            ),
            &w,
        );
        assert_eq!(m.change, None);
        // Both changed: conflict.
        let m = merge_record(
            &input(
                Some(json!({"config/host.role": "a"})),
                Some(json!({"config/host.role": "b"})),
                Some(json!({"config/host.role": "c"})),
            ),
            &w,
        );
        assert_eq!(m.conflicts.len(), 1);
        assert_eq!(m.conflicts[0].ctype, ConflictType::FieldBothChanged);
        assert_eq!(m.conflicts[0].path.as_deref(), Some("config/host.role"));
        // A set merges.
        let m = merge_record(
            &input(
                Some(json!({"config/host.tags": ["a", "b"]})),
                Some(json!({"config/host.tags": ["a", "c"]})),
                Some(json!({"config/host.tags": ["b", "d"]})),
            ),
            &w,
        );
        let tags = &m.merged.unwrap().values[&"config/host.tags".parse().unwrap()];
        assert_eq!(*tags, json!(["c", "d"]));
    }

    #[test]
    fn records_that_go_or_come() {
        let w = words();
        let v = || Some(json!({"config/host.role": "a"}));
        let retire = merge_record(&input(v(), None, v()), &w);
        assert_eq!(retire.change, Some(ChangeKind::Retired));
        let changed = merge_record(
            &input(v(), None, Some(json!({"config/host.role": "z"}))),
            &w,
        );
        assert_eq!(
            changed.conflicts[0].ctype,
            ConflictType::RecordChangedOnMain
        );
        let gone = merge_record(
            &input(v(), Some(json!({"config/host.role": "z"})), None),
            &w,
        );
        assert_eq!(gone.conflicts[0].ctype, ConflictType::RecordDeletedOnMain);
        let created = merge_record(&input(None, v(), None), &w);
        assert_eq!(created.change, Some(ChangeKind::Created));
        let facet = RecordInput {
            is_home: false,
            ..input(v(), None, v())
        };
        assert_eq!(merge_record(&facet, &w).change, Some(ChangeKind::Deleted));
    }

    #[test]
    fn life_cycle_of_the_merge() {
        let w = words();
        let with_state = |s: &str| RecordState {
            state: Some(s.into()),
            ..RecordState::default()
        };
        let mut i = input(Some(json!({})), Some(json!({})), Some(json!({})));
        i.base = Some(with_state("planned"));
        i.ours = Some(with_state("retired"));
        i.theirs = Some(with_state("active"));
        let m = merge_record(&i, &w);
        assert_eq!(m.merged.unwrap().state.as_deref(), Some("retired"));
        i.base = Some(with_state("planned"));
        i.ours = Some(with_state("active"));
        i.theirs = Some(with_state("retired"));
        let m = merge_record(&i, &w);
        assert_eq!(m.conflicts[0].ctype, ConflictType::LifecycleTransition);
    }

    fn host_word(fields: Value, values: Option<Value>) -> Word {
        let mut decl =
            json!({"word": "kind", "name": "config/x", "description": "X.", "fields": fields});
        if let Some(values) = values {
            decl =
                json!({"word": "list", "name": "config/x", "description": "X.", "values": values});
        }
        Word {
            wtype: if decl["word"] == "list" {
                WordType::List
            } else {
                WordType::Kind
            },
            ..word(&decl.to_string())
        }
    }

    #[test]
    fn the_rows_of_the_words_step() {
        let name: WordName = "config/x".parse().unwrap();
        let base = host_word(json!({"a": {"type": "string"}}), None);
        // Only on the branch: added.
        let added = merge_word(
            &name,
            &WordSides {
                ours: Some(base.clone()),
                ..WordSides::default()
            },
            false,
        );
        assert_eq!(added.change, Some(ChangeKind::Created));
        // Additive changes on both sides: union.
        let ours = host_word(
            json!({"a": {"type": "string"}, "b": {"type": "integer"}}),
            None,
        );
        let theirs = host_word(
            json!({"a": {"type": "string"}, "c": {"type": "boolean"}}),
            None,
        );
        let sides = WordSides {
            base: Some(base.clone()),
            ours: Some(ours),
            theirs: Some(theirs.clone()),
        };
        let union = merge_word(&name, &sides, false);
        let fields = union.word.as_ref().unwrap().declaration.fields().unwrap();
        assert_eq!(fields.len(), 3);
        assert_eq!(union.word.unwrap().revision, 2);
        // The same new field with other definitions: conflict.
        let ours = host_word(
            json!({"a": {"type": "string"}, "c": {"type": "integer"}}),
            None,
        );
        let clash = merge_word(
            &name,
            &WordSides {
                base: Some(base.clone()),
                ours: Some(ours),
                theirs: Some(theirs.clone()),
            },
            false,
        );
        assert_eq!(clash.conflicts[0].ctype, ConflictType::WordBothChanged);
        assert_eq!(clash.conflicts[0].path.as_deref(), Some("/fields/c"));
        // A merge that breaks main: the branch took its own type of `c`
        // after a conflict, and main has the other type.
        let resolved = merge_word(
            &name,
            &WordSides {
                base: Some(theirs.clone()),
                ours: Some(host_word(
                    json!({"a": {"type": "string"}, "c": {"type": "integer"}}),
                    None,
                )),
                theirs: Some(theirs.clone()),
            },
            false,
        );
        assert_eq!(resolved.change, None);
        assert_eq!(resolved.conflicts[0].ctype, ConflictType::WordBothChanged);
        assert!(
            resolved.conflicts[0]
                .path
                .as_deref()
                .is_some_and(|p| p.starts_with("/fields/c")),
            "{:?}",
            resolved.conflicts
        );
        // Retired in main, still used on the branch.
        let mut retired = theirs.clone();
        retired.state = WordState::Retired;
        let used = merge_word(
            &name,
            &WordSides {
                base: Some(base.clone()),
                ours: Some(base.clone()),
                theirs: Some(retired.clone()),
            },
            true,
        );
        assert_eq!(used.conflicts[0].ctype, ConflictType::WordRetired);
        let main = BTreeMap::from([(name.clone(), retired)]);
        let only_values = merge_words(&BTreeMap::new(), &main, &BTreeSet::from([name.clone()]));
        assert_eq!(only_values[0].conflicts[0].ctype, ConflictType::WordRetired);
    }

    #[test]
    fn list_values_keep_the_main_order() {
        let name: WordName = "config/x".parse().unwrap();
        let base = host_word(json!({}), Some(json!(["a", "b"])));
        let ours = host_word(json!({}), Some(json!(["a", "b", "c"])));
        let theirs = host_word(json!({}), Some(json!(["a", "b", "d"])));
        let merged = merge_word(
            &name,
            &WordSides {
                base: Some(base),
                ours: Some(ours),
                theirs: Some(theirs),
            },
            false,
        );
        let Declaration::List(list) = merged.word.unwrap().declaration else {
            panic!("not a list")
        };
        let values: Vec<_> = list.values.iter().map(|v| v.value.as_str()).collect();
        assert_eq!(values, ["a", "b", "d", "c"]);
    }

    #[test]
    fn word_paths_name_list_values() {
        let mut doc = json!({"values": [{"value": "a", "label": "A"}, {"value": "b"}],
                             "fields": {"x/y": {"type": "string"}}});
        assert_eq!(word_path_get(&doc, "/values/a/label").unwrap(), "A");
        assert_eq!(word_path_get(&doc, "/fields/x~1y/type").unwrap(), "string");
        assert!(word_path_set(&mut doc, "/values/b/label", Some(json!("B"))));
        assert_eq!(doc["values"][1]["label"], "B");
        assert!(word_path_set(&mut doc, "/fields/x~1y", None));
        assert!(doc["fields"].as_object().unwrap().is_empty());
        assert!(!word_path_set(&mut doc, "/nothing/here", Some(json!(1))));
    }

    fn merged(input: RecordInput, words: &WordSet) -> (RecordInput, RecordMerge) {
        let merge = merge_record(&input, words);
        (input, merge)
    }

    /// The registry row of an active thing.
    fn look(id: &ThingId, kind: &str) -> ThingLook {
        ThingLook {
            id: id.to_string(),
            kind: kind.into(),
            state: ThingState::Active,
            branch: None,
        }
    }

    #[test]
    fn checks_against_main() {
        let w = words();
        let mut a = input(
            None,
            Some(json!({"config/host.fqdn": "h1", "config/host.name": "n1",
            "config/host.group": id(9).to_string()})),
            None,
        );
        a.thing = id(1);
        let mut b = input(None, Some(json!({"config/host.fqdn": "h2"})), None);
        b.thing = id(2);
        let records = [merged(a, &w), merged(b, &w)];
        let refs: Vec<Merged<'_>> = records
            .iter()
            .map(|(input, merge)| Merged { input, merge })
            .collect();
        let want = wanted(&refs, &w);
        assert!(want.keys.contains(&("fqdn".into(), "h1".into())));
        assert!(want.things.contains(&Ulid(9)));
        let branch = Uuid::from_u128(7);
        let mut lookups = Lookups::default();
        let types = |lookups: &Lookups| -> Vec<ConflictType> {
            check_records(&refs, &w, lookups, branch)
                .into_iter()
                .map(|c| c.ctype)
                .collect()
        };
        // The registry does not hold the group.
        assert_eq!(types(&lookups), [ConflictType::RefUnknown]);
        // The group is a host.
        lookups.things.insert(Ulid(9), look(&id(9), "config/host"));
        assert_eq!(types(&lookups), [ConflictType::RefUnknown]);
        lookups.things.insert(Ulid(9), look(&id(9), "config/group"));
        assert!(check_records(&refs, &w, &lookups, branch).is_empty());
        lookups.keys.insert(("fqdn".into(), "h1".into()), Ulid(5));
        lookups
            .unique
            .insert(("config/host.name".parse().unwrap(), "n1".into()), Ulid(6));
        lookups.things.insert(
            Ulid(9),
            ThingLook {
                state: ThingState::Proposed,
                branch: Some(Uuid::from_u128(8)),
                ..look(&id(9), "config/group")
            },
        );
        assert_eq!(
            types(&lookups),
            [
                ConflictType::KeyTaken,
                ConflictType::RefProposed,
                ConflictType::KeyTaken
            ]
        );
        // Each end state of the thing gives `ref.retired`.
        for state in [
            ThingState::Retired,
            ThingState::Discarded,
            ThingState::Merged,
        ] {
            lookups.things.insert(
                Ulid(9),
                ThingLook {
                    state,
                    ..look(&id(9), "config/group")
                },
            );
            assert!(
                types(&lookups).contains(&ConflictType::RefRetired),
                "{state:?}"
            );
        }
    }

    #[test]
    fn a_facet_needs_an_active_thing() {
        let w = words();
        let facet = |base: Option<Value>, ours: Value| RecordInput {
            is_home: false,
            ..input(base.clone(), Some(ours), base)
        };
        let created = merged(facet(None, json!({"config/host.role": "a"})), &w);
        let changed = merged(
            facet(
                Some(json!({"config/host.role": "a"})),
                json!({"config/host.role": "b"}),
            ),
            &w,
        );
        let check = |record: &(RecordInput, RecordMerge), state: ThingState| {
            let refs = [Merged {
                input: &record.0,
                merge: &record.1,
            }];
            assert!(wanted(&refs, &w).things.contains(&Ulid(1)));
            let mut lookups = Lookups::default();
            lookups.things.insert(
                Ulid(1),
                ThingLook {
                    state,
                    branch: Some(Uuid::from_u128(8)),
                    ..look(&id(1), "config/host")
                },
            );
            check_records(&refs, &w, &lookups, Uuid::from_u128(7))
                .into_iter()
                .map(|c| c.ctype)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            check(&created, ThingState::Proposed),
            [ConflictType::RefProposed]
        );
        assert_eq!(
            check(&changed, ThingState::Discarded),
            [ConflictType::RefRetired]
        );
        assert_eq!(
            check(&changed, ThingState::Merged),
            [ConflictType::RefRetired]
        );
        // A facet that only loses values needs no check.
        let removed = merged(
            facet(
                Some(json!({"config/host.role": "a", "config/host.fqdn": "x"})),
                json!({"config/host.role": "a"}),
            ),
            &w,
        );
        let refs = [Merged {
            input: &removed.0,
            merge: &removed.1,
        }];
        assert!(wanted(&refs, &w).things.is_empty());
    }

    #[test]
    fn a_full_end_is_a_conflict() {
        let w = words();
        let link = |n: u128, a: u128| RecordInput {
            thing: ThingId::new("dc1", "cfg".parse().unwrap(), "link", Ulid(n)).unwrap(),
            kind: "config/link".parse().unwrap(),
            is_home: true,
            base: None,
            ours: Some(RecordState {
                values: serde_json::from_value(json!({"config/link.a": id(a).to_string(),
                    "config/link.b": id(50).to_string()}))
                .unwrap(),
                ..RecordState::default()
            }),
            theirs: None,
        };
        let records = [merged(link(10, 1), &w), merged(link(11, 2), &w)];
        let refs: Vec<Merged<'_>> = records
            .iter()
            .map(|(input, merge)| Merged { input, merge })
            .collect();
        let mut lookups = Lookups::default();
        for n in [1, 2, 50] {
            lookups.things.insert(Ulid(n), look(&id(n), "config/host"));
        }
        // End b has no limit; end a holds one edge in main.
        lookups.ends.insert(
            ("config/link".parse().unwrap(), Ulid(1)),
            BTreeSet::from([Ulid(99)]),
        );
        let conflicts = check_records(&refs, &w, &lookups, Uuid::nil());
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].ctype, ConflictType::GraphEndFull);
        assert_eq!(conflicts[0].path.as_deref(), Some("config/link.a"));
    }

    #[test]
    fn retired_words_lose_their_values() {
        let mut s = state(json!({"config/host.role": "a", "config/patching.ring": "early"}));
        s.estimates = vec!["config/patching.ring".parse().unwrap()];
        assert!(drop_words(
            &mut s,
            &BTreeSet::from(["config/patching".parse().unwrap()])
        ));
        assert_eq!(s.values.len(), 1);
        assert!(s.estimates.is_empty());
    }
}
