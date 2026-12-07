//! The record and edge commands: `record.create|update|set-state|adopt|
//! retire|delete` and `edge.connect|disconnect`.
//! See `design/branch-and-join#command-catalogue`.

use std::collections::BTreeSet;

use bembel_core::command::{
    EdgeConnect, EdgeDisconnect, RecordAdopt, RecordCreate, RecordSetState, RecordTarget,
    RecordUpdate,
};
use bembel_core::event::EventType;
use bembel_core::field::Mode;
use bembel_core::id::{FieldPath, ThingId, WordName, WordRef};
use bembel_core::problem::{Code, Problem};
use bembel_core::time::parse_iso_duration;
use bembel_core::word::{Declaration, TemplateDecl, Word, WordState};
use bembel_core::{Result, Timestamp, Values, limits};
use bembel_store::DbResultExt;
use bembel_store::state::{self, ThingRow};
use serde_json::{Value, json};

use super::{Batch, Current, check_refs, facet_kind, load, store, take_away, visible_thing};
use crate::pack::RecordState;
use crate::patch::{self, Edit, Fields};
use crate::primitives;
use crate::write::WriteCx;

fn word_unknown(name: &impl std::fmt::Display, pointer: String) -> Problem {
    Problem::new(Code::WordUnknown)
        .detail(format!("the branch holds no word {name}"))
        .with("pointer", pointer)
}

/// The kind of a new home record: an active or deprecated kind of this
/// space.
fn home_kind(cx: &WriteCx<'_>, kind: &WordRef, pointer: String) -> Result<Word> {
    if kind.space.as_ref().is_some_and(|s| *s != cx.space_name) {
        return Err(Problem::validation(
            pointer,
            "a home record needs a kind of this space; a facet names the thing",
        ));
    }
    let word = cx
        .words
        .resolve(kind)
        .cloned()
        .ok_or_else(|| word_unknown(kind, pointer.clone()))?;
    if !matches!(word.declaration, Declaration::Kind(_)) {
        return Err(Problem::validation(
            pointer,
            format!("{kind} is not a kind"),
        ));
    }
    if word.state == WordState::Retired {
        return Err(Problem::validation(
            pointer,
            format!("the kind {kind} is retired"),
        ));
    }
    Ok(word)
}

/// The default values of the fields, without words that retired.
fn defaults(cx: &WriteCx<'_>, fields: &Fields) -> Values {
    let mut values = patch::defaults(fields);
    values.retain(|path, _| {
        cx.words
            .get(&path.word)
            .is_some_and(|w| w.state != WordState::Retired)
    });
    values
}

/// The value of a `ref` field as a thing id.
fn ref_value(values: &Values, path: &FieldPath) -> Option<ThingId> {
    values.get(path)?.as_str()?.parse().ok()
}

fn sorted(paths: &[FieldPath]) -> Vec<FieldPath> {
    paths
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Registers a new thing: `proposed` on a branch, `active` on main.
async fn insert_thing(cx: &mut WriteCx<'_>, id: &ThingId, kind: &WordName) -> Result<()> {
    let on_main = cx.on_main();
    let row = ThingRow {
        ulid: id.uuid(),
        id_text: id.to_string(),
        home_space: cx.space.id,
        kind: kind.to_string(),
        state: if on_main { "active" } else { "proposed" }.into(),
        branch: (!on_main).then_some(cx.branch.id),
        merged_into: None,
    };
    state::insert_thing(cx.conn, &row).await.db()
}

/// What a new home record starts with.
struct NewHome<'a> {
    word: &'a Word,
    /// Checked, canonical values. Defaults fill the rest.
    set: Values,
    sketch: bool,
    estimate: Vec<FieldPath>,
    state: Option<&'a str>,
    /// Extra members of the event.
    note: Value,
}

