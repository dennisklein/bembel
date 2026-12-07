//! The Kea renderer: subnet fragments from the DHCP model.
//! See `design/integrations#dns-and-dhcp-exports`.
//!
//! `subnet4.json` or `subnet6.json` holds a JSON array of subnets. The
//! operator's main file includes it. The subnet `id` is the `kea-id` of
//! the scope. A reservation uses the first identifier that is set: `duid`
//! (DHCPv6 only), `client-id`, `hw-address`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use bembel_engine::export::{DhcpModel, DhcpReservation, DhcpSubnet};
use ipnet::IpNet;
use serde_json::{Map, Value, json};

/// The IP family of a Kea target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    V4,
    V6,
}

impl Family {
    /// The file of the fragment in the bundle.
    pub fn file(self) -> &'static str {
        match self {
            Family::V4 => "subnet4.json",
            Family::V6 => "subnet6.json",
        }
    }

    fn holds(self, ip: &IpAddr) -> bool {
        matches!(
            (self, ip),
            (Family::V4, IpAddr::V4(_)) | (Family::V6, IpAddr::V6(_))
        )
    }
}

/// The highest `kea-id`.
const ID_MAX: u32 = 4_294_967_294;

/// A subnet that failed its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub id: u32,
    pub reason: String,
    /// True when the fragment holds the last good content of the subnet.
    pub kept: bool,
}

/// The fragment and the subnets that failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    /// The file text: a JSON array with two-space indent and a last LF.
    pub text: String,
    pub failed: Vec<Failed>,
}

fn ip(text: &str, family: Family, what: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = text
        .parse()
        .map_err(|_| format!("the {what} {text} is not an IP address"))?;
    if !family.holds(&ip) {
        return Err(format!(
            "the {what} {text} is not of the family of the target"
        ));
    }
    Ok(ip)
}

/// Kea `option-data` takes text. A list becomes text with `, ` between
/// the items.
fn option_text(value: &Value) -> Result<String, String> {
    match value {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Array(items) => Ok(items
            .iter()
            .map(option_text)
            .collect::<Result<Vec<_>, _>>()?
            .join(", ")),
        _ => Err("an option value is not text, a number, a boolean or a list".into()),
    }
}

fn reservation(r: &DhcpReservation, net: &IpNet, family: Family) -> Result<Value, String> {
    let address = ip(&r.ip, family, "reservation address")?;
    if !net.contains(&address) {
        return Err(format!("the reservation {address} is outside the subnet"));
    }
    let mut out = Map::new();
    let identifier = match family {
        Family::V6 => r
            .duid
            .as_ref()
            .map(|v| ("duid", v))
            .or(r.client_id.as_ref().map(|v| ("client-id", v)))
            .or(r.hw_address.as_ref().map(|v| ("hw-address", v))),
        Family::V4 => r
            .client_id
            .as_ref()
            .map(|v| ("client-id", v))
            .or(r.hw_address.as_ref().map(|v| ("hw-address", v))),
    };
    let (name, value) =
        identifier.ok_or_else(|| format!("the reservation {address} has no identifier"))?;
    let hex_pairs = value
        .split(':')
        .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    if !hex_pairs {
        return Err(format!(
            "the {name} of {address} is not hex pairs with colons"
        ));
    }
    out.insert(name.into(), value.to_ascii_lowercase().into());
    match family {
        Family::V4 => out.insert("ip-address".into(), address.to_string().into()),
        Family::V6 => out.insert("ip-addresses".into(), json!([address.to_string()])),
    };
    if let Some(hostname) = &r.hostname {
        let name = crate::bind::check_name(hostname, false)?;
        out.insert("hostname".into(), name.into());
    }
    Ok(Value::Object(out))
}

