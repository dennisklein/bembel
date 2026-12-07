//! `pool.allocate` and `pool.release`. See `design/primitives#pool` and
//! `design/branch-and-join#holds`.
//!
//! The holder keeps the first number of an integer span in its field with
//! `pool`. On a branch each new span is also a branch hold on main at once,
//! so other branches skip it. A span inside a change set hold uses that
//! hold.

use bembel_core::branch::HoldState;
use bembel_core::command::{PoolAllocate, PoolRelease, Strategy};
use bembel_core::event::EventType;
use bembel_core::field::FieldType;
use bembel_core::id::{FieldPath, HoldId, WordName};
use bembel_core::problem::{Code, Problem};
use bembel_core::time::{SignedDuration, parse_iso_duration};
use bembel_core::{Result, Values};
use bembel_store::{DbResultExt, state};
use serde_json::{Value, json};

use super::{Batch, Current, check_refs, load, store};
use crate::holds::{self, Choice, HoldRow, NewHold, PoolTarget};
use crate::patch::{self, Edit, Fields};
use crate::primitives::{self, PoolLink, Span};
use crate::write::WriteCx;

/// The fields of the holder that can hold a span of the pool.
fn links(fields: &Fields, pool: &PoolTarget) -> Vec<PoolLink> {
    fields
        .iter()
        .filter(|(_, def)| pool.pack || def.ty == FieldType::Integer)
        .filter_map(|(path, def)| primitives::pool_link(path, def))
        .filter(|link| link.names(&pool.name, pool.pack))
        .filter(|link| {
            fields
                .get(&link.pool_ref)
                .is_some_and(|d| d.target.as_ref().is_none_or(|t| t.name == pool.kind))
        })
        .collect()
}

fn points_to(values: &Values, link: &PoolLink, pool: &PoolTarget) -> bool {
    names_pool(values, &link.pool_ref, pool)
}

fn names_pool(values: &Values, pool_ref: &FieldPath, pool: &PoolTarget) -> bool {
    values.get(pool_ref).and_then(Value::as_str) == Some(pool.id.to_string().as_str())
}

/// The field of the holder that takes the span, and the `ref` field of the
/// pool thing when the holder has one.
struct HolderField {
    field: FieldPath,
    pool_ref: Option<FieldPath>,
}

impl From<PoolLink> for HolderField {
    fn from(link: PoolLink) -> Self {
        Self {
            field: link.field,
            pool_ref: Some(link.pool_ref),
        }
    }
}

/// The field that a pack names for the spans of its pool in a holder kind.
fn pack_field(cx: &WriteCx<'_>, pool: &PoolTarget, holder: &WordName) -> Option<HolderField> {
    if !pool.pack {
        return None;
    }
    cx.engine
        .packs
        .of_space(&cx.space.packs)
        .find_map(|pack| pack.span_field(&pool.kind, holder))
        .map(|(field, pool_ref)| HolderField { field, pool_ref })
}

/// The field for a new span: the field whose pool reference names the
/// pool, else a field without a pool reference, else the first.
fn link_for_allocate(
    fields: &Fields,
    values: &Values,
    pool: &PoolTarget,
    pointer: &str,
) -> Result<PoolLink> {
    let links = links(fields, pool);
    links
        .iter()
        .find(|l| points_to(values, l, pool))
        .or_else(|| links.iter().find(|l| !values.contains_key(&l.pool_ref)))
        .or(links.first())
        .cloned()
        .ok_or_else(|| {
            Problem::validation(
                format!("{pointer}/holder"),
                format!("the holder has no field for the pool {}", pool.text()),
            )
        })
}

/// The spans of the holder in the pools of a name, as the branch sees them:
/// the rows of the branch, else the rows of main.
async fn holder_spans(cx: &mut WriteCx<'_>, holder: &Current, name: &str) -> Result<Vec<Span>> {
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let own = primitives::holder_spans(cx.conn, space, branch, holder.id.uuid(), name).await?;
    if !own.is_empty() || cx.on_main() {
        return Ok(own);
    }
    primitives::holder_spans(cx.conn, space, main, holder.id.uuid(), name).await
}

