//! The findings of the Network pack. See `design/primitives#network-pack`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::Result;
use bembel_core::id::{Ulid, to_uuid};
use bembel_core::record::{Finding, Level};
use bembel_engine::WriteCx;
use serde_json::json;
use uuid::Uuid;

use super::dns;
use super::model::{self, Loaded, Net};
use crate::overlay::Scope;

/// An address with an `fqdn` that no zone holds in a view.
pub const NO_ZONE: &str = "dns.no-zone";
/// Two PTR records with one name in one view.
pub const PTR_TAKEN: &str = "dns.ptr-taken";
/// A subnet whose addresses no reverse zone holds in a view.
pub const NO_REVERSE_ZONE: &str = "dns.no-reverse-zone";
/// A manual DNS record that fails the record checks.
pub const RECORD_INVALID: &str = "dns.record-invalid";

/// The findings of a set of network records, from the records that the
/// branch sees.
pub fn of(net: &Net, input: &[Uuid], seq: i64) -> Vec<Finding> {
    let mut out = Vec::new();
    let finding = |id: &bembel_core::ThingId, rule: &str, level, message: String| Finding {
        thing: id.clone(),
        rule: rule.to_owned(),
        level,
        message,
        first_seq: seq,
    };
    for address in net
        .addresses
        .iter()
        .filter(|a| input.contains(&a.id.uuid()))
    {
        let Some(fqdn) = address.fqdn.as_deref().filter(|_| address.is_live()) else {
            continue;
        };
        let views = net.views_of(address.vrf, address.ip);
        let missing: Vec<&str> = views
            .iter()
            .filter(|v| dns::forward_zone(net, fqdn, v).is_none())
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            out.push(finding(
                &address.id,
                NO_ZONE,
                Level::Warning,
                format!("No zone holds {fqdn} in the view {}.", missing.join(", ")),
            ));
        }
        for view in &views {
            if dns::reverse_zone(net, address.ip, view).is_none() {
                continue;
            }
            let other = net.addresses.iter().find(|o| {
                o.id != address.id
                    && o.is_live()
                    && o.ip == address.ip
                    && o.fqdn.is_some()
                    && net.views_of(o.vrf, o.ip).contains(view)
            });
            if let Some(other) = other {
                out.push(finding(
                    &address.id,
                    PTR_TAKEN,
                    Level::Stop,
                    format!(
                        "The PTR record of {} in the view {view} is also the PTR record of {}.",
                        address.ip, other.id
                    ),
                ));
                break;
            }
        }
    }
    for prefix in net
        .prefixes
        .iter()
        .filter(|p| p.subnet && input.contains(&p.id.uuid()))
    {
        let Some(vrf) = net.vrfs.get(&prefix.vrf) else {
            continue;
        };
        let missing: Vec<&str> = vrf
            .views
            .iter()
            .filter(|v| prefix.views.as_ref().is_none_or(|n| n.contains(v)))
            .filter(|v| !dns::has_reverse(net, &prefix.cidr, v))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            out.push(finding(
                &prefix.id,
                NO_REVERSE_ZONE,
                Level::Warning,
                format!(
                    "No reverse zone holds the subnet {} in the view {}.",
                    super::addr::cidr_text(&prefix.cidr),
                    missing.join(", ")
                ),
            ));
        }
    }
    for record in net.manual.iter().filter(|m| input.contains(&m.id.uuid())) {
        let problems = dns::check_manual(net, record);
        if !problems.is_empty() {
            out.push(finding(
                &record.id,
                RECORD_INVALID,
                Level::Stop,
                format!("The DNS record is not valid: {}.", problems.join("; ")),
            ));
        }
    }
    out
}

