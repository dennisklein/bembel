//! The primitives: tree, graph, pool, membership, life cycle, schedule.
//! See `design/primitives#the-seven-primitives`.
//!
//! Membership is an edge kind with `max: none` on both ends; the graph
//! rules cover it. Schedule values are field types; the value check of the
//! grammar covers them, and the reaper expires holds.

use bembel_core::command::Strategy;
use bembel_core::field::{End, FieldDef, FieldType, Max};
use bembel_core::id::{FieldPath, ThingId, WordName};
use bembel_core::problem::{Code, Problem};
use bembel_core::word::{Bound, Declaration, KindDecl, LifeCycle};
use bembel_core::{Result, Values, limits};
use bembel_store::{Conn, DbResultExt, state};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::write::WriteCx;

/// One span of an integer pool: the numbers from `lower` up to, but not
/// with, `upper`. Rack units use integer pools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// The pool thing.
    pub pool: Uuid,
    /// The pool name of `thing#name`. Empty for the only pool of a thing.
    pub name: String,
    pub lower: i64,
    pub upper: i64,
    /// The thing that holds the span. Exactly one of `holder` and `hold`.
    pub holder: Option<Uuid>,
    pub hold: Option<Uuid>,
}

impl Span {
    pub fn len(&self) -> i64 {
        self.upper - self.lower
    }

    pub fn is_empty(&self) -> bool {
        self.upper <= self.lower
    }

    pub fn overlaps(&self, lower: i64, upper: i64) -> bool {
        self.lower < upper && lower < self.upper
    }
}

/// Writes a span on the branch of the transaction. A span on main that
/// overlaps another gives `409 pool.overlap`.
pub async fn put_span(cx: &mut WriteCx<'_>, span: &Span) -> Result<()> {
    let (space, branch, on_main) = (cx.space.id, cx.branch.id, cx.branch.is_main);
    insert_span(cx.conn, space, branch, on_main, span).await
}

/// Writes a span on main from the transaction of any branch: the span of a
/// hold.
pub async fn put_main_span(cx: &mut WriteCx<'_>, span: &Span) -> Result<()> {
    let (space, main) = (cx.space.id, cx.main);
    insert_span(cx.conn, space, main, true, span).await
}

async fn insert_span(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    on_main: bool,
    span: &Span,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO pool_span (space, branch, on_main, pool, pool_name, span, holder, hold) \
         VALUES ($1, $2, $3, $4, $5, int8range($6, $7), $8, $9)",
    )
    .bind(space)
    .bind(branch)
    .bind(on_main)
    .bind(span.pool)
    .bind(&span.name)
    .bind(span.lower)
    .bind(span.upper)
    .bind(span.holder)
    .bind(span.hold)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Removes the spans of a holder in a pool on the branch of the
/// transaction and returns their count.
pub async fn remove_spans(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    name: &str,
    holder: Uuid,
) -> Result<u64> {
    let done = sqlx::query(
        "DELETE FROM pool_span \
         WHERE space = $1 AND branch = $2 AND pool = $3 AND pool_name = $4 AND holder = $5",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(pool)
    .bind(name)
    .bind(holder)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(done.rows_affected())
}

/// Removes the span rows of a hold and returns their count.
pub async fn remove_hold_spans(conn: &mut Conn, hold: Uuid) -> Result<u64> {
    let done = sqlx::query("DELETE FROM pool_span WHERE hold = $1")
        .bind(hold)
        .execute(conn)
        .await
        .db()?;
    Ok(done.rows_affected())
}

/// Removes the branch rows of a branch that joined or closed. Main rows
/// stay.
pub async fn drop_branch_spans(conn: &mut Conn, space: i16, branch: Uuid) -> Result<u64> {
    let done =
        sqlx::query("DELETE FROM pool_span WHERE space = $1 AND branch = $2 AND NOT on_main")
            .bind(space)
            .bind(branch)
            .execute(conn)
            .await
            .db()?;
    Ok(done.rows_affected())
}

type SpanRow = (Uuid, String, i64, i64, Option<Uuid>, Option<Uuid>);

fn span_of((pool, name, lower, upper, holder, hold): SpanRow) -> Span {
    Span {
        pool,
        name,
        lower,
        upper,
        holder,
        hold,
    }
}

/// The spans of a pool on one branch, in order.
pub async fn spans(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    pool: Uuid,
    name: &str,
) -> Result<Vec<Span>> {
    let rows: Vec<SpanRow> = sqlx::query_as(
        "SELECT pool, pool_name, lower(span), upper(span), holder, hold FROM pool_span \
         WHERE space = $1 AND branch = $2 AND pool = $3 AND pool_name = $4 AND NOT deleted \
         ORDER BY span",
    )
    .bind(space)
    .bind(branch)
    .bind(pool)
    .bind(name)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(span_of).collect())
}

