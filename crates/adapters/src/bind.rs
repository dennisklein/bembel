//! The BIND renderer: zone statements and zone files from the DNS model.
//! See `design/integrations#build`.
//!
//! - `zones/<view>.conf` holds one zone statement for each zone of the view.
//! - `zones/<view>/<zone>.zone` holds one zone.
//!
//! The renderer writes typed values only. Each name passes a label check.
//! The build parses each zone file again before it signs the bundle.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr};

use bembel_engine::export::{DnsData, DnsRecord, DnsZone};

/// The directory of the installed release that the zone statements name.
pub const DEFAULT_BASE_DIR: &str = "/var/lib/bembel/bind/current";

/// The highest TTL of RFC 2181.
const TTL_MAX: u32 = 2_147_483_647;

/// The path of the file of a zone in the bundle.
pub fn zone_path(view: &str, zone: &str) -> String {
    format!("zones/{view}/{zone}.zone")
}

/// The path of the zone statements of a view in the bundle.
pub fn conf_path(view: &str) -> String {
    format!("zones/{view}.conf")
}

/// The key of a zone in serial tables and reports: `<view>/<zone>`.
pub fn zone_key(view: &str, zone: &str) -> String {
    format!("{view}/{zone}")
}

/// True for a view name that is safe in a path: `^[a-z0-9_][a-z0-9_-]{0,62}$`.
pub fn is_view_name(view: &str) -> bool {
    let mut bytes = view.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'0'..=b'9' | b'_'))
        && view.len() <= 63
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Checks a domain name without the last dot and gives it in lower case.
/// A label has 1 to 63 octets of letters, digits, `-` and `_`, and does
/// not start or end with `-`. `*` is allowed as the first label when
/// `wildcard` is true. The name has at most 253 octets.
pub fn check_name(name: &str, wildcard: bool) -> Result<String, String> {
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() {
        return Err("the name is empty".into());
    }
    if name.len() > 253 {
        return Err(format!("the name {name} has more than 253 octets"));
    }
    for (index, label) in name.split('.').enumerate() {
        if label == "*" && wildcard && index == 0 {
            continue;
        }
        if label.is_empty() || label.len() > 63 {
            return Err(format!(
                "the name {name} has a label of 0 or more than 63 octets"
            ));
        }
        let good = label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !good || label.starts_with('-') || label.ends_with('-') {
            return Err(format!("the name {name} has a bad label {label}"));
        }
    }
    Ok(name.to_ascii_lowercase())
}

/// An absolute name in zone file form, with the last dot. `.` stays `.`.
fn absolute(name: &str, wildcard: bool) -> Result<String, String> {
    if name == "." {
        return Ok(".".into());
    }
    Ok(format!("{}.", check_name(name, wildcard)?))
}

/// The owner name of a record relative to the zone, checked. `@` is the
/// apex.
fn owner(name: &str, zone: &str) -> Result<String, String> {
    if name == "@" || name.is_empty() {
        return Ok("@".into());
    }
    let relative = check_name(name, true)?;
    check_name(&format!("{relative}.{zone}"), true)?;
    Ok(relative)
}

/// The SOA mailbox in name form. `local@domain` becomes `local.domain`;
/// a dot in the local part is not allowed.
fn mailbox(text: &str) -> Result<String, String> {
    match text.split_once('@') {
        Some((local, domain)) => {
            if local.contains('.') {
                return Err(format!(
                    "the SOA mailbox {text} has a dot in the local part"
                ));
            }
            absolute(&format!("{local}.{domain}"), false)
        }
        None => absolute(text, false),
    }
}

