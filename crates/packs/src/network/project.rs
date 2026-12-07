//! The projection of Network records to the pack rows, with the checks
//! of each command. See `design/primitives#network-pack`.

use std::net::IpAddr;

use bembel_core::{Code, Problem, Result, Values};
use bembel_engine::WriteCx;
use bembel_engine::pack::RecordChange;
use ipnet::IpNet;
use serde_json::json;
use uuid::Uuid;

use super::addr::{self, Family};
use super::rows::{self, Prefix};
use super::{overlap, reserved_vids};
use crate::overlay::{self, Scope, get_bool, get_i64, get_ref, get_str, invalid, is_join};
use crate::spans::Interval;

pub async fn project(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    match change.kind.name.name.as_str() {
        "prefix" => prefix(cx, change).await,
        "address" => address(cx, change).await,
        "range" => range(cx, change).await,
        "vlan" => vlan(cx, change).await,
        "zone" => zone(cx, change).await,
        "dhcp-scope" => scope(cx, change).await,
        _ => Ok(()),
    }
}

fn after<'a>(change: &RecordChange<'a>) -> Option<&'a Values> {
    overlay::values_of(change.after)
}

fn ip_of(values: &Values, field: &str) -> Result<Option<IpAddr>> {
    get_str(values, field)
        .map(|text| addr::parse_ip(text).map_err(|e| invalid(field, e)))
        .transpose()
}

fn cidr_of(values: &Values, field: &str) -> Result<Option<IpNet>> {
    get_str(values, field)
        .map(|text| addr::parse_cidr(text).map_err(|e| invalid(field, e)))
        .transpose()
}

fn uuid_of(values: &Values, field: &str) -> Option<Uuid> {
    get_ref(values, field).map(|id| id.uuid())
}

/// The prefixes of a sorted list that no other prefix of the list
/// contains: the direct children of the prefix that holds the list.
fn direct(mut inner: Vec<Prefix>) -> Vec<Prefix> {
    inner.sort_by_key(|p| (addr::to_int(p.cidr.network()), p.cidr.prefix_len()));
    let mut stack: Vec<IpNet> = Vec::new();
    let mut out = Vec::new();
    for p in inner {
        while stack.last().is_some_and(|top| !top.contains(&p.cidr)) {
            stack.pop();
        }
        if stack.is_empty() {
            out.push(p.clone());
        }
        stack.push(p.cidr);
    }
    out
}

/// True when the prefix record says `is-pool`.
async fn is_pool(cx: &mut WriteCx<'_>, sc: &Scope, prefix: &Prefix) -> Result<bool> {
    if prefix.is_subnet() {
        return Ok(false);
    }
    let record = overlay::record(cx.conn, sc, prefix.thing).await?;
    Ok(record.is_some_and(|r| get_bool(&r.values, "network/prefix.is-pool") == Some(true)))
}

/// Moves a prefix span into the pool of its parent.
async fn place_in(
    cx: &mut WriteCx<'_>,
    sc: &Scope,
    pool: Option<&Prefix>,
    child: &Prefix,
) -> Result<()> {
    rows::remove_spans_of(cx, child.thing).await?;
    let Some(pool) = pool else { return Ok(()) };
    let family = Family::of(child.cidr.addr());
    let span = addr::interval(&child.cidr);
    if is_join(cx) {
        cut_change_set_holds(cx, pool.thing, family, span).await?;
    }
    if rows::overlapping(cx.conn, sc, pool.thing, family, span, child.thing)
        .await?
        .is_some()
    {
        return Err(overlap(family, span));
    }
    rows::put_span(cx, pool.thing, family, span, child.thing).await
}

