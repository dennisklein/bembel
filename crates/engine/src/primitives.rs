//! The primitives: tree, graph, pool, membership, life cycle, schedule.
//! See `design/primitives#the-seven-primitives`.

use bembel_core::Result;
use bembel_store::{Conn, DbResultExt};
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

/// Writes a span on the branch of the transaction. A span on main that
/// overlaps another gives `409 pool.overlap`.
pub async fn put_span(cx: &mut WriteCx<'_>, span: &Span) -> Result<()> {
    sqlx::query(
        "INSERT INTO pool_span (space, branch, on_main, pool, pool_name, span, holder, hold) \
         VALUES ($1, $2, $3, $4, $5, int8range($6, $7), $8, $9)",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.branch.is_main)
    .bind(span.pool)
    .bind(&span.name)
    .bind(span.lower)
    .bind(span.upper)
    .bind(span.holder)
    .bind(span.hold)
    .execute(&mut *cx.conn)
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

/// The spans of a pool on one branch, in order.
pub async fn spans(
    conn: &mut Conn,
    space: i16,
    branch: Uuid,
    pool: Uuid,
    name: &str,
) -> Result<Vec<Span>> {
    let rows: Vec<(i64, i64, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT lower(span), upper(span), holder, hold FROM pool_span \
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
    Ok(rows
        .into_iter()
        .map(|(lower, upper, holder, hold)| Span {
            pool,
            name: name.to_owned(),
            lower,
            upper,
            holder,
            hold,
        })
        .collect())
}
