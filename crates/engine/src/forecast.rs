//! The forecast of a join. See `design/branch-and-join#forecast`.
//!
//! The join steps run in a write transaction on main: the words step and
//! the data step of `merge`, the write of the merged result into main,
//! the rules step and the gates. The forecast rolls the transaction back;
//! the join commits it.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use bembel_core::branch::{
    ChangeKind, Conflict, ConflictType, Forecast, ForecastCounts, ForecastFindings, ForecastResult,
    HoldState, MergedRecord, MergedWord,
};
use bembel_core::event::EventType;
use bembel_core::id::{
    BranchId, FieldPath, SpaceName, ThingId, Ulid, WordName, from_uuid, to_uuid,
};
use bembel_core::record::{FindingsDelta, ThingState};
use bembel_core::value::REDACTED;
use bembel_core::word::{Declaration, KindDecl, Word, WordState, WordType};
use bembel_core::{Actor, BranchSel, Code, Permission, Problem, Result, Timestamp};
use bembel_store::state::{self, BranchRow, RecordRow, WordRow};
use bembel_store::{Conn, DbResultExt, Pool};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

use crate::branches::{self, not_main, state_of, wrong_state};
use crate::engine::Engine;
use crate::findings;
use crate::merge::{
    self, Lookups, Merged, RecordInput, RecordMerge, ThingLook, WordMerge, WordSides,
};
use crate::pack::{RecordChange, RecordState};
use crate::read::{is_redacted, redact_values};
use crate::rules_run::{self, Impact};
use crate::wordset::{WordSet, word_of_row};
use crate::write::{JoinState, TxMode, WriteCx};
use crate::{gates, holds, primitives, profiles, project, word_commands};