/// TXT data in zone file form: quoted strings of at most 255 octets. `"`
/// and `\` get a backslash; other octets outside printable ASCII become
/// `\DDD`. CR, LF and a leading `$` fail.
pub fn txt(text: &str) -> Result<String, String> {
    if text.contains(['\r', '\n']) {
        return Err("the TXT data holds CR or LF".into());
    }
    if text.starts_with('$') {
        return Err("the TXT data starts with $".into());
    }
    let bytes = text.as_bytes();
    let chunks: Vec<&[u8]> = if bytes.is_empty() {
        vec![&[]]
    } else {
        bytes.chunks(255).collect()
    };
    let mut out = String::new();
    for (index, chunk) in chunks.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push('"');
        for &b in *chunk {
            match b {
                b'"' | b'\\' => {
                    out.push('\\');
                    out.push(b as char);
                }
                0x20..=0x7e => out.push(b as char),
                _ => {
                    let _ = write!(out, "\\{b:03}");
                }
            }
        }
        out.push('"');
    }
    Ok(out)
}

/// One record line before rendering: owner, TTL, type and RDATA text.
/// The lines of the apex come first, then the lines by owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub owner: String,
    pub ttl: u32,
    pub rtype: String,
    pub rdata: String,
}

impl Line {
    fn key(&self) -> (bool, &str, u32, &str, &str) {
        (
            self.owner != "@",
            &self.owner,
            self.ttl,
            &self.rtype,
            &self.rdata,
        )
    }
}

impl Ord for Line {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl PartialOrd for Line {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn rtype(data: &DnsData) -> &'static str {
    match data {
        DnsData::A(_) => "A",
        DnsData::Aaaa(_) => "AAAA",
        DnsData::Ptr(_) => "PTR",
        DnsData::Cname(_) => "CNAME",
        DnsData::Ns(_) => "NS",
        DnsData::Mx { .. } => "MX",
        DnsData::Srv { .. } => "SRV",
        DnsData::Txt(_) => "TXT",
    }
}

fn rdata(data: &DnsData) -> Result<String, String> {
    Ok(match data {
        DnsData::A(ip) => ip.to_string(),
        DnsData::Aaaa(ip) => ip.to_string(),
        DnsData::Ptr(name) | DnsData::Cname(name) | DnsData::Ns(name) => absolute(name, false)?,
        DnsData::Mx {
            preference,
            exchange,
        } => format!("{preference} {}", absolute(exchange, false)?),
        DnsData::Srv {
            priority,
            weight,
            port,
            target,
        } => format!("{priority} {weight} {port} {}", absolute(target, false)?),
        DnsData::Txt(text) => txt(text)?,
    })
}

fn record_line(record: &DnsRecord, zone: &DnsZone, name: &str) -> Result<Line, String> {
    let ttl = record.ttl.unwrap_or(zone.ttl);
    if ttl > TTL_MAX {
        return Err(format!("the TTL {ttl} is over {TTL_MAX}"));
    }
    let owner = owner(&record.name, name).map_err(|e| format!("record {}: {e}", record.name))?;
    let rdata = rdata(&record.data).map_err(|e| format!("record {owner}: {e}"))?;
    Ok(Line {
        owner,
        ttl,
        rtype: rtype(&record.data).into(),
        rdata,
    })
}

/// The SOA values of a zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Soa {
    pub primary: String,
    pub mailbox: String,
    pub serial: u32,
    pub refresh: u32,
    pub retry: u32,
    pub expire: u32,
    pub minimum: u32,
}

/// A zone in the form of its file: what the parser gives back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneText {
    /// The zone name without the last dot, in lower case.
    pub origin: String,
    pub ttl: u32,
    pub soa_ttl: u32,
    pub soa: Soa,
    /// Sorted, without duplicates.
    pub lines: Vec<Line>,
}

impl ZoneText {
    /// Builds the checked file form of a model zone.
    pub fn of_zone(zone: &DnsZone, serial: u32) -> Result<Self, String> {
        let origin = check_name(&zone.name, false)?;
        if zone.ttl > TTL_MAX {
            return Err(format!("the zone TTL {} is over {TTL_MAX}", zone.ttl));
        }
        let soa = Soa {
            primary: absolute(&zone.primary, false)?,
            mailbox: mailbox(&zone.mailbox)?,
            serial,
            refresh: zone.refresh,
            retry: zone.retry,
            expire: zone.expire,
            minimum: zone.minimum,
        };
        let mut lines = zone
            .records
            .iter()
            .map(|r| record_line(r, zone, &origin))
            .collect::<Result<Vec<_>, _>>()?;
        lines.sort();
        lines.dedup();
        let text = Self {
            origin,
            ttl: zone.ttl,
            soa_ttl: zone.ttl,
            soa,
            lines,
        };
        text.check()?;
        Ok(text)
    }