/// Creates a home record of a new thing and returns the thing id.
async fn new_home(cx: &mut WriteCx<'_>, pointer: &str, new: NewHome<'_>) -> Result<ThingId> {
    let Declaration::Kind(decl) = &new.word.declaration else {
        return Err(Problem::internal("a home record needs a kind"));
    };
    let fields = patch::fields_of(cx.words, &new.word.name);
    let mut values = defaults(cx, &fields);
    values.extend(new.set);
    let state = RecordState {
        values,
        state: primitives::initial_state(decl.life_cycle.as_ref(), new.state, pointer)?,
        sketch: new.sketch,
        estimates: sorted(&new.estimate),
    };
    patch::finish(&state, &fields, pointer)?;
    check_refs(cx, &fields, &state.values, pointer).await?;
    let ulid = cx.engine.ids.ulid();
    let id = cx.engine.thing_id(&cx.space_name, &new.word.name, ulid)?;
    if let Some(parent) = primitives::parent_field(decl).and_then(|p| ref_value(&state.values, &p))
    {
        primitives::check_tree(cx, &id, &parent).await?;
    }
    insert_thing(cx, &id, &new.word.name).await?;
    let mut payload = json!({
        "kind": new.word.name,
        "home": true,
        "set": state.values,
        "state": state.state,
        "sketch": state.sketch,
        "estimate": state.estimates,
    });
    if let (Value::Object(map), Value::Object(note)) = (&mut payload, new.note) {
        map.extend(note);
    }
    let seq = cx
        .emit(EventType::RecordCreated, Some(&id), None, payload)
        .await?;
    store(cx, &id, new.word, true, None, &state, seq).await?;
    Ok(id)
}

/// `record.create`. It returns the new thing of a home record.
pub(super) async fn create(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &RecordCreate,
) -> Result<Option<ThingId>> {
    match (&c.kind, &c.thing) {
        (Some(kind), None) => create_home(cx, run, pointer, kind, c).await.map(Some),
        (None, Some(thing)) => {
            let id = run.resolve(thing, &format!("{pointer}/thing"))?;
            create_facet(cx, run, pointer, &id, c).await?;
            Ok(None)
        }
        _ => Err(Problem::validation(
            format!("{pointer}/kind"),
            "give exactly one of kind and thing",
        )),
    }
}

async fn create_home(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    kind: &WordRef,
    c: &RecordCreate,
) -> Result<ThingId> {
    let word = home_kind(cx, kind, format!("{pointer}/kind"))?;
    run.allow_kind(&word.name)?;
    let fields = patch::fields_of(cx.words, &word.name);
    let template = match &c.template {
        Some(name) => Some(template_of(
            cx,
            name,
            &word,
            &format!("{pointer}/template"),
        )?),
        None => None,
    };
    let mut set = match &template {
        Some(t) => patch::check_set(cx.words, &fields, &t.values, &format!("{pointer}/template"))?,
        None => Values::new(),
    };
    let given = run.resolve_values(&fields, &c.set, pointer)?;
    set.extend(patch::check_set(cx.words, &fields, &given, pointer)?);
    let note = match &template {
        Some(t) => json!({"template": t.name}),
        None => json!({}),
    };
    let id = new_home(
        cx,
        pointer,
        NewHome {
            word: &word,
            set,
            sketch: c.sketch,
            estimate: c.estimate.clone(),
            state: c.state.as_deref(),
            note,
        },
    )
    .await?;
    if let Some(template) = &template {
        children(cx, run, pointer, &id, template, c.sketch).await?;
    }
    Ok(id)
}

/// The template of a new record: a template word for its kind.
fn template_of(
    cx: &WriteCx<'_>,
    name: &WordRef,
    kind: &Word,
    pointer: &str,
) -> Result<TemplateDecl> {
    let word = cx
        .words
        .resolve(name)
        .ok_or_else(|| word_unknown(name, pointer.to_owned()))?;
    let Declaration::Template(template) = &word.declaration else {
        return Err(Problem::validation(
            pointer,
            format!("{name} is not a template"),
        ));
    };
    if word.state == WordState::Retired {
        return Err(Problem::validation(
            pointer,
            format!("the template {name} is retired"),
        ));
    }
    if template.kind.name != kind.name {
        return Err(Problem::validation(
            pointer,
            format!("the template {name} is for {}", template.kind),
        ));
    }
    Ok(template.clone())
}

