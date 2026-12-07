//! Profiles: the gap of a record to a profile, and profile gates.
//! See `design/rules#profiles`.

use std::collections::BTreeMap;
use std::sync::Arc;

use bembel_core::id::{ThingId, Ulid, WordRef};
use bembel_core::record::{GapRule, ProfileGap};
use bembel_core::{Actor, Code, Context, Problem, Result, SpaceName, Timestamp};
use bembel_rules::{EvalError, EvalInput, RuleContext, RuleEngine, Snapshot, Value};
use bembel_store::{Conn, DbResultExt, state};
use uuid::Uuid;

use crate::engine::Engine;
use crate::read::SpaceView;
use crate::rules_run::compile::{self, Profile};
use crate::rules_run::loader::{self, Reader};
use crate::rules_run::{self, Outcome, Scope, outcome};
use crate::wordset::WordSet;
use crate::write::WriteCx;

fn unknown(reason: String) -> Problem {
    Problem::new(Code::WordUnknown).detail(reason)
}

/// What the evaluation of a profile reads.
struct GapCx<'s> {
    engine: &'s dyn RuleEngine,
    words: &'s WordSet,
    now: Timestamp,
    ctx: RuleContext,
}

/// The gap of one record of the snapshot.
fn gap_of(
    cx: &GapCx<'_>,
    profile: &Profile,
    snapshot: &Snapshot,
    thing: Ulid,
) -> Option<ProfileGap> {
    let record = snapshot.record(thing)?;
    let engine = cx.engine;
    let mut gap = ProfileGap {
        profile: profile.reference.clone(),
        passes: true,
        missing: Vec::new(),
        failing: Vec::new(),
        sketch: false,
        estimates: Vec::new(),
    };
    if let Some(when) = &profile.when {
        let input = EvalInput {
            this: record,
            now: cx.now,
            ctx: &cx.ctx,
            params: None,
            snapshot,
        };
        match engine.eval(when, &input) {
            Ok(Value::Bool(false)) => return Some(gap),
            Ok(Value::Bool(true)) => {}
            Ok(other) => gap.failing.push(GapRule {
                rule: profile.reference.clone(),
                message: format!("when gives {}, not a bool", other.to_json()),
            }),
            Err(EvalError::CostExceeded) => gap.failing.push(GapRule {
                rule: profile.reference.clone(),
                message: EvalError::CostExceeded.to_string(),
            }),
            Err(EvalError::Error(message)) => gap.failing.push(GapRule {
                rule: profile.reference.clone(),
                message,
            }),
        }
    }
    gap.missing = profile
        .decl
        .requires
        .iter()
        .filter(|path| !record.values.contains_key(*path))
        .cloned()
        .collect();
    for rule in &profile.rules {
        if !rule.applies_to(record) {
            continue;
        }
        let message = match outcome(engine, rule, record, cx.now, &cx.ctx, snapshot) {
            Outcome::Skip | Outcome::Pass => continue,
            Outcome::Fail => compile::message(rule, cx.words, record),
            Outcome::Error(message) => format!("the rule gives an error: {message}"),
            Outcome::CostExceeded => EvalError::CostExceeded.to_string(),
        };
        gap.failing.push(GapRule {
            rule: WordRef::local(rule.name.clone()),
            message,
        });
    }
    gap.sketch = profile.decl.no_sketch && record.sketch;
    if profile.decl.no_estimates {
        gap.estimates = record.estimates.clone();
    }
    gap.passes =
        gap.missing.is_empty() && gap.failing.is_empty() && !gap.sketch && gap.estimates.is_empty();
    Some(gap)
}