/// The rules step of a join. The engine runs the rule run of the space;
/// tests give their own findings.
#[async_trait]
pub trait RulesStep: Send + Sync {
    /// Runs the rules for the impact set on main of `cx` and returns the
    /// findings that the merged result adds and clears.
    async fn run(&self, cx: &mut WriteCx<'_>, impact: &Impact) -> Result<FindingsDelta>;
}

/// The rule run of the space.
#[derive(Debug, Default, Clone, Copy)]
pub struct RuleRun;

#[async_trait]
impl RulesStep for RuleRun {
    async fn run(&self, cx: &mut WriteCx<'_>, impact: &Impact) -> Result<FindingsDelta> {
        rules_run::run(cx, impact).await
    }
}

/// An empty kind for a record whose kind word is not in the word set.
pub(crate) fn stand_in_kind(name: &WordName) -> Word {
    Word {
        name: name.clone(),
        wtype: WordType::Kind,
        release: 1,
        revision: 1,
        state: WordState::Active,
        published: false,
        seq: 0,
        declaration: Declaration::Kind(KindDecl {
            name: name.clone(),
            description: String::new(),
            release: None,
            published: false,
            keys: Vec::new(),
            fields: BTreeMap::new(),
            life_cycle: None,
            pools: BTreeMap::new(),
            rules: Vec::new(),
        }),
    }
}

/// A word of main as of a `seq`, from the history.
pub(crate) async fn word_as_of(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    name: &str,
    seq: i64,
) -> Result<Option<Word>> {
    let row: Option<WordRow> = sqlx::query_as(
        "SELECT space, branch, name, wtype, release, revision, state, published, body, \
         NULL::jsonb AS base, NULL::bigint AS base_seq, lower(seqs) AS seq FROM word_history \
         WHERE space = $1 AND branch = $2 AND name = $3 AND seqs @> $4::bigint",
    )
    .bind(space)
    .bind(main)
    .bind(name)
    .bind(seq)
    .fetch_optional(conn)
    .await
    .db()?;
    row.as_ref().map(word_of_row).transpose()
}

/// The word rows of main with these names.
async fn main_words(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    names: &[String],
) -> Result<Vec<WordRow>> {
    sqlx::query_as(
        "SELECT space, branch, name, wtype, release, revision, state, published, body, base, \
         base_seq, seq FROM word WHERE space = $1 AND branch = $2 AND name = ANY($3)",
    )
    .bind(space)
    .bind(main)
    .bind(names)
    .fetch_all(conn)
    .await
    .db()
}

/// The `seq` of the main row and of the branch row of each input.
type Seqs = BTreeMap<String, (Option<i64>, i64)>;

/// What the join steps read from the store.
struct Inputs {
    words: BTreeMap<WordName, WordSides>,
    word_seqs: Seqs,
    records: Vec<RecordInput>,
    record_seqs: Seqs,
}

/// Loads the overlay of a branch with base, ours and theirs.
async fn load_inputs(cx: &mut WriteCx<'_>, branch: &BranchRow) -> Result<Inputs> {
    let (space, main) = (cx.space.id, cx.main);
    let rows = state::words_of_branch(cx.conn, space, branch.id)
        .await
        .db()?;
    let names: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    let theirs: BTreeMap<String, WordRow> = main_words(cx.conn, space, main, &names)
        .await?
        .into_iter()
        .map(|r| (r.name.clone(), r))
        .collect();
    let mut words = BTreeMap::new();
    let mut word_seqs = Seqs::new();
    for row in rows {
        let ours = word_of_row(&row)?;
        let theirs_row = theirs.get(&row.name);
        let at = row.base_seq.unwrap_or(branch.opened_seq);
        let mut base = word_as_of(cx.conn, space, main, &row.name, at).await?;
        if let Some(body) = &row.base {
            let declaration: Declaration =
                serde_json::from_value(body.clone()).map_err(Problem::internal)?;
            let start = base.clone().unwrap_or_else(|| ours.clone());
            base = Some(Word {
                declaration,
                ..start
            });
        }
        word_seqs.insert(row.name.clone(), (theirs_row.map(|t| t.seq), row.seq));
        words.insert(
            ours.name.clone(),
            WordSides {
                base,
                theirs: theirs_row.map(word_of_row).transpose()?,
                ours: Some(ours),
            },
        );
    }

    let rows = state::records_of_branch(cx.conn, space, branch.id)
        .await
        .db()?;
    let max = cx.engine.config.join.max_records as usize;
    if rows.len() > max {
        return Err(Problem::new(Code::JoinTooLarge).detail(format!(
            "the branch changes {} records; at most {max}",
            rows.len()
        )));
    }
    let mut records = Vec::with_capacity(rows.len());
    let mut record_seqs = Seqs::new();
    for row in rows {
        let thing = state::thing(cx.conn, row.thing)
            .await
            .db()?
            .ok_or_else(|| Problem::internal("a record without a thing"))?;
        let id: ThingId = thing.id_text.parse().map_err(Problem::internal)?;
        let theirs_row = state::record(cx.conn, space, main, row.thing)
            .await
            .db()?
            .filter(|r| !r.deleted);
        let base = match &row.base {
            None => None,
            Some(values) => {
                let meta = match row.base_seq {
                    Some(seq) => state::record_as_of(cx.conn, space, main, row.thing, seq)
                        .await
                        .db()?
                        .map(|r| RecordState::of_row(&r))
                        .transpose()?,
                    None => None,
                };
                Some(RecordState {
                    values: serde_json::from_value(values.clone()).map_err(Problem::internal)?,
                    ..meta.unwrap_or_default()
                })
            }
        };
        record_seqs.insert(
            id.to_string(),
            (theirs_row.as_ref().map(|r| r.seq), row.seq),
        );
        records.push(RecordInput {
            kind: thing.kind.parse().map_err(Problem::internal)?,
            thing: id,
            is_home: row.is_home,
            base,
            ours: (!row.deleted)
                .then(|| RecordState::of_row(&row))
                .transpose()?,
            theirs: theirs_row.as_ref().map(RecordState::of_row).transpose()?,
        });
    }
    Ok(Inputs {
        words,
        word_seqs,
        records,
        record_seqs,
    })
}

/// The words that the changed values of the branch use: the kinds of its
/// records and the words of its fields.
fn used_words(records: &[RecordInput]) -> BTreeSet<WordName> {
    let mut used = BTreeSet::new();
    for record in records {
        let Some(ours) = &record.ours else { continue };
        used.insert(record.kind.clone());
        for (path, value) in &ours.values {
            let changed = record
                .base
                .as_ref()
                .is_none_or(|b| b.values.get(path) != Some(value));
            if changed {
                used.insert(path.word.clone());
            }
        }
    }
    used
}

/// Loads what the checks of the merged records read from main.
async fn load_lookups(cx: &mut WriteCx<'_>, wanted: &merge::Wanted) -> Result<Lookups> {
    let mut lookups = Lookups::default();
    let space = cx.space.id;
    if !wanted.keys.is_empty() {
        let (names, values): (Vec<String>, Vec<String>) = wanted.keys.iter().cloned().unzip();
        let rows: Vec<(String, String, Uuid)> = sqlx::query_as(
            "SELECT k.name, k.value, k.thing FROM thing_key k \
             JOIN unnest($1::text[], $2::text[]) AS w(name, value) \
             ON w.name = k.name AND w.value = k.value WHERE k.active",
        )
        .bind(&names)
        .bind(&values)
        .fetch_all(&mut *cx.conn)
        .await
        .db()?;
        for (name, value, thing) in rows {
            lookups.keys.insert((name, value), from_uuid(thing));
        }
    }
    if !wanted.unique.is_empty() {
        let (fields, values): (Vec<String>, Vec<String>) = wanted
            .unique
            .iter()
            .map(|(f, v)| (f.to_string(), v.clone()))
            .unzip();
        let rows: Vec<(String, String, Uuid)> = sqlx::query_as(
            "SELECT u.field, u.value, u.thing FROM record_unique u \
             JOIN unnest($2::text[], $3::text[]) AS w(field, value) \
             ON w.field = u.field AND w.value = u.value WHERE u.space = $1",
        )
        .bind(space)
        .bind(&fields)
        .bind(&values)
        .fetch_all(&mut *cx.conn)
        .await
        .db()?;
        for (field, value, thing) in rows {
            let field: FieldPath = field.parse().map_err(Problem::internal)?;
            lookups.unique.insert((field, value), from_uuid(thing));
        }
    }
    if !wanted.ends.is_empty() {
        let (kinds, ends): (Vec<String>, Vec<Uuid>) = wanted
            .ends
            .iter()
            .map(|(k, e)| (k.to_string(), to_uuid(*e)))
            .unzip();
        let rows: Vec<(String, Uuid, Uuid)> = sqlx::query_as(
            "SELECT e.edge_kind, e.endpoint, e.edge FROM edge_end e \
             JOIN unnest($2::text[], $3::uuid[]) AS w(kind, endpoint) \
             ON w.kind = e.edge_kind AND w.endpoint = e.endpoint \
             WHERE e.space = $1 AND e.on_main AND NOT e.deleted",
        )
        .bind(space)
        .bind(&kinds)
        .bind(&ends)
        .fetch_all(&mut *cx.conn)
        .await
        .db()?;
        for (kind, end, edge) in rows {
            let kind: WordName = kind.parse().map_err(Problem::internal)?;
            lookups
                .ends
                .entry((kind, from_uuid(end)))
                .or_default()
                .insert(from_uuid(edge));
        }
    }
    if !wanted.things.is_empty() {
        let ids: Vec<Uuid> = wanted.things.iter().map(|u| to_uuid(*u)).collect();
        // The share lock holds until the end of the transaction. A join of
        // another space that ends one of these things (retire, discard,
        // merge) waits for this join, or this join waits for it and sees
        // the end. The order by id keeps the order of the locks fixed.
        let rows: Vec<(Uuid, String, String, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT ulid, id_text, kind, state, branch FROM thing WHERE ulid = ANY($1) \
             ORDER BY ulid FOR SHARE",
        )
        .bind(&ids)
        .fetch_all(&mut *cx.conn)
        .await
        .db()?;
        for (ulid, id, kind, state, branch) in rows {
            let state: ThingState = state.parse().map_err(Problem::internal)?;
            let look = ThingLook {
                id,
                kind,
                state,
                branch,
            };
            lookups.things.insert(from_uuid(ulid), look);
        }
    }
    Ok(lookups)
}

/// The main records outside the overlay that hold values of retired words.
/// The join removes these values: each record comes as an input whose
/// base, ours and theirs are its main state.
async fn holders_of_retired(
    cx: &mut WriteCx<'_>,
    branch: Uuid,
    retired: &BTreeSet<WordName>,
) -> Result<Vec<(RecordInput, i64)>> {
    if retired.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<String> = retired.iter().map(ToString::to_string).collect();
    let rows: Vec<RecordRow> = sqlx::query_as(
        "SELECT r.space, r.branch, r.thing, r.is_home, r.vals, r.estimates, r.sketch, r.lc_state, \
         r.deleted, r.base, r.base_seq, r.seq FROM record r \
         WHERE r.space = $1 AND r.branch = $2 AND NOT r.deleted \
           AND EXISTS (SELECT 1 FROM jsonb_object_keys(r.vals) k \
             WHERE split_part(k, '.', 1) = ANY($3)) \
           AND NOT EXISTS (SELECT 1 FROM record o \
             WHERE o.space = $1 AND o.branch = $4 AND o.thing = r.thing) \
         ORDER BY r.thing LIMIT $5",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(&names)
    .bind(branch)
    // One more than the limit of the join: more records give 422.
    .bind(i64::from(cx.engine.config.join.max_records) + 1)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let thing = state::thing(cx.conn, row.thing)
            .await
            .db()?
            .ok_or_else(|| Problem::internal("a record without a thing"))?;
        let main = RecordState::of_row(&row)?;
        let input = RecordInput {
            kind: thing.kind.parse().map_err(Problem::internal)?,
            thing: thing.id_text.parse().map_err(Problem::internal)?,
            is_home: row.is_home,
            base: Some(main.clone()),
            ours: Some(main.clone()),
            theirs: Some(main),
        };
        out.push((input, row.seq));
    }
    Ok(out)
}

/// The result of the join steps.
#[derive(Debug, Clone)]
pub(crate) struct Steps {
    pub result: ForecastResult,
    pub counts: ForecastCounts,
    pub four_eyes: bool,
    pub read_set: Value,
    pub hash: String,
    /// True when the join writes a word.
    pub words_changed: bool,
}

/// SHA-256 over the RFC 8785 form of a forecast result, in hex.
pub fn hash_of(result: &ForecastResult) -> Result<String> {
    let bytes = serde_json_canonicalizer::to_vec(result).map_err(Problem::internal)?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// Runs the join steps for `branch` in the transaction of `cx` on main. It
/// writes the merged words and records without a conflict into main, with
/// events, then runs the rules and the gates.
pub(crate) async fn run_steps(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    rules: &dyn RulesStep,
) -> Result<Steps> {
    if !cx.on_main() {
        return Err(Problem::internal("the join steps run on main"));
    }
    let main_head = cx.lock.head();
    let words_version = cx.lock.words_version();
    let mut inputs = load_inputs(cx, branch).await?;

    // Words step.
    let main_words: BTreeMap<WordName, Word> = cx
        .words
        .iter()
        .map(|w| (w.name.clone(), w.clone()))
        .collect();
    let used = used_words(&inputs.records);
    let word_merges = merge::merge_words(&inputs.words, &main_words, &used);
    for merged in &word_merges {
        if let (Some(_), Some(word)) = (merged.change, &merged.word) {
            cx.words.put(word.clone());
        }
    }
    let retired: BTreeSet<WordName> = word_merges
        .iter()
        .filter(|w| w.change == Some(ChangeKind::Retired))
        .map(|w| w.name.clone())
        .collect();

    // Four eyes: main uses a word that the branch retires. The check reads
    // main before the write.
    let retires_used = retires_used_word(cx, &retired).await?;

    // Data step. The retire of a word removes its values from all records
    // of main, also from those that the branch did not change.
    for (input, seq) in holders_of_retired(cx, branch.id, &retired).await? {
        inputs
            .record_seqs
            .insert(input.thing.to_string(), (Some(seq), seq));
        inputs.records.push(input);
    }
    let max = cx.engine.config.join.max_records as usize;
    if inputs.records.len() > max {
        return Err(Problem::new(Code::JoinTooLarge).detail(format!(
            "the join changes {} records; at most {max}",
            inputs.records.len()
        )));
    }
    let mut merges: Vec<RecordMerge> = inputs
        .records
        .iter()
        .map(|input| merge::merge_record(input, &*cx.words))
        .collect();
    for merge in &mut merges {
        if let Some(state) = merge.merged.as_mut()
            && merge::drop_words(state, &retired)
            && merge.change.is_none()
            && merge.conflicts.is_empty()
        {
            merge.change = Some(ChangeKind::Changed);
        }
    }
    let pairs: Vec<Merged<'_>> = inputs
        .records
        .iter()
        .zip(&merges)
        .map(|(input, merge)| Merged { input, merge })
        .collect();
    let wanted = merge::wanted(&pairs, &*cx.words);
    let lookups = load_lookups(cx, &wanted).await?;
    let mut conflicts: Vec<Conflict> = word_merges
        .iter()
        .flat_map(|w| w.conflicts.iter().cloned())
        .chain(merges.iter().flat_map(|m| m.conflicts.iter().cloned()))
        .chain(merge::check_records(
            &pairs, &*cx.words, &lookups, branch.id,
        ))
        .collect();
    merge::sort_conflicts(&mut conflicts);
    let blocked: BTreeSet<Ulid> = conflicts
        .iter()
        .filter_map(|c| c.thing.as_ref().map(|t| t.ulid))
        .collect();

    // The write into main.
    // The branch holds end; the spans that the branch took go out of the
    // holds of its change set.
    branches::end_branch_holds(cx, branch.id, HoldState::Converted).await?;
    holds::convert_for_join(cx, branch).await?;
    let mut words_changed = false;
    for merged in &word_merges {
        words_changed |= apply_word(cx, branch, merged).await?;
    }
    cx.join = Some(JoinState {
        branch: branch.id,
        ..JoinState::default()
    });
    let applied: Vec<&Merged<'_>> = pairs
        .iter()
        .filter(|p| p.merge.change.is_some() && !blocked.contains(&p.input.thing.ulid))
        .collect();
    // First the records that change or leave main give up their keys,
    // unique values, edge ends, spans and pack rows. Then the merged
    // records take theirs. So a branch can move a value from one record to
    // another, or swap two values, in any order of the records.
    let mut released = BTreeSet::new();
    for pair in &applied {
        if release_record(cx, pair).await? {
            released.insert(pair.input.thing.ulid);
        }
    }
    for pair in &applied {
        let released = released.contains(&pair.input.thing.ulid);
        apply_record(cx, branch, pair, released).await?;
    }
    conflicts.extend(check_tree(cx, &applied).await?);
    merge::sort_conflicts(&mut conflicts);
    cx.join = None;

    // Rules step.
    let impact = Impact::of(cx);
    let limit = cx.engine.config.join.rules_timeout;
    let delta = match tokio::time::timeout(limit, rules.run(cx, &impact)).await {
        Ok(delta) => delta?,
        Err(_) => {
            let things: Vec<String> = impact
                .things
                .iter()
                .filter_map(|u| pairs.iter().find(|p| p.input.thing.ulid == *u))
                .map(|p| p.input.thing.to_string())
                .collect();
            return Err(Problem::new(Code::JoinRulesTimeout)
                .detail("the rules step reached join.rules_timeout")
                .with("unchecked", things));
        }
    };
    let mut new = delta.added;
    for finding in &mut new {
        // The hash holds no `seq`.
        finding.first_seq = 0;
    }
    new.sort_by(|a, b| (a.thing.to_string(), &a.rule).cmp(&(b.thing.to_string(), &b.rule)));
    let mut cleared = delta.cleared;
    cleared.sort();

    // Gates.
    let changed: Vec<(ThingId, WordName)> = pairs
        .iter()
        .filter(|p| {
            matches!(
                p.merge.change,
                Some(ChangeKind::Created | ChangeKind::Changed)
            )
        })
        .map(|p| (p.input.thing.clone(), p.input.kind.clone()))
        .collect();
    let (gates, gate_inputs) = gates::evaluate(cx, branch, &changed).await?;

    let counts = merge::counts(merges.iter().filter_map(|m| m.change));
    let bulk = counts.retired + counts.deleted > u64::from(cx.engine.config.join.bulk_threshold);
    let four_eyes = bulk || retires_used;

    let result = ForecastResult {
        words: word_merges.iter().filter_map(merged_word).collect(),
        records: pairs.iter().filter_map(merged_record).collect(),
        conflicts,
        findings: ForecastFindings {
            new,
            cleared,
            accepted: Vec::new(),
        },
        gates,
    };
    let read_set = json!({
        "main_head": main_head,
        "branch": overlay_stamp(cx.conn, cx.space.id, branch.id).await?,
        "words_version": words_version,
        "records": seqs_json(&inputs.record_seqs),
        "words": seqs_json(&inputs.word_seqs),
        "gates": gate_inputs,
    });
    let hash = hash_of(&result)?;
    Ok(Steps {
        result,
        counts,
        four_eyes,
        read_set,
        hash,
        words_changed,
    })
}

/// The stamp of the overlay of a branch: the highest `seq` and the number
/// of its record and word rows. Each change of the overlay changes it.
pub(crate) async fn overlay_stamp(conn: &mut Conn, space: i16, branch: Uuid) -> Result<Value> {
    let (max, rows): (Option<i64>, i64) = sqlx::query_as(
        "SELECT max(seq), count(*) FROM (SELECT seq FROM record WHERE space = $1 AND branch = $2 \
         UNION ALL SELECT seq FROM word WHERE space = $1 AND branch = $2) o",
    )
    .bind(space)
    .bind(branch)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(json!([max, rows]))
}

fn seqs_json(seqs: &Seqs) -> Value {
    Value::Object(
        seqs.iter()
            .map(|(k, (main, ours))| (k.clone(), json!([main, ours])))
            .collect(),
    )
}

fn merged_word(merged: &WordMerge) -> Option<MergedWord> {
    if !merged.conflicts.is_empty() {
        return Some(MergedWord {
            name: merged.name.clone(),
            change: ChangeKind::Changed,
            declaration: None,
        });
    }
    Some(MergedWord {
        name: merged.name.clone(),
        change: merged.change?,
        declaration: merged.word.as_ref().map(|w| w.declaration.clone()),
    })
}

fn merged_record(pair: &Merged<'_>) -> Option<MergedRecord> {
    let change = pair.merge.change?;
    let state = pair.merge.merged.clone().unwrap_or_default();
    Some(MergedRecord {
        thing: pair.input.thing.clone(),
        change,
        values: state.values,
        estimates: state.estimates,
        sketch: state.sketch,
        state: state.state,
    })
}

/// True when a retired word has values or records in main.
async fn retires_used_word(cx: &mut WriteCx<'_>, retired: &BTreeSet<WordName>) -> Result<bool> {
    if retired.is_empty() {
        return Ok(false);
    }
    let names: Vec<String> = retired.iter().map(ToString::to_string).collect();
    let (used,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND r.branch = $2 AND NOT r.deleted AND (t.kind = ANY($3) \
         OR EXISTS (SELECT 1 FROM jsonb_object_keys(r.vals) k \
         WHERE split_part(k, '.', 1) = ANY($3))))",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(&names)
    .fetch_one(&mut *cx.conn)
    .await
    .db()?;
    Ok(used)
}

/// The join payload of the events of merged changes.
fn join_payload(branch: &BranchRow, extra: Value) -> Value {
    let mut payload = json!({"join": BranchId::from_uuid(branch.id).to_string()});
    if let (Value::Object(map), Value::Object(more)) = (&mut payload, extra) {
        map.extend(more);
    }
    payload
}

/// Writes one merged word into main. True when it wrote.
async fn apply_word(cx: &mut WriteCx<'_>, branch: &BranchRow, merged: &WordMerge) -> Result<bool> {
    let (Some(change), Some(word), true) =
        (merged.change, &merged.word, merged.conflicts.is_empty())
    else {
        return Ok(false);
    };
    let etype = match change {
        ChangeKind::Retired => EventType::WordRetired,
        _ => EventType::WordChanged,
    };
    // The join gives the full word, so that a replay of the log needs no
    // other event.
    let declaration = serde_json::to_value(&word.declaration).map_err(Problem::internal)?;
    let payload = join_payload(
        branch,
        json!({
            "type": word.wtype,
            "release": word.release,
            "revision": word.revision,
            "state": word.state,
            "published": word.published,
            "declaration": declaration,
        }),
    );
    let seq = cx.emit(etype, None, Some(&word.name), payload).await?;
    let word = Word {
        seq,
        ..word.clone()
    };
    word_commands::put_word(cx, word).await?;
    Ok(true)
}

/// The kind of a merged record in the words of `cx`.
fn kind_of(cx: &WriteCx<'_>, input: &RecordInput) -> Word {
    cx.words
        .get(&input.kind)
        .cloned()
        .unwrap_or_else(|| stand_in_kind(&input.kind))
}

/// The first phase of the write: a record of main that the join changes in
/// its values, or that leaves main, gives up its projections. True when it
/// did.
async fn release_record(cx: &mut WriteCx<'_>, pair: &Merged<'_>) -> Result<bool> {
    let input = pair.input;
    let Some(theirs) = input.theirs.as_ref() else {
        return Ok(false);
    };
    let same = pair
        .merge
        .merged
        .as_ref()
        .is_some_and(|m| m.values == theirs.values);
    let live = matches!(
        pair.merge.change,
        Some(ChangeKind::Created | ChangeKind::Changed)
    );
    if same && live {
        return Ok(false);
    }
    let kind = kind_of(cx, input);
    let change = RecordChange {
        id: &input.thing,
        kind: &kind,
        before: Some(theirs),
        after: None,
    };
    project::release(cx, &change, input.is_home).await?;
    Ok(true)
}

/// Checks the tree rule on main after the write, for each merged record
/// with a new parent: no cycle, a depth of at most 32.
async fn check_tree(cx: &mut WriteCx<'_>, applied: &[&Merged<'_>]) -> Result<Vec<Conflict>> {
    let mut conflicts = Vec::new();
    for pair in applied {
        let input = pair.input;
        let Some(merged) = pair.merge.merged.as_ref().filter(|_| input.is_home) else {
            continue;
        };
        let kind = kind_of(cx, input);
        let Declaration::Kind(decl) = &kind.declaration else {
            continue;
        };
        let Some(path) = primitives::parent_field(decl) else {
            continue;
        };
        let value = merged.values.get(&path);
        let before = input.theirs.as_ref().and_then(|t| t.values.get(&path));
        let Some(parent) = value
            .filter(|v| Some(*v) != before)
            .and_then(Value::as_str)
            .and_then(|t| t.parse::<ThingId>().ok())
        else {
            continue;
        };
        match primitives::check_tree(cx, &input.thing, &parent).await {
            Ok(()) => {}
            Err(problem) if problem.code == Code::TreeCycle => conflicts.push(Conflict {
                ctype: ConflictType::TreeCycle,
                thing: Some(input.thing.clone()),
                word: None,
                path: Some(path.to_string()),
                base: None,
                ours: value.cloned(),
                theirs: before.cloned(),
                detail: problem.detail,
            }),
            Err(problem) => return Err(problem),
        }
    }
    Ok(conflicts)
}

/// Writes one merged record into main and moves its thing. `released`: the
/// first phase took the projections of the main record away.
async fn apply_record(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    pair: &Merged<'_>,
    released: bool,
) -> Result<()> {
    let input = pair.input;
    let Some(change) = pair.merge.change else {
        return Ok(());
    };
    let kind = kind_of(cx, input);
    // After the first phase main holds no projections of the record.
    let before = input.theirs.as_ref().filter(|_| !released);
    let merged = pair.merge.merged.as_ref();
    let etype = match change {
        ChangeKind::Created => EventType::RecordCreated,
        ChangeKind::Changed => match (merged, &input.theirs) {
            (Some(m), Some(t)) if m.values == t.values && m.state != t.state => {
                EventType::RecordStateChanged
            }
            _ => EventType::RecordUpdated,
        },
        ChangeKind::Retired => EventType::RecordRetired,
        ChangeKind::Deleted => EventType::RecordDeleted,
    };
    // The join gives the full record, so that a replay of the log needs no
    // other event.
    let payload = match merged {
        Some(m) if etype != EventType::RecordRetired && etype != EventType::RecordDeleted => {
            json!({
                "kind": input.kind,
                "home": input.is_home,
                "values": m.values,
                "state": m.state,
                "sketch": m.sketch,
                "estimates": m.estimates,
            })
        }
        _ => json!({"kind": input.kind}),
    };
    let seq = cx
        .emit(
            etype,
            Some(&input.thing),
            None,
            join_payload(branch, payload),
        )
        .await?;
    let thing = input.thing.uuid();
    match (change, merged) {
        (ChangeKind::Created | ChangeKind::Changed, Some(state)) => {
            let row = RecordRow {
                space: cx.space.id,
                branch: cx.main,
                thing,
                is_home: input.is_home,
                vals: serde_json::to_value(&state.values).map_err(Problem::internal)?,
                estimates: state.estimates.iter().map(ToString::to_string).collect(),
                sketch: state.sketch,
                lc_state: state.state.clone(),
                deleted: false,
                base: None,
                base_seq: None,
                seq,
            };
            let record = RecordChange {
                id: &input.thing,
                kind: &kind,
                before,
                after: Some(state),
            };
            project::put_record(cx, &record, &row).await?;
            if input.is_home {
                sqlx::query(
                    "UPDATE thing SET state = 'active', branch = NULL \
                     WHERE ulid = $1 AND state = 'proposed'",
                )
                .bind(thing)
                .execute(&mut *cx.conn)
                .await
                .db()?;
                sqlx::query("UPDATE thing_key SET active = true WHERE thing = $1")
                    .bind(thing)
                    .execute(&mut *cx.conn)
                    .await
                    .db()?;
            }
        }
        _ => {
            let record = RecordChange {
                id: &input.thing,
                kind: &kind,
                before,
                after: None,
            };
            if input.theirs.is_some() {
                project::remove_record(cx, &record, seq).await?;
            }
            if change == ChangeKind::Retired && input.is_home {
                state::set_thing_state(cx.conn, thing, ThingState::Retired.as_str())
                    .await
                    .db()?;
                sqlx::query("UPDATE thing_key SET active = false WHERE thing = $1")
                    .bind(thing)
                    .execute(&mut *cx.conn)
                    .await
                    .db()?;
            }
        }
    }
    Ok(())
}

/// Redacts a forecast result for an agent. The `sensitive` and
/// `secret-ref` values give `"[redacted]"` in the merged records and in
/// the record conflicts. The messages of the new findings and of the gate
/// gaps give fixed texts, as [`findings::redact_messages`] says. A field
/// counts when one of the word sets marks it. `hidden` holds the things
/// whose record on main holds such a value.
fn redact_result(result: &mut ForecastResult, sets: &[&WordSet], mut hidden: BTreeSet<Uuid>) {
    let marked = |path: &FieldPath| sets.iter().any(|words| is_redacted(words, path));
    for record in &mut result.records {
        if findings::holds_hidden(&record.values, sets) {
            hidden.insert(record.thing.uuid());
        }
        sets.iter()
            .for_each(|words| redact_values(words, &mut record.values));
    }
    for conflict in &mut result.conflicts {
        let hidden_path = conflict
            .path
            .as_deref()
            .and_then(|p| p.parse::<FieldPath>().ok())
            .is_some_and(|path| marked(&path));
        if let (true, Some(thing)) = (hidden_path, &conflict.thing) {
            hidden.insert(thing.uuid());
            let sides = [&mut conflict.base, &mut conflict.ours, &mut conflict.theirs];
            for value in sides.into_iter().flatten() {
                *value = Value::String(REDACTED.into());
            }
        }
    }
    findings::redact_messages(result.findings.new.iter_mut(), &hidden, sets);
    for gate in &mut result.gates {
        for failure in &mut gate.failing {
            let whole = hidden.contains(&failure.thing.uuid());
            profiles::redact_gap(&mut failure.gap, whole);
        }
    }
}

/// A stored forecast.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct ForecastRow {
    pub hash: Vec<u8>,
    pub result: Value,
    pub read_set: Value,
    pub counts: Value,
    pub four_eyes: bool,
    pub created_at: Timestamp,
}

