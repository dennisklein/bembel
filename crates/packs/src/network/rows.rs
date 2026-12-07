//! The rows of the Network pack tables: `net_prefix`, `net_address`,
//! `net_range` and `net_span`, in the overlay model. Binds `$1`, `$2` and
//! `$3` are the space, the branch and the main branch.
//! See `design/primitives#network-pack`.

use std::net::IpAddr;

use bembel_core::Result;
use bembel_engine::WriteCx;
use bembel_store::{Conn, DbResultExt};
use ipnet::IpNet;
use uuid::Uuid;

use super::addr::{self, Family};
use crate::overlay::Scope;
use crate::spans::Interval;

/// The `net_prefix` rows that a branch sees, as `p`.
macro_rules! prefix_view {
    () => {
        "FROM net_prefix p WHERE p.space = $1 AND NOT p.deleted AND (p.branch = $2 OR \
         (p.branch = $3 AND NOT EXISTS (SELECT 1 FROM net_prefix o \
         WHERE o.space = $1 AND o.branch = $2 AND o.thing = p.thing))) "
    };
}

/// The `net_address` rows that a branch sees, as `a`.
macro_rules! address_view {
    () => {
        "FROM net_address a WHERE a.space = $1 AND NOT a.deleted AND (a.branch = $2 OR \
         (a.branch = $3 AND NOT EXISTS (SELECT 1 FROM net_address o \
         WHERE o.space = $1 AND o.branch = $2 AND o.thing = a.thing))) "
    };
}

/// The `net_range` rows that a branch sees, as `r`.
macro_rules! range_view {
    () => {
        "FROM net_range r WHERE r.space = $1 AND NOT r.deleted AND (r.branch = $2 OR \
         (r.branch = $3 AND NOT EXISTS (SELECT 1 FROM net_range o \
         WHERE o.space = $1 AND o.branch = $2 AND o.thing = r.thing))) "
    };
}

/// The `net_span` rows that a branch sees, as `s`.
macro_rules! span_view {
    () => {
        "FROM net_span s WHERE s.space = $1 AND NOT s.deleted AND (s.branch = $2 OR \
         (s.branch = $3 AND NOT EXISTS (SELECT 1 FROM net_span o \
         WHERE o.space = $1 AND o.branch = $2 AND o.pool = s.pool AND o.span = s.span))) "
    };
}

/// A prefix row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefix {
    pub thing: Uuid,
    pub vrf: Uuid,
    pub cidr: IpNet,
    pub role: String,
}

impl Prefix {
    pub fn is_subnet(&self) -> bool {
        self.role == "subnet"
    }
}

type PrefixTuple = (Uuid, Uuid, String, String);

fn prefix(row: PrefixTuple) -> Result<Prefix> {
    let (thing, vrf, cidr, role) = row;
    let cidr = addr::parse_cidr(&cidr).map_err(bembel_core::Problem::internal)?;
    Ok(Prefix {
        thing,
        vrf,
        cidr,
        role,
    })
}

fn prefixes(rows: Vec<PrefixTuple>) -> Result<Vec<Prefix>> {
    rows.into_iter().map(prefix).collect()
}