    /// The rules that `named-checkzone` applies and the model cannot break
    /// by type: NS at the apex, CNAME alone at its name and never at the
    /// apex, an address for each NS target inside the zone.
    fn check(&self) -> Result<(), String> {
        let apex_ns: Vec<&Line> = self
            .lines
            .iter()
            .filter(|l| l.owner == "@" && l.rtype == "NS")
            .collect();
        if apex_ns.is_empty() {
            return Err("the zone has no NS record at the apex".into());
        }
        let mut types: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for line in &self.lines {
            types.entry(&line.owner).or_default().push(&line.rtype);
        }
        for (owner, list) in &types {
            if list.contains(&"CNAME") && (list.len() > 1 || *owner == "@") {
                return Err(format!("the CNAME at {owner} is not alone at its name"));
            }
        }
        let suffix = format!(".{}.", self.origin);
        for ns in apex_ns {
            let Some(inside) = ns.rdata.strip_suffix(&suffix) else {
                continue;
            };
            let has_address = types
                .get(inside)
                .is_some_and(|t| t.contains(&"A") || t.contains(&"AAAA"));
            if !has_address {
                return Err(format!(
                    "the name server {} has no address record",
                    ns.rdata
                ));
            }
        }
        Ok(())
    }

    /// The text of the zone file.
    pub fn render(&self, target: &str, view: &str) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "; Bembel export {target}: zone {}, view {view}. Do not edit.",
            self.origin
        );
        let _ = writeln!(out, "$ORIGIN {}.", self.origin);
        let _ = writeln!(out, "$TTL {}", self.ttl);
        let soa = &self.soa;
        let _ = writeln!(
            out,
            "@\t{}\tIN\tSOA\t{} {} {} {} {} {} {}",
            self.soa_ttl,
            soa.primary,
            soa.mailbox,
            soa.serial,
            soa.refresh,
            soa.retry,
            soa.expire,
            soa.minimum
        );
        for line in &self.lines {
            let _ = writeln!(
                out,
                "{}\t{}\tIN\t{}\t{}",
                line.owner, line.ttl, line.rtype, line.rdata
            );
        }
        out
    }

    /// The text with serial 0: the input of the body hash. The serial goes
    /// up only when this text changes.
    pub fn body(&self, target: &str, view: &str) -> String {
        let mut copy = self.clone();
        copy.soa.serial = 0;
        copy.render(target, view)
    }

    /// Parses a zone file of this renderer. It reads `$ORIGIN`, `$TTL`,
    /// comments and records of class `IN` with one record on each line.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut origin = None;
        let mut ttl = None;
        let mut soa = None;
        let mut lines = Vec::new();
        for (number, raw) in text.lines().enumerate() {
            let fail = |message: &str| format!("line {}: {message}", number + 1);
            let line = raw.trim_end();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("$ORIGIN ") {
                let name = rest
                    .trim()
                    .strip_suffix('.')
                    .ok_or_else(|| fail("$ORIGIN is not absolute"))?;
                origin = Some(check_name(name, false).map_err(|e| fail(&e))?);
                continue;
            }
            if let Some(rest) = line.strip_prefix("$TTL ") {
                ttl = Some(rest.trim().parse().map_err(|_| fail("bad $TTL"))?);
                continue;
            }
            if line.starts_with('$') {
                return Err(fail("unknown directive"));
            }
            let tokens = tokens(line).map_err(|e| fail(&e))?;
            if tokens.len() < 5 || tokens[2] != "IN" {
                return Err(fail("a record needs owner, TTL, IN, type and data"));
            }
            let owner = tokens[0].clone();
            let record_ttl: u32 = tokens[1].parse().map_err(|_| fail("bad TTL"))?;
            let rtype = tokens[3].clone();
            let data = &tokens[4..];
            if rtype == "SOA" {
                if owner != "@" || soa.is_some() || data.len() != 7 {
                    return Err(fail("one SOA record at the apex with seven values"));
                }
                let number = |i: usize| data[i].parse::<u32>().map_err(|_| fail("bad SOA value"));
                soa = Some((
                    record_ttl,
                    Soa {
                        primary: data[0].clone(),
                        mailbox: data[1].clone(),
                        serial: number(2)?,
                        refresh: number(3)?,
                        retry: number(4)?,
                        expire: number(5)?,
                        minimum: number(6)?,
                    },
                ));
                continue;
            }
            let rdata = parse_rdata(&rtype, data).map_err(|e| fail(&e))?;
            lines.push(Line {
                owner,
                ttl: record_ttl,
                rtype,
                rdata,
            });
        }
        let origin = origin.ok_or("no $ORIGIN")?;
        let ttl = ttl.ok_or("no $TTL")?;
        let (soa_ttl, soa) = soa.ok_or("no SOA record")?;
        lines.sort();
        lines.dedup();
        let zone = Self {
            origin,
            ttl,
            soa_ttl,
            soa,
            lines,
        };
        zone.check()?;
        Ok(zone)
    }
}

