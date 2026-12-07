//! Holds: a reserved span of a pool on main. See
//! `design/branch-and-join#holds`.
//!
//! A branch hold comes from each `pool.allocate` on a branch. A change set
//! hold comes from `holds.create`. A grace hold of the main branch keeps a
//! span that `pool.release` gives back with `grace`. The span of an integer
//! pool is a row of `pool_span` with `hold` set; a pack writes the rows of
//! its own pools.
//!
//! A grace hold names its holder. A holder that its pack keeps during the
//! grace (an address stays `deprecated`) keeps its span rows, and the
//! reaper retires it when the grace ends. A release on a branch makes a
//! branch hold with `expires_at` that waits for the join.

use bembel_core::branch::{Hold, HoldState};
use bembel_core::command::{PoolSize, Strategy};
use bembel_core::dto::commands::{HoldCreate, HoldExtend, HoldsQuery};
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, ChangeSetId, HoldId, PoolRef, ThingId, ThingRef, Ulid, WordName};
use bembel_core::page::{Page, PageParams};
use bembel_core::problem::{Code, Problem};
use bembel_core::time::{SignedDuration, days};
use bembel_core::{Actor, BranchSel, Permission, Result, SpaceName, Timestamp, Values, limits};
use bembel_store::{Conn, DbResultExt, state};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::commands::outbox;
use crate::engine::Engine;
use crate::pack::{GraceKeep, HoldChange, PoolRequest};
use crate::primitives::{self, Span};
use crate::project::{self, is_pack_kind};
use crate::query::PageToken;
use crate::rules_run::{self, Impact};
use crate::write::WriteCx;

/// The default life of a change set hold.
pub const DEFAULT_LIFE: SignedDuration = days(14);
/// The longest life of a change set hold, from now.
pub const MAX_LIFE: SignedDuration = days(90);
/// Holds that one reaper pass ends in one space.
const EXPIRE_BATCH: i64 = 500;

/// A row of `hold`, with the id text of its pool thing.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct HoldRow {
    pub id: Uuid,
    pub space: i16,
    pub pool: Uuid,
    pub pool_name: String,
    pub change_set: Option<Uuid>,
    pub branch: Option<Uuid>,
    pub created_by: Uuid,
    pub expires_at: Option<Timestamp>,
    pub state: String,
    pub span: Value,
    pub pool_text: String,
    /// The holder of a grace hold.
    pub holder: Option<Uuid>,
}

macro_rules! select_hold {
    ($tail:literal) => {
        concat!(
            "SELECT h.id, h.space, h.pool, h.pool_name, h.change_set, h.branch, h.created_by, ",
            "h.expires_at, h.state, coalesce(s.span, 'null') AS span, t.id_text AS pool_text, ",
            "h.holder ",
            "FROM hold h JOIN thing t ON t.ulid = h.pool LEFT JOIN hold_span s ON s.hold = h.id ",
            $tail
        )
    };
}

impl HoldRow {
    pub fn state(&self) -> Result<HoldState> {
        self.state.parse().map_err(Problem::internal)
    }

    /// The contract form.
    pub fn to_hold(&self, space: &SpaceName) -> Result<Hold> {
        let pool = if self.pool_name.is_empty() {
            self.pool_text.clone()
        } else {
            format!("{}#{}", self.pool_text, self.pool_name)
        };
        Ok(Hold {
            id: HoldId::from_uuid(self.id),
            space: space.clone(),
            pool,
            span: self.span.clone(),
            change_set: self.change_set.map(ChangeSetId::from_uuid),
            branch: self.branch.map(BranchId::from_uuid),
            expires_at: self.expires_at,
            state: self.state()?,
        })
    }

    /// True when the hold ended or its time passed.
    pub fn is_expired(&self, now: Timestamp) -> bool {
        self.state == HoldState::Expired.as_str()
            || (self.state == HoldState::Active.as_str()
                && self.expires_at.is_some_and(|t| t <= now))
    }

    /// The span of a hold of an integer pool, half-open.
    pub fn int_span(&self) -> Option<(i64, i64)> {
        primitives::parse_span(&self.span)
    }
}