/// The spans of one holder in pools of one name on one branch.
pub async fn holder_spans(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    holder: Uuid,
    name: &str,
) -> Result<Vec<Span>> {
    let rows: Vec<SpanRow> = sqlx::query_as(
        "SELECT pool, pool_name, lower(span), upper(span), holder, hold FROM pool_span \
         WHERE space = $1 AND branch = $2 AND holder = $3 AND pool_name = $4 AND NOT deleted \
         ORDER BY pool, span",
    )
    .bind(space)
    .bind(branch)
    .bind(holder)
    .bind(name)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(span_of).collect())
}

/// The spans of a pool as a branch sees them: the main rows and the rows of
/// the branch. A main row of a holder that the branch changed does not
/// count; the branch rows of that holder replace it.
pub async fn taken_spans(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    main: Uuid,
    pool: Uuid,
    name: &str,
) -> Result<Vec<Span>> {
    let rows: Vec<SpanRow> = sqlx::query_as(
        "SELECT s.pool, s.pool_name, lower(s.span), upper(s.span), s.holder, s.hold \
         FROM pool_span s \
         WHERE s.space = $1 AND s.pool = $4 AND s.pool_name = $5 AND NOT s.deleted AND ( \
           (s.on_main AND (s.holder IS NULL OR $2 = $3 OR NOT EXISTS ( \
              SELECT 1 FROM record r WHERE r.space = $1 AND r.branch = $2 AND r.thing = s.holder))) \
           OR (NOT s.on_main AND s.branch = $2 AND $2 <> $3)) \
         ORDER BY s.span",
    )
    .bind(space)
    .bind(branch)
    .bind(main)
    .bind(pool)
    .bind(name)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(span_of).collect())
}

/// Why no span fits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoSpan {
    /// No free block of the size. `largest` is the largest free block.
    Exhausted {
        largest: Option<(i64, i64)>,
        free: u64,
    },
    /// The exact span overlaps a taken span.
    Overlap,
    /// The exact span is not inside the domain.
    OutOfDomain,
}

/// The free blocks of a domain, in order. `domain` and the blocks are
/// half-open; `taken` need not be in order.
pub fn free_blocks(domain: (i64, i64), taken: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut taken: Vec<(i64, i64)> = taken
        .iter()
        .map(|&(l, u)| (l.max(domain.0), u.min(domain.1)))
        .filter(|(l, u)| l < u)
        .collect();
    taken.sort_unstable();
    let mut free = Vec::new();
    let mut at = domain.0;
    for (lower, upper) in taken {
        if lower > at {
            free.push((at, lower));
        }
        at = at.max(upper);
    }
    if at < domain.1 {
        free.push((at, domain.1));
    }
    free
}