/// The other live addresses with the IP of a changed address, before and
/// after the change. Their PTR records can clash with it, or no longer.
pub async fn affected(cx: &mut WriteCx<'_>, changed: &[Ulid]) -> Result<Vec<Ulid>> {
    let sc = Scope::of(cx);
    let input: Vec<Uuid> = changed.iter().copied().map(to_uuid).collect();
    let addresses: Vec<Uuid> = crate::overlay::kinds(cx.conn, &input)
        .await?
        .into_iter()
        .filter(|(_, kind)| kind == "network/address")
        .map(|(thing, _)| thing)
        .collect();
    if addresses.is_empty() {
        return Ok(Vec::new());
    }
    let ip = "network/address.ip";
    let mut ips: BTreeSet<String> = model::load_things(cx.conn, &sc, &addresses)
        .await?
        .iter()
        .filter_map(|record| crate::overlay::get_str(&record.values, ip).map(str::to_owned))
        .collect();
    if let Some(seq) = crate::overlay::seq_before(cx) {
        for (_, values) in crate::overlay::values_at(cx.conn, &sc, &addresses, seq).await? {
            ips.extend(crate::overlay::get_str(&values, ip).map(str::to_owned));
        }
    }
    let mut out = BTreeSet::new();
    for value in ips {
        for other in model::load_with(cx.conn, &sc, &json!({ ip: value })).await? {
            if !addresses.contains(&other.uuid()) {
                out.insert(other.id.ulid);
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// Loads what the findings of some things read and returns the findings.
pub async fn findings(cx: &mut WriteCx<'_>, things: &[Ulid]) -> Result<Vec<Finding>> {
    let sc = Scope::of(cx);
    let input: Vec<Uuid> = things.iter().copied().map(to_uuid).collect();
    let records = model::load_things(cx.conn, &sc, &input).await?;
    let relevant: Vec<Loaded> = records
        .into_iter()
        .filter(|r| {
            matches!(
                r.kind.as_str(),
                "network/address" | "network/prefix" | "network/dns-record"
            )
        })
        .collect();
    if relevant.is_empty() {
        return Ok(Vec::new());
    }
    let mut all: BTreeMap<Uuid, Loaded> = BTreeMap::new();
    let context = ["network/vrf", "network/prefix", "network/zone"];
    for record in model::load_seen(cx.conn, &sc, &context).await? {
        all.insert(record.uuid(), record);
    }
    for record in &relevant {
        let more = match record.kind.as_str() {
            // The other addresses with the same IP, for PTR clashes.
            "network/address" => match crate::overlay::get(&record.values, "network/address.ip") {
                Some(ip) => {
                    model::load_with(cx.conn, &sc, &json!({"network/address.ip": ip})).await?
                }
                None => Vec::new(),
            },
            // The other records of the zone and the addresses at the
            // name, for the CNAME check.
            "network/dns-record" => {
                let mut more = Vec::new();
                if let Some(zone) = crate::overlay::get(&record.values, "network/dns-record.zone") {
                    more =
                        model::load_with(cx.conn, &sc, &json!({"network/dns-record.zone": zone}))
                            .await?;
                    let zone_name = all
                        .get(
                            &crate::overlay::get_ref(&record.values, "network/dns-record.zone")
                                .map(|z| z.uuid())
                                .unwrap_or_default(),
                        )
                        .and_then(|z| crate::overlay::get_str(&z.values, "network/zone.name"))
                        .map(str::to_owned);
                    let owner = crate::overlay::get_str(&record.values, "network/dns-record.name");
                    if let (Some(zone_name), Some(owner)) = (zone_name, owner)
                        && let Ok(full) = dns::absolute(owner, &zone_name)
                    {
                        more.extend(
                            model::load_with(cx.conn, &sc, &json!({"network/address.fqdn": full}))
                                .await?,
                        );
                    }
                }
                more
            }
            _ => Vec::new(),
        };
        for loaded in more {
            all.insert(loaded.uuid(), loaded);
        }
        all.insert(record.uuid(), record.clone());
    }
    let net = Net::of(all.into_values());
    Ok(of(&net, &input, cx.lock.head()))
}