/// The child records of a template. Each child points to the new record
/// with its `link` field.
async fn children(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    parent: &ThingId,
    template: &TemplateDecl,
    sketch: bool,
) -> Result<()> {
    let total: u64 = template.children.iter().map(|c| u64::from(c.count)).sum();
    if total > limits::COMMANDS_PER_BATCH as u64 {
        return Err(Problem::validation(
            format!("{pointer}/template"),
            format!(
                "a template makes at most {} child records",
                limits::COMMANDS_PER_BATCH
            ),
        ));
    }
    for (index, child) in template.children.iter().enumerate() {
        let at = format!("{pointer}/template/children/{index}");
        let word = home_kind(cx, &child.kind, at.clone())?;
        run.allow_kind(&word.name)?;
        let fields = patch::fields_of(cx.words, &word.name);
        let name_path = FieldPath::new(word.name.clone(), "name")
            .ok()
            .filter(|p| fields.contains_key(p));
        for n in 0..child.count {
            let mut set = child.values.clone();
            set.insert(child.link.clone(), json!(parent.to_string()));
            if let (Some(name), Some(path)) = (&child.name, &name_path) {
                set.insert(path.clone(), json!(name.replace("{n}", &n.to_string())));
            }
            let set = patch::check_set(cx.words, &fields, &set, &at)?;
            new_home(
                cx,
                &at,
                NewHome {
                    word: &word,
                    set,
                    sketch,
                    estimate: Vec::new(),
                    state: None,
                    note: json!({"template": template.name, "parent": parent}),
                },
            )
            .await?;
        }
    }
    Ok(())
}

/// A facet: the record of this space for a thing of another home.
async fn create_facet(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    id: &ThingId,
    c: &RecordCreate,
) -> Result<()> {
    if c.template.is_some() {
        return Err(Problem::validation(
            format!("{pointer}/template"),
            "a facet takes no template",
        ));
    }
    if c.state.is_some() {
        return Err(Problem::validation(
            format!("{pointer}/state"),
            "a facet has no life cycle",
        ));
    }
    let at = format!("{pointer}/thing");
    let Some(thing) = visible_thing(cx, id).await? else {
        return Err(super::ref_unknown(
            &at,
            format!("no active or proposed thing {id} is visible on this branch"),
        ));
    };
    if thing.home_space == cx.space.id {
        return Err(Problem::validation(
            at,
            format!("{id} has its home record in this space"),
        ));
    }
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let existing = state::record_on_branch(cx.conn, space, branch, main, id.uuid())
        .await
        .db()?;
    if existing.is_some_and(|r| !r.deleted) {
        return Err(Problem::validation(
            at,
            format!("the space has a record of {id}"),
        ));
    }
    let kind: WordName = thing
        .kind
        .parse()
        .map_err(|_| Problem::internal(format!("thing {id}: bad kind")))?;
    run.allow_kind(&kind)?;
    let word = facet_kind(cx.words, &kind);
    let fields = patch::fields_of(cx.words, &kind);
    let given = run.resolve_values(&fields, &c.set, pointer)?;
    let mut values = defaults(cx, &fields);
    values.extend(patch::check_set(cx.words, &fields, &given, pointer)?);
    let state = RecordState {
        values,
        state: None,
        sketch: c.sketch,
        estimates: sorted(&c.estimate),
    };
    patch::finish(&state, &fields, pointer)?;
    check_refs(cx, &fields, &state.values, pointer).await?;
    let payload = json!({
        "kind": kind,
        "home": false,
        "set": state.values,
        "sketch": state.sketch,
        "estimate": state.estimates,
    });
    let seq = cx
        .emit(EventType::RecordCreated, Some(id), None, payload)
        .await?;
    store(cx, id, &word, false, None, &state, seq).await
}

/// Loads the target of a command and checks the direct-main policy.
async fn target(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    thing: &bembel_core::id::ThingRef,
    member: &str,
) -> Result<Current> {
    let at = format!("{pointer}/{member}");
    let id = run.resolve(thing, &at)?;
    let current = load(cx, &id, &at).await?;
    run.allow_kind(&current.kind.name)?;
    Ok(current)
}

/// Writes a changed record: checks the new `ref` values and the tree, emits
/// the event and stores the state.
async fn change(
    cx: &mut WriteCx<'_>,
    current: &Current,
    fields: &Fields,
    changed: &Values,
    after: &RecordState,
    event: (EventType, Value),
    pointer: &str,
) -> Result<()> {
    check_refs(cx, fields, changed, pointer).await?;
    if let Some(path) = current.kind_decl().and_then(primitives::parent_field)
        && current.state.values.get(&path) != after.values.get(&path)
        && let Some(parent) = ref_value(&after.values, &path)
    {
        primitives::check_tree(cx, &current.id, &parent).await?;
    }
    let seq = cx.emit(event.0, Some(&current.id), None, event.1).await?;
    store(
        cx,
        &current.id,
        &current.kind,
        current.is_home,
        Some(&current.state),
        after,
        seq,
    )
    .await
}

