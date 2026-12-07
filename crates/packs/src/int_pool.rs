//! The rows of integer pools in `pool_span` that the packs read and write:
//! the rack unit pools `front` and `rear`, and the VLAN pool of a domain.
//! A span is inclusive here; the table stores `[lo, hi + 1)`. Binds `$1`,
//! `$2` and `$3` are the space, the branch and the main branch.
//! See `design/primitives#physical-pack`.

use bembel_core::{Code, Problem, Result};
use bembel_engine::WriteCx;
use bembel_store::{Conn, DbResultExt};
use serde_json::json;
use uuid::Uuid;

use crate::overlay::Scope;

/// The `pool_span` rows that a branch sees, as `s`.
macro_rules! int_view {
    () => {
        "FROM pool_span s WHERE s.space = $1 AND NOT s.deleted AND (s.branch = $2 OR \
         (s.branch = $3 AND NOT EXISTS (SELECT 1 FROM pool_span o WHERE o.space = $1 \
         AND o.branch = $2 AND o.pool = s.pool AND o.pool_name = s.pool_name AND o.span = s.span))) "
    };
}

/// One span of an integer pool, inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntSpan {
    pub pool: Uuid,
    pub name: String,
    pub lo: i64,
    pub hi: i64,
    pub holder: Option<Uuid>,
    pub hold: Option<Uuid>,
}

type Tuple = (Uuid, String, i64, i64, Option<Uuid>, Option<Uuid>);

fn of((pool, name, lo, upper, holder, hold): Tuple) -> IntSpan {
    IntSpan {
        pool,
        name,
        lo,
        hi: upper - 1,
        holder,
        hold,
    }
}

/// `409 pool.overlap` for a span.
pub fn overlap(name: &str, lo: i64, hi: i64) -> Problem {
    let pool = if name.is_empty() {
        String::new()
    } else {
        format!(" of the pool {name}")
    };
    Problem::new(Code::PoolOverlap)
        .detail(format!(
            "the units {lo} to {hi}{pool} overlap an allocation or a hold"
        ))
        .with("span", json!({"from": lo, "to": hi}))
}