async fn prefix(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let sc = Scope::of(cx);
    let id = change.id.uuid();
    let old = rows::prefix_of(cx.conn, &sc, id).await?;
    let values = after(change);
    let fields = match values {
        Some(v) => {
            let vrf = uuid_of(v, "network/prefix.vrf");
            let cidr = cidr_of(v, "network/prefix.cidr")?;
            let role = get_str(v, "network/prefix.role").map(str::to_owned);
            match (vrf, cidr, role) {
                (Some(vrf), Some(cidr), Some(role)) => Some(Prefix {
                    thing: id,
                    vrf,
                    cidr,
                    role,
                }),
                _ => None,
            }
        }
        None => None,
    };
    let Some(new) = fields else {
        if let Some(old) = old {
            remove_prefix(cx, &sc, &old).await?;
        }
        return Ok(());
    };
    let containing = rows::containing(cx.conn, &sc, new.vrf, &new.cidr).await?;
    if containing
        .iter()
        .any(|p| p.thing != id && p.cidr == new.cidr)
    {
        return Err(Problem::new(Code::PoolOverlap).detail(format!(
            "the prefix {} exists in the VRF",
            addr::cidr_text(&new.cidr)
        )));
    }
    let parent = containing
        .iter()
        .find(|p| p.thing != id && p.cidr != new.cidr)
        .cloned();
    let inner: Vec<Prefix> = rows::inside(cx.conn, &sc, new.vrf, &new.cidr)
        .await?
        .into_iter()
        .filter(|p| p.thing != id)
        .collect();
    if !is_join(cx) {
        if parent.as_ref().is_some_and(Prefix::is_subnet) {
            return Err(invalid(
                "network/prefix.cidr",
                "the prefix lies in a subnet; a subnet has no child prefix",
            ));
        }
        if new.is_subnet() && !inner.is_empty() {
            return Err(invalid(
                "network/prefix.role",
                "the prefix holds other prefixes; a subnet has no child prefix",
            ));
        }
        if old.as_ref().is_some_and(Prefix::is_subnet) {
            let held = rows::addresses_of_subnet(cx.conn, &sc, id).await?;
            if !new.is_subnet() && !held.is_empty() {
                return Err(invalid(
                    "network/prefix.role",
                    "the subnet has addresses; a container has no address",
                ));
            }
            if held.iter().any(|(_, ip)| !new.cidr.contains(ip)) {
                return Err(invalid(
                    "network/prefix.cidr",
                    "an address of the subnet lies outside the new CIDR",
                ));
            }
            let family = Family::of(new.cidr.addr());
            let outside = rows::ranges_of(cx.conn, &sc, id, family)
                .await?
                .iter()
                .any(|r| !inside_net(&new.cidr, r.span));
            if outside {
                return Err(invalid(
                    "network/prefix.cidr",
                    "a range of the subnet lies outside the new CIDR",
                ));
            }
        }
    }
    let pool_flag =
        |v: Option<&Values>| v.is_some_and(|v| get_bool(v, "network/prefix.is-pool") == Some(true));
    let now_pool = pool_flag(values);
    let was_pool = pool_flag(overlay::values_of(change.before));
    if old.as_ref() == Some(&new) && was_pool == now_pool {
        // Nothing of the tree or the pools changed.
        return Ok(());
    }
    let parent_pool = match &parent {
        Some(p) if is_pool(cx, &sc, p).await? => Some(p.clone()),
        _ => None,
    };
    place_in(cx, &sc, parent_pool.as_ref(), &new).await?;
    rows::put_prefix(cx, &new).await?;
    if let Some(old) = old.filter(|o| o.vrf != new.vrf || o.cidr != new.cidr) {
        leave(cx, &sc, &old, &new).await?;
    }
    // The direct children of the prefix lie in its pool, if it has one.
    let pool = (!new.is_subnet() && now_pool).then(|| new.clone());
    for child in direct(inner) {
        place_in(cx, &sc, pool.as_ref(), &child).await?;
    }
    Ok(())
}

