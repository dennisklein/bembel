//! The rows of a git target: the result of its pinned team query at one
//! snapshot, with the result of the export gate.
//! See `design/integrations#gitops-export` and `design/screens#saved-queries`.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use bembel_core::dto::exports::TargetDeclaration;
use bembel_core::id::{FieldPath, ThingId, WordName, WordRef, from_uuid};
use bembel_core::record::{ProfileGap, Record};
use bembel_core::{Actor, BranchSel, Problem, Result, SpaceName, Values};
use bembel_engine::{Engine, WordSet, profiles};
use bembel_rules::{RuleContext, Snapshot, Usage, WordLookup};
use bembel_store::sqlx::{self, FromRow};
use bembel_store::{DbResultExt, state};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::detach::detached;
use crate::git::GitRow;

/// Reads the rows of a git target.
#[async_trait]
pub trait QueryRows: Send + Sync + 'static {
    /// The records of the pinned query of the target as main holds them at
    /// `seq`, with the gate result of each.
    async fn rows(
        &self,
        engine: &Engine,
        space: &SpaceName,
        declaration: &TargetDeclaration,
        seq: i64,
    ) -> Result<Vec<GitRow>>;
}

/// The part of a saved query that the export reads.
#[derive(Debug, Clone, Deserialize)]
struct QueryBody {
    of: WordRef,
    #[serde(default, rename = "where")]
    filter: Option<String>,
    #[serde(default)]
    fields: Vec<String>,
}

#[derive(Debug, Clone, FromRow)]
struct HistoryRow {
    thing: Uuid,
    vals: Value,
    lc_state: Option<String>,
    sketch: bool,
    estimates: Vec<String>,
    seq: i64,
}

/// The rows from the stored team query: the home records of the kind
/// `of`, filtered by `where`, with the plain fields of `fields`.
///
/// A `where` that reads relations, and the computed columns of `fields`,
/// need the query engine of `queries.run`; this reader refuses the first
/// and leaves out the second.
#[derive(Debug, Default, Clone, Copy)]
pub struct StoredQuery;

/// The ULID of the export builder as a system subject.
pub const BUILDER: bembel_core::Ulid = bembel_core::Ulid::from_parts(0, 0xB0_17D);

/// The actor of the export builder.
pub fn builder_actor() -> Actor {
    Actor::system(BUILDER, "export-builder")
}

fn query_problem(message: impl Into<String>) -> Problem {
    Problem::validation("/query", message)
}

/// The reason of a profile gap, for the build report.
pub fn gap_reason(gap: &ProfileGap) -> String {
    let mut parts = Vec::new();
    if !gap.missing.is_empty() {
        let missing: Vec<String> = gap.missing.iter().map(ToString::to_string).collect();
        parts.push(format!("misses {}", missing.join(", ")));
    }
    for rule in &gap.failing {
        parts.push(format!("fails {}: {}", rule.rule, rule.message));
    }
    if gap.sketch {
        parts.push("is a sketch".into());
    }
    if !gap.estimates.is_empty() {
        let estimates: Vec<String> = gap.estimates.iter().map(ToString::to_string).collect();
        parts.push(format!("has estimates {}", estimates.join(", ")));
    }
    if parts.is_empty() {
        parts.push("fails the gate".into());
    }
    format!("{} {}", gap.profile, parts.join("; "))
}

