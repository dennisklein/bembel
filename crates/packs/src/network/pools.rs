//! The pools of the Network pack: the address pool of a subnet, the
//! prefix pool of an `is-pool` container, and the VLAN pool of a domain.
//! See `design/primitives#network-pack`.

use bembel_core::command::{PoolSize, Strategy};
use bembel_core::{Code, Problem, Result};
use bembel_engine::WriteCx;
use bembel_engine::pack::{HoldChange, PoolRequest};
use ipnet::IpNet;
use serde_json::{Value, json};

use super::addr::{self, Family};
use super::rows::{self, Prefix};
use super::{overlap, reserved_vids};
use crate::int_pool;
use crate::overlay::{self, Scope, get_bool, get_str};
use crate::spans::{self, Interval};

/// The most addresses that one allocation takes.
pub const MAX_COUNT: u64 = 65_536;

/// The highest VID.
const MAX_VID: i64 = 4094;

fn invalid(message: impl Into<String>) -> Problem {
    Problem::validation("/size", message)
}

fn exhausted(free: u128) -> Problem {
    Problem::new(Code::PoolExhausted)
        .detail("no free span of the requested size")
        .with("free", free.to_string())
}

/// The kind of a network pool.
enum Pool {
    /// A subnet: a pool of host addresses.
    Addresses(Prefix),
    /// An `is-pool` container: a pool of child prefixes.
    Prefixes(Prefix),
}

async fn pool_of(cx: &mut WriteCx<'_>, sc: &Scope, request: &PoolRequest<'_>) -> Result<Pool> {
    if !request.name.is_empty() {
        return Err(Problem::validation(
            "/pool",
            "a prefix has one pool without a name",
        ));
    }
    let prefix = rows::prefix_of(cx.conn, sc, request.pool.uuid())
        .await?
        .ok_or_else(|| Problem::validation("/pool", "the prefix has no VRF, CIDR or role"))?;
    if prefix.is_subnet() {
        return Ok(Pool::Addresses(prefix));
    }
    let record = overlay::record(cx.conn, sc, prefix.thing).await?;
    if record.is_some_and(|r| get_bool(&r.values, "network/prefix.is-pool") == Some(true)) {
        Ok(Pool::Prefixes(prefix))
    } else {
        Err(Problem::validation(
            "/pool",
            "the container is not a pool; set is-pool",
        ))
    }
}

/// Chooses a span of a network pool. `None`: the pool is not a pool of
/// the Network pack.
pub async fn choose(cx: &mut WriteCx<'_>, request: &PoolRequest<'_>) -> Result<Option<Value>> {
    if request.pool_kind.team != "network" {
        return Ok(None);
    }
    match request.pool_kind.name.as_str() {
        "prefix" => choose_net(cx, request).await.map(Some),
        "vlan-domain" => choose_vid(cx, request).await.map(Some),
        _ => Ok(None),
    }
}

/// The parts of the pool domain that a request may take. Inside a hold,
/// only the spans of the hold.
async fn hold_domain(
    cx: &mut WriteCx<'_>,
    request: &PoolRequest<'_>,
    domain: Vec<Interval>,
) -> Result<Vec<Interval>> {
    let Some(hold) = request.hold else {
        return Ok(domain);
    };
    let held: Vec<Interval> = rows::hold_spans(cx.conn, cx.space.id, hold.id.uuid())
        .await?
        .into_iter()
        .filter(|s| s.pool == request.pool.uuid())
        .map(|s| s.span)
        .collect();
    // The domain without the parts outside the hold.
    let outside = spans::free(&domain, &held);
    Ok(spans::free(&domain, &outside))
}

