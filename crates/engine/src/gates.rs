//! Gates of a change set and profile gates of a space. See
//! `design/branch-and-join#gates`.
//!
//! A profile gate is a setting of the space: each record of the named
//! kinds that the join creates or changes passes the profile. An order
//! gate is a row of `gate` with the change set: its body
//! `{"after": "<space>"}` names the space whose branch in the set joins
//! first.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::branch::{BranchState, GateFailure, GateResult};
use bembel_core::id::{ThingId, WordName};
use bembel_core::space::SpaceSettings;
use bembel_core::{Problem, Result};
use bembel_store::DbResultExt;
use bembel_store::state::BranchRow;
use serde_json::{Value, json};

use crate::profiles;
use crate::write::WriteCx;

/// The settings of the space of `cx`. A bad stored value is a fault.
pub(crate) fn settings(cx: &WriteCx<'_>) -> Result<SpaceSettings> {
    serde_json::from_value(cx.space.settings.clone()).map_err(Problem::internal)
}

/// Evaluates the gates of a join on main of `cx`, after the merged records
/// are written. `changed` holds the records that the join creates or
/// changes, with their kinds. It returns the results and the gate inputs
/// for the read set.
pub(crate) async fn evaluate(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    changed: &[(ThingId, WordName)],
) -> Result<(Vec<GateResult>, Value)> {
    let settings = settings(cx)?;
    let mut results = Vec::new();
    for gate in &settings.profile_gates {
        let mut failing = Vec::new();
        for (thing, kind) in changed {
            if !gate.kinds.iter().any(|k| &k.name == kind) {
                continue;
            }
            let gap = profiles::gap(cx, thing, &gate.profile).await?;
            if !gap.passes {
                failing.push(GateFailure {
                    thing: thing.clone(),
                    gap,
                });
            }
        }
        results.push(GateResult {
            gtype: "profile".into(),
            profile: Some(gate.profile.clone()),
            passes: failing.is_empty(),
            failing,
        });
    }
    let mut order = Vec::new();
    if let Some(cs) = branch.change_set {
        let rows: Vec<(Value,)> = sqlx::query_as(
            "SELECT body FROM gate WHERE change_set = $1 AND space = $2 AND gtype = 'order' \
             ORDER BY id",
        )
        .bind(cs)
        .bind(cx.space.id)
        .fetch_all(&mut *cx.conn)
        .await
        .db()?;
        for (body,) in rows {
            let after = body
                .get("after")
                .and_then(Value::as_str)
                .ok_or_else(|| Problem::internal("an order gate without after"))?
                .to_owned();
            let state: Option<(String,)> = sqlx::query_as(
                "SELECT b.state FROM branch b JOIN space s ON s.id = b.space \
                 WHERE b.change_set = $1 AND s.name = $2",
            )
            .bind(cs)
            .bind(&after)
            .fetch_optional(&mut *cx.conn)
            .await
            .db()?;
            let state = state.map(|(s,)| s);
            results.push(GateResult {
                gtype: "order".into(),
                profile: None,
                passes: state.as_deref() == Some(BranchState::Joined.as_str()),
                failing: Vec::new(),
            });
            order.push(json!({"after": after, "state": state}));
        }
    }
    let inputs = json!({"profile": settings.profile_gates, "order": order});
    Ok((results, inputs))
}

/// True when the order gate `from` after `to` closes a cycle with the
/// gates `edges`. Each edge `(a, b)` means: `a` joins after `b`.
pub fn closes_cycle(edges: &[(String, String)], from: &str, to: &str) -> bool {
    let mut next: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (a, b) in edges {
        next.entry(a.as_str()).or_default().push(b.as_str());
    }
    // A cycle exists when `from` is reachable from `to`.
    let mut seen = BTreeSet::new();
    let mut todo = vec![to];
    while let Some(at) = todo.pop() {
        if at == from {
            return true;
        }
        if seen.insert(at) {
            todo.extend(next.get(at).into_iter().flatten().copied());
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gate_back_to_the_start_closes_a_cycle() {
        let edges = vec![
            ("config".to_owned(), "physical".to_owned()),
            ("net".to_owned(), "config".to_owned()),
        ];
        assert!(closes_cycle(&edges, "physical", "net"));
        assert!(!closes_cycle(&edges, "net", "physical"));
        assert!(closes_cycle(&[], "a", "a"));
    }
}
