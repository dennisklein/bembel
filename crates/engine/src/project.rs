//! Writes of record state with their projections: registry keys, unique
//! fields, graph ends, pool spans and pack rows. Commands and the join
//! write records only through this module.
//! See `design/primitives#constraints-the-engine-enforces`.
//!
//! Each constraint has three guards. On a branch this module is the first
//! guard: it checks the change against main and the overlay of the branch.
//! On main the database constraints guard the rows that it writes.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::field::{FieldType, Max};
use bembel_core::id::{FieldPath, ThingId, WordName};
use bembel_core::problem::{Code, Problem};
use bembel_core::value::canonical_text;
use bembel_core::word::Declaration;
use bembel_core::{Result, Values};
use bembel_rules::{CheckEnv, Usage};
use bembel_store::DbResultExt;
use bembel_store::state::{self, RecordRow};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::pack::{RecordChange, RecordState};
use crate::patch::{self, Fields};
use crate::primitives::{self, NoSpan, Span};
use crate::write::WriteCx;

/// Writes the new state of a record on the branch of the transaction and
/// keeps the projections in step. `row.seq` is the number of the event. A
/// change with `after: None` and a row with `deleted` writes a tombstone on
/// a branch.
pub async fn put_record(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    row: &RecordRow,
) -> Result<()> {
    let fields = patch::fields_of(cx.words, &change.kind.name);
    guard(cx, change, row.is_home, &fields).await?;
    state::put_record(cx.conn, row).await.db()?;
    project(cx, change, row.is_home, &fields).await?;
    if leaves_token_states(cx, change, row) {
        state::revoke_record_tokens(cx.conn, change.id.uuid())
            .await
            .db()?;
    }
    cx.touched.insert(change.id.ulid);
    Ok(())
}

/// True when a home record of main with a life cycle is not in a state of
/// [`NODE_TOKEN_STATES`] after the change, and the change can have moved
/// it there. Its record-bound tokens then stop in the same transaction.
/// See `design/access#node-tokens`.
///
/// [`NODE_TOKEN_STATES`]: bembel_core::access::NODE_TOKEN_STATES
fn leaves_token_states(cx: &WriteCx<'_>, change: &RecordChange<'_>, row: &RecordRow) -> bool {
    let has_life_cycle = matches!(
        &change.kind.declaration,
        Declaration::Kind(kind) if kind.life_cycle.is_some()
    );
    let usable = |state: Option<&str>| {
        state.is_some_and(|s| bembel_core::access::NODE_TOKEN_STATES.contains(&s))
    };
    let moved = change
        .before
        .is_none_or(|before| before.state != row.lc_state);
    cx.on_main() && row.is_home && has_life_cycle && moved && !usable(row.lc_state.as_deref())
}

/// Removes a record from the branch of the transaction at `seq`.
pub async fn remove_record(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    seq: i64,
) -> Result<()> {
    let (space, branch) = (cx.space.id, cx.branch.id);
    state::remove_record(cx.conn, space, branch, change.id.uuid(), seq)
        .await
        .db()?;
    let is_home = state::thing(cx.conn, change.id.uuid())
        .await
        .db()?
        .is_some_and(|t| t.home_space == space);
    let fields = patch::fields_of(cx.words, &change.kind.name);
    let removal = RecordChange {
        after: None,
        ..*change
    };
    project(cx, &removal, is_home, &fields).await?;
    cx.touched.insert(change.id.ulid);
    Ok(())
}

/// The first phase of a join write: a record of main gives up its keys,
/// unique values, edge ends, spans and pack rows. The record row stays; the
/// second phase writes the merged state with `before: None`. The spans of
/// integer pools keep their size in the join state of `cx`.
pub(crate) async fn release(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    is_home: bool,
) -> Result<()> {
    let fields: Fields = cx
        .words
        .all_fields_of(&change.kind.name)
        .into_iter()
        .map(|(path, def)| (path, def.clone()))
        .collect();
    let holder = change.id.uuid();
    for link in pool_links(&fields) {
        let name = link.name.clone().unwrap_or_default();
        let (space, branch) = (cx.space.id, cx.branch.id);
        let spans = primitives::holder_spans(cx.conn, space, branch, holder, &name).await?;
        if let Some(join) = cx.join.as_mut() {
            for span in spans {
                join.parked
                    .insert((holder, span.pool, name.clone()), span.len());
            }
        }
    }
    let removal = RecordChange {
        after: None,
        ..*change
    };
    project(cx, &removal, is_home, &fields).await
}