/// Chooses a free span of `size` in a half-open domain with a strategy.
/// `exact` takes `span`. A client never reads free spans and then writes
/// one: the engine chooses under the sequence lock.
pub fn choose(
    domain: (i64, i64),
    taken: &[(i64, i64)],
    size: u64,
    strategy: Strategy,
    span: Option<(i64, i64)>,
) -> std::result::Result<(i64, i64), NoSpan> {
    let free = free_blocks(domain, taken);
    let len = |(l, u): (i64, i64)| u.saturating_sub(l);
    if strategy == Strategy::Exact {
        let (lower, upper) = span.ok_or(NoSpan::OutOfDomain)?;
        if lower < domain.0 || upper > domain.1 || lower >= upper {
            return Err(NoSpan::OutOfDomain);
        }
        return if free.iter().any(|&(l, u)| l <= lower && upper <= u) {
            Ok((lower, upper))
        } else {
            Err(NoSpan::Overlap)
        };
    }
    let size = i64::try_from(size).unwrap_or(i64::MAX);
    let fits = free.iter().copied().filter(|b| size > 0 && len(*b) >= size);
    let block = match strategy {
        Strategy::First => fits.min_by_key(|b| b.0),
        Strategy::Last => fits.max_by_key(|b| b.1),
        Strategy::BestFit => fits.min_by_key(|b| (len(*b), b.0)),
        Strategy::Exact => None,
    };
    match block {
        Some((_, upper)) if strategy == Strategy::Last => Ok((upper - size, upper)),
        Some((lower, _)) => Ok((lower, lower + size)),
        None => Err(NoSpan::Exhausted {
            largest: free.iter().copied().max_by_key(|b| (len(*b), -b.0)),
            free: free
                .iter()
                .map(|b| u64::try_from(len(*b)).unwrap_or(0))
                .sum(),
        }),
    }
}

/// The problem of a span that does not fit. `pointer` names the input.
pub fn no_span_problem(no: NoSpan, pool: &str, pointer: &str) -> Problem {
    match no {
        NoSpan::Exhausted { largest, free } => Problem::new(Code::PoolExhausted)
            .detail(format!("the pool {pool} has no free span of this size"))
            .with(
                "largest_free",
                largest.map_or(Value::Null, |(l, u)| span_value(l, u)),
            )
            .with("free", free.to_string()),
        NoSpan::Overlap => Problem::new(Code::PoolOverlap).detail(format!(
            "the span overlaps an allocation or a hold in {pool}"
        )),
        NoSpan::OutOfDomain => {
            Problem::validation(pointer, format!("the span is not inside the pool {pool}"))
        }
    }
}

/// The JSON form of an integer span: the first and the last number.
pub fn span_value(lower: i64, upper: i64) -> Value {
    json!({"from": lower, "to": upper - 1})
}

/// Reads an integer span: a number, or `{"from": a, "to": b}` with both
/// numbers in the span. The result is half-open.
pub fn parse_span(value: &Value) -> Option<(i64, i64)> {
    if let Some(n) = value.as_i64() {
        return Some((n, n.checked_add(1)?));
    }
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let from = object.get("from")?.as_i64()?;
    let to = object.get("to")?.as_i64()?;
    (from <= to).then_some((from, to.checked_add(1)?))
}

/// The half-open domain of an integer pool of a kind. A bound is a number
/// or an `integer` field of the pool thing. `None`: the kind declares no
/// pool of this name.
pub fn pool_domain(kind: &KindDecl, name: &str, values: &Values) -> Result<Option<(i64, i64)>> {
    let Some(decl) = kind.pools.get(name) else {
        return Ok(None);
    };
    let bound = |bound: &Bound| -> Result<i64> {
        match bound {
            Bound::Value(n) => Ok(*n),
            Bound::Field(field) => {
                let path = if field.contains('/') {
                    field.parse::<FieldPath>().ok()
                } else {
                    FieldPath::new(kind.name.clone(), field).ok()
                };
                path.and_then(|p| values.get(&p)?.as_i64()).ok_or_else(|| {
                    Problem::validation(
                        "/pool",
                        format!("the pool {name} has no value for its bound {field}"),
                    )
                })
            }
        }
    };
    let (min, max) = (bound(&decl.min)?, bound(&decl.max)?);
    Ok(Some((min, max.saturating_add(1))))
}

