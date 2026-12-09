//! The deny list of outbound addresses. See `design/operations#credentials`.
//!
//! | Class | Rule |
//! |---|---|
//! | Loopback, link-local, unspecified, multicast, broadcast, reserved, documentation and other special ranges | Always denied |
//! | `outbound.deny` (the pod and service ranges) and the addresses of the database | Always denied |
//! | Private ranges (RFC 1918, shared address space, unique local) | Denied unless a net of `outbound.allow_private` holds the address |
//! | All other addresses | Allowed |
//!
//! An IPv4-mapped IPv6 address counts as its IPv4 address. A NAT64
//! address (`64:ff9b::/96`) counts as the IPv4 address in it.

use std::net::{IpAddr, Ipv4Addr};

use ipnet::IpNet;

/// Why an address is denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Loopback, link-local and other special ranges.
    Special,
    /// A private range that `outbound.allow_private` does not list.
    Private,
    /// A range of `outbound.deny`: the pod and service ranges.
    Cluster,
    /// An address of the database.
    Database,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Special => "a special-purpose address",
            Class::Private => "a private address",
            Class::Cluster => "an address of the cluster",
            Class::Database => "an address of the database",
        }
    }
}

/// IPv4 ranges that no outbound call reaches.
const SPECIAL_V4: &[&str] = &[
    "0.0.0.0/8",       // this network
    "127.0.0.0/8",     // loopback
    "169.254.0.0/16",  // link-local
    "192.0.0.0/24",    // IETF protocol assignments
    "192.0.2.0/24",    // documentation
    "192.88.99.0/24",  // 6to4 relay anycast
    "198.18.0.0/15",   // benchmarking
    "198.51.100.0/24", // documentation
    "203.0.113.0/24",  // documentation
    "224.0.0.0/4",     // multicast
    "240.0.0.0/4",     // reserved, and the limited broadcast address
];

/// IPv4 ranges that only `outbound.allow_private` opens.
const PRIVATE_V4: &[&str] = &[
    "10.0.0.0/8",
    "100.64.0.0/10", // shared address space
    "172.16.0.0/12",
    "192.168.0.0/16",
];

/// IPv6 ranges that no outbound call reaches. `::ffff:0:0/96` and
/// `64:ff9b::/96` are not here: they count as their IPv4 address.
const SPECIAL_V6: &[&str] = &[
    "::/96",          // unspecified, loopback, IPv4-compatible
    "64:ff9b:1::/48", // local-use NAT64
    "100::/64",       // discard
    "2001::/23",      // IETF protocol assignments, Teredo
    "2001:db8::/32",  // documentation
    "2002::/16",      // 6to4
    "3fff::/20",      // documentation
    "5f00::/16",      // segment routing
    "fe80::/10",      // link-local
    "fec0::/10",      // site-local
    "ff00::/8",       // multicast
];

/// IPv6 ranges that only `outbound.allow_private` opens.
const PRIVATE_V6: &[&str] = &["fc00::/7"];

fn nets(list: &[&str]) -> Vec<IpNet> {
    list.iter()
        .map(|n| n.parse().expect("a valid net in the table"))
        .collect()
}

/// The address that the checks use: an IPv4-mapped or a NAT64 address
/// gives its IPv4 address.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return IpAddr::V4(v4);
            }
            let s = v6.segments();
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let [a, b] = s[6].to_be_bytes();
                let [c, d] = s[7].to_be_bytes();
                return IpAddr::V4(Ipv4Addr::new(a, b, c, d));
            }
            IpAddr::V6(v6)
        }
        v4 => v4,
    }
}

/// The address checks of the outbound client.
#[derive(Debug, Clone)]
pub struct Policy {
    special: Vec<IpNet>,
    private: Vec<IpNet>,
    allow_private: Vec<IpNet>,
    deny: Vec<IpNet>,
    /// Nets that pass the checks of special and private ranges, but not
    /// the database and `deny`. Only code sets them, for tests with a
    /// local receiver; the configuration cannot.
    permit: Vec<IpNet>,
    /// True when plain `http` URLs are allowed. Only for tests.
    allow_http: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            special: [nets(SPECIAL_V4), nets(SPECIAL_V6)].concat(),
            private: [nets(PRIVATE_V4), nets(PRIVATE_V6)].concat(),
            allow_private: Vec::new(),
            deny: Vec::new(),
            permit: Vec::new(),
            allow_http: false,
        }
    }
}