async fn project(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    is_home: bool,
    fields: &Fields,
) -> Result<()> {
    project_keys(cx, change, is_home, fields).await?;
    project_unique(cx, change, fields).await?;
    project_edges(cx, change).await?;
    project_pools(cx, change, fields).await?;
    project_packs(cx, change).await
}

async fn project_packs(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
    for pack in packs {
        pack.project(cx, change).await?;
    }
    Ok(())
}

fn values_of(state: Option<&RecordState>) -> Option<&Values> {
    state.map(|s| &s.values)
}

/// True when the field has another value after the change.
fn changed(change: &RecordChange<'_>, path: &FieldPath) -> bool {
    let before = values_of(change.before).and_then(|v| v.get(path));
    let after = values_of(change.after).and_then(|v| v.get(path));
    before != after
}

/// The first guard on a branch, and the edge limits above 1 on main.
async fn guard(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    is_home: bool,
    fields: &Fields,
) -> Result<()> {
    let Some(after) = change.after else {
        return Ok(());
    };
    let thing = change.id.uuid();
    if cx.actor.is_agent() && cx.command.is_some() {
        check_group_filters(cx, change, fields)?;
    }
    if !cx.on_main() {
        for (path, def) in fields {
            let Some(value) = after.values.get(path) else {
                continue;
            };
            if !changed(change, path) {
                continue;
            }
            if let Some(key) = def.key.as_deref().filter(|_| is_home) {
                check_key(cx, key, path, value, thing).await?;
            }
            if def.unique.is_some() {
                check_unique(cx, path, value, thing).await?;
            }
        }
    }
    if let Some(ends) = primitives::edge_ends(&change.kind.declaration) {
        for end in ends.iter() {
            let Max::N(max) = end.1 else {
                continue;
            };
            if cx.on_main() && max == 1 {
                // The unique index of `edge_end` guards it.
                continue;
            }
            let Some(endpoint) = after
                .values
                .get(&end.0)
                .and_then(Value::as_str)
                .and_then(|t| t.parse::<ThingId>().ok())
            else {
                continue;
            };
            if !changed(change, &end.0) {
                continue;
            }
            let count = primitives::edge_count(cx, &ends.counted(end), &endpoint, thing).await?;
            if count >= max {
                return Err(Problem::new(Code::GraphEndFull)
                    .detail(format!("{endpoint} takes at most {max} edges of this kind"))
                    .with("endpoint", endpoint.to_string()));
            }
        }
    }
    Ok(())
}

/// Checks the filters of computed groups that an agent writes as an
/// agent: a filter cannot name a `sensitive` or `secret-ref` field. The
/// members of a group show to all readers, so a filter of an agent would
/// show which records match a sensitive value.
fn check_group_filters(cx: &WriteCx<'_>, change: &RecordChange<'_>, fields: &Fields) -> Result<()> {
    let Some(after) = change.after else {
        return Ok(());
    };
    for (path, def) in fields {
        let Some(member) = def.members.as_ref().filter(|_| def.ty == FieldType::Text) else {
            continue;
        };
        let Some(filter) = after.values.get(path).and_then(Value::as_str) else {
            continue;
        };
        if !changed(change, path) {
            continue;
        }
        let (uses, params) = (BTreeMap::new(), BTreeMap::new());
        let env = CheckEnv {
            words: &*cx.words,
            on: member,
            usage: Usage::Filter,
            uses: &uses,
            params: &params,
            agent: true,
        };
        cx.engine
            .rules
            .check(filter, &env)
            .map_err(|e| Problem::from(e).with("field", path.to_string()))?;
    }
    Ok(())
}

