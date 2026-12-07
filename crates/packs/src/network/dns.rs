//! DNS of the Network pack: derived A, AAAA and PTR records, the checks of
//! manual records, and the records of a zone in a view. Pure functions
//! over [`Net`]. Names in [`DnsData`] are absolute, without the last dot.
//! See `design/primitives#network-pack` and `design/integrations#build`.

use std::net::IpAddr;

use bembel_engine::export::{DnsData, DnsRecord, DnsZone, Skipped};

use super::addr;
use super::model::{Manual, Net, Zone};
use crate::spans;

/// The most octets of a name in text form, without the last dot.
const MAX_NAME: usize = 253;
const MAX_LABEL: usize = 63;
const MAX_TTL: i64 = 2_147_483_647;

/// Checks a name in text form without the last dot: labels of 1 to 63
/// octets of letters, digits, `-` and `_`; `*` only as the whole first
/// label; at most 255 octets on the wire.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_NAME {
        return Err(format!("the name {name:?} has 1 to 253 octets"));
    }
    for (i, label) in name.split('.').enumerate() {
        if label == "*" && i == 0 {
            continue;
        }
        if label.is_empty() || label.len() > MAX_LABEL {
            return Err(format!("a label of {name:?} has 1 to 63 octets"));
        }
        let ok = label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok || label.starts_with('-') || label.ends_with('-') {
            return Err(format!("the label {label:?} of {name:?} is not valid"));
        }
    }
    Ok(())
}

/// The absolute form of a name in a zone: `@` is the apex, a name with a
/// last dot is absolute, other names are relative to the zone.
pub fn absolute(name: &str, zone: &str) -> Result<String, String> {
    let full = if name == "@" {
        zone.to_owned()
    } else if let Some(abs) = name.strip_suffix('.') {
        abs.to_owned()
    } else {
        format!("{name}.{zone}")
    };
    let full = full.to_ascii_lowercase();
    check_name(&full)?;
    Ok(full)
}

/// The owner name of an absolute name in a zone, or `None` when the name
/// lies outside the zone.
pub fn relative(full: &str, zone: &str) -> Option<String> {
    if full == zone {
        return Some("@".into());
    }
    full.strip_suffix(zone)
        .and_then(|head| head.strip_suffix('.'))
        .filter(|head| !head.is_empty())
        .map(str::to_owned)
}

/// The forward zone of a name in a view: the zone with the longest suffix
/// match.
pub fn forward_zone<'a>(net: &'a Net, fqdn: &str, view: &str) -> Option<&'a Zone> {
    net.zones
        .iter()
        .filter(|z| z.reverse_of.is_none() && z.views.iter().any(|v| v == view))
        .filter(|z| relative(fqdn, &z.name).is_some())
        .max_by_key(|z| (z.name.len(), std::cmp::Reverse(z.id.ulid)))
}

/// The reverse zone of an address in a view: the zone whose CIDR is the
/// longest match.
pub fn reverse_zone<'a>(net: &'a Net, ip: IpAddr, view: &str) -> Option<&'a Zone> {
    net.zones
        .iter()
        .filter(|z| z.views.iter().any(|v| v == view))
        .filter(|z| z.reverse_of.is_some_and(|c| c.contains(&ip)))
        .max_by_key(|z| {
            (
                z.reverse_of.map(|c| c.prefix_len()),
                std::cmp::Reverse(z.id.ulid),
            )
        })
}

/// True when the reverse zones of a view cover all addresses of a CIDR.
pub fn has_reverse(net: &Net, cidr: &ipnet::IpNet, view: &str) -> bool {
    let target = addr::interval(cidr);
    let family = addr::Family::of(cidr.addr());
    let covered: Vec<spans::Interval> = net
        .zones
        .iter()
        .filter(|z| z.views.iter().any(|v| v == view))
        .filter_map(|z| z.reverse_of)
        .filter(|c| addr::Family::of(c.addr()) == family && addr::overlaps(c, cidr))
        .map(|c| addr::interval(&c))
        .collect();
    spans::free(&[target], &covered).is_empty()
}