/// Splits a record line into tokens. A quoted string is one token with its
/// quotes and escapes kept.
fn tokens(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == ' ' || c == '\t' {
            chars.next();
            continue;
        }
        let mut token = String::new();
        if c == '"' {
            token.push(chars.next().unwrap_or('"'));
            let mut closed = false;
            while let Some(c) = chars.next() {
                token.push(c);
                if c == '\\' {
                    token.push(chars.next().ok_or("an escape at the end")?);
                } else if c == '"' {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err("an open quote".into());
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ' ' || c == '\t' {
                    break;
                }
                if c == '"' || c == ';' || c == '(' || c == ')' {
                    return Err(format!("the character {c} outside quotes"));
                }
                token.push(c);
                chars.next();
            }
        }
        out.push(token);
    }
    Ok(out)
}

/// Checks the RDATA of one type and gives it in the form of the renderer.
fn parse_rdata(rtype: &str, data: &[String]) -> Result<String, String> {
    let one = || match data {
        [only] => Ok(only.as_str()),
        _ => Err(format!("{rtype} takes one value")),
    };
    let name = |text: &str| -> Result<String, String> {
        let bare = text
            .strip_suffix('.')
            .ok_or_else(|| format!("the name {text} is not absolute"))?;
        if bare.is_empty() {
            return Ok(".".into());
        }
        absolute(bare, false)
    };
    let number = |text: &str| -> Result<u16, String> {
        text.parse::<u16>()
            .map_err(|_| format!("bad number {text}"))
    };
    match rtype {
        "A" => Ok(one()?
            .parse::<Ipv4Addr>()
            .map_err(|_| "bad IPv4 address")?
            .to_string()),
        "AAAA" => Ok(one()?
            .parse::<Ipv6Addr>()
            .map_err(|_| "bad IPv6 address")?
            .to_string()),
        "PTR" | "CNAME" | "NS" => name(one()?),
        "MX" => match data {
            [preference, exchange] => Ok(format!("{} {}", number(preference)?, name(exchange)?)),
            _ => Err("MX takes two values".into()),
        },
        "SRV" => match data {
            [priority, weight, port, target] => Ok(format!(
                "{} {} {} {}",
                number(priority)?,
                number(weight)?,
                number(port)?,
                name(target)?
            )),
            _ => Err("SRV takes four values".into()),
        },
        "TXT" => {
            let mut bytes = Vec::new();
            for (index, quoted) in data.iter().enumerate() {
                let chunk = unquote(quoted)?;
                if chunk.len() > 255 {
                    return Err("a TXT string has more than 255 octets".into());
                }
                if index + 1 < data.len() && chunk.len() != 255 {
                    return Err("only the last TXT string is short".into());
                }
                bytes.extend(chunk);
            }
            let text = String::from_utf8(bytes).map_err(|_| "the TXT data is not UTF-8")?;
            txt(&text)
        }
        _ => Err(format!("the type {rtype} is not supported")),
    }
}

