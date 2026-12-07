//! The CEL functions of the Network pack. They take strings in canonical
//! form and read no snapshot data. See `reference/cel#network-pack`.

use bembel_rules::{FunctionDef, Snapshot, Value};
use ipnet::IpNet;

use super::addr::{self, Family};

fn text<'a>(args: &'a [Value], i: usize, name: &str) -> Result<&'a str, String> {
    match args.get(i) {
        Some(Value::String(s)) => Ok(s),
        _ => Err(format!("{name}: argument {} is not a string", i + 1)),
    }
}

/// An address or a CIDR as a CIDR. An address is its own /32 or /128.
fn net(args: &[Value], i: usize, name: &str) -> Result<IpNet, String> {
    let text = text(args, i, name)?;
    if text.contains('/') {
        addr::parse_cidr(text).map_err(|e| format!("{name}: {e}"))
    } else {
        addr::parse_ip(text)
            .map(IpNet::from)
            .map_err(|e| format!("{name}: {e}"))
    }
}

fn cidr(args: &[Value], i: usize, name: &str) -> Result<IpNet, String> {
    let text = text(args, i, name)?;
    addr::parse_cidr(text).map_err(|e| format!("{name}: {e}"))
}

fn is_ip(args: &[Value], _: &Snapshot) -> Result<Value, String> {
    let text = text(args, 0, "isIP")?;
    Ok(Value::Bool(addr::parse_ip(text).is_ok()))
}

fn is_cidr(args: &[Value], _: &Snapshot) -> Result<Value, String> {
    let text = text(args, 0, "isCIDR")?;
    Ok(Value::Bool(addr::parse_cidr(text).is_ok()))
}

fn ip_family(args: &[Value], _: &Snapshot) -> Result<Value, String> {
    let net = net(args, 0, "ipFamily")?;
    Ok(Value::Int(Family::of(net.addr()).number()))
}

fn cidr_contains(args: &[Value], _: &Snapshot) -> Result<Value, String> {
    let outer = cidr(args, 0, "cidrContains")?;
    let inner = net(args, 1, "cidrContains")?;
    Ok(Value::Bool(addr::contains_net(&outer, &inner)))
}

fn cidr_overlaps(args: &[Value], _: &Snapshot) -> Result<Value, String> {
    let a = cidr(args, 0, "cidrOverlaps")?;
    let b = cidr(args, 1, "cidrOverlaps")?;
    Ok(Value::Bool(addr::overlaps(&a, &b)))
}

fn cidr_prefix_length(args: &[Value], _: &Snapshot) -> Result<Value, String> {
    let net = cidr(args, 0, "cidrPrefixLength")?;
    Ok(Value::Int(i64::from(net.prefix_len())))
}

fn cidr_host(args: &[Value], _: &Snapshot) -> Result<Value, String> {
    let net = cidr(args, 0, "cidrHost")?;
    let n = match args.get(1) {
        Some(Value::Int(n)) => i128::from(*n),
        Some(Value::UInt(n)) => i128::from(*n),
        _ => return Err("cidrHost: argument 2 is not an integer".into()),
    };
    addr::nth(&net, n)
        .map(|ip| Value::String(ip.to_string()))
        .ok_or_else(|| format!("cidrHost: {} has no host {n}", addr::cidr_text(&net)))
}