/// A prefix that moves to another CIDR or VRF leaves its old place. Its
/// old direct children that the new range does not hold move to the pool
/// of their new parent, as when the prefix goes away. The prefix row
/// already holds the new place.
async fn leave(cx: &mut WriteCx<'_>, sc: &Scope, old: &Prefix, new: &Prefix) -> Result<()> {
    let inner: Vec<Prefix> = rows::inside(cx.conn, sc, old.vrf, &old.cidr)
        .await?
        .into_iter()
        .filter(|p| p.thing != new.thing)
        .collect();
    for child in direct(inner) {
        if child.vrf == new.vrf && new.cidr.contains(&child.cidr) {
            continue;
        }
        let parent = rows::containing(cx.conn, sc, child.vrf, &child.cidr)
            .await?
            .into_iter()
            .find(|p| p.thing != child.thing && p.cidr != child.cidr);
        let pool = match &parent {
            Some(p) if is_pool(cx, sc, p).await? => Some(p.clone()),
            _ => None,
        };
        place_in(cx, sc, pool.as_ref(), &child).await?;
    }
    Ok(())
}

fn inside_net(net: &IpNet, (lo, hi): Interval) -> bool {
    let (n_lo, n_hi) = addr::interval(net);
    n_lo <= lo && hi <= n_hi
}

async fn remove_prefix(cx: &mut WriteCx<'_>, sc: &Scope, old: &Prefix) -> Result<()> {
    if !is_join(cx) && old.is_subnet() {
        if !rows::addresses_of_subnet(cx.conn, sc, old.thing)
            .await?
            .is_empty()
        {
            return Err(Problem::new(Code::ValidationFailed)
                .detail("the subnet has addresses; remove them first"));
        }
        let family = Family::of(old.cidr.addr());
        if !rows::ranges_of(cx.conn, sc, old.thing, family)
            .await?
            .is_empty()
        {
            return Err(Problem::new(Code::ValidationFailed)
                .detail("the subnet has ranges; remove them first"));
        }
    }
    rows::remove_spans_of(cx, old.thing).await?;
    rows::remove_prefix(cx, old.thing).await?;
    // The children of the prefix move to the pool of its parent.
    let parent = rows::containing(cx.conn, sc, old.vrf, &old.cidr)
        .await?
        .into_iter()
        .find(|p| p.cidr != old.cidr);
    let pool = match &parent {
        Some(p) if is_pool(cx, sc, p).await? => Some(p.clone()),
        _ => None,
    };
    let inner = rows::inside(cx.conn, sc, old.vrf, &old.cidr).await?;
    for child in direct(inner) {
        place_in(cx, sc, pool.as_ref(), &child).await?;
    }
    Ok(())
}

/// Cuts a span out of the change set holds of a pool. A join does it for
/// each allocation that a branch of the set took inside its hold.
async fn cut_change_set_holds(
    cx: &mut WriteCx<'_>,
    pool: Uuid,
    family: Family,
    (lo, hi): Interval,
) -> Result<()> {
    let holds =
        rows::change_set_holds_over(cx.conn, cx.space.id, cx.main, pool, family, (lo, hi)).await?;
    for held in holds {
        let Some(hold) = held.hold else { continue };
        rows::remove_hold_span(cx, pool, family, held.span).await?;
        if held.span.0 < lo {
            rows::put_hold_span(cx, pool, family, (held.span.0, lo - 1), hold).await?;
        }
        if held.span.1 > hi {
            rows::put_hold_span(cx, pool, family, (hi + 1, held.span.1), hold).await?;
        }
    }
    Ok(())
}