/// The gaps of records of the space `home` to a profile. A thing that the
/// view does not hold has no gap. `nested` counts the evaluations that
/// contain this one.
pub(crate) async fn gaps(
    conn: &mut Conn,
    reader: &mut Reader<'_, '_>,
    home: &Arc<SpaceView>,
    reference: &WordRef,
    things: &[Ulid],
    nested: u8,
) -> Result<BTreeMap<Ulid, ProfileGap>> {
    let engine = reader.engine;
    let profile = compile::profile(engine.rules.as_ref(), &home.words, &home.name, reference)
        .map_err(unknown)?;
    let calls: Vec<_> = profile
        .when
        .iter()
        .flat_map(|w| w.relations.iter())
        .chain(profile.rules.iter().flat_map(|r| r.calls()))
        .cloned()
        .collect();
    let snapshot = loader::load(conn, reader, home, &calls, things, Vec::new(), nested).await?;
    let (rules, home, now) = (engine.rules.clone(), home.clone(), reader.now);
    let things = things.to_vec();
    rules_run::blocking(move || {
        let cx = GapCx {
            engine: rules.as_ref(),
            words: &home.words,
            now,
            ctx: home.rule_context(),
        };
        things
            .iter()
            .filter_map(|t| gap_of(&cx, &profile, &snapshot, *t).map(|gap| (*t, gap)))
            .collect()
    })
    .await
}

/// The `passes()` results of records, for a snapshot. A profile that does
/// not check gives `false` for all.
pub(crate) async fn passes_of(
    conn: &mut Conn,
    reader: &mut Reader<'_, '_>,
    home: &Arc<SpaceView>,
    reference: &WordRef,
    things: &[Ulid],
    nested: u8,
) -> Result<BTreeMap<Ulid, bool>> {
    match gaps(conn, reader, home, reference, things, nested).await {
        Ok(gaps) => Ok(gaps.into_iter().map(|(t, gap)| (t, gap.passes)).collect()),
        Err(problem) if problem.is(Code::WordUnknown) => {
            Ok(things.iter().map(|t| (*t, false)).collect())
        }
        Err(problem) => Err(problem),
    }
}

/// The gap of a record to a profile, as the branch of the transaction sees
/// the record. Join gates and export gates use it.
pub async fn gap(cx: &mut WriteCx<'_>, thing: &ThingId, profile: &WordRef) -> Result<ProfileGap> {
    let now = cx.now();
    let scope = Scope::new(
        cx.engine,
        cx.space,
        &cx.space_name,
        cx.branch,
        cx.main,
        &*cx.words,
        now,
    );
    let mut reader = scope.reader();
    gaps(cx.conn, &mut reader, &scope.view, profile, &[thing.ulid], 0)
        .await?
        .remove(&thing.ulid)
        .ok_or_else(|| Problem::not_found(format!("no record {thing} in {}", cx.space_name)))
}

impl Engine {
    /// `records.profile-gap`: the gap of a record to a profile in a context.
    pub async fn profile_gap(
        &self,
        _actor: &Actor,
        space: &SpaceName,
        thing: &ThingId,
        profile: &WordRef,
        context: Context,
    ) -> Result<ProfileGap> {
        let mut conn = self.pool.acquire().await.db()?;
        let space_row = self.space(&mut conn, space).await?;
        let main = state::main_branch(&mut conn, space_row.id).await.db()?;
        let branch: Option<Uuid> = match context {
            Context::Main => None,
            Context::Branch(id) => {
                let row = state::branch(&mut conn, id.uuid())
                    .await
                    .db()?
                    .filter(|b| b.space == space_row.id)
                    .ok_or_else(|| Problem::not_found(format!("no branch {id} in {space}")))?;
                Some(row.id)
            }
            Context::ChangeSet(id) => {
                sqlx::query_scalar("SELECT id FROM branch WHERE space = $1 AND change_set = $2")
                    .bind(space_row.id)
                    .bind(id.uuid())
                    .fetch_optional(&mut *conn)
                    .await
                    .db()?
            }
        };
        let branch = match branch {
            Some(id) => state::branch(&mut conn, id)
                .await
                .db()?
                .ok_or_else(|| Problem::not_found(format!("no branch in {space}")))?,
            None => main.clone(),
        };
        let words = WordSet::load(&mut conn, space, space_row.id, branch.id, main.id)
            .await?
            .with_packs(self.packs.clone())
            .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
        let scope = Scope::new(
            self,
            &space_row,
            space,
            &branch,
            main.id,
            &words,
            self.clock.now(),
        );
        let mut reader = scope.reader();
        gaps(
            &mut conn,
            &mut reader,
            &scope.view,
            profile,
            &[thing.ulid],
            0,
        )
        .await?
        .remove(&thing.ulid)
        .ok_or_else(|| Problem::not_found(format!("no record {thing} in {space}")))
    }
}