/// One hold, without a lock: for reads.
pub async fn hold_read(conn: &mut Conn, id: Uuid) -> Result<Option<HoldRow>> {
    sqlx::query_as(select_hold!("WHERE h.id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await
        .db()
}

/// One hold, locked for the transaction.
pub async fn hold_row(conn: &mut Conn, id: Uuid) -> Result<Option<HoldRow>> {
    sqlx::query_as(select_hold!("WHERE h.id = $1 FOR UPDATE OF h"))
        .bind(id)
        .fetch_optional(conn)
        .await
        .db()
}

/// A hold to write.
#[derive(Debug, Clone)]
pub struct NewHold<'a> {
    pub pool: &'a ThingId,
    pub pool_kind: &'a WordName,
    pub name: &'a str,
    /// The span in the form of the pool.
    pub span: Value,
    /// The span of an integer pool, half-open. `None` for a pack pool.
    pub int_span: Option<(i64, i64)>,
    pub change_set: Option<Uuid>,
    /// The branch of a branch hold, or main for a grace hold.
    pub branch: Option<Uuid>,
    pub expires_at: Option<Timestamp>,
    /// The holder that released the span of a grace hold.
    pub holder: Option<Uuid>,
}

/// Writes the row of a hold and its span, without span rows in the pool.
async fn insert_row(cx: &mut WriteCx<'_>, new: &NewHold<'_>) -> Result<Hold> {
    let id = HoldId::from(cx.engine.ids.ulid());
    sqlx::query(
        "INSERT INTO hold (id, space, pool, pool_name, change_set, branch, created_by, \
         expires_at, state, holder) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'active', $9)",
    )
    .bind(id.uuid())
    .bind(cx.space.id)
    .bind(new.pool.uuid())
    .bind(new.name)
    .bind(new.change_set)
    .bind(new.branch)
    .bind(cx.actor.subject.uuid())
    .bind(new.expires_at)
    .bind(new.holder)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    sqlx::query("INSERT INTO hold_span (hold, span) VALUES ($1, $2)")
        .bind(id.uuid())
        .bind(&new.span)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    let pool = if new.name.is_empty() {
        new.pool.to_string()
    } else {
        format!("{}#{}", new.pool, new.name)
    };
    Ok(Hold {
        id,
        space: cx.space_name.clone(),
        pool,
        span: new.span.clone(),
        change_set: new.change_set.map(ChangeSetId::from_uuid),
        branch: new.branch.map(BranchId::from_uuid),
        expires_at: new.expires_at,
        state: HoldState::Active,
    })
}

/// Writes a grace hold without span rows: the holder keeps its span, or
/// the hold waits for the join of its branch.
pub(crate) async fn insert_grace(cx: &mut WriteCx<'_>, new: &NewHold<'_>) -> Result<Hold> {
    insert_row(cx, new).await
}

/// Writes a hold and the span rows of it on main.
pub async fn insert_hold(cx: &mut WriteCx<'_>, new: &NewHold<'_>) -> Result<Hold> {
    let hold = insert_row(cx, new).await?;
    let id = hold.id;
    match new.int_span {
        Some((lower, upper)) => {
            let span = Span {
                pool: new.pool.uuid(),
                name: new.name.to_owned(),
                lower,
                upper,
                holder: None,
                hold: Some(id.uuid()),
            };
            primitives::put_main_span(cx, &span).await?;
        }
        None => {
            let change = HoldChange {
                hold: &hold,
                pool: new.pool,
                pool_kind: new.pool_kind,
                ended: false,
            };
            if !project_hold(cx, &change).await? {
                return Err(Problem::validation(
                    "/pool",
                    format!("no pack of the space holds the pool {}", hold.pool),
                ));
            }
        }
    }
    Ok(hold)
}

async fn project_hold(cx: &mut WriteCx<'_>, change: &HoldChange<'_>) -> Result<bool> {
    let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
    for pack in packs {
        if pack.project_hold(cx, change).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Ends a hold: it sets the state and removes the span rows. A pack ends
/// the rows of its own pools.
pub async fn end_hold(cx: &mut WriteCx<'_>, row: &HoldRow, to: HoldState) -> Result<Hold> {
    sqlx::query("UPDATE hold SET state = $2 WHERE id = $1")
        .bind(row.id)
        .bind(to.as_str())
        .execute(&mut *cx.conn)
        .await
        .db()?;
    primitives::remove_hold_spans(cx.conn, row.id).await?;
    let mut hold = row.to_hold(&cx.space_name)?;
    hold.state = to;
    let thing = state::thing(cx.conn, row.pool).await.db()?;
    if let Some(thing) = thing
        && let (Ok(pool), Ok(kind)) = (
            thing.id_text.parse::<ThingId>(),
            thing.kind.parse::<WordName>(),
        )
        && is_pack_kind(cx, &kind)
    {
        let change = HoldChange {
            hold: &hold,
            pool: &pool,
            pool_kind: &kind,
            ended: true,
        };
        project_hold(cx, &change).await?;
    }
    Ok(hold)
}

/// Ends the active holds of a branch: `released` when it closes,
/// `converted` when it joins. It returns the ended holds. At a join the
/// grace holds of the branch stay for [`convert_for_join`].
pub async fn end_branch_holds(
    cx: &mut WriteCx<'_>,
    branch: Uuid,
    to: HoldState,
) -> Result<Vec<Hold>> {
    let rows: Vec<HoldRow> = sqlx::query_as(select_hold!(
        "WHERE h.branch = $1 AND h.state = 'active' AND ($2 OR h.expires_at IS NULL) \
         ORDER BY h.id FOR UPDATE OF h"
    ))
    .bind(branch)
    .bind(to != HoldState::Converted)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let mut ended = Vec::with_capacity(rows.len());
    for row in rows {
        ended.push(end_hold(cx, &row, to).await?);
    }
    Ok(ended)
}

/// The hold step of a join: it ends the branch holds of the branch and cuts
/// the spans that the branch took inside the change set holds of its set.
/// The join then writes the spans of the holders on main. Call it in the
/// join transaction, on main, before the records.
pub async fn convert_for_join(cx: &mut WriteCx<'_>, branch: &state::BranchRow) -> Result<()> {
    end_branch_holds(cx, branch.id, HoldState::Converted).await?;
    join_graces(cx, branch).await?;
    let Some(change_set) = branch.change_set else {
        return Ok(());
    };
    let rows: Vec<HoldRow> = sqlx::query_as(select_hold!(
        "WHERE h.change_set = $1 AND h.space = $2 AND h.state = 'active' ORDER BY h.id FOR UPDATE OF h"
    ))
    .bind(change_set)
    .bind(cx.space.id)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    for row in rows {
        let taken: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT lower(s.span), upper(s.span) FROM pool_span s \
             WHERE s.space = $1 AND s.branch = $2 AND NOT s.on_main AND NOT s.deleted \
               AND s.pool = $3 AND s.pool_name = $4 AND s.holder IS NOT NULL \
               AND EXISTS (SELECT 1 FROM pool_span h WHERE h.hold = $5 AND h.span && s.span)",
        )
        .bind(cx.space.id)
        .bind(branch.id)
        .bind(row.pool)
        .bind(&row.pool_name)
        .bind(row.id)
        .fetch_all(&mut *cx.conn)
        .await
        .db()?;
        if taken.is_empty() {
            continue;
        }
        let parts: Vec<(i64, i64)> = sqlx::query_as(
            "DELETE FROM pool_span WHERE hold = $1 RETURNING lower(span), upper(span)",
        )
        .bind(row.id)
        .fetch_all(&mut *cx.conn)
        .await
        .db()?;
        for (lower, upper) in parts {
            for (l, u) in primitives::free_blocks((lower, upper), &taken) {
                let span = Span {
                    pool: row.pool,
                    name: row.pool_name.clone(),
                    lower: l,
                    upper: u,
                    holder: None,
                    hold: Some(row.id),
                };
                primitives::put_main_span(cx, &span).await?;
            }
        }
    }
    Ok(())
}

/// The active holds of the branch of the transaction with exactly this
/// span: the branch holds of a holder span.
pub(crate) async fn branch_holds_at(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    name: &str,
    span: &Value,
) -> Result<Vec<HoldRow>> {
    sqlx::query_as(select_hold!(
        "WHERE h.branch = $1 AND h.state = 'active' AND h.pool = $2 AND h.pool_name = $3 \
         AND s.span = $4 ORDER BY h.id FOR UPDATE OF h"
    ))
    .bind(cx.branch.id)
    .bind(pool)
    .bind(name)
    .bind(span)
    .fetch_all(&mut *cx.conn)
    .await
    .db()
}

/// Turns a branch hold into a grace hold of main that ends at `until`.
pub(crate) async fn to_grace(
    cx: &mut WriteCx<'_>,
    row: &HoldRow,
    until: Timestamp,
    holder: Uuid,
) -> Result<()> {
    sqlx::query("UPDATE hold SET branch = $2, expires_at = $3, holder = $4 WHERE id = $1")
        .bind(row.id)
        .bind(cx.main)
        .bind(until)
        .bind(holder)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    Ok(())
}

/// How the packs of the space keep a holder of a pool during a grace.
pub(crate) fn grace_keep(
    cx: &WriteCx<'_>,
    pool_kind: &WordName,
    holder_kind: &WordName,
) -> Option<GraceKeep> {
    cx.engine
        .packs
        .of_space(&cx.space.packs)
        .find_map(|pack| pack.grace_keep(pool_kind, holder_kind))
}

/// The kinds of the pool thing and of the holder of a hold.
async fn kinds_of(cx: &mut WriteCx<'_>, row: &HoldRow) -> Result<Option<(WordName, WordName)>> {
    let Some(holder) = row.holder else {
        return Ok(None);
    };
    let pool = state::thing(cx.conn, row.pool).await.db()?;
    let thing = state::thing(cx.conn, holder).await.db()?;
    Ok(pool.zip(thing).and_then(|(p, t)| {
        let pool_kind = p.kind.parse().ok()?;
        let holder_kind = t.kind.parse().ok()?;
        Some((pool_kind, holder_kind))
    }))
}

/// The join step of the grace holds of a branch: each becomes a grace hold
/// of main. A holder that its pack keeps keeps its span. Else the span of
/// the holder on main goes to the hold, unless the branch holds it again;
/// a hold with no span then ends.
async fn join_graces(cx: &mut WriteCx<'_>, branch: &state::BranchRow) -> Result<()> {
    let rows: Vec<HoldRow> = sqlx::query_as(select_hold!(
        "WHERE h.branch = $1 AND h.state = 'active' AND h.expires_at IS NOT NULL \
         ORDER BY h.id FOR UPDATE OF h"
    ))
    .bind(branch.id)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    for row in rows {
        sqlx::query("UPDATE hold SET branch = $2 WHERE id = $1")
            .bind(row.id)
            .bind(cx.main)
            .execute(&mut *cx.conn)
            .await
            .db()?;
        let Some(holder) = row.holder else {
            continue;
        };
        let kept = match kinds_of(cx, &row).await? {
            Some((pool_kind, holder_kind)) => grace_keep(cx, &pool_kind, &holder_kind).is_some(),
            None => false,
        };
        if kept {
            continue;
        }
        let moved = sqlx::query(
            "UPDATE pool_span m SET holder = NULL, hold = $6 \
             WHERE m.space = $1 AND m.branch = $2 AND NOT m.deleted AND m.pool = $4 \
               AND m.pool_name = $5 AND m.holder = $7 \
               AND NOT EXISTS (SELECT 1 FROM pool_span b WHERE b.space = $1 AND b.branch = $3 \
                 AND NOT b.deleted AND b.pool = $4 AND b.pool_name = $5 AND b.holder = $7 \
                 AND b.span && m.span)",
        )
        .bind(cx.space.id)
        .bind(cx.main)
        .bind(branch.id)
        .bind(row.pool)
        .bind(&row.pool_name)
        .bind(row.id)
        .bind(holder)
        .execute(&mut *cx.conn)
        .await
        .db()?;
        if moved.rows_affected() == 0 {
            end_hold(cx, &row, HoldState::Released).await?;
        }
    }
    Ok(())
}

/// The reaper step of an ended grace hold: it retires the holder that its
/// pack kept and that still has the values of the grace. True: retired.
async fn retire_kept(cx: &mut WriteCx<'_>, row: &HoldRow) -> Result<bool> {
    let (Some(holder), Some((pool_kind, holder_kind))) = (row.holder, kinds_of(cx, row).await?)
    else {
        return Ok(false);
    };
    let Some(keep) = grace_keep(cx, &pool_kind, &holder_kind) else {
        return Ok(false);
    };
    let Some(thing) = state::thing(cx.conn, holder).await.db()? else {
        return Ok(false);
    };
    if thing.state != "active" || thing.home_space != cx.space.id {
        return Ok(false);
    }
    let Some(record) = state::record(cx.conn, cx.space.id, cx.main, holder)
        .await
        .db()?
        .filter(|r| !r.deleted)
    else {
        return Ok(false);
    };
    let values: Values = serde_json::from_value(record.vals).map_err(Problem::internal)?;
    if keep
        .set
        .iter()
        .any(|(path, value)| values.get(path) != Some(value))
    {
        return Ok(false);
    }
    let id: ThingId = thing.id_text.parse().map_err(Problem::internal)?;
    crate::commands::retire_thing(cx, &id).await?;
    Ok(true)
}

/// The change set of a hold with its author.
#[derive(Debug, Clone, FromRow)]
struct ChangeSetRow {
    author: Uuid,
    acts_for: Option<Uuid>,
    stopped_at: Option<Timestamp>,
}

/// The change set row. The share lock waits for a running
/// `change-sets.stop`.
async fn change_set(conn: &mut Conn, id: Uuid) -> Result<ChangeSetRow> {
    sqlx::query_as("SELECT author, acts_for, stopped_at FROM change_set WHERE id = $1 FOR SHARE")
        .bind(id)
        .fetch_optional(conn)
        .await
        .db()?
        .ok_or_else(|| Problem::not_found(format!("no change set {}", ChangeSetId::from_uuid(id))))
}

/// Only the change set author, the person the author acts for, or a holder
/// of `space.admin` changes a change set hold. Agents never do. The author
/// also needs `branch.write` in the space of the hold: thus the scopes and
/// the space list of a token apply.
async fn check_owner(cx: &mut WriteCx<'_>, change_set: &ChangeSetRow) -> Result<()> {
    if cx.actor.is_agent() {
        return Err(Problem::denied(Permission::SpaceAdmin)
            .detail("an agent does not change change set holds"));
    }
    let me = cx.actor.subject.uuid();
    let permission = if change_set.author == me || change_set.acts_for == Some(me) {
        Permission::BranchWrite
    } else {
        Permission::SpaceAdmin
    };
    let (access, space) = (cx.engine.access.clone(), cx.space_name.clone());
    access
        .require(cx.conn, cx.actor, Some(&space), permission)
        .await
}

fn check_expiry(at: Timestamp, now: Timestamp, pointer: &str) -> Result<()> {
    if at <= now || at > now + MAX_LIFE {
        return Err(Problem::validation(
            pointer,
            "a hold ends after now and at most 90 days from now",
        ));
    }
    Ok(())
}

/// A pool of this space with its kind and values.
#[derive(Debug, Clone)]
pub(crate) struct PoolTarget {
    pub id: ThingId,
    pub name: String,
    pub kind: WordName,
    pub values: bembel_core::Values,
    /// True when a pack owns the pool.
    pub pack: bool,
}

impl PoolTarget {
    pub fn text(&self) -> String {
        if self.name.is_empty() {
            self.id.to_string()
        } else {
            format!("{}#{}", self.id, self.name)
        }
    }
}

pub(crate) async fn pool_target(
    cx: &mut WriteCx<'_>,
    id: &ThingId,
    name: &str,
) -> Result<PoolTarget> {
    let (values, kind) = project::pool_thing(cx, id).await?;
    let pack = is_pack_kind(cx, &kind);
    Ok(PoolTarget {
        id: id.clone(),
        name: name.to_owned(),
        kind,
        values,
        pack,
    })
}

/// A chosen span: its form, the integer span, the pack that chose it.
pub(crate) struct Chosen {
    pub span: Value,
    pub int_span: Option<(i64, i64)>,
}

/// The input of a span choice.
pub(crate) struct Choice<'a> {
    pub size: Option<&'a PoolSize>,
    pub span: Option<&'a Value>,
    pub strategy: Strategy,
    /// Choose inside this change set hold.
    pub hold: Option<&'a HoldRow>,
    /// The JSON pointer of the input.
    pub pointer: &'a str,
}

/// Chooses a free span of a pool as the branch of the transaction sees it.
pub(crate) async fn choose_span(
    cx: &mut WriteCx<'_>,
    pool: &PoolTarget,
    choice: &Choice<'_>,
) -> Result<Chosen> {
    if pool.pack {
        let hold = match choice.hold {
            Some(row) => Some(row.to_hold(&cx.space_name)?),
            None => None,
        };
        let request = PoolRequest {
            pool: &pool.id,
            pool_kind: &pool.kind,
            name: &pool.name,
            size: choice.size,
            span: choice.span,
            strategy: choice.strategy,
            hold: hold.as_ref(),
        };
        let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
        for pack in packs {
            if let Some(span) = pack.choose_span(cx, &request).await? {
                return Ok(Chosen {
                    span,
                    int_span: None,
                });
            }
        }
        return Err(Problem::validation(
            format!("{}/pool", choice.pointer),
            format!("no pack of the space has the pool {}", pool.text()),
        ));
    }
    let Some(bembel_core::Declaration::Kind(decl)) =
        cx.words.get(&pool.kind).map(|w| &w.declaration)
    else {
        return Err(Problem::validation(
            format!("{}/pool", choice.pointer),
            format!("{} is no pool", pool.id),
        ));
    };
    let Some(mut domain) = primitives::pool_domain(decl, &pool.name, &pool.values)? else {
        return Err(Problem::validation(
            format!("{}/pool", choice.pointer),
            format!("{} has no pool {:?}", pool.id, pool.name),
        ));
    };
    let size = match choice.size {
        Some(PoolSize::Count(n)) if *n >= 1 => *n,
        Some(_) => {
            return Err(Problem::validation(
                format!("{}/size", choice.pointer),
                "the size of an integer pool is a count from 1",
            ));
        }
        None => 0,
    };
    let exact = match choice.span {
        Some(value) => Some(primitives::parse_span(value).ok_or_else(|| {
            Problem::validation(
                format!("{}/span", choice.pointer),
                "a span of an integer pool is a number or {\"from\": a, \"to\": b}",
            )
        })?),
        None => None,
    };
    if let Some(hold) = choice.hold {
        let inside = hold
            .int_span()
            .ok_or_else(|| Problem::internal(format!("hold {} has no integer span", hold.id)))?;
        domain = (domain.0.max(inside.0), domain.1.min(inside.1));
    }
    if size > limits::POOL_COUNT_MAX {
        return Err(Problem::validation(
            format!("{}/size", choice.pointer),
            format!("a span has at most {} numbers", limits::POOL_COUNT_MAX),
        ));
    }
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let (pool_id, name) = (pool.id.uuid(), pool.name.as_str());
    let mut spans = primitives::taken_spans(cx.conn, space, branch, main, pool_id, name).await?;
    if !cx.on_main() {
        // A new span on a branch becomes a hold on main, so each main span
        // counts, also of a holder that the branch moves.
        spans.extend(primitives::spans(cx.conn, space, main, pool_id, name).await?);
    }
    let taken: Vec<(i64, i64)> = spans
        .into_iter()
        .filter(|s| choice.hold.is_none_or(|h| s.hold != Some(h.id)))
        .map(|s| (s.lower, s.upper))
        .collect();
    let (lower, upper) =
        primitives::choose(domain, &taken, size, choice.strategy, exact).map_err(|no| {
            primitives::no_span_problem(no, &pool.text(), &format!("{}/span", choice.pointer))
        })?;
    Ok(Chosen {
        span: primitives::span_value(lower, upper),
        int_span: Some((lower, upper)),
    })
}

/// The pool thing of a hold request: a thing id, never `$n`.
fn pool_id(pool: &PoolRef) -> Result<&ThingId> {
    match &pool.thing {
        ThingRef::Thing(id) => Ok(id),
        ThingRef::Batch(_) => Err(Problem::validation("/pool", "a hold names a thing id")),
    }
}

/// The system actor of the reaper.
pub(crate) fn reaper() -> Actor {
    Actor::system(Ulid::from_parts(0, 1), "call_reaper")
}

impl Engine {
    /// `holds.create`: a change set hold on main.
    pub async fn hold_create(
        &self,
        actor: &Actor,
        space: &SpaceName,
        body: HoldCreate,
    ) -> Result<Hold> {
        if body.size.is_some() == body.span.is_some() {
            return Err(Problem::validation(
                "/size",
                "give exactly one of size and span",
            ));
        }
        let pool = pool_id(&body.pool)?.clone();
        let now = self.clock.now();
        let expires_at = body.expires_at.unwrap_or(now + DEFAULT_LIFE);
        check_expiry(expires_at, now, "/expires_at")?;
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let set = change_set(cx.conn, body.change_set.uuid()).await?;
                check_owner(cx, &set).await?;
                if set.stopped_at.is_some() {
                    return Err(Problem::validation(
                        "/change_set",
                        "the change set is stopped",
                    ));
                }
                let target = pool_target(cx, &pool, &body.pool.name).await?;
                let strategy = if body.span.is_some() {
                    Strategy::Exact
                } else {
                    Strategy::First
                };
                let choice = Choice {
                    size: body.size.as_ref(),
                    span: body.span.as_ref(),
                    strategy,
                    hold: None,
                    pointer: "",
                };
                let chosen = choose_span(cx, &target, &choice).await?;
                let hold = insert_hold(
                    cx,
                    &NewHold {
                        pool: &target.id,
                        pool_kind: &target.kind,
                        name: &target.name,
                        span: chosen.span,
                        int_span: chosen.int_span,
                        change_set: Some(body.change_set.uuid()),
                        branch: None,
                        expires_at: Some(expires_at),
                        holder: None,
                    },
                )
                .await?;
                let payload = json!({"hold": hold.id, "pool": hold.pool, "span": hold.span,
                "change_set": hold.change_set, "expires_at": hold.expires_at});
                cx.emit(EventType::HoldCreated, Some(&target.id), None, payload)
                    .await?;
                outbox(cx).await?;
                Ok(hold)
            })
        })
        .await
    }

    /// `holds.list`: the holds of a space.
    pub async fn holds_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &HoldsQuery,
    ) -> Result<Page<Hold>> {
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()?;
        let filter = json!({"op": "holds.list", "space": space,
                            "change_set": query.change_set, "state": query.state});
        let after = match PageToken::read_text(self, query.page_token.as_deref(), &filter)? {
            Some(token) => Some(
                token
                    .parse::<Uuid>()
                    .map_err(|_| Problem::invalid_request("page_token is not valid"))?,
            ),
            None => None,
        };
        let mut conn = self.pool.acquire().await.db()?;
        let row = self.space(&mut conn, space).await?;
        if !self
            .access
            .can(&mut conn, actor, Some(space), Permission::SpaceRead)
            .await?
        {
            return Err(Problem::not_found(format!("no space {space}")));
        }
        let rows: Vec<HoldRow> = sqlx::query_as(select_hold!(
            "WHERE h.space = $1 AND ($2::uuid IS NULL OR h.change_set = $2) \
             AND ($3::text IS NULL OR h.state = $3) AND ($4::uuid IS NULL OR h.id > $4) \
             ORDER BY h.id LIMIT $5"
        ))
        .bind(row.id)
        .bind(query.change_set.map(|c| c.uuid()))
        .bind(query.state.map(|s| s.as_str()))
        .bind(after)
        .bind(i64::from(size) + 1)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let more = rows.len() > size as usize;
        let items = rows
            .iter()
            .take(size as usize)
            .map(|r| r.to_hold(space))
            .collect::<Result<Vec<_>>>()?;
        let next_page_token = more
            .then(|| rows.get(size as usize - 1))
            .flatten()
            .map(|r| PageToken::write(self, &filter, vec![json!(r.id)]));
        Ok(Page {
            items,
            next_page_token,
            count: None,
        })
    }

    /// `holds.extend`: a new end time of a change set hold.
    pub async fn hold_extend(
        &self,
        actor: &Actor,
        space: &SpaceName,
        hold: HoldId,
        body: HoldExtend,
    ) -> Result<Hold> {
        let now = self.clock.now();
        check_expiry(body.expires_at, now, "/expires_at")?;
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let row = change_set_hold(cx, hold, now).await?;
                sqlx::query("UPDATE hold SET expires_at = $2 WHERE id = $1")
                    .bind(row.id)
                    .bind(body.expires_at)
                    .execute(&mut *cx.conn)
                    .await
                    .db()?;
                let mut out = row.to_hold(&cx.space_name)?;
                out.expires_at = Some(body.expires_at);
                let pool: Option<ThingId> = row.pool_text.parse().ok();
                let payload = json!({"hold": out.id, "expires_at": out.expires_at});
                cx.emit(EventType::HoldExtended, pool.as_ref(), None, payload)
                    .await?;
                outbox(cx).await?;
                Ok(out)
            })
        })
        .await
    }

    /// `holds.release`: ends a change set hold before its time.
    pub async fn hold_release(
        &self,
        actor: &Actor,
        space: &SpaceName,
        hold: HoldId,
    ) -> Result<Hold> {
        let now = self.clock.now();
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let row = change_set_hold(cx, hold, now).await?;
                let out = end_hold(cx, &row, HoldState::Released).await?;
                let pool: Option<ThingId> = row.pool_text.parse().ok();
                let payload = json!({"hold": out.id, "pool": out.pool, "span": out.span});
                cx.emit(EventType::HoldReleased, pool.as_ref(), None, payload)
                    .await?;
                outbox(cx).await?;
                Ok(out)
            })
        })
        .await
    }

    /// Ends the holds whose time passed and returns their count. The
    /// reaper calls it.
    pub async fn expire_holds(&self) -> Result<u64> {
        let now = self.clock.now();
        let spaces: Vec<String> = {
            let mut conn = self.pool.acquire().await.db()?;
            sqlx::query_scalar(
                "SELECT DISTINCT s.name FROM hold h JOIN space s ON s.id = h.space \
                 WHERE h.state = 'active' AND h.expires_at <= $1 AND NOT EXISTS \
                 (SELECT 1 FROM branch b WHERE b.id = h.branch AND NOT b.is_main) \
                 ORDER BY s.name",
            )
            .bind(now)
            .fetch_all(&mut *conn)
            .await
            .db()?
        };
        let actor = reaper();
        let mut count = 0;
        for name in spaces {
            let Ok(space) = name.parse::<SpaceName>() else {
                continue;
            };
            count += self
                .write(&actor, &space, &BranchSel::Main, false, |cx| {
                    Box::pin(async {
                        // A grace hold of a branch waits for the join.
                        let rows: Vec<HoldRow> = sqlx::query_as(select_hold!(
                            "WHERE h.space = $1 AND h.state = 'active' AND h.expires_at <= $2 \
                         AND NOT EXISTS (SELECT 1 FROM branch b WHERE b.id = h.branch \
                         AND NOT b.is_main) \
                         ORDER BY h.id LIMIT $3 FOR UPDATE OF h SKIP LOCKED"
                        ))
                        .bind(cx.space.id)
                        .bind(now)
                        .bind(EXPIRE_BATCH)
                        .fetch_all(&mut *cx.conn)
                        .await
                        .db()?;
                        for row in &rows {
                            let hold = end_hold(cx, row, HoldState::Expired).await?;
                            let pool: Option<ThingId> = row.pool_text.parse().ok();
                            let payload = json!({"hold": hold.id, "pool": hold.pool,
                            "span": hold.span, "change_set": hold.change_set});
                            cx.emit(EventType::HoldExpired, pool.as_ref(), None, payload)
                                .await?;
                            retire_kept(cx, row).await?;
                        }
                        if !cx.touched.is_empty() {
                            rules_run::run(cx, &Impact::of(cx)).await?;
                        }
                        outbox(cx).await?;
                        Ok(rows.len() as u64)
                    })
                })
                .await?;
        }
        Ok(count)
    }
}

/// An active change set hold of the space, for a change by the actor.
async fn change_set_hold(cx: &mut WriteCx<'_>, hold: HoldId, now: Timestamp) -> Result<HoldRow> {
    let row = hold_row(cx.conn, hold.uuid())
        .await?
        .filter(|r| r.space == cx.space.id)
        .ok_or_else(|| Problem::not_found(format!("no hold {hold}")))?;
    let Some(set) = row.change_set else {
        return Err(Problem::validation(
            "/hold",
            "a branch hold ends with its branch; only a change set hold changes",
        ));
    };
    let set = change_set(cx.conn, set).await?;
    check_owner(cx, &set).await?;
    if row.is_expired(now) {
        return Err(Problem::new(Code::HoldExpired).detail(format!("the hold {hold} expired")));
    }
    if row.state()? != HoldState::Active {
        return Err(Problem::validation(
            "/hold",
            format!("the hold {hold} is {}", row.state),
        ));
    }
    Ok(row)
}