async fn address(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let sc = Scope::of(cx);
    let id = change.id.uuid();
    let fields = match after(change) {
        Some(v) => {
            let ip = ip_of(v, "network/address.ip")?;
            let status = get_str(v, "network/address.status").unwrap_or("allocated");
            uuid_of(v, "network/address.vrf")
                .zip(ip)
                .map(|(vrf, ip)| (vrf, ip, status.to_owned()))
        }
        None => None,
    };
    let Some((vrf, ip, status)) = fields else {
        rows::remove_spans_of(cx, id).await?;
        rows::remove_address(cx, id).await?;
        return Ok(());
    };
    let host = IpNet::from(ip);
    let subnet = rows::containing(cx.conn, &sc, vrf, &host)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            invalid(
                "network/address.ip",
                "no prefix of the VRF holds the address",
            )
        })?;
    if !subnet.is_subnet() {
        return Err(invalid(
            "network/address.ip",
            format!(
                "the smallest prefix that holds the address, {}, is a container; a container has no address",
                addr::cidr_text(&subnet.cidr)
            ),
        ));
    }
    if addr::is_skipped(&subnet.cidr, ip) {
        return Err(invalid(
            "network/address.ip",
            format!(
                "{ip} is the network or broadcast address of {}",
                addr::cidr_text(&subnet.cidr)
            ),
        ));
    }
    let family = Family::of(ip);
    let n = addr::to_int(ip);
    if !is_join(cx) {
        let ranges = rows::ranges_of(cx.conn, &sc, subnet.thing, family).await?;
        if ranges
            .iter()
            .any(|r| r.purpose == "dhcp-pool" && r.span.0 <= n && n <= r.span.1)
        {
            return Err(Problem::new(Code::PoolOverlap)
                .detail(format!("{ip} lies in a dhcp-pool range"))
                .with("span", ip.to_string()));
        }
    }
    if rows::address_with_ip(cx.conn, &sc, vrf, ip, id)
        .await?
        .is_some()
    {
        return Err(Problem::new(Code::PoolOverlap)
            .detail(format!("the VRF has the address {ip}"))
            .with("span", ip.to_string()));
    }
    rows::remove_spans_of(cx, id).await?;
    if is_join(cx) {
        cut_change_set_holds(cx, subnet.thing, family, (n, n)).await?;
    }
    if rows::overlapping(cx.conn, &sc, subnet.thing, family, (n, n), id)
        .await?
        .is_some()
    {
        return Err(overlap(family, (n, n)));
    }
    rows::put_span(cx, subnet.thing, family, (n, n), id).await?;
    rows::put_address(
        cx,
        &rows::Address {
            thing: id,
            vrf,
            subnet: subnet.thing,
            ip,
            status,
        },
    )
    .await
}

async fn range(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let sc = Scope::of(cx);
    let id = change.id.uuid();
    let fields = match after(change) {
        Some(v) => {
            let first = ip_of(v, "network/range.first")?;
            let last = ip_of(v, "network/range.last")?;
            let purpose = get_str(v, "network/range.purpose").map(str::to_owned);
            match (uuid_of(v, "network/range.subnet"), first, last, purpose) {
                (Some(s), Some(f), Some(l), Some(p)) => Some((s, f, l, p)),
                _ => None,
            }
        }
        None => None,
    };
    let Some((subnet, first, last, purpose)) = fields else {
        rows::remove_range(cx, id).await?;
        return Ok(());
    };
    let family = Family::of(first);
    let span = (addr::to_int(first), addr::to_int(last));
    if !is_join(cx) {
        let net = rows::prefix_of(cx.conn, &sc, subnet)
            .await?
            .filter(Prefix::is_subnet)
            .ok_or_else(|| invalid("network/range.subnet", "the subnet is not a subnet prefix"))?;
        if Family::of(last) != family || span.0 > span.1 {
            return Err(invalid("network/range.last", "a range needs first <= last"));
        }
        if !net.cidr.contains(&first) || !net.cidr.contains(&last) {
            return Err(invalid(
                "network/range.first",
                format!("the range lies outside {}", addr::cidr_text(&net.cidr)),
            ));
        }
        if purpose == "dhcp-pool" {
            let held = rows::addresses_of_subnet(cx.conn, &sc, subnet).await?;
            if let Some((_, ip)) = held.iter().find(|(_, ip)| {
                let n = addr::to_int(*ip);
                span.0 <= n && n <= span.1
            }) {
                return Err(Problem::new(Code::PoolOverlap)
                    .detail(format!("the address {ip} lies in the dhcp-pool range")));
            }
        }
    }
    let ranges = rows::ranges_of(cx.conn, &sc, subnet, family).await?;
    if ranges
        .iter()
        .any(|r| r.thing != id && r.span.0 <= span.1 && span.0 <= r.span.1)
    {
        return Err(overlap(family, span));
    }
    rows::put_range(
        cx,
        &rows::Range {
            thing: id,
            subnet,
            span,
            purpose,
        },
        family,
    )
    .await
}