/// All spans of a pool that the branch sees, with all holds.
pub async fn all_spans(
    conn: &mut Conn,
    sc: &Scope,
    pool: Uuid,
    name: &str,
) -> Result<Vec<IntSpan>> {
    let rows: Vec<Tuple> = sqlx::query_as(concat!(
        "SELECT s.pool, s.pool_name, lower(s.span), upper(s.span), s.holder, s.hold ",
        int_view!(),
        "AND s.pool = $4 AND s.pool_name = $5 ORDER BY s.span"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(pool)
    .bind(name)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(of).collect())
}

/// The spans of several pools that the branch sees and that count as
/// taken: allocations, and holds other than those of the branch and its
/// change set. For each pool thing, all names.
pub async fn taken_of(conn: &mut Conn, sc: &Scope, pools: &[Uuid]) -> Result<Vec<IntSpan>> {
    let rows: Vec<Tuple> = sqlx::query_as(concat!(
        "SELECT s.pool, s.pool_name, lower(s.span), upper(s.span), s.holder, s.hold ",
        int_view!(),
        "AND s.pool = ANY($4) AND (s.hold IS NULL OR s.hold NOT IN \
           (SELECT h.id FROM hold h WHERE h.branch = $2 OR h.change_set = $5)) \
         ORDER BY s.pool, s.pool_name, s.span"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(pools)
    .bind(sc.change_set)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(of).collect())
}

/// One span that the branch sees, that counts as taken and that overlaps
/// `[lo, hi]`. The spans of `holder` do not count.
pub async fn overlapping(
    conn: &mut Conn,
    sc: &Scope,
    pool: Uuid,
    name: &str,
    (lo, hi): (i64, i64),
    holder: Uuid,
) -> Result<Option<IntSpan>> {
    let row: Option<Tuple> = sqlx::query_as(concat!(
        "SELECT s.pool, s.pool_name, lower(s.span), upper(s.span), s.holder, s.hold ",
        int_view!(),
        "AND s.pool = $4 AND s.pool_name = $5 AND s.holder IS DISTINCT FROM $6 \
         AND (s.hold IS NULL OR s.hold NOT IN \
           (SELECT h.id FROM hold h WHERE h.branch = $2 OR h.change_set = $7)) \
         AND s.span && int8range($8, $9) ORDER BY s.span LIMIT 1"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(pool)
    .bind(name)
    .bind(holder)
    .bind(sc.change_set)
    .bind(lo)
    .bind(hi + 1)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(row.map(of))
}

/// The spans of a holder in named pools that the branch sees.
pub async fn spans_of(
    conn: &mut Conn,
    sc: &Scope,
    holder: Uuid,
    names: &[&str],
) -> Result<Vec<IntSpan>> {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    let rows: Vec<Tuple> = sqlx::query_as(concat!(
        "SELECT s.pool, s.pool_name, lower(s.span), upper(s.span), s.holder, s.hold ",
        int_view!(),
        "AND s.holder = $4 AND s.pool_name = ANY($5) ORDER BY s.pool_name, s.span"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(holder)
    .bind(&names)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(of).collect())
}

/// Removes the spans of a holder in named pools on the branch of the
/// transaction. On a branch, tombstones hide the main spans.
pub async fn remove_spans_of(cx: &mut WriteCx<'_>, holder: Uuid, names: &[&str]) -> Result<()> {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    sqlx::query(
        "DELETE FROM pool_span WHERE space = $1 AND branch = $2 AND holder = $3 \
         AND pool_name = ANY($4)",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(holder)
    .bind(&names)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    if !cx.on_main() {
        sqlx::query(
            "INSERT INTO pool_span (space, branch, on_main, pool, pool_name, span, holder, deleted) \
             SELECT space, $2, false, pool, pool_name, span, holder, true FROM pool_span \
             WHERE space = $1 AND branch = $3 AND holder = $4 AND pool_name = ANY($5) \
             ON CONFLICT DO NOTHING",
        )
        .bind(cx.space.id)
        .bind(cx.branch.id)
        .bind(cx.main)
        .bind(holder)
        .bind(&names)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    }
    Ok(())
}

/// Writes a span of a holder on the branch of the transaction. A span that
/// a live row of the branch takes gives `409 pool.overlap`.
pub async fn put_span(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    name: &str,
    (lo, hi): (i64, i64),
    holder: Uuid,
) -> Result<()> {
    let done = sqlx::query(
        "INSERT INTO pool_span (space, branch, on_main, pool, pool_name, span, holder) \
         VALUES ($1, $2, $3, $4, $5, int8range($6, $7), $8) \
         ON CONFLICT (space, branch, pool, pool_name, span) DO UPDATE SET \
         holder = EXCLUDED.holder, hold = NULL, deleted = false WHERE pool_span.deleted",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.on_main())
    .bind(pool)
    .bind(name)
    .bind(lo)
    .bind(hi + 1)
    .bind(holder)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    if done.rows_affected() == 0 {
        return Err(overlap(name, lo, hi));
    }
    Ok(())
}

/// Writes a span of a hold on main.
pub async fn put_hold_span(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    name: &str,
    (lo, hi): (i64, i64),
    hold: Uuid,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO pool_span (space, branch, on_main, pool, pool_name, span, hold) \
         VALUES ($1, $2, true, $3, $4, int8range($5, $6), $7)",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(pool)
    .bind(name)
    .bind(lo)
    .bind(hi + 1)
    .bind(hold)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

/// Removes the spans of a hold.
pub async fn remove_hold_spans(conn: &mut Conn, space: i16, hold: Uuid) -> Result<u64> {
    let done = sqlx::query("DELETE FROM pool_span WHERE space = $1 AND hold = $2")
        .bind(space)
        .bind(hold)
        .execute(conn)
        .await
        .db()?;
    Ok(done.rows_affected())
}

/// Cuts `[lo, hi]` out of the change set holds of a pool on main. A join
/// does it for each allocation that a branch of the set took inside the
/// hold of the set.
pub async fn cut_change_set_holds(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    name: &str,
    (lo, hi): (i64, i64),
) -> Result<()> {
    let rows: Vec<Tuple> = sqlx::query_as(
        "SELECT s.pool, s.pool_name, lower(s.span), upper(s.span), s.holder, s.hold \
         FROM pool_span s JOIN hold h ON h.id = s.hold \
         WHERE s.space = $1 AND s.branch = $2 AND s.pool = $3 AND s.pool_name = $4 \
         AND NOT s.deleted AND h.change_set IS NOT NULL AND s.span && int8range($5, $6)",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(pool)
    .bind(name)
    .bind(lo)
    .bind(hi + 1)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    for held in rows.into_iter().map(of) {
        let Some(hold) = held.hold else { continue };
        sqlx::query(
            "DELETE FROM pool_span WHERE space = $1 AND branch = $2 AND pool = $3 \
             AND pool_name = $4 AND span = int8range($5, $6) AND hold = $7",
        )
        .bind(cx.space.id)
        .bind(cx.main)
        .bind(pool)
        .bind(name)
        .bind(held.lo)
        .bind(held.hi + 1)
        .bind(hold)
        .execute(&mut *cx.conn)
        .await
        .db()?;
        if held.lo < lo {
            put_hold_span(cx, pool, name, (held.lo, lo - 1), hold).await?;
        }
        if held.hi > hi {
            put_hold_span(cx, pool, name, (hi + 1, held.hi), hold).await?;
        }
    }
    Ok(())
}

/// Removes the rows of a branch in named pools.
pub async fn drop_branch(conn: &mut Conn, space: i16, branch: Uuid, names: &[&str]) -> Result<()> {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    sqlx::query(
        "DELETE FROM pool_span WHERE space = $1 AND branch = $2 AND NOT on_main \
         AND pool_name = ANY($3)",
    )
    .bind(space)
    .bind(branch)
    .bind(&names)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}