/// The octets of a quoted TXT string.
fn unquote(quoted: &str) -> Result<Vec<u8>, String> {
    let inner = quoted
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or("a TXT value is not quoted")?;
    let bytes = inner.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let next = bytes.get(i + 1).ok_or("an escape at the end")?;
            if next.is_ascii_digit() {
                let digits = bytes.get(i + 1..i + 4).ok_or("a short \\DDD escape")?;
                let text = std::str::from_utf8(digits).map_err(|_| "a bad \\DDD escape")?;
                let value: u16 = text.parse().map_err(|_| "a bad \\DDD escape")?;
                out.push(u8::try_from(value).map_err(|_| "a \\DDD escape over 255")?);
                i += 4;
            } else {
                out.push(*next);
                i += 2;
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

/// A zone ready for the bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedZone {
    pub view: String,
    pub zone: String,
    /// The text with the serial.
    pub text: String,
    /// The text with serial 0.
    pub body: String,
}

/// Renders a zone with a serial and parses the result again. A failure
/// names the reason; the build then keeps the last good content.
pub fn render_zone(zone: &DnsZone, serial: u32, target: &str) -> Result<RenderedZone, String> {
    if !is_view_name(&zone.view) {
        return Err(format!("the view name {} is not valid", zone.view));
    }
    let text = ZoneText::of_zone(zone, serial)?;
    let rendered = text.render(target, &zone.view);
    let parsed = ZoneText::parse(&rendered)?;
    if parsed != text {
        return Err("the zone file does not parse to its model".into());
    }
    Ok(RenderedZone {
        view: zone.view.clone(),
        zone: text.origin.clone(),
        body: text.body(target, &zone.view),
        text: rendered,
    })
}

/// Sets a new serial in a zone file of this renderer: for a pin, which
/// copies the content of an older build with higher serials.
pub fn restamp(text: &str, serial: u32) -> Result<String, String> {
    let mut zone = ZoneText::parse(text)?;
    zone.soa.serial = serial;
    let header = text.lines().next().unwrap_or_default();
    let mut out = zone.render("", "");
    // Keep the comment line of the original build.
    if let Some((_, rest)) = out.split_once('\n') {
        out = format!("{header}\n{rest}");
    }
    Ok(out)
}

/// Checks the directory that the zone statements name. It is an absolute
/// path of at most 255 octets: letters, digits, `.`, `_`, `-` and `/`, and
/// no `..` segment. Thus it cannot end the quoted string in `named.conf`.
pub fn check_base_dir(dir: &str) -> Result<(), String> {
    let safe = dir.starts_with('/')
        && dir.len() <= 255
        && dir
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
        && !dir.split('/').any(|segment| segment == "..");
    if safe {
        Ok(())
    } else {
        Err(format!(
            "the base_dir {dir:?} is not an absolute path of letters, digits, '.', '_', '-' and '/'"
        ))
    }
}

/// The zone statements of one view. `zones` are zone names in lower case.
/// An unsafe `base_dir` gives an error.
pub fn render_conf(
    target: &str,
    view: &str,
    zones: &[String],
    base_dir: &str,
) -> Result<String, String> {
    check_base_dir(base_dir)?;
    let mut sorted = zones.to_vec();
    sorted.sort();
    sorted.dedup();
    let base = base_dir.trim_end_matches('/');
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Bembel export {target}: zones of view {view}. Do not edit."
    );
    for zone in sorted {
        let _ = writeln!(out, "zone \"{zone}\" {{");
        let _ = writeln!(out, "\ttype primary;");
        let _ = writeln!(out, "\tfile \"{base}/{}\";", zone_path(view, &zone));
        let _ = writeln!(out, "}};");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::id::ThingId;

    pub(crate) fn zone() -> DnsZone {
        DnsZone {
            thing: "dc1/net:zone/01JF3Z7T5K8M2Q9W4X6Y1B0C3D"
                .parse::<ThingId>()
                .unwrap(),
            name: "example.org".into(),
            view: "default".into(),
            ttl: 3600,
            primary: "ns1.example.org".into(),
            mailbox: "hostmaster@example.org".into(),
            refresh: 3600,
            retry: 900,
            expire: 604800,
            minimum: 300,
            records: vec![
                rec("@", DnsData::Ns("ns1.example.org".into())),
                rec("ns1", DnsData::A("192.0.2.53".parse().unwrap())),
                rec("www", DnsData::A("192.0.2.10".parse().unwrap())),
                rec("www", DnsData::Aaaa("2001:db8::10".parse().unwrap())),
                rec("web", DnsData::Cname("www.example.org".into())),
                rec(
                    "@",
                    DnsData::Mx {
                        preference: 10,
                        exchange: "mail.example.org".into(),
                    },
                ),
                rec("mail", DnsData::A("192.0.2.25".parse().unwrap())),
                rec(
                    "_ldap._tcp",
                    DnsData::Srv {
                        priority: 0,
                        weight: 5,
                        port: 389,
                        target: "ldap.example.org".into(),
                    },
                ),
                rec("@", DnsData::Txt("v=spf1 -all".into())),
            ],
        }
    }

    fn rec(name: &str, data: DnsData) -> DnsRecord {
        DnsRecord {
            name: name.into(),
            ttl: None,
            data,
        }
    }

    #[test]
    fn a_zone_renders_and_parses_again() {
        let rendered = render_zone(&zone(), 2026120700, "dns-primary").unwrap();
        insta::assert_snapshot!(rendered.text);
        let parsed = ZoneText::parse(&rendered.text).unwrap();
        assert_eq!(parsed.soa.serial, 2026120700);
        assert_eq!(parsed.soa.mailbox, "hostmaster.example.org.");
        assert!(rendered.body.contains(" 0 3600 900"));
    }

    #[test]
    fn the_order_of_the_model_does_not_change_the_bytes() {
        let a = zone();
        let mut b = zone();
        b.records.reverse();
        b.records.push(b.records[0].clone());
        assert_eq!(
            render_zone(&a, 1, "t").unwrap(),
            render_zone(&b, 1, "t").unwrap()
        );
    }

    #[test]
    fn names_pass_the_label_check() {
        assert_eq!(
            check_name("WWW.Example.org.", false).unwrap(),
            "www.example.org"
        );
        assert!(check_name("-bad.example.org", false).is_err());
        assert!(check_name("a b.example.org", false).is_err());
        assert!(check_name("a..example.org", false).is_err());
        assert!(check_name(&"a".repeat(64), false).is_err());
        assert!(check_name("*.example.org", false).is_err());
        assert!(check_name("*.example.org", true).is_ok());
        assert!(check_name("$ORIGIN", false).is_err());
        let mut bad = zone();
        bad.records
            .push(rec("x;y", DnsData::A("192.0.2.1".parse().unwrap())));
        assert!(render_zone(&bad, 1, "t").is_err());
        let mut bad = zone();
        bad.view = "../etc".into();
        assert!(render_zone(&bad, 1, "t").is_err());
    }

    #[test]
    fn txt_is_quoted_escaped_and_split() {
        assert_eq!(txt(r#"say "hi" \o/"#).unwrap(), r#""say \"hi\" \\o/""#);
        assert_eq!(txt("é").unwrap(), r#""\195\169""#);
        assert_eq!(txt("").unwrap(), r#""""#);
        let long = "a".repeat(300);
        let quoted = txt(&long).unwrap();
        assert_eq!(
            quoted,
            format!("\"{}\" \"{}\"", "a".repeat(255), "a".repeat(45))
        );
        assert!(txt("a\nb").is_err());
        assert!(txt("a\rb").is_err());
        assert!(txt("$INCLUDE /etc/passwd").is_err());
        let mut z = zone();
        z.records
            .push(rec("long", DnsData::Txt(format!("{long}\"é"))));
        let rendered = render_zone(&z, 1, "t").unwrap();
        assert!(rendered.text.contains(r#"a\"\195\169""#));
    }

    #[test]
    fn zone_rules_of_named_checkzone() {
        let mut no_ns = zone();
        no_ns.records.retain(|r| !matches!(r.data, DnsData::Ns(_)));
        assert!(render_zone(&no_ns, 1, "t").unwrap_err().contains("NS"));
        let mut cname = zone();
        cname
            .records
            .push(rec("web", DnsData::A("192.0.2.11".parse().unwrap())));
        assert!(render_zone(&cname, 1, "t").unwrap_err().contains("CNAME"));
        let mut glue = zone();
        glue.records
            .retain(|r| !(r.name == "ns1" && matches!(r.data, DnsData::A(_))));
        assert!(render_zone(&glue, 1, "t").unwrap_err().contains("address"));
        let mut ttl = zone();
        ttl.records[1].ttl = Some(u32::MAX);
        assert!(render_zone(&ttl, 1, "t").is_err());
    }

    #[test]
    fn a_restamp_changes_only_the_serial() {
        let rendered = render_zone(&zone(), 2026120700, "dns-primary").unwrap();
        let restamped = restamp(&rendered.text, 2026120801).unwrap();
        assert_eq!(
            restamped,
            rendered.text.replace(" 2026120700 ", " 2026120801 ")
        );
    }

    #[test]
    fn zone_statements() {
        let conf = render_conf(
            "dns-primary",
            "default",
            &["example.org".into(), "2.0.192.in-addr.arpa".into()],
            DEFAULT_BASE_DIR,
        )
        .unwrap();
        insta::assert_snapshot!(conf);
    }

    #[test]
    fn the_base_dir_cannot_inject_statements() {
        let zones = ["example.org".to_owned()];
        for bad in [
            "/var/lib/bind\"; allow-update { any; }; #",
            "/var/lib/bind\n};",
            "/var/lib/bind dir",
            "/var/lib/bind\t",
            "/var/lib/{bind}",
            "/var/lib/bind;",
            "var/lib/bind",
            "",
            "/var/lib/../../etc",
        ] {
            assert!(check_base_dir(bad).is_err(), "{bad:?}");
            assert!(
                render_conf("dns", "default", &zones, bad).is_err(),
                "{bad:?}"
            );
        }
        for good in ["/", "/srv/bind/current", "/var/lib/bembel/bind_2/v1.0/"] {
            assert!(check_base_dir(good).is_ok(), "{good:?}");
        }
        assert!(check_base_dir(&format!("/{}", "a".repeat(255))).is_err());
        let conf = render_conf("dns", "default", &zones, "/srv/bind/").unwrap();
        assert!(conf.contains("file \"/srv/bind/zones/default/example.org.zone\";"));
    }

    #[test]
    fn the_parser_refuses_foreign_text() {
        for text in [
            "$ORIGIN example.org.\n$TTL 1\n$INCLUDE x\n",
            "$ORIGIN example.org.\n$TTL 1\n@ 1 IN SOA a. b. 1 2 3 4 5\n@ 1 IN NS ns.example.org. ; x\n",
            "$ORIGIN example.org.\n$TTL 1\n@ 1 IN SOA a. b. 1 2 3 4 5\n@ 1 IN TXT \"open\n",
            "$ORIGIN example.org.\n$TTL 1\n@ 1 IN SOA ( a. b. 1 2 3 4 5 )\n",
        ] {
            assert!(ZoneText::parse(text).is_err(), "{text}");
        }
    }
}