/// `record.update`: the patch rules.
pub(super) async fn update(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &RecordUpdate,
) -> Result<()> {
    let current = target(cx, run, pointer, &c.thing, "thing").await?;
    patch::check_expect_seq(current.row.seq, c.expect_seq)?;
    let fields = patch::fields_of(cx.words, &current.kind.name);
    let given = run.resolve_values(&fields, &c.set, pointer)?;
    let set = patch::check_set(cx.words, &fields, &given, pointer)?;
    let edit = Edit {
        set: &set,
        unset: &c.unset,
        estimate: &c.estimate,
        final_: &c.final_,
        sketch: c.sketch,
    };
    let after = patch::apply(&current.state, &edit, &fields, pointer)?;
    if after == current.state {
        // A change to the same state writes nothing: no event, no overlay
        // row on a branch, no history. A repeat import stays out of the
        // diff of its branch.
        return Ok(());
    }
    let mut payload = json!({"set": set});
    let map = payload.as_object_mut().expect("an object");
    if !c.unset.is_empty() {
        map.insert("unset".into(), json!(c.unset));
    }
    if !c.estimate.is_empty() {
        map.insert("estimate".into(), json!(c.estimate));
    }
    if !c.final_.is_empty() {
        map.insert("final".into(), json!(c.final_));
    }
    if let Some(sketch) = c.sketch {
        map.insert("sketch".into(), json!(sketch));
    }
    let event = (EventType::RecordUpdated, payload);
    change(cx, &current, &fields, &set, &after, event, pointer).await
}

/// `record.set-state`: a step of the life cycle.
pub(super) async fn set_state(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &RecordSetState,
) -> Result<()> {
    let current = target(cx, run, pointer, &c.thing, "thing").await?;
    let at = format!("{pointer}/state");
    let Some(life_cycle) = current.kind_decl().and_then(|k| k.life_cycle.as_ref()) else {
        return Err(Problem::validation(at, "the record has no life cycle"));
    };
    if !life_cycle.states.contains(&c.state) {
        return Err(Problem::validation(
            at,
            format!("{:?} is not a state of the life cycle", c.state),
        ));
    }
    let from = current.state.state.clone();
    primitives::check_transition(life_cycle, from.as_deref(), &c.state)?;
    let mut after = current.state.clone();
    after.state = Some(c.state.clone());
    let fields = patch::fields_of(cx.words, &current.kind.name);
    let event = (
        EventType::RecordStateChanged,
        json!({"from": from, "to": c.state}),
    );
    change(
        cx,
        &current,
        &fields,
        &Values::new(),
        &after,
        event,
        pointer,
    )
    .await
}

/// The observed value that `record.adopt` takes: the value of the named
/// source, else the effective value.
async fn observed(
    cx: &mut WriteCx<'_>,
    current: &Current,
    path: &FieldPath,
    sources: &[String],
    max_age: Option<&str>,
    source: Option<&str>,
    pointer: &str,
) -> Result<(String, Value, Timestamp)> {
    let rows: Vec<(String, Option<Value>, Timestamp)> = sqlx::query_as(
        "SELECT source, value, as_of FROM observed_value \
         WHERE space = $1 AND thing = $2 AND field = $3",
    )
    .bind(cx.space.id)
    .bind(current.id.uuid())
    .bind(path.to_string())
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let none = || {
        Problem::validation(
            format!("{pointer}/field"),
            format!("{path} has no observed value to adopt"),
        )
    };
    let pick = match source {
        Some(source) => rows.into_iter().find(|r| r.0 == source),
        None => {
            let age = max_age
                .and_then(parse_iso_duration)
                .unwrap_or(chrono::TimeDelta::days(7));
            let since = cx.now() - age;
            sources
                .iter()
                .find_map(|s| rows.iter().find(|r| r.0 == *s && r.2 >= since).cloned())
        }
    };
    let (source, value, as_of) = pick.ok_or_else(none)?;
    Ok((source, value.ok_or_else(none)?, as_of))
}

/// `record.adopt`: the effective observed value becomes the intended value.
pub(super) async fn adopt(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &RecordAdopt,
) -> Result<()> {
    let current = target(cx, run, pointer, &c.thing, "thing").await?;
    let fields = patch::fields_of(cx.words, &current.kind.name);
    let at = format!("{pointer}/field");
    let Some(def) = fields.get(&c.field) else {
        return Err(Problem::validation(
            at,
            format!("{} is not a field of the record", c.field),
        ));
    };
    if def.mode != Mode::Both {
        return Err(Problem::validation(
            at,
            "only a field with mode both has an observed and an intended value",
        ));
    }
    let (sources, max_age) = (def.sources.clone(), def.max_age.clone());
    let (source, value, as_of) = observed(
        cx,
        &current,
        &c.field,
        &sources,
        max_age.as_deref(),
        c.source.as_deref(),
        pointer,
    )
    .await?;
    let one: Values = [(c.field.clone(), value)].into_iter().collect();
    let set = patch::check_set(cx.words, &fields, &one, pointer)?;
    let after = patch::apply(&current.state, &Edit::set(&set), &fields, pointer)?;
    let event = (
        EventType::RecordUpdated,
        json!({"set": set, "adopted": {"source": source, "as_of": as_of}}),
    );
    change(cx, &current, &fields, &set, &after, event, pointer).await
}