/// The functions, for the allow list of the checker.
pub fn all() -> Vec<FunctionDef> {
    vec![
        FunctionDef::new("isIP", (1, 1), 1, is_ip),
        FunctionDef::new("isCIDR", (1, 1), 1, is_cidr),
        FunctionDef::new("ipFamily", (1, 1), 1, ip_family),
        FunctionDef::new("cidrContains", (2, 2), 1, cidr_contains),
        FunctionDef::new("cidrOverlaps", (2, 2), 1, cidr_overlaps),
        FunctionDef::new("cidrPrefixLength", (1, 1), 1, cidr_prefix_length),
        FunctionDef::new("cidrHost", (2, 2), 1, cidr_host),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: &[Value]) -> Result<Value, String> {
        let function = all().into_iter().find(|f| f.name == name).unwrap();
        assert!((function.args.0..=function.args.1).contains(&args.len()));
        (function.call)(args, &Snapshot::new())
    }

    fn s(text: &str) -> Value {
        Value::String(text.into())
    }

    #[test]
    fn is_ip_and_is_cidr() {
        assert_eq!(call("isIP", &[s("192.0.2.1")]), Ok(Value::Bool(true)));
        assert_eq!(call("isIP", &[s("2001:db8::1")]), Ok(Value::Bool(true)));
        assert_eq!(call("isIP", &[s("192.0.2.0/24")]), Ok(Value::Bool(false)));
        assert_eq!(call("isCIDR", &[s("192.0.2.0/24")]), Ok(Value::Bool(true)));
        assert_eq!(call("isCIDR", &[s("192.0.2.1/24")]), Ok(Value::Bool(false)));
        assert!(call("isIP", &[Value::Int(1)]).is_err());
    }

    #[test]
    fn ip_family() {
        assert_eq!(call("ipFamily", &[s("192.0.2.1")]), Ok(Value::Int(4)));
        assert_eq!(call("ipFamily", &[s("2001:db8::/32")]), Ok(Value::Int(6)));
        assert!(call("ipFamily", &[s("host")]).is_err());
    }

    #[test]
    fn cidr_contains() {
        let net = s("192.0.2.0/24");
        assert_eq!(
            call("cidrContains", &[net.clone(), s("192.0.2.77")]),
            Ok(Value::Bool(true))
        );
        assert_eq!(
            call("cidrContains", &[net.clone(), s("192.0.2.128/25")]),
            Ok(Value::Bool(true))
        );
        assert_eq!(
            call("cidrContains", &[net.clone(), s("192.0.0.0/16")]),
            Ok(Value::Bool(false))
        );
        assert_eq!(
            call("cidrContains", &[net, s("198.51.100.1")]),
            Ok(Value::Bool(false))
        );
        assert!(call("cidrContains", &[s("192.0.2.1"), s("192.0.2.1")]).is_err());
    }

    #[test]
    fn cidr_overlaps() {
        assert_eq!(
            call("cidrOverlaps", &[s("192.0.2.0/24"), s("192.0.2.128/25")]),
            Ok(Value::Bool(true))
        );
        assert_eq!(
            call("cidrOverlaps", &[s("192.0.2.0/25"), s("192.0.2.128/25")]),
            Ok(Value::Bool(false))
        );
        assert_eq!(
            call("cidrOverlaps", &[s("2001:db8::/32"), s("192.0.2.0/24")]),
            Ok(Value::Bool(false))
        );
    }

    #[test]
    fn cidr_prefix_length() {
        assert_eq!(
            call("cidrPrefixLength", &[s("2001:db8::/48")]),
            Ok(Value::Int(48))
        );
        assert!(call("cidrPrefixLength", &[s("2001:db8::1")]).is_err());
    }

    #[test]
    fn cidr_host() {
        assert_eq!(
            call("cidrHost", &[s("192.0.2.0/24"), Value::Int(10)]),
            Ok(s("192.0.2.10"))
        );
        assert_eq!(
            call("cidrHost", &[s("192.0.2.0/24"), Value::Int(-2)]),
            Ok(s("192.0.2.254"))
        );
        assert_eq!(
            call("cidrHost", &[s("2001:db8::/64"), Value::UInt(1)]),
            Ok(s("2001:db8::1"))
        );
        assert!(call("cidrHost", &[s("192.0.2.0/30"), Value::Int(4)]).is_err());
        assert!(call("cidrHost", &[s("192.0.2.0/30"), s("1")]).is_err());
    }
}