/// Parses the RDATA of a manual record.
pub fn parse_data(rtype: &str, data: &str, zone: &str) -> Result<DnsData, String> {
    let fields: Vec<&str> = data.split_whitespace().collect();
    let name = |text: &str| absolute(text, zone);
    let number = |text: &str, what: &str| -> Result<u16, String> {
        text.parse()
            .map_err(|_| format!("{what} {text:?} is not a number from 0 to 65535"))
    };
    match (rtype, fields.as_slice()) {
        ("A", [ip]) => match addr::parse_ip(ip) {
            Ok(IpAddr::V4(v4)) => Ok(DnsData::A(v4)),
            _ => Err(format!("{ip:?} is not an IPv4 address")),
        },
        ("AAAA", [ip]) => match addr::parse_ip(ip) {
            Ok(IpAddr::V6(v6)) => Ok(DnsData::Aaaa(v6)),
            _ => Err(format!("{ip:?} is not an IPv6 address")),
        },
        ("CNAME", [target]) => Ok(DnsData::Cname(name(target)?)),
        ("NS", [target]) => Ok(DnsData::Ns(name(target)?)),
        ("MX", [preference, exchange]) => Ok(DnsData::Mx {
            preference: number(preference, "the preference")?,
            exchange: name(exchange)?,
        }),
        ("SRV", [priority, weight, port, target]) => Ok(DnsData::Srv {
            priority: number(priority, "the priority")?,
            weight: number(weight, "the weight")?,
            port: number(port, "the port")?,
            target: name(target)?,
        }),
        ("TXT", _) => {
            if data.contains(['\r', '\n']) || data.starts_with('$') {
                Err("TXT data has no CR, no LF and no leading $".into())
            } else {
                Ok(DnsData::Txt(data.to_owned()))
            }
        }
        ("A" | "AAAA" | "CNAME" | "NS" | "MX" | "SRV", _) => Err(format!(
            "the {rtype} data {data:?} has the wrong count of fields"
        )),
        _ => Err(format!("{rtype} is not a type of a manual record")),
    }
}

/// The views of a manual record.
fn manual_views(record: &Manual, zone: &Zone) -> Vec<String> {
    match &record.view {
        Some(view) => vec![view.clone()],
        None => zone.views.clone(),
    }
}

/// The absolute owner names of the derived A and AAAA records of a zone in
/// a view.
fn derived_owners(net: &Net, zone: &Zone, view: &str) -> Vec<String> {
    net.addresses
        .iter()
        .filter(|a| a.is_live())
        .filter_map(|a| a.fqdn.as_deref().map(|f| (a, f)))
        .filter(|(a, fqdn)| {
            net.views_of(a.vrf, a.ip).iter().any(|v| v == view)
                && forward_zone(net, fqdn, view).is_some_and(|z| z.id == zone.id)
        })
        .map(|(_, fqdn)| fqdn.to_owned())
        .collect()
}

