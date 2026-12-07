//! The rows of a git target: the result of its pinned team query at one
//! snapshot, with the result of the export gate.
//! See `design/integrations#gitops-export` and `design/screens#saved-queries`.

use std::collections::BTreeMap;

use async_trait::async_trait;
use bembel_core::dto::exports::TargetDeclaration;
use bembel_core::id::{FieldPath, ThingId, WordRef};
use bembel_core::record::{ProfileGap, Record};
use bembel_core::{Actor, BranchSel, Problem, Result, SpaceName, Values};
use bembel_engine::{Engine, profiles};
use serde_json::Value;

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

/// The rows from the stored team query through the engine query: the
/// records of the kind `of` that pass `where` (relations included), with
/// the plain fields of `fields` and its computed columns.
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
        let result = engine
            .pinned_query_rows(&builder_actor(), space, pinned, seq)
            .await
            .map_err(|problem| match problem.status {
                400 | 404 | 422 => query_problem(format!(
                    "the query {pinned}: {}",
                    problem.detail.as_deref().unwrap_or(problem.code.as_str())
                )),
                _ => problem,
            })?;
        let mut out: Vec<GitRow> = result
            .records
            .into_iter()
            .map(|record| git_row(record, &result.paths, &result.computed))
            .collect();
        if let Some(gate) = &declaration.gate {
            gate_rows(engine, space, gate, &mut out).await?;
        }
        Ok(out)
    }
}

/// The row of a record: the plain fields of `fields` (all fields when
/// `fields` is empty) and the computed columns.
fn git_row(record: Record, paths: &[(String, FieldPath)], computed: &[String]) -> GitRow {
    let all = paths.is_empty() && computed.is_empty();
    let values: Values = record
        .values
        .into_iter()
        .filter(|(path, _)| all || paths.iter().any(|(_, p)| p == path))
        .collect();
    let columns: BTreeMap<String, Value> = computed
        .iter()
        .map(|spec| {
            let value = record.fields.get(spec).cloned().unwrap_or(Value::Null);
            (spec.clone(), value)
        })
        .collect();
    GitRow {
        thing: record.id,
        kind: record.kind,
        state: record.state,
        values,
        columns,
        held: None,
    }
}

/// Marks the rows that fail the gate profile. The profile gap reads main
/// in a transaction that rolls back. The reason goes into the build
/// report, which each reader of the space reads, agents too; so its
/// messages follow the rule of agents.
async fn gate_rows(
    engine: &Engine,
    space: &SpaceName,
    gate: &WordRef,
    rows: &mut [GitRow],
) -> Result<()> {
    let things: Vec<ThingId> = rows.iter().map(|r| r.thing.clone()).collect();
    let (engine, space, gate) = (engine.clone(), space.clone(), gate.clone());
    let reasons = async move {
        let actor = builder_actor();
        engine
            .write(&actor, &space, &BranchSel::Main, true, |cx| {
                Box::pin(async {
                    let mut reasons = Vec::new();
                    for thing in &things {
                        let gap = profiles::shared_gap(cx, thing, &gate).await?;
                        reasons.push((!gap.passes).then(|| gap_reason(&gap)));
                    }
                    Ok(reasons)
                })
            })
            .await
    }
    .await?;
    for (row, reason) in rows.iter_mut().zip(reasons) {
        row.held = reason;
    }
    Ok(())
}