fn key_taken(what: &str, value: &str) -> Problem {
    Problem::new(Code::KeyTaken).detail(format!("the {what} {value:?} exists"))
}

/// A landscape key on a branch: no active key of another thing that the
/// branch does not change, no key of another thing that the branch
/// proposes, no other record of the branch with the value.
async fn check_key(
    cx: &mut WriteCx<'_>,
    key: &str,
    path: &FieldPath,
    value: &Value,
    thing: Uuid,
) -> Result<()> {
    let text = canonical_text(value);
    let taken: Option<Uuid> = sqlx::query_scalar(
        "SELECT k.thing FROM thing_key k JOIN thing t ON t.ulid = k.thing \
         WHERE k.name = $1 AND k.value = $2 AND k.thing <> $3 AND (t.branch = $4 \
           OR (k.active AND NOT EXISTS (SELECT 1 FROM record r WHERE r.space = $5 \
             AND r.branch = $4 AND r.thing = k.thing AND r.is_home))) \
         UNION ALL \
         SELECT r.thing FROM record r WHERE r.space = $5 AND r.branch = $4 AND NOT r.deleted \
           AND r.thing <> $3 AND r.vals @> $6 \
         LIMIT 1",
    )
    .bind(key)
    .bind(&text)
    .bind(thing)
    .bind(cx.branch.id)
    .bind(cx.space.id)
    .bind(json!({path.to_string(): value}))
    .fetch_optional(&mut *cx.conn)
    .await
    .db()?;
    match taken {
        Some(_) => Err(key_taken(&format!("key {key}"), &text).with("key", key)),
        None => Ok(()),
    }
}

/// A `unique: space` value on a branch: no main value of another thing
/// that the branch does not change, no other record of the branch.
async fn check_unique(
    cx: &mut WriteCx<'_>,
    path: &FieldPath,
    value: &Value,
    thing: Uuid,
) -> Result<()> {
    let text = canonical_text(value);
    let taken: Option<Uuid> = sqlx::query_scalar(
        "SELECT u.thing FROM record_unique u WHERE u.space = $1 AND u.field = $2 \
           AND u.value = $3 AND u.thing <> $4 AND NOT EXISTS ( \
             SELECT 1 FROM record r WHERE r.space = $1 AND r.branch = $5 AND r.thing = u.thing) \
         UNION ALL \
         SELECT r.thing FROM record r WHERE r.space = $1 AND r.branch = $5 AND NOT r.deleted \
           AND r.thing <> $4 AND r.vals @> $6 \
         LIMIT 1",
    )
    .bind(cx.space.id)
    .bind(path.to_string())
    .bind(&text)
    .bind(thing)
    .bind(cx.branch.id)
    .bind(json!({path.to_string(): value}))
    .fetch_optional(&mut *cx.conn)
    .await
    .db()?;
    match taken {
        Some(_) => {
            Err(key_taken(&format!("value of {path}"), &text).with("field", path.to_string()))
        }
        None => Ok(()),
    }
}

/// The keys of a record: key name to canonical value.
fn keys_of(fields: &Fields, values: Option<&Values>) -> BTreeMap<String, String> {
    let Some(values) = values else {
        return BTreeMap::new();
    };
    fields
        .iter()
        .filter_map(|(path, def)| {
            let key = def.key.as_ref()?;
            Some((key.clone(), canonical_text(values.get(path)?)))
        })
        .collect()
}