async fn choose_net(cx: &mut WriteCx<'_>, request: &PoolRequest<'_>) -> Result<Value> {
    let sc = Scope::of(cx);
    let pool = pool_of(cx, &sc, request).await?;
    let (prefix, is_subnet) = match &pool {
        Pool::Addresses(p) => (p, true),
        Pool::Prefixes(p) => (p, false),
    };
    let family = Family::of(prefix.cidr.addr());
    let mut taken: Vec<Interval> = rows::all_spans(cx.conn, &sc, prefix.thing)
        .await?
        .into_iter()
        .filter(|s| request.hold.is_none_or(|h| s.hold != Some(h.id.uuid())))
        .map(|s| s.span)
        .collect();
    let base = if is_subnet {
        addr::hosts(&prefix.cidr)
    } else {
        addr::interval(&prefix.cidr)
    };
    let domain = hold_domain(cx, request, vec![base]).await?;
    let ranges = if is_subnet {
        rows::ranges_of(cx.conn, &sc, prefix.thing, family).await?
    } else {
        Vec::new()
    };
    // The size of the request and the alignment of its start. `None`: an
    // exact span of any size.
    let sized = match (is_subnet, request.size) {
        (true, None) if request.strategy == Strategy::Exact => None,
        (true, None) => Some((1, 1)),
        (true, Some(PoolSize::Count(n))) if (1..=MAX_COUNT).contains(n) => {
            Some((u128::from(*n), 1))
        }
        (true, Some(PoolSize::Count(_))) => {
            return Err(invalid(format!("a count lies from 1 to {MAX_COUNT}")));
        }
        (true, Some(PoolSize::Text(_))) => {
            return Err(invalid("the size in an address pool is a count"));
        }
        (false, None) if request.strategy == Strategy::Exact => None,
        (false, size) => {
            let len = prefix_length(size, &prefix.cidr)?;
            let block = 1u128 << (family.bits() - len);
            Some((block, block))
        }
    };

    if request.strategy == Strategy::Exact {
        let text = request.span.and_then(Value::as_str).ok_or_else(|| {
            Problem::validation("/span", "exact needs a span in the form of the pool")
        })?;
        let (span_family, span) =
            addr::parse_span(text).map_err(|e| Problem::validation("/span", e))?;
        if span_family != family || !spans::is_free(&domain, span) {
            return Err(Problem::validation(
                "/span",
                format!("{text} is not a span of the pool"),
            ));
        }
        let length = span.1 - span.0 + 1;
        if sized.is_some_and(|(size, _)| size != length) {
            return Err(Problem::validation(
                "/span",
                "the span does not have the size",
            ));
        }
        if !is_subnet && (!text.contains('/') || length == addr::size(&prefix.cidr)) {
            return Err(Problem::validation(
                "/span",
                "an exact span in a prefix pool is a child CIDR",
            ));
        }
        // `exact` may take reserved and infrastructure ranges, never a
        // dhcp-pool range.
        taken.extend(
            ranges
                .iter()
                .filter(|r| r.purpose == "dhcp-pool")
                .map(|r| r.span),
        );
        if !spans::is_free(&spans::free(&domain, &taken), span) {
            return Err(overlap(family, span));
        }
        return Ok(json!(addr::span_text(family, span)));
    }
    let (size, align) = sized.unwrap_or((1, 1));

    // `first`, `last` and `best-fit` skip all ranges.
    taken.extend(ranges.iter().map(|r| r.span));
    let free = spans::free(&domain, &taken);
    let span = spans::choose(&free, size, align, request.strategy)
        .ok_or_else(|| exhausted(spans::count(&free)))?;
    Ok(json!(addr::span_text(family, span)))
}

/// The prefix length of a request in a prefix pool: `"/26"`.
fn prefix_length(size: Option<&PoolSize>, container: &IpNet) -> Result<u8> {
    let Some(PoolSize::Text(text)) = size else {
        return Err(invalid(
            "the size in a prefix pool is a prefix length, for example \"/26\"",
        ));
    };
    let len: u8 = text
        .strip_prefix('/')
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| invalid(format!("{text:?} is not a prefix length")))?;
    if len <= container.prefix_len() || len > container.max_prefix_len() {
        return Err(invalid(format!(
            "the length lies from /{} to /{}",
            container.prefix_len() + 1,
            container.max_prefix_len()
        )));
    }
    Ok(len)
}

/// The VIDs that a VLAN domain may give: 1 to 4094 without its reserved
/// VIDs.
async fn vid_domain(cx: &mut WriteCx<'_>, sc: &Scope, domain: uuid::Uuid) -> Result<Vec<Interval>> {
    let record = overlay::record(cx.conn, sc, domain).await?;
    let reserved = reserved_vids(
        record
            .as_ref()
            .and_then(|r| get_str(&r.values, "network/vlan-domain.reserved")),
    );
    let reserved: Vec<Interval> = reserved
        .into_iter()
        .map(|(lo, hi)| (lo as u128, hi as u128))
        .collect();
    Ok(spans::free(&[(1, MAX_VID as u128)], &reserved))
}