/// The pool property of a field: the `ref` field that points to the pool
/// thing, and the pool name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolLink {
    /// The integer (or pack) field that holds the span.
    pub field: FieldPath,
    /// The `ref` field of the pool thing.
    pub pool_ref: FieldPath,
    /// `None` when the property names no pool: it matches any pool of the
    /// thing for a pack, and the unnamed pool for an integer pool.
    pub name: Option<String>,
}

/// The pool link of a field with `pool`.
pub fn pool_link(path: &FieldPath, def: &FieldDef) -> Option<PoolLink> {
    let spec = def.pool.as_deref()?;
    let (field, name) = match spec.split_once('#') {
        Some((field, name)) => (field, Some(name.to_owned())),
        None => (spec, None),
    };
    let pool_ref = if field.contains('/') {
        field.parse().ok()?
    } else {
        FieldPath::new(path.word.clone(), field).ok()?
    };
    Some(PoolLink {
        field: path.clone(),
        pool_ref,
        name,
    })
}

impl PoolLink {
    /// True when the link names the pool `name`. `pack`: the pool belongs
    /// to a pack.
    pub fn names(&self, name: &str, pack: bool) -> bool {
        match &self.name {
            Some(own) => own == name,
            None => pack || name.is_empty(),
        }
    }
}

/// The ends of an edge kind: the `ref` fields with `end: a` and `end: b`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeEnds {
    pub a: (FieldPath, Max),
    pub b: (FieldPath, Max),
}

/// The ends of a kind, when it is an edge kind. The limit of an end is 1
/// when the field names none.
pub fn edge_ends(declaration: &Declaration) -> Option<EdgeEnds> {
    let Declaration::Kind(kind) = declaration else {
        return None;
    };
    let end = |which: End| {
        kind.fields.iter().find_map(|(name, def)| {
            (def.ty == FieldType::Ref && def.end == Some(which)).then(|| {
                let path = FieldPath::new(kind.name.clone(), name).ok()?;
                Some((path, def.max.unwrap_or(Max::N(1))))
            })?
        })
    };
    Some(EdgeEnds {
        a: end(End::A)?,
        b: end(End::B)?,
    })
}

impl EdgeEnds {
    pub fn iter(&self) -> impl Iterator<Item = &(FieldPath, Max)> {
        [&self.a, &self.b].into_iter()
    }

    /// The end fields that count against the limit of an end: for a limit
    /// of 1 all ends with the limit 1 (a port takes one cable at either
    /// end), else the end itself.
    pub fn counted(&self, end: &(FieldPath, Max)) -> Vec<FieldPath> {
        if end.1 == Max::N(1) {
            self.iter()
                .filter(|e| e.1 == Max::N(1))
                .map(|e| e.0.clone())
                .collect()
        } else {
            vec![end.0.clone()]
        }
    }
}

/// The count of edges of other things on a branch view whose end fields in
/// `paths` hold the endpoint.
pub async fn edge_count(
    cx: &mut WriteCx<'_>,
    paths: &[FieldPath],
    endpoint: &ThingId,
    edge: Uuid,
) -> Result<i64> {
    let patterns: Vec<Value> = paths
        .iter()
        .map(|p| json!({p.to_string(): endpoint.to_string()}))
        .collect();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ( \
           SELECT r.thing FROM record r WHERE r.space = $1 AND r.branch = $2 AND NOT r.deleted \
             AND r.thing <> $4 AND r.vals @> ANY($5::jsonb[]) \
           UNION \
           SELECT m.thing FROM record m WHERE m.space = $1 AND m.branch = $3 AND $2 <> $3 \
             AND m.thing <> $4 AND m.vals @> ANY($5::jsonb[]) \
             AND NOT EXISTS (SELECT 1 FROM record o \
               WHERE o.space = $1 AND o.branch = $2 AND o.thing = m.thing)) AS edges",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.main)
    .bind(edge)
    .bind(patterns)
    .fetch_one(&mut *cx.conn)
    .await
    .db()?;
    Ok(count)
}