/// `record.retire`: the home record goes; the thing retires at the join.
pub(super) async fn retire(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &RecordTarget,
) -> Result<()> {
    let current = target(cx, run, pointer, &c.thing, "thing").await?;
    let at = format!("{pointer}/thing");
    if !current.is_home {
        return Err(Problem::validation(
            at,
            "record.retire takes a home record; record.delete removes a facet",
        ));
    }
    if current.proposed_here(cx.branch.id) {
        return Err(Problem::validation(
            at,
            "this branch proposes the thing; record.delete removes it",
        ));
    }
    end_thing(cx, &current, EventType::RecordRetired).await
}

/// Emits the event and takes the record away. On main the thing retires.
pub(super) async fn end_thing(
    cx: &mut WriteCx<'_>,
    current: &Current,
    event: EventType,
) -> Result<()> {
    let seq = cx
        .emit(
            event,
            Some(&current.id),
            None,
            json!({"kind": current.kind.name}),
        )
        .await?;
    take_away(cx, current, seq).await?;
    if cx.on_main() && current.is_home {
        state::set_thing_state(cx.conn, current.id.uuid(), "retired")
            .await
            .db()?;
    }
    Ok(())
}

/// `record.delete`: a facet, or a record that this branch proposes.
pub(super) async fn delete(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &RecordTarget,
) -> Result<()> {
    let current = target(cx, run, pointer, &c.thing, "thing").await?;
    if current.is_home && !current.proposed_here(cx.branch.id) {
        return Err(Problem::validation(
            format!("{pointer}/thing"),
            "record.delete removes a facet or a record that this branch proposes; \
             record.retire retires a thing",
        ));
    }
    let seq = cx
        .emit(
            EventType::RecordDeleted,
            Some(&current.id),
            None,
            json!({"kind": current.kind.name}),
        )
        .await?;
    take_away(cx, &current, seq).await
}

/// `edge.connect`: a new thing of an edge kind between `a` and `b`.
pub(super) async fn connect(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &EdgeConnect,
) -> Result<ThingId> {
    let word = home_kind(cx, &c.kind, format!("{pointer}/kind"))?;
    run.allow_kind(&word.name)?;
    let Some(ends) = primitives::edge_ends(&word.declaration) else {
        return Err(Problem::validation(
            format!("{pointer}/kind"),
            format!("{} is not an edge kind", word.name),
        ));
    };
    let fields = patch::fields_of(cx.words, &word.name);
    for (path, _) in ends.iter() {
        if c.set.contains_key(path) {
            return Err(Problem::validation(
                patch::set_pointer(pointer, path),
                "edge.connect sets the ends from a and b",
            ));
        }
    }
    let a = run.resolve(&c.a, &format!("{pointer}/a"))?;
    let b = run.resolve(&c.b, &format!("{pointer}/b"))?;
    let mut given = run.resolve_values(&fields, &c.set, pointer)?;
    given.insert(ends.a.0.clone(), json!(a.to_string()));
    given.insert(ends.b.0.clone(), json!(b.to_string()));
    let set = patch::check_set(cx.words, &fields, &given, pointer)?;
    new_home(
        cx,
        pointer,
        NewHome {
            word: &word,
            set,
            sketch: false,
            estimate: Vec::new(),
            state: None,
            note: json!({"a": a, "b": b}),
        },
    )
    .await
}

/// `edge.disconnect`: the edge retires.
pub(super) async fn disconnect(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &EdgeDisconnect,
) -> Result<()> {
    let current = target(cx, run, pointer, &c.edge, "edge").await?;
    if !current.is_home || primitives::edge_ends(&current.kind.declaration).is_none() {
        return Err(Problem::validation(
            format!("{pointer}/edge"),
            format!("{} is not an edge", current.id),
        ));
    }
    end_thing(cx, &current, EventType::RecordRetired).await
}