/// The problems of a manual record. Each is a `stop` finding at command
/// time, and the export leaves the record out.
pub fn check_manual(net: &Net, record: &Manual) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(zone) = net.zone(record.zone) else {
        return vec!["the zone of the record is unknown".into()];
    };
    if let Some(ttl) = record.ttl
        && !(0..=MAX_TTL).contains(&ttl)
    {
        problems.push(format!("the TTL lies from 0 to {MAX_TTL}"));
    }
    let owner = match absolute(&record.name, &zone.name) {
        Ok(owner) if relative(&owner, &zone.name).is_some() => Some(owner),
        Ok(owner) => {
            problems.push(format!("{owner} lies outside the zone {}", zone.name));
            None
        }
        Err(e) => {
            problems.push(e);
            None
        }
    };
    let data = parse_data(&record.rtype, &record.data, &zone.name);
    if let Err(e) = &data {
        problems.push(e.clone());
    }
    let views = manual_views(record, zone);
    for view in &views {
        if !zone.views.contains(view) {
            problems.push(format!("the zone {} has no view {view}", zone.name));
        }
    }
    // A manual address record only for an address outside all prefixes of
    // the VRFs of its view.
    if let Ok(DnsData::A(_) | DnsData::Aaaa(_)) = &data
        && let Ok(ip) = addr::parse_ip(record.data.trim())
    {
        for view in &views {
            let inside = net.prefixes.iter().find(|p| {
                p.cidr.contains(&ip)
                    && net
                        .vrfs
                        .get(&p.vrf)
                        .is_some_and(|vrf| vrf.views.contains(view))
            });
            if let Some(p) = inside {
                problems.push(format!(
                    "{ip} lies in the prefix {} of view {view}; use an address record",
                    addr::cidr_text(&p.cidr)
                ));
            }
        }
    }
    // A CNAME has no other data at its name.
    if record.rtype == "CNAME"
        && let Some(owner) = &owner
    {
        if *owner == zone.name {
            problems.push("a CNAME is never at the apex of a zone".into());
        }
        for view in &views {
            let manual = net.manual.iter().any(|other| {
                other.id != record.id
                    && other.zone == record.zone
                    && manual_views(other, zone).contains(view)
                    && absolute(&other.name, &zone.name).ok().as_ref() == Some(owner)
            });
            let derived = derived_owners(net, zone, view).contains(owner);
            if manual || derived {
                problems.push(format!("the CNAME {owner} has other data in view {view}"));
            }
        }
    }
    problems
}

/// The SOA values of a zone with their defaults: primary, mailbox,
/// refresh, retry, expire, minimum, TTL. `None` without a name server.
pub fn soa(zone: &Zone) -> Option<(String, String, u32, u32, u32, u32, u32)> {
    let strip = |s: &str| s.strip_suffix('.').unwrap_or(s).to_ascii_lowercase();
    let primary = zone
        .soa
        .primary
        .as_deref()
        .or(zone.ns.first().map(String::as_str))
        .map(strip)?;
    let mailbox = zone
        .soa
        .mailbox
        .as_deref()
        .map(strip)
        .unwrap_or_else(|| format!("hostmaster.{}", zone.name));
    Some((
        primary,
        mailbox,
        zone.soa.refresh.unwrap_or(3600),
        zone.soa.retry.unwrap_or(900),
        zone.soa.expire.unwrap_or(1_209_600),
        zone.soa.minimum.unwrap_or(300),
        zone.soa.ttl.unwrap_or(3600),
    ))
}