/// The things on a branch view whose values hold one of the patterns.
async fn things_with(cx: &mut WriteCx<'_>, patterns: Vec<Value>) -> Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT r.thing FROM record r WHERE r.space = $1 AND r.branch = $2 AND NOT r.deleted \
           AND r.vals @> ANY($4::jsonb[]) \
         UNION \
         SELECT m.thing FROM record m WHERE m.space = $1 AND m.branch = $3 AND $2 <> $3 \
           AND m.vals @> ANY($4::jsonb[]) \
           AND NOT EXISTS (SELECT 1 FROM record o \
             WHERE o.space = $1 AND o.branch = $2 AND o.thing = m.thing)",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.main)
    .bind(patterns)
    .fetch_all(&mut *cx.conn)
    .await
    .db()
}

/// The parent field of a kind: the `ref` field with `parent: true`.
pub fn parent_field(kind: &KindDecl) -> Option<FieldPath> {
    kind.fields.iter().find_map(|(name, def)| {
        (def.ty == FieldType::Ref && def.parent)
            .then(|| FieldPath::new(kind.name.clone(), name).ok())?
    })
}

fn tree_problem(detail: String) -> Problem {
    Problem::new(Code::TreeCycle).detail(detail)
}

/// Checks the tree rule for a new parent of a thing: no cycle, and a depth
/// of at most 32 for the thing and the things below it.
pub async fn check_tree(cx: &mut WriteCx<'_>, thing: &ThingId, parent: &ThingId) -> Result<()> {
    // The things above the new parent, with the parent.
    let mut above = 0usize;
    let mut at = Some(parent.clone());
    while let Some(current) = at {
        if current.ulid == thing.ulid {
            return Err(tree_problem(format!(
                "{parent} is below {thing}; the tree would have a cycle"
            )));
        }
        above += 1;
        if above >= limits::TREE_DEPTH {
            return Err(tree_problem(format!(
                "the tree would be deeper than {}",
                limits::TREE_DEPTH
            )));
        }
        at = parent_of(cx, &current).await?;
    }
    // The levels below the thing.
    let parents: Vec<FieldPath> = cx
        .words
        .iter()
        .filter_map(|w| match &w.declaration {
            Declaration::Kind(kind) => parent_field(kind),
            _ => None,
        })
        .collect();
    let mut level = vec![thing.to_string()];
    let mut below = 0usize;
    while !level.is_empty() && !parents.is_empty() {
        below += 1;
        if above + below > limits::TREE_DEPTH {
            return Err(tree_problem(format!(
                "the tree would be deeper than {}",
                limits::TREE_DEPTH
            )));
        }
        let patterns = level
            .iter()
            .flat_map(|id| parents.iter().map(move |p| json!({p.to_string(): id})))
            .collect();
        let children = things_with(cx, patterns).await?;
        let mut next = Vec::new();
        for child in children {
            if let Some(row) = state::thing(cx.conn, child).await.db()? {
                next.push(row.id_text);
            }
        }
        level = next;
    }
    Ok(())
}

/// The parent of a thing of this space on the branch view, by the parent
/// field of its kind. Things of other spaces end the walk.
async fn parent_of(cx: &mut WriteCx<'_>, thing: &ThingId) -> Result<Option<ThingId>> {
    let Some(row) = state::thing(cx.conn, thing.uuid()).await.db()? else {
        return Ok(None);
    };
    if row.home_space != cx.space.id {
        return Ok(None);
    }
    let Ok(kind) = row.kind.parse::<WordName>() else {
        return Ok(None);
    };
    let Some(Declaration::Kind(decl)) = cx.words.get(&kind).map(|w| &w.declaration) else {
        return Ok(None);
    };
    let Some(field) = parent_field(decl) else {
        return Ok(None);
    };
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let record = state::record_on_branch(cx.conn, space, branch, main, thing.uuid())
        .await
        .db()?;
    Ok(record
        .filter(|r| !r.deleted)
        .and_then(|r| r.vals.get(field.to_string())?.as_str()?.parse().ok()))
}