/// `thing_key`: active rows on main; inactive rows for the things that a
/// branch proposes. Other branches write no keys.
async fn project_keys(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    is_home: bool,
    fields: &Fields,
) -> Result<()> {
    if !is_home || !fields.values().any(|d| d.key.is_some()) {
        return Ok(());
    }
    let thing = change.id.uuid();
    let on_main = cx.on_main();
    if !on_main {
        let row = state::thing(cx.conn, thing).await.db()?;
        if row.and_then(|t| t.branch) != Some(cx.branch.id) {
            return Ok(());
        }
    }
    if change.after.is_none() {
        let sql = if on_main {
            "UPDATE thing_key SET active = false WHERE thing = $1"
        } else {
            "DELETE FROM thing_key WHERE thing = $1"
        };
        sqlx::query(sql)
            .bind(thing)
            .execute(&mut *cx.conn)
            .await
            .db()?;
        return Ok(());
    }
    let keys = keys_of(fields, values_of(change.after));
    let names: Vec<&String> = keys.keys().collect();
    sqlx::query("DELETE FROM thing_key WHERE thing = $1 AND NOT (name = ANY($2))")
        .bind(thing)
        .bind(&names)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    for (name, value) in &keys {
        sqlx::query(
            "INSERT INTO thing_key (thing, name, value, active) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (thing, name) DO UPDATE SET value = EXCLUDED.value, \
             active = EXCLUDED.active",
        )
        .bind(thing)
        .bind(name)
        .bind(value)
        .bind(on_main)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    }
    Ok(())
}

/// `record_unique`: the main values of `unique: space` fields.
async fn project_unique(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    fields: &Fields,
) -> Result<()> {
    if !cx.on_main() {
        return Ok(());
    }
    let (space, thing) = (cx.space.id, change.id.uuid());
    if change.after.is_none() {
        sqlx::query("DELETE FROM record_unique WHERE space = $1 AND thing = $2")
            .bind(space)
            .bind(thing)
            .execute(&mut *cx.conn)
            .await
            .db()?;
        return Ok(());
    }
    for path in fields
        .iter()
        .filter(|(_, d)| d.unique.is_some())
        .map(|(p, _)| p)
    {
        if !changed(change, path) {
            continue;
        }
        match values_of(change.after).and_then(|v| v.get(path)) {
            Some(value) => {
                sqlx::query(
                    "INSERT INTO record_unique (space, field, value, thing) VALUES ($1, $2, $3, $4) \
                     ON CONFLICT (space, field, thing) DO UPDATE SET value = EXCLUDED.value",
                )
                .bind(space)
                .bind(path.to_string())
                .bind(canonical_text(value))
                .bind(thing)
                .execute(&mut *cx.conn)
                .await
                .db()?;
            }
            None => {
                sqlx::query(
                    "DELETE FROM record_unique WHERE space = $1 AND field = $2 AND thing = $3",
                )
                .bind(space)
                .bind(path.to_string())
                .bind(thing)
                .execute(&mut *cx.conn)
                .await
                .db()?;
            }
        }
    }
    Ok(())
}

/// `edge_end`: the main rows of edge ends with the limit 1.
async fn project_edges(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    if !cx.on_main() {
        return Ok(());
    }
    let Some(ends) = primitives::edge_ends(&change.kind.declaration) else {
        return Ok(());
    };
    let singles: Vec<FieldPath> = ends
        .iter()
        .filter(|e| e.1 == Max::N(1))
        .map(|e| e.0.clone())
        .collect();
    if singles.is_empty() {
        return Ok(());
    }
    let endpoints = |state: Option<&RecordState>| -> BTreeSet<Uuid> {
        singles
            .iter()
            .filter_map(|p| values_of(state)?.get(p)?.as_str()?.parse::<ThingId>().ok())
            .map(|id| id.uuid())
            .collect()
    };
    let (before, after) = (endpoints(change.before), endpoints(change.after));
    if before == after && change.before.is_some() == change.after.is_some() {
        return Ok(());
    }
    let (space, main, edge) = (cx.space.id, cx.main, change.id.uuid());
    sqlx::query("DELETE FROM edge_end WHERE space = $1 AND branch = $2 AND edge = $3")
        .bind(space)
        .bind(main)
        .bind(edge)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    let kind = change.kind.name.to_string();
    for endpoint in after {
        sqlx::query(
            "INSERT INTO edge_end (space, branch, on_main, edge_kind, endpoint, edge) \
             VALUES ($1, $2, true, $3, $4, $5)",
        )
        .bind(space)
        .bind(main)
        .bind(&kind)
        .bind(endpoint)
        .bind(edge)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    }
    Ok(())
}