/// Frees the spans that the holder has in the pools of the name on this
/// branch: the rows and their branch holds. A grace turns the holds into
/// grace holds of main instead.
async fn free_branch_spans(
    cx: &mut WriteCx<'_>,
    holder: &Current,
    name: &str,
    grace: Option<bembel_core::Timestamp>,
) -> Result<()> {
    let (space, branch) = (cx.space.id, cx.branch.id);
    let own = primitives::holder_spans(cx.conn, space, branch, holder.id.uuid(), name).await?;
    for span in own {
        primitives::remove_spans(cx, span.pool, name, holder.id.uuid()).await?;
        if cx.on_main() {
            continue;
        }
        let value = primitives::span_value(span.lower, span.upper);
        for row in holds::branch_holds_at(cx, span.pool, name, &value).await? {
            match grace {
                Some(until) => holds::to_grace(cx, &row, until, holder.id.uuid()).await?,
                None => {
                    holds::end_hold(cx, &row, HoldState::Released).await?;
                }
            }
        }
    }
    Ok(())
}

/// The change set hold that an allocation names: an active hold of the
/// change set of the branch, for the same pool.
async fn named_hold(
    cx: &mut WriteCx<'_>,
    hold: HoldId,
    pool: &PoolTarget,
    pointer: &str,
) -> Result<HoldRow> {
    let at = format!("{pointer}/hold");
    let row = holds::hold_row(cx.conn, hold.uuid())
        .await?
        .filter(|r| r.space == cx.space.id)
        .ok_or_else(|| Problem::validation(&at, format!("no hold {hold} in this space")))?;
    let fail = |message: &str| Err(Problem::validation(&at, message.to_owned()));
    if cx.on_main() {
        return fail("a change set hold serves the branches of its change set");
    }
    if row.change_set.is_none() || row.change_set != cx.branch.change_set {
        return fail("the hold is not a hold of the change set of this branch");
    }
    if row.pool != pool.id.uuid() || row.pool_name != pool.name {
        return fail("the hold is a hold of another pool");
    }
    if row.is_expired(cx.engine.clock.now()) {
        return Err(Problem::new(Code::HoldExpired).detail(format!("the hold {hold} expired")));
    }
    if row.state != HoldState::Active.as_str() {
        return fail("the hold is not active");
    }
    Ok(row)
}

/// True when main has the pool thing. A pool that is new on the branch
/// gets no branch hold: no other branch sees it, and main has no pool to
/// hold a span of.
async fn on_main(cx: &mut WriteCx<'_>, pool: &PoolTarget) -> Result<bool> {
    let row = state::record(cx.conn, cx.space.id, cx.main, pool.id.uuid())
        .await
        .db()?;
    Ok(row.is_some_and(|r| !r.deleted))
}

/// `pool.allocate`: the server chooses the span.
pub(super) async fn allocate(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &PoolAllocate,
) -> Result<()> {
    let pool_id = run.resolve(&c.pool.thing, &format!("{pointer}/pool"))?;
    let holder_at = format!("{pointer}/holder");
    let holder = load(cx, &run.resolve(&c.holder, &holder_at)?, &holder_at).await?;
    patch::check_expect_seq(holder.row.seq, c.expect_seq)?;
    run.allow_kind(&holder.kind.name)?;
    let pool = holds::pool_target(cx, &pool_id, &c.pool.name).await?;
    let fields = patch::fields_of(cx.words, &holder.kind.name);
    let link: HolderField = match link_for_allocate(&fields, &holder.state.values, &pool, pointer) {
        Ok(link) => link.into(),
        Err(problem) => pack_field(cx, &pool, &holder.kind.name).ok_or(problem)?,
    };
    let hold = match c.hold {
        Some(hold) => Some(named_hold(cx, hold, &pool, pointer).await?),
        None => None,
    };
    if !pool.pack {
        free_branch_spans(cx, &holder, &pool.name, None).await?;
    }
    let strategy = c.strategy.unwrap_or(if c.span.is_some() {
        Strategy::Exact
    } else {
        Strategy::First
    });
    let choice = Choice {
        size: c.size.as_ref(),
        span: c.span.as_ref(),
        strategy,
        hold: hold.as_ref(),
        pointer,
    };
    let chosen = holds::choose_span(cx, &pool, &choice).await?;
    let mut hold_id = hold.as_ref().map(|h| HoldId::from_uuid(h.id));
    if !cx.on_main() && hold.is_none() && on_main(cx, &pool).await? {
        let new = NewHold {
            pool: &pool.id,
            pool_kind: &pool.kind,
            name: &pool.name,
            span: chosen.span.clone(),
            int_span: chosen.int_span,
            change_set: None,
            branch: Some(cx.branch.id),
            expires_at: None,
            holder: None,
        };
        hold_id = Some(holds::insert_hold(cx, &new).await?.id);
    }
    let value = match chosen.int_span {
        Some((lower, _)) => json!(lower),
        None => chosen.span.clone(),
    };
    let mut set = Values::new();
    set.insert(link.field.clone(), value);
    if let Some(pool_ref) = &link.pool_ref {
        set.insert(pool_ref.clone(), json!(pool.id.to_string()));
    }
    let set = patch::check_set(cx.words, &fields, &set, pointer)?;
    let after = patch::apply(&holder.state, &Edit::set(&set), &fields, pointer)?;
    check_refs(cx, &fields, &set, pointer).await?;
    if let Some((lower, upper)) = chosen.int_span {
        // The span keeps its size; the projection of the record sees it.
        let span = Span {
            pool: pool.id.uuid(),
            name: pool.name.clone(),
            lower,
            upper,
            holder: Some(holder.id.uuid()),
            hold: None,
        };
        primitives::put_span(cx, &span).await?;
    }
    let payload = json!({
        "pool": pool.text(),
        "holder": holder.id,
        "span": chosen.span,
        "strategy": strategy,
        "hold": hold_id,
        "set": set,
    });
    let seq = cx
        .emit(EventType::PoolAllocated, Some(&holder.id), None, payload)
        .await?;
    store(
        cx,
        &holder.id,
        &holder.kind,
        holder.is_home,
        Some(&holder.state),
        &after,
        seq,
    )
    .await
}