/// The first state of a new record: the requested state or the initial
/// state of the life cycle.
pub fn initial_state(
    life_cycle: Option<&LifeCycle>,
    requested: Option<&str>,
    pointer: &str,
) -> Result<Option<String>> {
    match (life_cycle, requested) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(Problem::validation(
            format!("{pointer}/state"),
            "the kind has no life cycle",
        )),
        (Some(lc), None) => Ok(Some(lc.initial.clone())),
        (Some(lc), Some(state)) if lc.states.iter().any(|s| s == state) => {
            Ok(Some(state.to_owned()))
        }
        (Some(_), Some(state)) => Err(Problem::validation(
            format!("{pointer}/state"),
            format!("{state:?} is not a state of the life cycle"),
        )),
    }
}

/// Checks a life-cycle transition. A step that the life cycle does not list
/// gives `422 lifecycle.transition`.
pub fn check_transition(life_cycle: &LifeCycle, from: Option<&str>, to: &str) -> Result<()> {
    let from = from.unwrap_or(&life_cycle.initial);
    if life_cycle.allows(from, to) {
        Ok(())
    } else {
        Err(Problem::new(Code::LifecycleTransition)
            .detail(format!("the life cycle has no step from {from} to {to}"))
            .with("from", from)
            .with("to", to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::{prop_assert, prop_assert_eq, proptest};

    #[test]
    fn strategies() {
        let domain = (1, 21);
        let taken = [(3, 5), (10, 12), (15, 16)];
        // Free: 1-2, 5-9, 12-14, 16-20.
        let pick = |size, strategy| choose(domain, &taken, size, strategy, None);
        assert_eq!(pick(2, Strategy::First), Ok((1, 3)));
        assert_eq!(pick(3, Strategy::First), Ok((5, 8)));
        assert_eq!(pick(2, Strategy::Last), Ok((19, 21)));
        assert_eq!(pick(3, Strategy::BestFit), Ok((12, 15)));
        assert_eq!(pick(2, Strategy::BestFit), Ok((1, 3)));
        assert_eq!(
            pick(6, Strategy::First),
            Err(NoSpan::Exhausted {
                largest: Some((5, 10)),
                free: 2 + 5 + 3 + 5
            })
        );
        let exact = |span| choose(domain, &taken, 0, Strategy::Exact, Some(span));
        assert_eq!(exact((5, 7)), Ok((5, 7)));
        assert_eq!(exact((4, 6)), Err(NoSpan::Overlap));
        assert_eq!(exact((20, 22)), Err(NoSpan::OutOfDomain));
    }

    #[test]
    fn span_forms() {
        assert_eq!(parse_span(&json!(7)), Some((7, 8)));
        assert_eq!(parse_span(&json!({"from": 12, "to": 15})), Some((12, 16)));
        assert_eq!(parse_span(&json!({"from": 15, "to": 12})), None);
        assert_eq!(
            parse_span(&json!({"from": 1, "to": 2, "face": "front"})),
            None
        );
        assert_eq!(span_value(12, 16), json!({"from": 12, "to": 15}));
    }

    #[test]
    fn life_cycles() {
        let lc: LifeCycle = serde_json::from_value(json!({
            "states": ["planned", "active", "retired"], "initial": "planned",
            "transitions": {"planned": ["active"], "active": ["retired"]}
        }))
        .unwrap();
        assert_eq!(
            initial_state(Some(&lc), None, "").unwrap().as_deref(),
            Some("planned")
        );
        assert!(initial_state(Some(&lc), Some("gone"), "").is_err());
        assert!(initial_state(None, Some("active"), "").is_err());
        assert!(check_transition(&lc, Some("planned"), "active").is_ok());
        let problem = check_transition(&lc, Some("planned"), "retired").unwrap_err();
        assert_eq!(problem.code, Code::LifecycleTransition);
    }

    #[test]
    fn edge_ends_and_pool_links() {
        let cable: Declaration = serde_json::from_value(json!({
            "word": "kind", "name": "physical/cable", "description": "A cable.",
            "fields": {
                "a": {"type": "ref", "end": "a"},
                "b": {"type": "ref", "end": "b"},
                "label": {"type": "string"}
            }
        }))
        .unwrap();
        let ends = edge_ends(&cable).unwrap();
        assert_eq!(ends.a.1, Max::N(1));
        assert_eq!(ends.counted(&ends.a).len(), 2);
        let member: Declaration = serde_json::from_value(json!({
            "word": "kind", "name": "config/member", "description": "A member.",
            "fields": {
                "member": {"type": "ref", "end": "a", "max": "none"},
                "group": {"type": "ref", "end": "b", "max": 3}
            }
        }))
        .unwrap();
        let ends = edge_ends(&member).unwrap();
        assert_eq!(ends.b.1, Max::N(3));
        assert_eq!(ends.counted(&ends.b).len(), 1);

        let path: FieldPath = "network/vlan.vid".parse().unwrap();
        let mut def = FieldDef::of(FieldType::Integer);
        def.pool = Some("domain#vid".into());
        let link = pool_link(&path, &def).unwrap();
        assert_eq!(link.pool_ref.to_string(), "network/vlan.domain");
        assert!(link.names("vid", false));
        assert!(!link.names("", false));
        def.pool = Some("domain".into());
        let link = pool_link(&path, &def).unwrap();
        assert!(link.names("", false) && link.names("front", true));
        assert!(!link.names("front", false));
    }

    #[test]
    fn domains_from_numbers_and_fields() {
        let kind: KindDecl = serde_json::from_value(json!({
            "name": "network/vlan-domain", "description": "VLAN ids.",
            "fields": {"top": {"type": "integer"}},
            "pools": {"": {"min": 1, "max": 4094}, "low": {"min": 1, "max": "top"}}
        }))
        .unwrap();
        let values: Values =
            serde_json::from_value(json!({"network/vlan-domain.top": 99})).unwrap();
        assert_eq!(pool_domain(&kind, "", &values).unwrap(), Some((1, 4095)));
        assert_eq!(pool_domain(&kind, "low", &values).unwrap(), Some((1, 100)));
        assert!(pool_domain(&kind, "low", &Values::new()).is_err());
        assert_eq!(pool_domain(&kind, "none", &values).unwrap(), None);
    }

    fn spans() -> impl proptest::strategy::Strategy<Value = Vec<(i64, i64)>> {
        use proptest::strategy::Strategy as _;
        proptest::collection::vec((0i64..200, 1i64..20), 0..12)
            .prop_map(|v| v.into_iter().map(|(l, n)| (l, l + n)).collect())
    }

    proptest! {
        #[test]
        fn a_chosen_span_is_free_and_inside(
            taken in spans(),
            size in 1u64..30,
            pick in 0usize..3,
        ) {
            let domain = (10, 150);
            let strategy = [Strategy::First, Strategy::Last, Strategy::BestFit][pick];
            match choose(domain, &taken, size, strategy, None) {
                Ok((lower, upper)) => {
                    prop_assert_eq!(upper - lower, size as i64);
                    prop_assert!(domain.0 <= lower && upper <= domain.1);
                    prop_assert!(taken.iter().all(|&(l, u)| u <= lower || upper <= l));
                }
                Err(NoSpan::Exhausted { largest, .. }) => {
                    let len = largest.map_or(0, |(l, u)| u - l);
                    prop_assert!(len < size as i64);
                }
                Err(other) => prop_assert!(false, "{:?}", other),
            }
        }

        #[test]
        fn free_blocks_and_taken_cover_the_domain(taken in spans()) {
            let domain = (10, 150);
            let free = free_blocks(domain, &taken);
            for n in domain.0..domain.1 {
                let is_free = free.iter().any(|&(l, u)| l <= n && n < u);
                let is_taken = taken.iter().any(|&(l, u)| l <= n && n < u);
                prop_assert!(is_free != is_taken);
            }
        }
    }
}