impl ForecastRow {
    pub fn answer(&self, branch: Uuid) -> Result<Forecast> {
        Ok(Forecast {
            branch: BranchId::from_uuid(branch),
            hash: hex::encode(&self.hash),
            result: serde_json::from_value(self.result.clone()).map_err(Problem::internal)?,
            counts: serde_json::from_value(self.counts.clone()).map_err(Problem::internal)?,
            four_eyes: self.four_eyes,
            read_set: self.read_set.clone(),
            created_at: self.created_at,
        })
    }
}

/// Loads the stored forecast of a branch with a hash.
pub(crate) async fn stored_forecast(
    conn: &mut Conn,
    branch: Uuid,
    hash: &str,
) -> Result<Option<ForecastRow>> {
    let Ok(bytes) = hex::decode(hash) else {
        return Ok(None);
    };
    sqlx::query_as(
        "SELECT hash, result, read_set, counts, four_eyes, created_at FROM forecast \
         WHERE branch = $1 AND hash = $2",
    )
    .bind(branch)
    .bind(bytes)
    .fetch_optional(conn)
    .await
    .db()
}

/// Stores a forecast. A forecast with the same hash gets the new read set.
pub(crate) async fn store_forecast(
    pool: &Pool,
    branch: Uuid,
    steps: &Steps,
    at: Timestamp,
) -> Result<()> {
    let bytes = hex::decode(&steps.hash).map_err(Problem::internal)?;
    sqlx::query(
        "INSERT INTO forecast (branch, hash, result, read_set, counts, four_eyes, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (branch, hash) DO UPDATE SET \
         result = EXCLUDED.result, read_set = EXCLUDED.read_set, counts = EXCLUDED.counts, \
         four_eyes = EXCLUDED.four_eyes, created_at = EXCLUDED.created_at",
    )
    .bind(branch)
    .bind(bytes)
    .bind(serde_json::to_value(&steps.result).map_err(Problem::internal)?)
    .bind(&steps.read_set)
    .bind(serde_json::to_value(steps.counts).map_err(Problem::internal)?)
    .bind(steps.four_eyes)
    .bind(at)
    .execute(pool)
    .await
    .db()
    .map(|_| ())
}