/// The JSON object of one subnet, or why it fails.
pub fn subnet(s: &DhcpSubnet, family: Family) -> Result<Value, String> {
    if s.id == 0 || s.id > ID_MAX {
        return Err(format!("the kea-id {} is outside 1 to {ID_MAX}", s.id));
    }
    let net: IpNet = s
        .subnet
        .parse()
        .map_err(|_| format!("the subnet {} is not a CIDR", s.subnet))?;
    if net.trunc() != net {
        return Err(format!("the subnet {} has host bits", s.subnet));
    }
    if !family.holds(&net.addr()) {
        return Err(format!(
            "the subnet {} is not of the family of the target",
            s.subnet
        ));
    }
    let mut pools = Vec::new();
    let mut sorted_pools = s.pools.clone();
    sorted_pools.sort();
    for (first, last) in &sorted_pools {
        let a = ip(first, family, "pool start")?;
        let b = ip(last, family, "pool end")?;
        if !net.contains(&a) || !net.contains(&b) || a > b {
            return Err(format!("the pool {a} - {b} is not inside the subnet"));
        }
        pools.push(json!({"pool": format!("{a} - {b}")}));
    }
    let mut options = Vec::new();
    for (name, value) in &s.options {
        options.push(json!({"name": name, "data": option_text(value)?}));
    }
    let mut reservations: Vec<(IpAddr, Value)> = Vec::new();
    let mut taken = BTreeSet::new();
    for r in &s.reservations {
        let value = reservation(r, &net, family)?;
        let address: IpAddr = ip(&r.ip, family, "reservation address")?;
        if !taken.insert(address) {
            return Err(format!("two reservations for {address}"));
        }
        reservations.push((address, value));
    }
    reservations.sort_by_key(|r| r.0);
    let mut out = Map::new();
    out.insert("id".into(), s.id.into());
    out.insert("subnet".into(), net.to_string().into());
    out.insert("pools".into(), Value::Array(pools));
    out.insert("option-data".into(), Value::Array(options));
    out.insert(
        "reservations".into(),
        Value::Array(reservations.into_iter().map(|(_, v)| v).collect()),
    );
    Ok(Value::Object(out))
}

/// The subnets of an earlier fragment, by `id`.
fn previous_subnets(previous: Option<&[u8]>) -> BTreeMap<u64, Value> {
    let parsed = previous.and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    parsed
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s.get("id")?.as_u64()?, s.clone())))
        .collect()
}

