//! The impact set: the records that a run checks.
//! See `design/branch-and-join#rules-step`.

use std::collections::{BTreeSet, HashMap};

use bembel_core::Result;
use bembel_core::field::FieldType;
use bembel_core::id::{FieldPath, Ulid, WordName, from_uuid, to_uuid};
use bembel_core::word::Declaration;
use bembel_rules::Relation;
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use uuid::Uuid;

use super::compile::{Rule, kinds_of};
use super::loader::{group_kinds, named_things, referring, things_of_kinds};
use super::{Impact, Scope};

/// The records of a run.
#[derive(Debug, Clone, Default)]
pub(crate) struct Targets {
    /// The records to check.
    pub things: BTreeSet<Ulid>,
    /// Changed things that the branch does not see after the change: their findings clear.
    pub gone: BTreeSet<Ulid>,
}

/// All `ref` fields of the words of the space.
fn ref_paths(scope: &Scope<'_>) -> Vec<String> {
    let mut paths = Vec::new();
    for word in scope.words.iter() {
        for (name, def) in word.declaration.fields().into_iter().flatten() {
            if def.ty == FieldType::Ref
                && let Ok(path) = FieldPath::new(word.name.clone(), name)
            {
                paths.push(path.to_string());
            }
        }
    }
    paths
}

/// The values of the changed records before the transaction, from the
/// history: the row of the branch, else the row of main.
async fn before(
    conn: &mut Conn,
    scope: &Scope<'_>,
    things: &[Uuid],
    seq: i64,
) -> Result<Vec<Value>> {
    if things.is_empty() || seq < 1 {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT DISTINCT ON (thing) vals FROM record_history \
         WHERE space = $1 AND branch IN ($2, $3) AND thing = ANY($4) AND seqs @> $5::bigint \
         ORDER BY thing, (branch = $2) DESC",
    )
    .bind(scope.space.id)
    .bind(scope.branch)
    .bind(scope.main)
    .bind(things)
    .bind(seq)
    .fetch_all(conn)
    .await
    .db()
}

/// The view rows of things: (thing, id text, kind, values, deleted).
async fn rows(
    conn: &mut Conn,
    scope: &Scope<'_>,
    things: &[Uuid],
) -> Result<Vec<(Uuid, String, String, Value, bool)>> {
    if things.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT DISTINCT ON (r.thing) r.thing, t.id_text, t.kind, r.vals, r.deleted \
         FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND r.branch IN ($2, $3) AND r.thing = ANY($4) \
         ORDER BY r.thing, (r.branch = $2) DESC",
    )
    .bind(scope.space.id)
    .bind(scope.branch)
    .bind(scope.main)
    .bind(things)
    .fetch_all(conn)
    .await
    .db()
}

/// Things with findings of a rule on the branch or on main.
async fn things_with_rule(
    conn: &mut Conn,
    scope: &Scope<'_>,
    name: &WordName,
) -> Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT DISTINCT thing FROM finding \
         WHERE space = $1 AND branch IN ($2, $3) AND rule LIKE $4",
    )
    .bind(scope.space.id)
    .bind(scope.branch)
    .bind(scope.main)
    .bind(format!("{name}@%"))
    .fetch_all(conn)
    .await
    .db()
}

/// The kinds whose records a changed word can change the findings of.
fn kinds_of_word(scope: &Scope<'_>, rules: &[Rule], name: &WordName) -> BTreeSet<WordName> {
    let Some(word) = scope.words.get(name) else {
        return BTreeSet::new();
    };
    match &word.declaration {
        Declaration::Kind(_) => BTreeSet::from([name.clone()]),
        Declaration::Aspect(aspect) => aspect.applies_to.iter().map(|k| k.name.clone()).collect(),
        Declaration::Rule(rule) => kinds_of(scope.words, &rule.on),
        Declaration::Profile(_) => rules
            .iter()
            .filter(|r| {
                r.calls()
                    .any(|c| matches!(&c.relation, Relation::Passes(p) if p.name == *name))
            })
            .flat_map(|r| r.kinds.iter().cloned())
            .collect(),
        Declaration::List(_) | Declaration::Template(_) => BTreeSet::new(),
    }
}