impl Engine {
    /// `branches.forecast`: runs the join steps and rolls them back.
    pub async fn forecast(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
    ) -> Result<Forecast> {
        self.forecast_with(actor, space, branch, &RuleRun).await
    }

    /// `branches.forecast` with a given rules step. An agent gets
    /// `[redacted]` for `sensitive` and `secret-ref` values; the hash and
    /// the stored forecast keep the real values.
    pub async fn forecast_with(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        rules: &dyn RulesStep,
    ) -> Result<Forecast> {
        self.require(actor, Some(space), Permission::JoinRequest)
            .await?;
        // The forecast reads all spaces in one snapshot.
        let mode = TxMode {
            dry_run: true,
            snapshot: true,
        };
        let (id, steps, shown, at) = self
            .write_with(actor, space, &BranchSel::Main, mode, |cx| {
                Box::pin(async {
                    let row = branches::branch_in(cx, branch).await?;
                    not_main(&row, "forecast")?;
                    if state_of(&row)?.is_final() {
                        return Err(wrong_state(&row, "it has no forecast"));
                    }
                    let steps = run_steps(cx, &row, rules).await?;
                    let mut shown = steps.result.clone();
                    if cx.actor.is_agent() {
                        // The merged words, and the words of the branch for
                        // a word step with a conflict.
                        let ours =
                            WordSet::load(cx.conn, &cx.space_name, cx.space.id, row.id, cx.main)
                                .await?;
                        let sets = [&*cx.words, &ours];
                        let (space, main) = (cx.space.id, cx.main);
                        // Main holds the merged records in this transaction.
                        let things: Vec<Uuid> = shown
                            .findings
                            .new
                            .iter()
                            .map(|f| f.thing.uuid())
                            .chain(
                                shown
                                    .gates
                                    .iter()
                                    .flat_map(|g| g.failing.iter().map(|f| f.thing.uuid())),
                            )
                            .collect();
                        let hidden =
                            findings::hidden_things(cx.conn, space, &[main], &things, &sets)
                                .await?;
                        redact_result(&mut shown, &sets, hidden);
                    }
                    Ok((row.id, steps, shown, cx.now()))
                })
            })
            .await?;
        store_forecast(&self.pool, id, &steps, at).await?;
        // The hash of the real result would let an agent test guesses of
        // the redacted values. An agent gets the hash of what it sees; it
        // binds to no approval, and agents never approve or join.
        let hash = if actor.is_agent() {
            hash_of(&shown)?
        } else {
            steps.hash
        };
        Ok(Forecast {
            branch: BranchId::from_uuid(id),
            hash,
            result: shown,
            counts: steps.counts,
            four_eyes: steps.four_eyes,
            read_set: steps.read_set,
            created_at: at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_ignores_member_order() {
        let a = ForecastResult::default();
        let hash = hash_of(&a).unwrap();
        assert_eq!(hash.len(), 64);
        assert_eq!(hash, hash_of(&a.clone()).unwrap());
    }
}