/// The pool and the first number of an integer pool field.
fn pool_value(state: Option<&RecordState>, link: &primitives::PoolLink) -> Option<(ThingId, i64)> {
    let values = values_of(state)?;
    let pool = values.get(&link.pool_ref)?.as_str()?.parse().ok()?;
    Some((pool, values.get(&link.field)?.as_i64()?))
}

/// `pool_span`: the spans of the integer pool fields of a holder. The record
/// value is the first number; a span keeps its size when it moves.
async fn project_pools(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    fields: &Fields,
) -> Result<()> {
    let holder = change.id.uuid();
    for link in pool_links(fields) {
        let name = link.name.clone().unwrap_or_default();
        let after = pool_value(change.after, &link);
        if let Some((pool, _)) = &after
            && pack_pool(cx, pool).await?
        {
            // A pack projects the spans of its own pools.
            continue;
        }
        let (space, branch) = (cx.space.id, cx.branch.id);
        let current = primitives::holder_spans(cx.conn, space, branch, holder, &name).await?;
        let size = match &after {
            Some((pool, lower)) => {
                let pool = pool.uuid();
                let brought = brought_size(cx, holder, pool, &name, *lower).await?;
                if let [span] = current.as_slice()
                    && span.pool == pool
                    && span.lower == *lower
                    && brought.is_none_or(|size| size == span.len())
                {
                    continue;
                }
                let had = current.iter().find(|s| s.pool == pool).map(Span::len);
                let parked = cx
                    .join
                    .as_ref()
                    .and_then(|j| j.parked.get(&(holder, pool, name.clone())).copied());
                match brought.or(had).or(parked) {
                    Some(size) => size,
                    None => known_size(cx, holder, pool, &name).await?,
                }
            }
            None if current.is_empty() => continue,
            None => 0,
        };
        let pools: BTreeSet<Uuid> = current.iter().map(|s| s.pool).collect();
        for pool in pools {
            primitives::remove_spans(cx, pool, &name, holder).await?;
        }
        let Some((pool, lower)) = after else {
            continue;
        };
        let upper = lower.saturating_add(size);
        check_domain(cx, &pool, &name, lower, upper).await?;
        if !cx.on_main() {
            check_free(cx, pool.uuid(), &name, lower, upper, holder).await?;
        }
        let span = Span {
            pool: pool.uuid(),
            name,
            lower,
            upper,
            holder: Some(holder),
            hold: None,
        };
        primitives::put_span(cx, &span).await?;
    }
    Ok(())
}

/// The integer pool fields of a kind.
fn pool_links(fields: &Fields) -> Vec<primitives::PoolLink> {
    fields
        .iter()
        .filter(|(_, d)| d.ty == FieldType::Integer)
        .filter_map(|(path, def)| primitives::pool_link(path, def))
        .collect()
}

/// In a join: the size of the span of the holder that the joining branch
/// holds at `lower`. The branch can allocate a span of another size.
async fn brought_size(
    cx: &mut WriteCx<'_>,
    holder: Uuid,
    pool: Uuid,
    name: &str,
    lower: i64,
) -> Result<Option<i64>> {
    let Some(branch) = cx.join.as_ref().map(|j| j.branch) else {
        return Ok(None);
    };
    sqlx::query_scalar(
        "SELECT upper(span) - lower(span) FROM pool_span \
         WHERE space = $1 AND branch = $2 AND NOT on_main AND holder = $3 AND pool = $4 \
           AND pool_name = $5 AND lower(span) = $6 AND NOT deleted \
         LIMIT 1",
    )
    .bind(cx.space.id)
    .bind(branch)
    .bind(holder)
    .bind(pool)
    .bind(name)
    .bind(lower)
    .fetch_optional(&mut *cx.conn)
    .await
    .db()
}