/// The impact set of a run. `first_seq` is the first event of the
/// transaction: the state before it is the state at `first_seq - 1`.
pub(crate) async fn targets(
    conn: &mut Conn,
    scope: &Scope<'_>,
    rules: &[Rule],
    impact: &Impact,
    first_seq: Option<i64>,
) -> Result<Targets> {
    let mut out = Targets::default();
    if impact.full {
        for thing in things_of_kinds(conn, scope.space.id, scope.branch, scope.main, None).await? {
            out.things.insert(from_uuid(thing));
        }
        return Ok(out);
    }
    // Changed words: all records of the kinds they touch. A removed or
    // changed rule also clears its findings on the records that it no
    // longer runs for, for example after a change of `on`.
    let mut kinds: BTreeSet<WordName> = BTreeSet::new();
    for name in &impact.words {
        let rule_or_gone = scope
            .words
            .get(name)
            .is_none_or(|w| matches!(w.declaration, Declaration::Rule(_)));
        if rule_or_gone {
            for thing in things_with_rule(conn, scope, name).await? {
                out.things.insert(from_uuid(thing));
            }
        }
        kinds.extend(kinds_of_word(scope, rules, name));
    }
    // Rules that read past 3 hops or use find(): all records of `on`.
    // A change of any record can change the members of a computed group,
    // so rules that read memberships impact all records of `on` as well.
    if !impact.things.is_empty() {
        let computed = !group_kinds(scope.words).is_empty();
        let reads_groups = |rule: &Rule| {
            rule.calls()
                .any(|c| matches!(c.relation, Relation::Members | Relation::Groups))
        };
        for rule in rules
            .iter()
            .filter(|r| r.impacts_all() || (computed && reads_groups(r)))
        {
            kinds.extend(rule.kinds.iter().cloned());
        }
    }
    if !kinds.is_empty() {
        let names: Vec<String> = kinds.iter().map(ToString::to_string).collect();
        let found =
            things_of_kinds(conn, scope.space.id, scope.branch, scope.main, Some(&names)).await?;
        for thing in found {
            out.things.insert(from_uuid(thing));
        }
    }
    // Changed records, and the records that read them.
    let changed: Vec<Uuid> = impact.things.iter().map(|t| to_uuid(*t)).collect();
    let hops = rules.iter().map(Rule::hops).max().unwrap_or(0);
    let relational: BTreeSet<&WordName> = rules
        .iter()
        .filter(|r| r.hops() > 0)
        .flat_map(|r| r.kinds.iter())
        .collect();
    let paths = ref_paths(scope);
    let mut reached: HashMap<Uuid, (String, bool)> = HashMap::new();
    let mut frontier: Vec<Uuid> = changed.clone();
    let mut extra: Vec<Value> = match first_seq {
        Some(seq) => before(conn, scope, &changed, seq - 1).await?,
        None => Vec::new(),
    };
    for step in 0..=hops {
        let found = rows(conn, scope, &frontier).await?;
        let mut texts = Vec::new();
        let mut next: BTreeSet<Uuid> = BTreeSet::new();
        for (thing, id_text, kind, vals, deleted) in &found {
            reached.insert(*thing, (kind.clone(), *deleted));
            if !deleted {
                texts.push(id_text.clone());
                next.extend(named_things(vals).into_iter().map(to_uuid));
            }
        }
        for vals in extra.drain(..) {
            next.extend(named_things(&vals).into_iter().map(to_uuid));
        }
        if step == hops {
            break;
        }
        let pointing = referring(
            conn,
            scope.space.id,
            scope.branch,
            scope.main,
            &paths,
            &texts,
        )
        .await?;
        next.extend(pointing.into_iter().map(|(thing, _, _)| thing));
        frontier = next
            .into_iter()
            .filter(|t| !reached.contains_key(t))
            .collect();
        if frontier.is_empty() {
            break;
        }
    }
    for thing in changed {
        match reached.get(&thing) {
            Some((_, false)) => {
                out.things.insert(from_uuid(thing));
            }
            _ => {
                out.gone.insert(from_uuid(thing));
            }
        }
    }
    for (thing, (kind, deleted)) in reached {
        let read = kind
            .parse::<WordName>()
            .is_ok_and(|k| relational.contains(&k));
        if read && !deleted {
            out.things.insert(from_uuid(thing));
        }
    }
    for thing in &out.things {
        out.gone.remove(thing);
    }
    Ok(out)
}