/// Renders the fragment. A subnet that fails keeps its content of
/// `previous`, the fragment of the last good build, when it has one.
pub fn render(model: &DhcpModel, family: Family, previous: Option<&[u8]>) -> Fragment {
    let kept = previous_subnets(previous);
    let mut subnets: BTreeMap<u32, Value> = BTreeMap::new();
    let mut failed = Vec::new();
    for s in &model.subnets {
        let result = if subnets.contains_key(&s.id) {
            Err(format!("two subnets with the kea-id {}", s.id))
        } else {
            subnet(s, family)
        };
        match result {
            Ok(value) => {
                subnets.insert(s.id, value);
            }
            Err(reason) => {
                let old = kept.get(&u64::from(s.id)).cloned();
                let is_kept = old.is_some() && !subnets.contains_key(&s.id);
                if let (true, Some(old)) = (is_kept, old) {
                    subnets.insert(s.id, old);
                }
                failed.push(Failed {
                    id: s.id,
                    reason,
                    kept: is_kept,
                });
            }
        }
    }
    let array = Value::Array(subnets.into_values().collect());
    let mut text = serde_json::to_string_pretty(&array).unwrap_or_else(|_| "[]".into());
    text.push('\n');
    Fragment { text, failed }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::id::ThingId;

    fn thing() -> ThingId {
        "dc1/net:dhcp-scope/01JF3Z7T5K8M2Q9W4X6Y1B0C3D"
            .parse()
            .unwrap()
    }

    pub(crate) fn model() -> DhcpModel {
        DhcpModel {
            subnets: vec![DhcpSubnet {
                thing: thing(),
                id: 17,
                subnet: "192.0.2.0/24".into(),
                pools: vec![("192.0.2.100".into(), "192.0.2.199".into())],
                options: BTreeMap::from([
                    ("routers".into(), json!("192.0.2.1")),
                    (
                        "domain-name-servers".into(),
                        json!(["192.0.2.53", "198.51.100.53"]),
                    ),
                ]),
                reservations: vec![
                    DhcpReservation {
                        thing: thing(),
                        ip: "192.0.2.17".into(),
                        hostname: Some("cn-017.example.org".into()),
                        duid: None,
                        client_id: None,
                        hw_address: Some("00:00:5E:00:53:22".into()),
                    },
                    DhcpReservation {
                        thing: thing(),
                        ip: "192.0.2.16".into(),
                        hostname: None,
                        duid: Some("00:01:00:01".into()),
                        client_id: Some("01:00:00:5e:00:53:21".into()),
                        hw_address: Some("00:00:5e:00:53:21".into()),
                    },
                ],
            }],
            skipped: Vec::new(),
        }
    }

    #[test]
    fn a_fragment_of_one_subnet() {
        let fragment = render(&model(), Family::V4, None);
        assert!(fragment.failed.is_empty());
        insta::assert_snapshot!(fragment.text);
    }

    #[test]
    fn dhcpv6_takes_the_duid_first() {
        let mut m = model();
        let s = &mut m.subnets[0];
        s.subnet = "2001:db8:4200::/64".into();
        s.pools = vec![("2001:db8:4200::100".into(), "2001:db8:4200::1ff".into())];
        s.reservations[0].ip = "2001:db8:4200::17".into();
        s.reservations[1].ip = "2001:db8:4200::16".into();
        let fragment = render(&m, Family::V6, None);
        assert!(fragment.failed.is_empty(), "{:?}", fragment.failed);
        let value: Value = serde_json::from_str(&fragment.text).unwrap();
        let reservations = &value[0]["reservations"];
        assert_eq!(reservations[0]["duid"], "00:01:00:01");
        assert_eq!(reservations[0]["ip-addresses"][0], "2001:db8:4200::16");
        assert_eq!(reservations[1]["hw-address"], "00:00:5e:00:53:22");
        // A v4 subnet fails in a v6 target.
        assert_eq!(render(&model(), Family::V6, None).failed.len(), 1);
    }

    #[test]
    fn a_bad_subnet_keeps_its_last_good_content() {
        let good = render(&model(), Family::V4, None);
        let mut bad = model();
        bad.subnets[0].reservations[0].ip = "198.51.100.7".into();
        let fragment = render(&bad, Family::V4, Some(good.text.as_bytes()));
        assert_eq!(fragment.text, good.text);
        assert!(fragment.failed[0].kept);
        assert!(fragment.failed[0].reason.contains("outside"));
        let fresh = render(&bad, Family::V4, None);
        assert_eq!(fresh.text, "[]\n");
        assert!(!fresh.failed[0].kept);
    }

    #[test]
    fn subnet_checks() {
        let check = |edit: fn(&mut DhcpSubnet)| {
            let mut m = model();
            edit(&mut m.subnets[0]);
            subnet(&m.subnets[0], Family::V4).unwrap_err()
        };
        assert!(check(|s| s.id = 0).contains("kea-id"));
        assert!(check(|s| s.subnet = "192.0.2.1/24".into()).contains("host bits"));
        assert!(check(|s| s.pools[0].1 = "198.51.100.1".into()).contains("pool"));
        assert!(check(|s| s.reservations[0].hw_address = Some("zz".into())).contains("hex"));
        assert!(check(|s| s.reservations[1].ip = "192.0.2.17".into()).contains("two"));
        assert!(
            check(|s| {
                s.options.insert("x".into(), json!({}));
            })
            .contains("option")
        );
    }
}