/// The size of a span that a holder takes for the first time on this
/// branch: the size of its main span, else 1.
async fn known_size(cx: &mut WriteCx<'_>, holder: Uuid, pool: Uuid, name: &str) -> Result<i64> {
    let size: Option<i64> = sqlx::query_scalar(
        "SELECT upper(span) - lower(span) FROM pool_span \
         WHERE space = $1 AND branch = $2 AND on_main AND holder = $3 AND pool = $4 \
           AND pool_name = $5 AND NOT deleted \
         LIMIT 1",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(holder)
    .bind(pool)
    .bind(name)
    .fetch_optional(&mut *cx.conn)
    .await
    .db()?;
    Ok(size.unwrap_or(1))
}

/// The span lies inside the domain of the pool that its kind declares.
async fn check_domain(
    cx: &mut WriteCx<'_>,
    pool: &ThingId,
    name: &str,
    lower: i64,
    upper: i64,
) -> Result<()> {
    let (values, kind) = pool_thing(cx, pool).await?;
    let fail = |message: String| Problem::validation("/pool", message);
    let Some(Declaration::Kind(decl)) = cx.words.get(&kind).map(|w| &w.declaration) else {
        return Err(fail(format!("{pool} is no pool")));
    };
    let Some(domain) = primitives::pool_domain(decl, name, &values)? else {
        return Err(fail(format!("{pool} has no pool {name:?}")));
    };
    if lower < domain.0 || upper > domain.1 {
        let span = primitives::span_value(lower, upper);
        return Err(fail(format!(
            "the span {span} is not inside the pool {pool}"
        )));
    }
    Ok(())
}

/// True when a pack of the space owns the kind of the pool thing. A pack
/// defines the pools of its kinds in code.
async fn pack_pool(cx: &mut WriteCx<'_>, pool: &ThingId) -> Result<bool> {
    let kind = state::thing(cx.conn, pool.uuid())
        .await
        .db()?
        .and_then(|t| t.kind.parse::<WordName>().ok());
    Ok(kind.is_some_and(|k| is_pack_kind(cx, &k)))
}

/// True when a pack of the space owns the kind: the pack team owns it.
pub(crate) fn is_pack_kind(cx: &WriteCx<'_>, kind: &WordName) -> bool {
    cx.engine
        .packs
        .of_space(&cx.space.packs)
        .any(|p| p.team() == kind.team)
}

/// The values and the kind of a pool thing of this space, as the branch
/// sees it.
pub(crate) async fn pool_thing(cx: &mut WriteCx<'_>, pool: &ThingId) -> Result<(Values, WordName)> {
    let unknown = || Problem::new(Code::RefUnknown).detail(format!("no pool thing {pool}"));
    let thing = state::thing(cx.conn, pool.uuid())
        .await
        .db()?
        .filter(|t| t.home_space == cx.space.id)
        .ok_or_else(unknown)?;
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let row = state::record_on_branch(cx.conn, space, branch, main, pool.uuid())
        .await
        .db()?
        .filter(|r| !r.deleted)
        .ok_or_else(unknown)?;
    let kind = thing.kind.parse().map_err(|_| unknown())?;
    Ok((RecordState::of_row(&row)?.values, kind))
}

/// The active holds of a branch and of its change set. Their spans belong
/// to the branch.
pub(crate) async fn own_holds(cx: &mut WriteCx<'_>) -> Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM hold WHERE state = 'active' \
           AND (branch = $1 OR ($2::uuid IS NOT NULL AND change_set = $2))",
    )
    .bind(cx.branch.id)
    .bind(cx.branch.change_set)
    .fetch_all(&mut *cx.conn)
    .await
    .db()
}

/// A span of a holder on a branch overlaps no span of another holder and
/// no hold of another branch.
async fn check_free(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    name: &str,
    lower: i64,
    upper: i64,
    holder: Uuid,
) -> Result<()> {
    let own = own_holds(cx).await?;
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let taken = primitives::taken_spans(cx.conn, space, branch, main, pool, name).await?;
    let blocked = taken.iter().any(|s| {
        s.holder != Some(holder)
            && !s.hold.is_some_and(|h| own.contains(&h))
            && s.overlaps(lower, upper)
    });
    if blocked {
        let pool = format!("{pool}#{name}");
        return Err(primitives::no_span_problem(NoSpan::Overlap, &pool, "/pool"));
    }
    Ok(())
}
