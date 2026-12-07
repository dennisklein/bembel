//! The value types of the Network pack and CIDR arithmetic: canonical
//! forms of `ip`, `cidr` and `mac`, host ranges with the skip rules, the
//! text form of network spans, and reverse zone names.
//! See `design/words#field-types` and `design/primitives#network-pack`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::IpNet;

use crate::spans::Interval;

/// The address family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Family {
    V4,
    V6,
}

impl Family {
    pub fn of(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(_) => Family::V4,
            IpAddr::V6(_) => Family::V6,
        }
    }

    /// The count of bits of an address.
    pub fn bits(self) -> u8 {
        match self {
            Family::V4 => 32,
            Family::V6 => 128,
        }
    }

    /// `4` or `6`.
    pub fn number(self) -> i64 {
        match self {
            Family::V4 => 4,
            Family::V6 => 6,
        }
    }
}

/// The integer value of an address.
pub fn to_int(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(v4) => u128::from(u32::from(v4)),
        IpAddr::V6(v6) => u128::from(v6),
    }
}

/// The address of an integer value. A value too large for IPv4 is cut.
pub fn from_int(family: Family, n: u128) -> IpAddr {
    match family {
        Family::V4 => IpAddr::V4(Ipv4Addr::from(n as u32)),
        Family::V6 => IpAddr::V6(Ipv6Addr::from(n)),
    }
}

/// Parses a host address. The text form of the result is canonical:
/// dotted quad for IPv4, RFC 5952 for IPv6.
pub fn parse_ip(text: &str) -> Result<IpAddr, String> {
    if text.contains(['%', '/']) || text.trim() != text {
        return Err(format!("{text:?} is not a host address"));
    }
    text.parse::<IpAddr>()
        .map_err(|_| format!("{text:?} is not an IP address"))
}

/// Parses a CIDR. The host bits must be zero.
pub fn parse_cidr(text: &str) -> Result<IpNet, String> {
    let (addr, len) = text
        .split_once('/')
        .ok_or_else(|| format!("{text:?} is not a CIDR: the prefix length is missing"))?;
    let addr = parse_ip(addr)?;
    if len.is_empty() || len.len() > 3 || !len.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{text:?} has a bad prefix length"));
    }
    let len: u8 = len
        .parse()
        .map_err(|_| format!("{text:?} has a bad prefix length"))?;
    let net = IpNet::new(addr, len).map_err(|_| format!("{text:?} has a bad prefix length"))?;
    if net.trunc() != net {
        return Err(format!("{text:?} has host bits; use {}", net.trunc()));
    }
    Ok(net)
}

/// The canonical text of a CIDR.
pub fn cidr_text(net: &IpNet) -> String {
    format!("{}/{}", net.network(), net.prefix_len())
}

/// Parses a MAC address: colons, hyphens, dots or plain hex digits, 6 or
/// 8 octets. The result is lower case with colons.
pub fn parse_mac(text: &str) -> Result<String, String> {
    let bad = || format!("{text:?} is not a MAC address");
    let hex: String = if text.contains([':', '-']) {
        let separator = if text.contains(':') { ':' } else { '-' };
        let parts: Vec<&str> = text.split(separator).collect();
        if parts.iter().any(|p| p.len() != 2) {
            return Err(bad());
        }
        parts.concat()
    } else if text.contains('.') {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.iter().any(|p| p.len() != 4) {
            return Err(bad());
        }
        parts.concat()
    } else {
        text.to_owned()
    };
    if !matches!(hex.len(), 12 | 16) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let hex = hex.to_ascii_lowercase();
    let octets: Vec<&str> = (0..hex.len()).step_by(2).map(|i| &hex[i..i + 2]).collect();
    Ok(octets.join(":"))
}

/// The interval of all addresses of a CIDR.
pub fn interval(net: &IpNet) -> Interval {
    (to_int(net.network()), to_int(net.broadcast()))
}

/// The count of addresses of a CIDR, saturated at `u128::MAX`.
pub fn size(net: &IpNet) -> u128 {
    let (lo, hi) = interval(net);
    (hi - lo).saturating_add(1)
}