/// True when the main record of the holder has the value of the field that
/// the branch releases: the span is a span of main.
async fn held_on_main(
    cx: &mut WriteCx<'_>,
    holder: &Current,
    link: &HolderField,
    pool: &PoolTarget,
) -> Result<bool> {
    let row = state::record(cx.conn, cx.space.id, cx.main, holder.id.uuid())
        .await
        .db()?
        .filter(|r| !r.deleted);
    let Some(row) = row else {
        return Ok(false);
    };
    let main: Values = serde_json::from_value(row.vals).map_err(Problem::internal)?;
    let same = main.contains_key(&link.field)
        && main.get(&link.field) == holder.state.values.get(&link.field);
    let named = link
        .pool_ref
        .as_ref()
        .is_none_or(|r| names_pool(&main, r, pool));
    Ok(same && named)
}

/// `pool.release`: the holder gives its span back. A `grace` keeps the span
/// as a hold of main for that time. A holder that its pack keeps during the
/// grace (an address) takes the values of the grace and keeps its span; the
/// reaper retires it when the grace ends. On a branch, the grace of a span
/// of main waits in a hold of the branch for the join.
pub(super) async fn release(
    cx: &mut WriteCx<'_>,
    run: &Batch,
    pointer: &str,
    c: &PoolRelease,
) -> Result<()> {
    let pool_id = run.resolve(&c.pool.thing, &format!("{pointer}/pool"))?;
    let holder_at = format!("{pointer}/holder");
    let holder = load(cx, &run.resolve(&c.holder, &holder_at)?, &holder_at).await?;
    run.allow_kind(&holder.kind.name)?;
    let pool = holds::pool_target(cx, &pool_id, &c.pool.name).await?;
    let fields = patch::fields_of(cx.words, &holder.kind.name);
    let values = &holder.state.values;
    let by_property = links(&fields, &pool)
        .into_iter()
        .find(|l| points_to(values, l, &pool) && values.contains_key(&l.field))
        .map(HolderField::from);
    let by_pack = || {
        pack_field(cx, &pool, &holder.kind.name).filter(|f| {
            values.contains_key(&f.field)
                && f.pool_ref
                    .as_ref()
                    .is_none_or(|r| names_pool(values, r, &pool))
        })
    };
    let Some(link) = by_property.or_else(by_pack) else {
        return Err(Problem::validation(
            format!("{pointer}/holder"),
            format!("the holder has no span of the pool {}", pool.text()),
        ));
    };
    let keep = if pool.pack {
        holds::grace_keep(cx, &pool.kind, &holder.kind.name)
    } else {
        None
    };
    if let Some(keep) = &keep
        && keep
            .set
            .iter()
            .all(|(path, value)| values.get(path) == Some(value))
    {
        return Err(Problem::validation(
            format!("{pointer}/holder"),
            format!(
                "the holder released its span of the pool {} and waits for the end of the grace",
                pool.text()
            ),
        ));
    }
    let delta = match &c.grace {
        Some(text) => Some(
            parse_iso_duration(text)
                .filter(|d| *d > SignedDuration::ZERO && *d <= holds::MAX_LIFE)
                .ok_or_else(|| {
                    Problem::validation(
                        format!("{pointer}/grace"),
                        "a grace is an ISO 8601 duration such as P7D, at most P90D",
                    )
                })?,
        ),
        None => keep.as_ref().map(|k| k.default),
    };
    let grace = delta.map(|d| cx.engine.clock.now() + d);
    let span_value = if pool.pack {
        values.get(&link.field).cloned().unwrap_or(Value::Null)
    } else {
        let spans: Vec<Span> = holder_spans(cx, &holder, &pool.name)
            .await?
            .into_iter()
            .filter(|s| s.pool == pool.id.uuid())
            .collect();
        match spans.as_slice() {
            [one] => primitives::span_value(one.lower, one.upper),
            _ => values.get(&link.field).cloned().unwrap_or(Value::Null),
        }
    };
    let main_span = cx
        .on_main()
        .then(|| primitives::parse_span(&span_value))
        .flatten();
    if let (Some(keep), Some(until)) = (&keep, grace) {
        let set = patch::check_set(cx.words, &fields, &keep.set, pointer)?;
        let after = patch::apply(&holder.state, &Edit::set(&set), &fields, pointer)?;
        let payload = json!({
            "pool": pool.text(),
            "holder": holder.id,
            "span": span_value,
            "grace_until": until,
            "set": set,
        });
        let seq = cx
            .emit(EventType::PoolReleased, Some(&holder.id), None, payload)
            .await?;
        store(
            cx,
            &holder.id,
            &holder.kind,
            holder.is_home,
            Some(&holder.state),
            &after,
            seq,
        )
        .await?;
        let new = NewHold {
            pool: &pool.id,
            pool_kind: &pool.kind,
            name: &pool.name,
            span: span_value,
            int_span: None,
            change_set: None,
            branch: Some(cx.branch.id),
            expires_at: Some(until),
            holder: Some(holder.id.uuid()),
        };
        holds::insert_grace(cx, &new).await?;
        return Ok(());
    }
    let pending = match grace {
        Some(until) if !cx.on_main() && held_on_main(cx, &holder, &link, &pool).await? => {
            Some(until)
        }
        _ => None,
    };
    if !pool.pack {
        free_branch_spans(cx, &holder, &pool.name, grace).await?;
    }
    let unset = [link.field.clone()];
    let edit = Edit {
        set: &Values::new(),
        unset: &unset,
        estimate: &[],
        final_: &[],
        sketch: None,
    };
    let after = patch::apply(&holder.state, &edit, &fields, pointer)?;
    let payload = json!({
        "pool": pool.text(),
        "holder": holder.id,
        "span": span_value,
        "grace_until": grace,
        "unset": unset,
    });
    let seq = cx
        .emit(EventType::PoolReleased, Some(&holder.id), None, payload)
        .await?;
    store(
        cx,
        &holder.id,
        &holder.kind,
        holder.is_home,
        Some(&holder.state),
        &after,
        seq,
    )
    .await?;
    if let (true, Some(until)) = (cx.on_main(), grace) {
        let new = NewHold {
            pool: &pool.id,
            pool_kind: &pool.kind,
            name: &pool.name,
            span: span_value,
            int_span: if pool.pack { None } else { main_span },
            change_set: None,
            branch: Some(cx.main),
            expires_at: Some(until),
            holder: Some(holder.id.uuid()),
        };
        holds::insert_hold(cx, &new).await?;
    } else if let Some(until) = pending {
        // The join gives the span of main to this hold.
        let new = NewHold {
            pool: &pool.id,
            pool_kind: &pool.kind,
            name: &pool.name,
            span: span_value,
            int_span: None,
            change_set: None,
            branch: Some(cx.branch.id),
            expires_at: Some(until),
            holder: Some(holder.id.uuid()),
        };
        holds::insert_grace(cx, &new).await?;
    }
    Ok(())
}