async fn choose_vid(cx: &mut WriteCx<'_>, request: &PoolRequest<'_>) -> Result<Value> {
    let sc = Scope::of(cx);
    let pool = request.pool.uuid();
    let base = vid_domain(cx, &sc, pool).await?;
    let domain = match request.hold {
        None => base,
        Some(hold) => {
            let held: Vec<Interval> = sqlx::query_as::<_, (i64, i64)>(
                "SELECT lower(span), upper(span) - 1 FROM pool_span WHERE space = $1 AND hold = $2",
            )
            .bind(cx.space.id)
            .bind(hold.id.uuid())
            .fetch_all(&mut *cx.conn)
            .await
            .map_err(Problem::internal)?
            .into_iter()
            .map(|(lo, hi)| (lo as u128, hi as u128))
            .collect();
            let outside = spans::free(&base, &held);
            spans::free(&base, &outside)
        }
    };
    let taken: Vec<Interval> = int_pool::all_spans(cx.conn, &sc, pool, request.name)
        .await?
        .into_iter()
        .filter(|s| request.hold.is_none_or(|h| s.hold != Some(h.id.uuid())))
        .map(|s| (s.lo as u128, s.hi as u128))
        .collect();
    let free = spans::free(&domain, &taken);
    let count = match request.size {
        None => 1,
        Some(PoolSize::Count(n)) if (1..=MAX_VID as u64).contains(n) => u128::from(*n),
        Some(_) => return Err(invalid("the size in a VLAN pool is a count of VIDs")),
    };
    let span = if request.strategy == Strategy::Exact {
        let span = request
            .span
            .ok_or_else(|| Problem::validation("/span", "exact needs a span {from, to}"))?;
        let from = span.get("from").and_then(Value::as_i64);
        let to = span.get("to").and_then(Value::as_i64).or(from);
        let (Some(from), Some(to)) = (from, to) else {
            return Err(Problem::validation(
                "/span",
                "exact needs a span {from, to}",
            ));
        };
        if from < 1 || to < from || to > MAX_VID {
            return Err(Problem::validation("/span", "VIDs lie from 1 to 4094"));
        }
        let span = (from as u128, to as u128);
        if !spans::is_free(&free, span) {
            return Err(int_pool::overlap(request.name, from, to));
        }
        span
    } else {
        spans::choose(&free, count, 1, request.strategy)
            .ok_or_else(|| exhausted(spans::count(&free)))?
    };
    Ok(json!({"from": span.0 as i64, "to": span.1 as i64}))
}

/// Writes or ends the rows of a hold on a prefix pool. `false`: the pool
/// is not a pool of the pack whose rows the pack writes. VLAN pools are
/// integer pools of the engine.
pub async fn project_hold(cx: &mut WriteCx<'_>, change: &HoldChange<'_>) -> Result<bool> {
    if change.pool_kind.team != "network" || change.pool_kind.name != "prefix" {
        return Ok(false);
    }
    let hold = change.hold.id.uuid();
    rows::remove_hold_spans(cx.conn, cx.space.id, hold).await?;
    if change.ended {
        return Ok(true);
    }
    let text = change
        .hold
        .span
        .as_str()
        .ok_or_else(|| Problem::validation("/span", "a network span is a string"))?;
    let (family, span) = addr::parse_span(text).map_err(|e| Problem::validation("/span", e))?;
    let main = Scope {
        space: cx.space.id,
        branch: cx.main,
        main: cx.main,
        change_set: None,
    };
    let pool = change.pool.uuid();
    let prefix = rows::prefix_of(cx.conn, &main, pool)
        .await?
        .ok_or_else(|| Problem::validation("/pool", "main has no such prefix"))?;
    let domain = addr::interval(&prefix.cidr);
    if Family::of(prefix.cidr.addr()) != family || span.0 < domain.0 || span.1 > domain.1 {
        return Err(Problem::validation(
            "/span",
            format!("{text} lies outside {}", addr::cidr_text(&prefix.cidr)),
        ));
    }
    if rows::overlapping(cx.conn, &main, pool, family, span, uuid::Uuid::nil())
        .await?
        .is_some()
    {
        return Err(overlap(family, span));
    }
    rows::put_hold_span(cx, pool, family, span, hold).await?;
    Ok(true)
}