#[async_trait]
impl QueryRows for StoredQuery {
    async fn rows(
        &self,
        engine: &Engine,
        space: &SpaceName,
        declaration: &TargetDeclaration,
        seq: i64,
    ) -> Result<Vec<GitRow>> {
        let pinned = declaration.query.as_deref().unwrap_or_default();
        let (name, revision) = pinned
            .split_once('@')
            .and_then(|(n, r)| Some((n, r.parse::<i32>().ok()?)))
            .ok_or_else(|| query_problem("the query must be pinned: name@revision"))?;
        let mut conn = engine.pool.acquire().await.db()?;
        let space_row = engine.space(&mut conn, space).await?;
        let bodies: Vec<Value> = sqlx::query_scalar(
            "SELECT body FROM saved_query WHERE space = $1 AND name = $2 AND revision = $3 \
             AND owner_kind = 'team'",
        )
        .bind(space_row.id)
        .bind(name)
        .bind(revision)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let body = match bodies.as_slice() {
            [one] => one.clone(),
            [] => return Err(query_problem(format!("no team query {pinned} in {space}"))),
            _ => {
                return Err(query_problem(format!(
                    "two team queries {pinned} in {space}"
                )));
            }
        };
        let body: QueryBody = serde_json::from_value(body)
            .map_err(|e| query_problem(format!("the query {pinned}: {e}")))?;
        let kind: WordName = body.of.name.clone();

        let main = state::main_branch(&mut conn, space_row.id).await.db()?;
        let words = WordSet::load(&mut conn, space, space_row.id, main.id, main.id)
            .await?
            .with_packs(engine.packs.clone());
        let rows: Vec<HistoryRow> = sqlx::query_as(
            "SELECT h.thing, h.vals, h.lc_state, h.sketch, h.estimates, lower(h.seqs) AS seq \
             FROM record_history h JOIN thing t ON t.ulid = h.thing \
             WHERE h.space = $1 AND h.branch = $2 AND h.seqs @> $3::bigint AND h.is_home \
             AND NOT h.deleted AND t.kind = $4 ORDER BY h.thing",
        )
        .bind(space_row.id)
        .bind(main.id)
        .bind(seq)
        .bind(kind.to_string())
        .fetch_all(&mut *conn)
        .await
        .db()?;

        let mut records = Vec::new();
        for row in rows {
            let values: Values = serde_json::from_value(row.vals)
                .map_err(|_| Problem::internal(format!("record {}: bad values", row.thing)))?;
            records.push(Arc::new(Record {
                id: engine.thing_id(space, &kind, from_uuid(row.thing))?,
                space: space.clone(),
                kind: kind.clone(),
                state: row.lc_state,
                sketch: row.sketch,
                seq: row.seq,
                is_home: true,
                values,
                estimates: row
                    .estimates
                    .iter()
                    .filter_map(|p| p.parse().ok())
                    .collect(),
                observed: BTreeMap::new(),
                fields: BTreeMap::new(),
                allowed: Vec::new(),
                denied: Vec::new(),
            }));
        }
        if let Some(filter) = &body.filter {
            records = self.filter(engine, &words, &body.of, filter, space, records)?;
        }

        let plain: Vec<(String, String)> = body
            .fields
            .iter()
            .filter_map(|f| {
                let (alias, field) = f.split_once('.')?;
                let simple = |s: &str| {
                    s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                };
                (simple(alias) && simple(field)).then(|| (alias.to_owned(), field.to_owned()))
            })
            .collect();
        let mut out = Vec::new();
        for record in records {
            let values = record
                .values
                .iter()
                .filter(|(path, _)| !is_sensitive(&words, path))
                .filter(|(path, _)| {
                    plain.is_empty()
                        || plain
                            .iter()
                            .any(|(a, f)| path.word.alias() == a && path.field == *f)
                })
                .map(|(p, v)| (p.clone(), v.clone()))
                .collect();
            out.push(GitRow {
                thing: record.id.clone(),
                kind: kind.clone(),
                state: record.state.clone(),
                values,
                held: None,
            });
        }
        drop(conn);
        if let Some(gate) = &declaration.gate {
            gate_rows(engine, space, gate, &mut out).await?;
        }
        Ok(out)
    }
}

impl StoredQuery {
    fn filter(
        &self,
        engine: &Engine,
        words: &WordSet,
        of: &WordRef,
        filter: &str,
        space: &SpaceName,
        records: Vec<Arc<Record>>,
    ) -> Result<Vec<Arc<Record>>> {
        let (uses, params) = (BTreeMap::new(), BTreeMap::new());
        let env = bembel_rules::CheckEnv {
            words,
            on: of,
            usage: Usage::Filter,
            uses: &uses,
            params: &params,
            agent: false,
        };
        let checked = engine.rules.check(filter, &env).map_err(Problem::from)?;
        if !checked.relations.is_empty() {
            return Err(query_problem(
                "the where of an export query reads relations; use a query without them",
            ));
        }
        let mut snapshot = Snapshot::new();
        for record in &records {
            snapshot.insert(record.clone());
        }
        let ctx = RuleContext {
            space: space.clone(),
            branch: "main".into(),
            change_set: None,
        };
        let now = engine.clock.now();
        let mut kept = Vec::new();
        for record in records {
            let input = bembel_rules::EvalInput {
                this: &record,
                now,
                ctx: &ctx,
                params: None,
                snapshot: &snapshot,
            };
            match engine.rules.eval(&checked, &input) {
                Ok(bembel_rules::Value::Bool(true)) => kept.push(record),
                Ok(_) => {}
                Err(error) => {
                    return Err(query_problem(format!(
                        "the where of the query fails for {}: {error:?}",
                        record.id
                    )));
                }
            }
        }
        Ok(kept)
    }
}

fn is_sensitive(words: &WordSet, path: &FieldPath) -> bool {
    words.field(path).is_some_and(|f| f.sensitive)
}

/// Marks the rows that fail the gate profile. The profile gap reads main
/// in a transaction that rolls back.
async fn gate_rows(
    engine: &Engine,
    space: &SpaceName,
    gate: &WordRef,
    rows: &mut [GitRow],
) -> Result<()> {
    let things: Vec<ThingId> = rows.iter().map(|r| r.thing.clone()).collect();
    let (engine, space, gate) = (engine.clone(), space.clone(), gate.clone());
    // Send workaround: see Engine::write
    let reasons = detached(move || async move {
        let actor = builder_actor();
        engine
            .write(&actor, &space, &BranchSel::Main, true, async |cx| {
                let mut reasons = Vec::new();
                for thing in &things {
                    let gap = profiles::gap(cx, thing, &gate).await?;
                    reasons.push((!gap.passes).then(|| gap_reason(&gap)));
                }
                Ok(reasons)
            })
            .await
    })
    .await?;
    for (row, reason) in rows.iter_mut().zip(reasons) {
        row.held = reason;
    }
    Ok(())
}