impl Policy {
    /// The policy of `outbound.allow_private` and `outbound.deny`.
    pub fn new(allow_private: Vec<IpNet>, deny: Vec<IpNet>) -> Self {
        Self {
            allow_private,
            deny,
            ..Self::default()
        }
    }

    /// A policy that also lets `nets` through and allows `http`. Only for
    /// tests with a receiver on a local address.
    pub fn permit_for_tests(mut self, nets: impl IntoIterator<Item = IpNet>) -> Self {
        self.permit.extend(nets);
        self.allow_http = true;
        self
    }

    pub fn allows_http(&self) -> bool {
        self.allow_http
    }

    /// Checks one address. `database` holds the addresses of the
    /// database host.
    pub fn check(&self, ip: IpAddr, database: &[IpAddr]) -> Result<(), Class> {
        let ip = canonical(ip);
        let within = |list: &[IpNet]| list.iter().any(|n| n.contains(&ip));
        let permitted = within(&self.permit);
        if within(&self.special) && !permitted {
            return Err(Class::Special);
        }
        if database.iter().any(|d| canonical(*d) == ip) {
            return Err(Class::Database);
        }
        if within(&self.deny) {
            return Err(Class::Cluster);
        }
        if within(&self.private) && !within(&self.allow_private) && !permitted {
            return Err(Class::Private);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn net(text: &str) -> IpNet {
        text.parse().unwrap()
    }

    #[test]
    fn special_ranges_are_always_denied() {
        let open = Policy::new(vec![net("0.0.0.0/0"), net("::/0")], vec![]);
        for text in [
            "127.0.0.1",
            "127.1.2.3",
            "0.0.0.0",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "192.0.2.10",
            "198.51.100.7",
            "203.0.113.9",
            "::1",
            "::",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::1",
            "2001:0:4136:e378::1",
            "::127.0.0.1",
        ] {
            assert_eq!(open.check(ip(text), &[]), Err(Class::Special), "{text}");
        }
    }

    #[test]
    fn private_ranges_need_allow_private() {
        let closed = Policy::default();
        for text in [
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1",
            "fd00::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
        ] {
            assert_eq!(closed.check(ip(text), &[]), Err(Class::Private), "{text}");
        }
        let open = Policy::new(vec![net("10.20.0.0/16")], vec![]);
        assert_eq!(open.check(ip("10.20.3.4"), &[]), Ok(()));
        assert_eq!(open.check(ip("::ffff:10.20.3.4"), &[]), Ok(()));
        assert_eq!(open.check(ip("10.21.0.1"), &[]), Err(Class::Private));
    }

    #[test]
    fn cluster_ranges_and_the_database_win_over_allow_private() {
        let policy = Policy::new(
            vec![net("10.0.0.0/8")],
            vec![net("10.96.0.0/12"), net("10.244.0.0/16")],
        );
        assert_eq!(policy.check(ip("10.96.0.10"), &[]), Err(Class::Cluster));
        assert_eq!(policy.check(ip("10.244.1.5"), &[]), Err(Class::Cluster));
        assert_eq!(policy.check(ip("10.1.0.5"), &[]), Ok(()));
        let db = [ip("10.1.0.5")];
        assert_eq!(policy.check(ip("10.1.0.5"), &db), Err(Class::Database));
        assert_eq!(
            policy.check(ip("::ffff:10.1.0.5"), &db),
            Err(Class::Database)
        );
    }

    #[test]
    fn public_addresses_pass() {
        let policy = Policy::default();
        for text in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.215.14",
            "2606:4700::1111",
            "64:ff9b::808:808",
            "::ffff:8.8.8.8",
        ] {
            assert_eq!(policy.check(ip(text), &[]), Ok(()), "{text}");
        }
    }

    #[test]
    fn permitted_test_nets_pass() {
        let policy = Policy::default().permit_for_tests([net("127.0.0.0/8")]);
        assert_eq!(policy.check(ip("127.0.0.1"), &[]), Ok(()));
        assert_eq!(
            policy.check(ip("169.254.169.254"), &[]),
            Err(Class::Special)
        );
        let db = [ip("127.0.0.1")];
        assert_eq!(policy.check(ip("127.0.0.1"), &db), Err(Class::Database));
        assert!(policy.allows_http());
        assert!(!Policy::default().allows_http());
    }
}