/// The addresses of a subnet that a pool may give: IPv4 /31 and /32 (and
/// IPv6 /127 and /128) use all addresses; other IPv4 subnets skip the
/// network and broadcast address; other IPv6 subnets skip the all-zero
/// interface id.
pub fn hosts(net: &IpNet) -> Interval {
    let (lo, hi) = interval(net);
    let len = net.prefix_len();
    match net {
        IpNet::V4(_) if len >= 31 => (lo, hi),
        IpNet::V4(_) => (lo + 1, hi - 1),
        IpNet::V6(_) if len >= 127 => (lo, hi),
        IpNet::V6(_) => (lo + 1, hi),
    }
}

/// True when the skip rules leave the address out of the subnet pool.
pub fn is_skipped(net: &IpNet, ip: IpAddr) -> bool {
    let (lo, hi) = hosts(net);
    let n = to_int(ip);
    net.contains(&ip) && (n < lo || n > hi)
}

/// True when `outer` contains `inner` or equals it.
pub fn contains_net(outer: &IpNet, inner: &IpNet) -> bool {
    outer.contains(inner)
}

/// True when two CIDRs share an address.
pub fn overlaps(a: &IpNet, b: &IpNet) -> bool {
    a.contains(b) || b.contains(a)
}

/// The `n`-th address of a CIDR, from 0. A negative `n` counts from the
/// end: -1 is the last address.
pub fn nth(net: &IpNet, n: i128) -> Option<IpAddr> {
    let (lo, hi) = interval(net);
    let family = Family::of(net.addr());
    let value = if n >= 0 {
        lo.checked_add(n as u128).filter(|v| *v <= hi)?
    } else {
        hi.checked_sub(n.unsigned_abs() - 1).filter(|v| *v >= lo)?
    };
    Some(from_int(family, value))
}

/// The text form of a network span: one address, an aligned block as a
/// CIDR, or `first-last`.
pub fn span_text(family: Family, (lo, hi): Interval) -> String {
    if lo == hi {
        return from_int(family, lo).to_string();
    }
    let count = (hi - lo).wrapping_add(1);
    if count.is_power_of_two() && lo % count == 0 {
        let len = family.bits() - count.trailing_zeros() as u8;
        return format!("{}/{len}", from_int(family, lo));
    }
    format!("{}-{}", from_int(family, lo), from_int(family, hi))
}

/// Parses the text form of a network span.
pub fn parse_span(text: &str) -> Result<(Family, Interval), String> {
    if text.contains('/') {
        let net = parse_cidr(text)?;
        return Ok((Family::of(net.addr()), interval(&net)));
    }
    if let Some((first, last)) = text.split_once('-') {
        let (first, last) = (parse_ip(first)?, parse_ip(last)?);
        if Family::of(first) != Family::of(last) || to_int(first) > to_int(last) {
            return Err(format!("{text:?} is not a span"));
        }
        return Ok((Family::of(first), (to_int(first), to_int(last))));
    }
    let ip = parse_ip(text)?;
    Ok((Family::of(ip), (to_int(ip), to_int(ip))))
}

/// The name of the reverse zone of a CIDR: a multiple of 8 bits for IPv4,
/// of 4 bits for IPv6. RFC 2317 delegation is not supported.
pub fn reverse_zone(net: &IpNet) -> Result<String, String> {
    let len = usize::from(net.prefix_len());
    match net.network() {
        IpAddr::V4(v4) if len % 8 == 0 => {
            let mut labels: Vec<String> =
                v4.octets()[..len / 8].iter().map(u8::to_string).collect();
            labels.reverse();
            labels.push("in-addr.arpa".into());
            Ok(labels.join("."))
        }
        IpAddr::V6(v6) if len % 4 == 0 => {
            let mut labels: Vec<String> = nibbles(v6)[..len / 4]
                .iter()
                .map(|n| format!("{n:x}"))
                .collect();
            labels.reverse();
            labels.push("ip6.arpa".into());
            Ok(labels.join("."))
        }
        IpAddr::V4(_) => Err("a reverse zone of IPv4 needs a multiple of 8 bits".into()),
        IpAddr::V6(_) => Err("a reverse zone of IPv6 needs a multiple of 4 bits".into()),
    }
}

/// The full reverse name of an address, without the last dot.
pub fn reverse_name(ip: IpAddr) -> String {
    let full = match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    let net = IpNet::new(ip, full).unwrap_or_else(|_| unreachable!("full length"));
    reverse_zone(&net).unwrap_or_else(|_| unreachable!("full length"))
}