/// The prefix row of a thing.
pub async fn prefix_of(conn: &mut Conn, sc: &Scope, thing: Uuid) -> Result<Option<Prefix>> {
    let row: Option<PrefixTuple> = sqlx::query_as(concat!(
        "SELECT p.thing, p.vrf, p.cidr::text, p.role ",
        prefix_view!(),
        "AND p.thing = $4"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(thing)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(prefix).transpose()
}

/// The prefixes of a VRF that contain `cidr` or equal it, smallest first.
pub async fn containing(
    conn: &mut Conn,
    sc: &Scope,
    vrf: Uuid,
    cidr: &IpNet,
) -> Result<Vec<Prefix>> {
    let rows: Vec<PrefixTuple> = sqlx::query_as(concat!(
        "SELECT p.thing, p.vrf, p.cidr::text, p.role ",
        prefix_view!(),
        "AND p.vrf = $4 AND p.cidr >>= $5::cidr ORDER BY masklen(p.cidr) DESC, p.thing"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(vrf)
    .bind(addr::cidr_text(cidr))
    .fetch_all(conn)
    .await
    .db()?;
    prefixes(rows)
}

/// The prefixes of a VRF inside `cidr`, without `cidr` itself.
pub async fn inside(conn: &mut Conn, sc: &Scope, vrf: Uuid, cidr: &IpNet) -> Result<Vec<Prefix>> {
    let rows: Vec<PrefixTuple> = sqlx::query_as(concat!(
        "SELECT p.thing, p.vrf, p.cidr::text, p.role ",
        prefix_view!(),
        "AND p.vrf = $4 AND p.cidr << $5::cidr ORDER BY p.cidr, p.thing"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(vrf)
    .bind(addr::cidr_text(cidr))
    .fetch_all(conn)
    .await
    .db()?;
    prefixes(rows)
}

/// Writes the prefix row of a thing on the branch of the transaction.
pub async fn put_prefix(cx: &mut WriteCx<'_>, row: &Prefix) -> Result<()> {
    sqlx::query(
        "INSERT INTO net_prefix (space, branch, on_main, thing, vrf, cidr, role) \
         VALUES ($1, $2, $3, $4, $5, $6::cidr, $7) \
         ON CONFLICT (space, branch, thing) DO UPDATE SET vrf = EXCLUDED.vrf, \
         cidr = EXCLUDED.cidr, role = EXCLUDED.role, deleted = false",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.on_main())
    .bind(row.thing)
    .bind(row.vrf)
    .bind(addr::cidr_text(&row.cidr))
    .bind(&row.role)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

/// Removes the row of a thing from a keyed table of the pack. On a branch
/// a tombstone hides the main row.
async fn remove_keyed(
    cx: &mut WriteCx<'_>,
    delete: &'static str,
    tombstone: &'static str,
    thing: Uuid,
) -> Result<()> {
    sqlx::query(delete)
        .bind(cx.space.id)
        .bind(cx.branch.id)
        .bind(thing)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    if !cx.on_main() {
        sqlx::query(tombstone)
            .bind(cx.space.id)
            .bind(cx.branch.id)
            .bind(cx.main)
            .bind(thing)
            .execute(&mut *cx.conn)
            .await
            .db()?;
    }
    Ok(())
}

pub async fn remove_prefix(cx: &mut WriteCx<'_>, thing: Uuid) -> Result<()> {
    remove_keyed(
        cx,
        "DELETE FROM net_prefix WHERE space = $1 AND branch = $2 AND thing = $3",
        "INSERT INTO net_prefix (space, branch, on_main, thing, vrf, cidr, role, deleted) \
         SELECT space, $2, false, thing, vrf, cidr, role, true FROM net_prefix \
         WHERE space = $1 AND branch = $3 AND thing = $4 ON CONFLICT DO NOTHING",
        thing,
    )
    .await
}

/// An address row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub thing: Uuid,
    pub vrf: Uuid,
    pub subnet: Uuid,
    pub ip: IpAddr,
    pub status: String,
}

/// The address of a VRF with an IP, other than `not`.
pub async fn address_with_ip(
    conn: &mut Conn,
    sc: &Scope,
    vrf: Uuid,
    ip: IpAddr,
    not: Uuid,
) -> Result<Option<Uuid>> {
    sqlx::query_scalar(concat!(
        "SELECT a.thing ",
        address_view!(),
        "AND a.vrf = $4 AND a.ip = $5::inet AND a.thing <> $6 LIMIT 1"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(vrf)
    .bind(ip.to_string())
    .bind(not)
    .fetch_optional(conn)
    .await
    .db()
}

/// The addresses of a VRF in a CIDR.
pub async fn addresses_in(
    conn: &mut Conn,
    sc: &Scope,
    vrf: Uuid,
    cidr: &IpNet,
) -> Result<Vec<(Uuid, IpAddr)>> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(concat!(
        "SELECT a.thing, host(a.ip) ",
        address_view!(),
        "AND a.vrf = $4 AND a.ip <<= $5::cidr ORDER BY a.ip"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(vrf)
    .bind(addr::cidr_text(cidr))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|(thing, ip)| {
            Ok((
                thing,
                addr::parse_ip(&ip).map_err(bembel_core::Problem::internal)?,
            ))
        })
        .collect()
}

/// The addresses whose subnet is a thing.
pub async fn addresses_of_subnet(
    conn: &mut Conn,
    sc: &Scope,
    subnet: Uuid,
) -> Result<Vec<(Uuid, IpAddr)>> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(concat!(
        "SELECT a.thing, host(a.ip) ",
        address_view!(),
        "AND a.subnet = $4 ORDER BY a.ip"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(subnet)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|(thing, ip)| {
            Ok((
                thing,
                addr::parse_ip(&ip).map_err(bembel_core::Problem::internal)?,
            ))
        })
        .collect()
}

pub async fn put_address(cx: &mut WriteCx<'_>, row: &Address) -> Result<()> {
    sqlx::query(
        "INSERT INTO net_address (space, branch, on_main, thing, vrf, subnet, ip, status) \
         VALUES ($1, $2, $3, $4, $5, $6, $7::inet, $8) \
         ON CONFLICT (space, branch, thing) DO UPDATE SET vrf = EXCLUDED.vrf, \
         subnet = EXCLUDED.subnet, ip = EXCLUDED.ip, status = EXCLUDED.status, deleted = false",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.on_main())
    .bind(row.thing)
    .bind(row.vrf)
    .bind(row.subnet)
    .bind(row.ip.to_string())
    .bind(&row.status)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

pub async fn remove_address(cx: &mut WriteCx<'_>, thing: Uuid) -> Result<()> {
    remove_keyed(
        cx,
        "DELETE FROM net_address WHERE space = $1 AND branch = $2 AND thing = $3",
        "INSERT INTO net_address (space, branch, on_main, thing, vrf, subnet, ip, status, deleted) \
         SELECT space, $2, false, thing, vrf, subnet, ip, status, true FROM net_address \
         WHERE space = $1 AND branch = $3 AND thing = $4 ON CONFLICT DO NOTHING",
        thing,
    )
    .await
}

/// A range row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub thing: Uuid,
    pub subnet: Uuid,
    pub span: Interval,
    pub purpose: String,
}

/// The ranges of a subnet.
pub async fn ranges_of(
    conn: &mut Conn,
    sc: &Scope,
    subnet: Uuid,
    family: Family,
) -> Result<Vec<Range>> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(concat!(
        "SELECT r.thing, host(lower(r.span)), host(upper(r.span)), r.purpose ",
        range_view!(),
        "AND r.subnet = $4 ORDER BY r.span"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(subnet)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|(thing, lo, hi, purpose)| {
            let parse = |t: &str| addr::parse_ip(t).map_err(bembel_core::Problem::internal);
            let (lo, hi) = (parse(&lo)?, parse(&hi)?);
            debug_assert_eq!(Family::of(lo), family);
            Ok(Range {
                thing,
                subnet,
                span: (addr::to_int(lo), addr::to_int(hi)),
                purpose,
            })
        })
        .collect()
}

pub async fn put_range(cx: &mut WriteCx<'_>, row: &Range, family: Family) -> Result<()> {
    sqlx::query(
        "INSERT INTO net_range (space, branch, on_main, thing, subnet, span, purpose) \
         VALUES ($1, $2, $3, $4, $5, inetrange($6::inet, $7::inet, '[]'), $8) \
         ON CONFLICT (space, branch, thing) DO UPDATE SET subnet = EXCLUDED.subnet, \
         span = EXCLUDED.span, purpose = EXCLUDED.purpose, deleted = false",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.on_main())
    .bind(row.thing)
    .bind(row.subnet)
    .bind(addr::from_int(family, row.span.0).to_string())
    .bind(addr::from_int(family, row.span.1).to_string())
    .bind(&row.purpose)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

pub async fn remove_range(cx: &mut WriteCx<'_>, thing: Uuid) -> Result<()> {
    remove_keyed(
        cx,
        "DELETE FROM net_range WHERE space = $1 AND branch = $2 AND thing = $3",
        "INSERT INTO net_range (space, branch, on_main, thing, subnet, span, purpose, deleted) \
         SELECT space, $2, false, thing, subnet, span, purpose, true FROM net_range \
         WHERE space = $1 AND branch = $3 AND thing = $4 ON CONFLICT DO NOTHING",
        thing,
    )
    .await
}

/// A span row of a network pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub pool: Uuid,
    pub span: Interval,
    pub holder: Option<Uuid>,
    pub hold: Option<Uuid>,
}

type SpanTuple = (Uuid, String, String, Option<Uuid>, Option<Uuid>);

fn span_of(row: SpanTuple) -> Result<Span> {
    let (pool, lo, hi, holder, hold) = row;
    let parse = |t: &str| addr::parse_ip(t).map_err(bembel_core::Problem::internal);
    Ok(Span {
        pool,
        span: (addr::to_int(parse(&lo)?), addr::to_int(parse(&hi)?)),
        holder,
        hold,
    })
}

/// The spans of a pool that the branch sees and that count as taken: the
/// allocations, and the holds other than those of the branch and its
/// change set. `holder` leaves out the spans of one holder.
pub async fn taken(conn: &mut Conn, sc: &Scope, pool: Uuid, holder: Uuid) -> Result<Vec<Span>> {
    let rows: Vec<SpanTuple> = sqlx::query_as(concat!(
        "SELECT s.pool, host(lower(s.span)), host(upper(s.span)), s.holder, s.hold ",
        span_view!(),
        "AND s.pool = $4 AND s.holder IS DISTINCT FROM $5 \
         AND (s.hold IS NULL OR s.hold NOT IN \
           (SELECT h.id FROM hold h WHERE h.branch = $2 OR h.change_set = $6)) \
         ORDER BY s.span"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(pool)
    .bind(holder)
    .bind(sc.change_set)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(span_of).collect()
}

/// One span of a pool that the branch sees, that counts as taken (see
/// [`taken`]) and that overlaps `span`.
pub async fn overlapping(
    conn: &mut Conn,
    sc: &Scope,
    pool: Uuid,
    family: Family,
    span: Interval,
    holder: Uuid,
) -> Result<Option<Span>> {
    let row: Option<SpanTuple> = sqlx::query_as(concat!(
        "SELECT s.pool, host(lower(s.span)), host(upper(s.span)), s.holder, s.hold ",
        span_view!(),
        "AND s.pool = $4 AND s.holder IS DISTINCT FROM $5 \
         AND (s.hold IS NULL OR s.hold NOT IN \
           (SELECT h.id FROM hold h WHERE h.branch = $2 OR h.change_set = $6)) \
         AND s.span && inetrange($7::inet, $8::inet, '[]') ORDER BY s.span LIMIT 1"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(pool)
    .bind(holder)
    .bind(sc.change_set)
    .bind(addr::from_int(family, span.0).to_string())
    .bind(addr::from_int(family, span.1).to_string())
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(span_of).transpose()
}

/// All spans of a pool that the branch sees, with all holds.
pub async fn all_spans(conn: &mut Conn, sc: &Scope, pool: Uuid) -> Result<Vec<Span>> {
    let rows: Vec<SpanTuple> = sqlx::query_as(concat!(
        "SELECT s.pool, host(lower(s.span)), host(upper(s.span)), s.holder, s.hold ",
        span_view!(),
        "AND s.pool = $4 ORDER BY s.span"
    ))
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(pool)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(span_of).collect()
}

/// The spans of a hold.
pub async fn hold_spans(conn: &mut Conn, space: i16, hold: Uuid) -> Result<Vec<Span>> {
    let rows: Vec<SpanTuple> = sqlx::query_as(
        "SELECT s.pool, host(lower(s.span)), host(upper(s.span)), s.holder, s.hold \
         FROM net_span s WHERE s.space = $1 AND s.hold = $2 AND NOT s.deleted ORDER BY s.span",
    )
    .bind(space)
    .bind(hold)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(span_of).collect()
}

/// Removes the spans of a holder on the branch of the transaction. On a
/// branch, tombstones hide the main spans of the holder.
pub async fn remove_spans_of(cx: &mut WriteCx<'_>, holder: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM net_span WHERE space = $1 AND branch = $2 AND holder = $3")
        .bind(cx.space.id)
        .bind(cx.branch.id)
        .bind(holder)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    if !cx.on_main() {
        sqlx::query(
            "INSERT INTO net_span (space, branch, on_main, pool, span, holder, deleted) \
             SELECT space, $2, false, pool, span, holder, true FROM net_span \
             WHERE space = $1 AND branch = $3 AND holder = $4 ON CONFLICT DO NOTHING",
        )
        .bind(cx.space.id)
        .bind(cx.branch.id)
        .bind(cx.main)
        .bind(holder)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    }
    Ok(())
}

/// Writes a span of a holder on the branch of the transaction. A span that
/// a live row of the branch takes gives `409 pool.overlap`; on main the
/// exclusion constraint also guards it.
pub async fn put_span(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    family: Family,
    span: Interval,
    holder: Uuid,
) -> Result<()> {
    let done = sqlx::query(
        "INSERT INTO net_span (space, branch, on_main, pool, span, holder) \
         VALUES ($1, $2, $3, $4, inetrange($5::inet, $6::inet, '[]'), $7) \
         ON CONFLICT (space, branch, pool, span) DO UPDATE SET holder = EXCLUDED.holder, \
         hold = NULL, deleted = false WHERE net_span.deleted",
    )
    .bind(cx.space.id)
    .bind(cx.branch.id)
    .bind(cx.on_main())
    .bind(pool)
    .bind(addr::from_int(family, span.0).to_string())
    .bind(addr::from_int(family, span.1).to_string())
    .bind(holder)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    if done.rows_affected() == 0 {
        return Err(super::overlap(family, span));
    }
    Ok(())
}

/// Writes a span of a hold on main.
pub async fn put_hold_span(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    family: Family,
    span: Interval,
    hold: Uuid,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO net_span (space, branch, on_main, pool, span, hold) \
         VALUES ($1, $2, true, $3, inetrange($4::inet, $5::inet, '[]'), $6)",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(pool)
    .bind(addr::from_int(family, span.0).to_string())
    .bind(addr::from_int(family, span.1).to_string())
    .bind(hold)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

/// Removes the spans of a hold.
pub async fn remove_hold_spans(conn: &mut Conn, space: i16, hold: Uuid) -> Result<u64> {
    let done = sqlx::query("DELETE FROM net_span WHERE space = $1 AND hold = $2")
        .bind(space)
        .bind(hold)
        .execute(conn)
        .await
        .db()?;
    Ok(done.rows_affected())
}

/// The change set holds on main that overlap a span of a pool.
pub async fn change_set_holds_over(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    pool: Uuid,
    family: Family,
    span: Interval,
) -> Result<Vec<Span>> {
    let rows: Vec<SpanTuple> = sqlx::query_as(
        "SELECT s.pool, host(lower(s.span)), host(upper(s.span)), s.holder, s.hold \
         FROM net_span s JOIN hold h ON h.id = s.hold \
         WHERE s.space = $1 AND s.branch = $2 AND s.pool = $3 AND NOT s.deleted \
         AND h.change_set IS NOT NULL \
         AND s.span && inetrange($4::inet, $5::inet, '[]') ORDER BY s.span",
    )
    .bind(space)
    .bind(main)
    .bind(pool)
    .bind(addr::from_int(family, span.0).to_string())
    .bind(addr::from_int(family, span.1).to_string())
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(span_of).collect()
}

/// Removes one hold span row on main.
pub async fn remove_hold_span(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    family: Family,
    span: Interval,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM net_span WHERE space = $1 AND branch = $2 AND pool = $3 \
         AND span = inetrange($4::inet, $5::inet, '[]') AND hold IS NOT NULL",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(pool)
    .bind(addr::from_int(family, span.0).to_string())
    .bind(addr::from_int(family, span.1).to_string())
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

/// Removes all rows of a branch from the tables of the pack.
pub async fn drop_branch(conn: &mut Conn, space: i16, branch: Uuid) -> Result<()> {
    for statement in [
        "DELETE FROM net_prefix WHERE space = $1 AND branch = $2 AND NOT on_main",
        "DELETE FROM net_address WHERE space = $1 AND branch = $2 AND NOT on_main",
        "DELETE FROM net_range WHERE space = $1 AND branch = $2 AND NOT on_main",
        "DELETE FROM net_span WHERE space = $1 AND branch = $2 AND NOT on_main",
    ] {
        sqlx::query(statement)
            .bind(space)
            .bind(branch)
            .execute(&mut *conn)
            .await
            .db()?;
    }
    Ok(())
}