/// The zone of a view with its records: NS at the apex, the derived A,
/// AAAA and PTR records, and the manual records that pass the checks.
/// `skipped` lists the manual records that fail them. `Err`: the zone
/// itself cannot be built.
pub fn zone_in_view(net: &Net, zone: &Zone, view: &str) -> Result<(DnsZone, Vec<Skipped>), String> {
    let (primary, mailbox, refresh, retry, expire, minimum, ttl) =
        soa(zone).ok_or("the zone has no name server")?;
    let mut records = Vec::new();
    let mut skipped = Vec::new();
    for ns in &zone.ns {
        let target = ns.strip_suffix('.').unwrap_or(ns).to_ascii_lowercase();
        check_name(&target)?;
        records.push(DnsRecord {
            name: "@".into(),
            ttl: None,
            data: DnsData::Ns(target),
        });
    }
    for address in net.addresses.iter().filter(|a| a.is_live()) {
        let Some(fqdn) = address.fqdn.as_deref() else {
            continue;
        };
        if !net
            .views_of(address.vrf, address.ip)
            .iter()
            .any(|v| v == view)
        {
            continue;
        }
        if forward_zone(net, fqdn, view).is_some_and(|z| z.id == zone.id)
            && let Some(name) = relative(fqdn, &zone.name)
        {
            let data = match address.ip {
                IpAddr::V4(v4) => DnsData::A(v4),
                IpAddr::V6(v6) => DnsData::Aaaa(v6),
            };
            records.push(DnsRecord {
                name,
                ttl: None,
                data,
            });
        }
        if reverse_zone(net, address.ip, view).is_some_and(|z| z.id == zone.id)
            && let Some(name) = relative(&addr::reverse_name(address.ip), &zone.name)
        {
            records.push(DnsRecord {
                name,
                ttl: None,
                data: DnsData::Ptr(fqdn.to_owned()),
            });
        }
    }
    for record in net.manual.iter().filter(|m| m.zone == zone.id.uuid()) {
        if !manual_views(record, zone).iter().any(|v| v == view) {
            continue;
        }
        let problems = check_manual(net, record);
        if !problems.is_empty() {
            skipped.push(Skipped {
                thing: record.id.clone(),
                reason: problems.join("; "),
            });
            continue;
        }
        let (Ok(owner), Ok(data)) = (
            absolute(&record.name, &zone.name),
            parse_data(&record.rtype, &record.data, &zone.name),
        ) else {
            continue;
        };
        records.push(DnsRecord {
            name: relative(&owner, &zone.name).unwrap_or_else(|| "@".into()),
            ttl: record.ttl.and_then(|t| u32::try_from(t).ok()),
            data,
        });
    }
    records.sort();
    records.dedup();
    Ok((
        DnsZone {
            thing: zone.id.clone(),
            name: zone.name.clone(),
            view: view.to_owned(),
            ttl,
            primary,
            mailbox,
            refresh,
            retry,
            expire,
            minimum,
            records,
        },
        skipped,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(check_name("www.example.org").is_ok());
        assert!(check_name("_sip._tcp.example.org").is_ok());
        assert!(check_name("*.example.org").is_ok());
        assert!(check_name("a.*.example.org").is_err());
        assert!(check_name(&format!("{}.example.org", "a".repeat(64))).is_err());
        assert!(check_name(&format!("{}.org", "a.".repeat(130))).is_err());
        assert!(check_name("-a.example.org").is_err());
        assert!(check_name("a..example.org").is_err());
        assert_eq!(absolute("@", "example.org").unwrap(), "example.org");
        assert_eq!(absolute("WWW", "example.org").unwrap(), "www.example.org");
        assert_eq!(
            absolute("web.example.net.", "example.org").unwrap(),
            "web.example.net"
        );
        assert_eq!(
            relative("www.example.org", "example.org").as_deref(),
            Some("www")
        );
        assert_eq!(relative("example.org", "example.org").as_deref(), Some("@"));
        assert_eq!(relative("wwwexample.org", "example.org"), None);
    }

    #[test]
    fn record_data() {
        let zone = "example.org";
        assert_eq!(
            parse_data("A", "192.0.2.10", zone).unwrap(),
            DnsData::A("192.0.2.10".parse().unwrap())
        );
        assert!(parse_data("A", "2001:db8::1", zone).is_err());
        assert!(parse_data("AAAA", "2001:db8::1", zone).is_ok());
        assert_eq!(
            parse_data("MX", "10 mail", zone).unwrap(),
            DnsData::Mx {
                preference: 10,
                exchange: "mail.example.org".into()
            }
        );
        assert!(parse_data("MX", "70000 mail", zone).is_err());
        assert_eq!(
            parse_data("SRV", "0 5 5060 sip.example.net.", zone).unwrap(),
            DnsData::Srv {
                priority: 0,
                weight: 5,
                port: 5060,
                target: "sip.example.net".into()
            }
        );
        assert!(parse_data("SRV", "0 5 sip", zone).is_err());
        assert!(parse_data("CNAME", "web", zone).is_ok());
        assert!(parse_data("TXT", "v=spf1 -all", zone).is_ok());
        assert!(parse_data("TXT", "$INCLUDE x", zone).is_err());
        assert!(parse_data("TXT", "a\nb", zone).is_err());
        assert!(parse_data("PTR", "x", zone).is_err());
    }
}