fn nibbles(v6: Ipv6Addr) -> Vec<u8> {
    v6.octets().iter().flat_map(|b| [b >> 4, b & 0xf]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::{any, prop_assert, prop_assert_eq, proptest};

    #[test]
    fn canonical_addresses() {
        assert_eq!(parse_ip("192.0.2.1").unwrap().to_string(), "192.0.2.1");
        assert_eq!(
            parse_ip("2001:DB8:0:0:0:0:0:1").unwrap().to_string(),
            "2001:db8::1"
        );
        assert_eq!(
            parse_ip("2001:db8:0:1:1:1:1:1").unwrap().to_string(),
            "2001:db8:0:1:1:1:1:1"
        );
        assert_eq!(
            parse_ip("2001:0:0:1:0:0:0:1").unwrap().to_string(),
            "2001:0:0:1::1"
        );
        for bad in [
            "192.0.2.01",
            "192.0.2.1/32",
            "fe80::1%eth0",
            " 192.0.2.1",
            "x",
        ] {
            assert!(parse_ip(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn canonical_cidrs() {
        let net = parse_cidr("2001:DB8::/32").unwrap();
        assert_eq!(cidr_text(&net), "2001:db8::/32");
        assert!(parse_cidr("192.0.2.1/24").is_err());
        assert!(parse_cidr("192.0.2.0").is_err());
        assert!(parse_cidr("192.0.2.0/33").is_err());
        assert!(parse_cidr("192.0.2.0/+4").is_err());
        assert_eq!(cidr_text(&parse_cidr("0.0.0.0/0").unwrap()), "0.0.0.0/0");
    }

    #[test]
    fn canonical_macs() {
        let want = "02:00:5e:00:53:01";
        for form in [
            "02:00:5E:00:53:01",
            "02-00-5e-00-53-01",
            "0200.5e00.5301",
            "02005E005301",
        ] {
            assert_eq!(parse_mac(form).unwrap(), want, "{form}");
        }
        assert_eq!(
            parse_mac("02:00:5e:ff:fe:00:53:01").unwrap(),
            "02:00:5e:ff:fe:00:53:01"
        );
        for bad in ["02:00:5e:00:53", "02:00:5e:00:53:0g", "2:0:5e:0:53:1", ""] {
            assert!(parse_mac(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn skip_rules() {
        let v4 = parse_cidr("192.0.2.0/24").unwrap();
        assert_eq!(span_hosts(&v4), ("192.0.2.1", "192.0.2.254"));
        let p2p = parse_cidr("198.51.100.0/31").unwrap();
        assert_eq!(span_hosts(&p2p), ("198.51.100.0", "198.51.100.1"));
        let one = parse_cidr("198.51.100.7/32").unwrap();
        assert_eq!(span_hosts(&one), ("198.51.100.7", "198.51.100.7"));
        let v6 = parse_cidr("2001:db8::/64").unwrap();
        assert_eq!(
            span_hosts(&v6),
            ("2001:db8::1", "2001:db8::ffff:ffff:ffff:ffff")
        );
        assert!(is_skipped(&v4, parse_ip("192.0.2.0").unwrap()));
        assert!(is_skipped(&v4, parse_ip("192.0.2.255").unwrap()));
        assert!(!is_skipped(&v4, parse_ip("192.0.2.1").unwrap()));
        assert!(!is_skipped(&v4, parse_ip("198.51.100.0").unwrap()));
        assert!(is_skipped(&v6, parse_ip("2001:db8::").unwrap()));
    }

    fn span_hosts(net: &IpNet) -> (&'static str, &'static str) {
        let (lo, hi) = hosts(net);
        let family = Family::of(net.addr());
        let leak = |n| -> &'static str { from_int(family, n).to_string().leak() };
        (leak(lo), leak(hi))
    }

    #[test]
    fn spans_and_hosts() {
        assert_eq!(
            nth(&parse_cidr("192.0.2.0/24").unwrap(), 1)
                .unwrap()
                .to_string(),
            "192.0.2.1"
        );
        assert_eq!(
            nth(&parse_cidr("192.0.2.0/24").unwrap(), -1)
                .unwrap()
                .to_string(),
            "192.0.2.255"
        );
        assert!(nth(&parse_cidr("192.0.2.0/24").unwrap(), 256).is_none());
        assert!(nth(&parse_cidr("192.0.2.0/24").unwrap(), -257).is_none());
        let (family, span) = parse_span("192.0.2.64/26").unwrap();
        assert_eq!(span_text(family, span), "192.0.2.64/26");
        let (family, span) = parse_span("192.0.2.16-192.0.2.40").unwrap();
        assert_eq!(span_text(family, span), "192.0.2.16-192.0.2.40");
        let (family, span) = parse_span("2001:db8::5").unwrap();
        assert_eq!(span_text(family, span), "2001:db8::5");
        assert!(parse_span("192.0.2.9-192.0.2.1").is_err());
        assert!(parse_span("192.0.2.1-2001:db8::1").is_err());
    }

    #[test]
    fn reverse_names() {
        let zone = |c: &str| reverse_zone(&parse_cidr(c).unwrap());
        assert_eq!(zone("192.0.2.0/24").unwrap(), "2.0.192.in-addr.arpa");
        assert_eq!(zone("198.51.0.0/16").unwrap(), "51.198.in-addr.arpa");
        assert!(zone("192.0.2.0/25").is_err());
        assert_eq!(zone("2001:db8::/32").unwrap(), "8.b.d.0.1.0.0.2.ip6.arpa");
        assert!(zone("2001:db8::/33").is_err());
        assert_eq!(
            reverse_name(parse_ip("192.0.2.17").unwrap()),
            "17.2.0.192.in-addr.arpa"
        );
        assert!(reverse_name(parse_ip("2001:db8::1").unwrap()).starts_with("1.0.0.0.0."));
    }

    proptest! {
        #[test]
        fn address_forms_are_canonical(bits in any::<u128>(), v4 in any::<u32>()) {
            for ip in [IpAddr::V6(Ipv6Addr::from(bits)), IpAddr::V4(Ipv4Addr::from(v4))] {
                let text = ip.to_string();
                let parsed = parse_ip(&text).unwrap();
                prop_assert_eq!(parsed, ip);
                prop_assert_eq!(parsed.to_string(), text.clone());
                // The upper-case form maps to the same canonical form.
                prop_assert_eq!(parse_ip(&text.to_uppercase()).unwrap().to_string(), ip.to_string());
            }
        }

        #[test]
        fn cidr_forms_are_canonical(bits in any::<u128>(), len in 0u8..=128) {
            let net = IpNet::new(IpAddr::V6(Ipv6Addr::from(bits)), len).unwrap().trunc();
            let text = cidr_text(&net);
            let parsed = parse_cidr(&text).unwrap();
            prop_assert_eq!(parsed, net);
            prop_assert_eq!(cidr_text(&parsed), text.clone());
            prop_assert!(net.contains(&net.network()) && net.contains(&net.broadcast()));
            if len < 128 {
                let host = from_int(Family::V6, to_int(net.network()) + 1);
                let with_host = format!("{host}/{len}");
                prop_assert!(parse_cidr(&with_host).is_err());
            }
        }

        #[test]
        fn cidr_arithmetic(a in any::<u32>(), la in 0u8..=32, b in any::<u32>(), lb in 0u8..=32) {
            let x = IpNet::new(IpAddr::V4(Ipv4Addr::from(a)), la).unwrap().trunc();
            let y = IpNet::new(IpAddr::V4(Ipv4Addr::from(b)), lb).unwrap().trunc();
            let (xl, xh) = interval(&x);
            let (yl, yh) = interval(&y);
            // Two CIDRs overlap exactly when their intervals do, and then
            // one contains the other.
            prop_assert_eq!(overlaps(&x, &y), xl <= yh && yl <= xh);
            prop_assert_eq!(overlaps(&x, &y), overlaps(&y, &x));
            prop_assert_eq!(contains_net(&x, &y), xl <= yl && yh <= xh);
            prop_assert_eq!(size(&x), 1u128 << (32 - la));
            let (hl, hh) = hosts(&x);
            prop_assert!(xl <= hl && hh <= xh);
            prop_assert_eq!(hh - hl + 1, if la >= 31 { size(&x) } else { size(&x) - 2 });
            let (family, span) = parse_span(&span_text(Family::V4, (xl, xh))).unwrap();
            prop_assert_eq!(family, Family::V4);
            prop_assert_eq!(span, (xl, xh));
            prop_assert_eq!(nth(&x, 0), Some(x.network()));
            prop_assert_eq!(nth(&x, -1), Some(x.broadcast()));
        }
    }
}