async fn vlan(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    if is_join(cx) {
        return Ok(());
    }
    let Some(values) = after(change) else {
        return Ok(());
    };
    let (Some(domain), Some(vid)) = (
        uuid_of(values, "network/vlan.domain"),
        get_i64(values, "network/vlan.vid"),
    ) else {
        return Ok(());
    };
    let sc = Scope::of(cx);
    let Some(record) = overlay::record(cx.conn, &sc, domain).await? else {
        return Ok(());
    };
    let reserved = reserved_vids(get_str(&record.values, "network/vlan-domain.reserved"));
    if reserved.iter().any(|&(lo, hi)| lo <= vid && vid <= hi) {
        return Err(Problem::new(Code::PoolOverlap)
            .detail(format!("the VID {vid} is reserved in its domain"))
            .with("span", json!({"from": vid, "to": vid})));
    }
    Ok(())
}

async fn zone(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let Some(values) = after(change) else {
        return Ok(());
    };
    let Some(net) = cidr_of(values, "network/zone.reverse-of")? else {
        if get_str(values, "network/zone.name").is_none() && !is_join(cx) {
            return Err(invalid("network/zone.name", "a forward zone needs a name"));
        }
        return Ok(());
    };
    let name = addr::reverse_zone(&net).map_err(|e| invalid("network/zone.reverse-of", e))?;
    match get_str(values, "network/zone.name") {
        Some(given) if given == name => Ok(()),
        Some(given) => Err(invalid(
            "network/zone.name",
            format!(
                "the reverse zone of {} has the name {name}, not {given}",
                addr::cidr_text(&net)
            ),
        )),
        None => {
            let field = overlay::path("network/zone.name");
            overlay::rewrite(cx, change.id.uuid(), |v| {
                v.insert(field, json!(name));
            })
            .await
        }
    }
}

async fn scope(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let Some(values) = after(change) else {
        return Ok(());
    };
    const KEA_ID: &str = "network/dhcp-scope.kea-id";
    let given = get_i64(values, KEA_ID);
    let before = change.before.and_then(|b| get_i64(&b.values, KEA_ID));
    if is_join(cx) {
        return Ok(());
    }
    if let Some(subnet) = uuid_of(values, "network/dhcp-scope.subnet") {
        let sc = Scope::of(cx);
        if rows::prefix_of(cx.conn, &sc, subnet)
            .await?
            .is_none_or(|p| !p.is_subnet())
        {
            return Err(invalid(
                "network/dhcp-scope.subnet",
                "the subnet of a scope is a subnet prefix",
            ));
        }
    }
    let kea_id = match (before, given) {
        (Some(b), Some(g)) if b == g => return Ok(()),
        (None, None) => {
            let next: i64 = sqlx::query_scalar("SELECT nextval('net_kea_id')")
                .fetch_one(&mut *cx.conn)
                .await
                .map_err(Problem::internal)?;
            next
        }
        (Some(b), None) => b,
        (_, Some(_)) => {
            return Err(invalid(
                KEA_ID,
                "the pack sets kea-id; a command never sets it",
            ));
        }
    };
    let field = overlay::path(KEA_ID);
    overlay::rewrite(cx, change.id.uuid(), |v| {
        v.insert(field, json!(kea_id));
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(cidr: &str) -> Prefix {
        Prefix {
            thing: Uuid::new_v4(),
            vrf: Uuid::nil(),
            cidr: addr::parse_cidr(cidr).unwrap(),
            role: "container".into(),
        }
    }

    #[test]
    fn direct_children() {
        let inner = vec![
            p("192.0.2.0/26"),
            p("192.0.2.0/25"),
            p("192.0.2.128/26"),
            p("192.0.2.64/27"),
            p("192.0.2.192/26"),
        ];
        let got: Vec<String> = direct(inner)
            .iter()
            .map(|p| addr::cidr_text(&p.cidr))
            .collect();
        assert_eq!(got, ["192.0.2.0/25", "192.0.2.128/26", "192.0.2.192/26"]);
    }
}
