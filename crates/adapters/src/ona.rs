//! The OpenNetAdmin import. See `design/integrations#opennetadmin-l5`.
//!
//! The helper reads the tables of an OpenNetAdmin database and gives one
//! command file for `cfg` and one for `net`. Each record gets the
//! landscape key `ona-ref` = `ona:<table>:<id>`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use bembel_core::id::{FieldPath, WordName};
use bembel_core::{SpaceName, Values};
use ipnet::IpNet;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::command_file::{CommandFile, FORMAT, Item, KeyRef, RowProblem};

/// The key name of the import.
pub const KEY: &str = "ona-ref";

/// The tables that the helper reads.
pub const TABLES: &[&str] = &[
    "subnets",
    "blocks",
    "hosts",
    "interfaces",
    "dns",
    "domains",
    "dns_server_domains",
    "dns_views",
    "dhcp_pools",
    "dhcp_server_subnets",
    "dhcp_options",
    "dhcp_option_entries",
    "vlans",
    "vlan_campuses",
    "custom_attributes",
    "custom_attribute_types",
];

/// One row: column to value. A `NULL` has no entry.
pub type Row = BTreeMap<String, String>;

/// The rows of each table.
pub type Tables = BTreeMap<String, Vec<Row>>;

/// Reads the output of `mysql --batch`: a header line, then one line per
/// row, with tabs between the values, `NULL` for null and the escapes
/// `\t`, `\n`, `\\` and `\0`.
pub fn read_tsv(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return Ok(Vec::new());
    };
    let columns: Vec<&str> = header.split('\t').collect();
    let mut rows = Vec::new();
    for (n, line) in lines.enumerate() {
        if line.is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() != columns.len() {
            return Err(format!(
                "line {}: {} values for {} columns",
                n + 2,
                cells.len(),
                columns.len()
            ));
        }
        let mut row = Row::new();
        for (column, cell) in columns.iter().zip(cells) {
            if cell != "NULL" {
                row.insert((*column).to_owned(), unescape(cell));
            }
        }
        rows.push(row);
    }
    Ok(rows)
}

fn unescape(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut chars = cell.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('0') => out.push('\0'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A block becomes a container prefix or a range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockAs {
    Container,
    Range,
}

/// The owner team of the records and the field that holds it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub team: String,
    /// The field of each host and prefix that gets the team.
    pub fields: Vec<FieldPath>,
}

/// The map file: what OpenNetAdmin cannot hold.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapFile {
    /// The VRF of a subnet that no entry of `vrfs` names.
    pub default_vrf: String,
    /// The subnets of other VRFs: VRF name to CIDRs. A subnet inside a
    /// CIDR goes to that VRF.
    #[serde(default)]
    pub vrfs: BTreeMap<String, Vec<IpNet>>,
    /// Blocks by name. Default: `container`.
    #[serde(default)]
    pub blocks: BTreeMap<String, BlockAs>,
    /// The purpose of a block range.
    #[serde(default = "reserved")]
    pub block_purpose: String,
    /// Domains that are zones beside the domains with a server.
    #[serde(default)]
    pub zones: BTreeSet<String>,
    /// Domains with a server that are no zones.
    #[serde(default)]
    pub not_zones: BTreeSet<String>,
    #[serde(default)]
    pub owner: Option<Owner>,
    /// The aspect of the custom attributes and of the subnet names, for
    /// example `ona/attributes`.
    #[serde(default)]
    pub attributes: Option<WordName>,
}

fn reserved() -> String {
    "reserved".into()
}

/// Reads a map file.
pub fn read_map(text: &str) -> Result<MapFile, String> {
    bembel_core::yaml::from_str(text).map_err(|e| format!("the map file: {e}"))
}

/// The two command files and the problems of the rows that stay out.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub cfg: CommandFile,
    pub net: CommandFile,
    pub problems: Vec<RowProblem>,
}

fn key(table: &str, id: &str) -> String {
    format!("ona:{table}:{id}")
}

fn path(text: &str) -> FieldPath {
    text.parse().expect("a field path of the import")
}

fn kind(text: &str) -> WordName {
    text.parse().expect("a kind of the import")
}

/// An IP address from its number. OpenNetAdmin keeps IPv4 below 2^32.
fn ip(number: &str) -> Option<IpAddr> {
    let n: u128 = number.trim().parse().ok()?;
    Some(match u32::try_from(n) {
        Ok(v4) => IpAddr::V4(Ipv4Addr::from(v4)),
        Err(_) => IpAddr::V6(Ipv6Addr::from(n)),
    })
}

fn prefix_len(address: IpAddr, mask: &str) -> Option<u8> {
    let n: u128 = mask.trim().parse().ok()?;
    let len = match address {
        IpAddr::V4(_) => u32::try_from(n).ok()?.count_ones(),
        IpAddr::V6(_) => n.count_ones(),
    };
    u8::try_from(len).ok()
}

/// The CIDR of a range of addresses, when it is one.
fn cidr_of(first: IpAddr, last: IpAddr) -> Option<IpNet> {
    let bits = match first {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    (0..=bits)
        .filter_map(|len| IpNet::new(first, len).ok())
        .find(|net| net.network() == first && net.broadcast() == last)
}

fn mac(text: &str) -> Option<String> {
    let hex: String = text
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect::<String>()
        .to_lowercase();
    if hex.len() != 12 {
        return None;
    }
    let pairs: Vec<&str> = (0..6).map(|i| &hex[i * 2..i * 2 + 2]).collect();
    Some(pairs.join(":"))
}

/// A field name of a custom attribute: lower case, `-` for other signs.
fn attribute_name(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_owned();
    (out.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && out.len() <= 63).then_some(out)
}

struct Reader<'a> {
    tables: &'a Tables,
    problems: Vec<RowProblem>,
}

impl<'a> Reader<'a> {
    fn rows(&self, table: &str) -> impl Iterator<Item = (&'a str, &'a Row)> + use<'a> {
        let rows = self
            .tables
            .get(table)
            .map(Vec::as_slice)
            .unwrap_or_default();
        rows.iter()
            .filter_map(|row| Some((row.get("id").map(String::as_str)?, row)))
    }

    fn by_id(&self, table: &str) -> BTreeMap<&'a str, &'a Row> {
        self.rows(table).collect()
    }

    fn problem(&mut self, table: &str, id: &str, message: impl Into<String>) {
        self.problems.push(RowProblem {
            origin: format!("{table}:{id}"),
            message: message.into(),
        });
    }
}

fn get<'r>(row: &'r Row, column: &str) -> &'r str {
    row.get(column).map(String::as_str).unwrap_or_default()
}

/// A non-zero id in a row.
fn some_id<'r>(row: &'r Row, column: &str) -> Option<&'r str> {
    let id = get(row, column);
    (!id.is_empty() && id != "0").then_some(id)
}

fn item(table: &str, id: &str, kind_name: &str) -> Item {
    Item {
        origin: format!("{table}:{id}"),
        kind: kind(kind_name),
        key: key(table, id),
        set: Values::new(),
        refs: BTreeMap::new(),
        state: None,
        allocate: Vec::new(),
        ends: None,
    }
}

fn set(item: &mut Item, field: &str, value: Value) {
    item.set.insert(path(field), value);
}

fn refer(item: &mut Item, field: &str, table: &str, id: &str) {
    item.refs.insert(path(field), KeyRef::Same(key(table, id)));
}

/// The full names of the domains.
fn domain_names(reader: &Reader<'_>) -> BTreeMap<String, String> {
    let domains = reader.by_id("domains");
    let mut out = BTreeMap::new();
    for id in domains.keys() {
        let mut parts = Vec::new();
        let mut at = Some(*id);
        let mut seen = BTreeSet::new();
        while let Some(current) = at {
            if !seen.insert(current) {
                break;
            }
            let Some(row) = domains.get(current) else {
                break;
            };
            parts.push(get(row, "name").trim_matches('.').to_lowercase());
            at = some_id(row, "parent_id");
        }
        out.insert((*id).to_owned(), parts.join("."));
    }
    out
}

/// Reads the tables with the map.
pub fn convert(
    tables: &Tables,
    map: &MapFile,
    cfg_space: &SpaceName,
    net_space: &SpaceName,
    branch: &str,
) -> Output {
    let mut reader = Reader {
        tables,
        problems: Vec::new(),
    };
    let mut cfg: Vec<Item> = Vec::new();
    let mut net: Vec<Item> = Vec::new();
    let domains = domain_names(&reader);
    let views: BTreeMap<&str, String> = reader
        .rows("dns_views")
        .map(|(id, row)| (id, get(row, "name").to_lowercase()))
        .collect();
    let view_of = |row: &Row| {
        some_id(row, "dns_view_id")
            .and_then(|id| views.get(id))
            .filter(|name| name.as_str() != "default")
            .cloned()
    };
    let owner = |item: &mut Item, word: &str| {
        if let Some(owner) = &map.owner {
            for field in owner.fields.iter().filter(|f| f.word.to_string() == word) {
                item.set.insert(field.clone(), json!(owner.team));
            }
        }
    };
    let attribute = |item: &mut Item, name: &str, value: &str| -> bool {
        let Some(word) = &map.attributes else {
            return false;
        };
        let Some(field) = attribute_name(name) else {
            return false;
        };
        match FieldPath::new(word.clone(), &field) {
            Ok(path) => {
                item.set.insert(path, json!(value));
                true
            }
            Err(_) => false,
        }
    };

    // VRFs of the map.
    let mut vrf_names: BTreeSet<&str> = map.vrfs.keys().map(String::as_str).collect();
    vrf_names.insert(&map.default_vrf);
    for name in &vrf_names {
        let mut vrf = item("vrf", name, "network/vrf");
        set(&mut vrf, "network/vrf.name", json!(name));
        net.push(vrf);
    }
    let vrf_of = |net: &IpNet| -> &str {
        map.vrfs
            .iter()
            .find(|(_, nets)| nets.iter().any(|n| n.contains(net)))
            .map_or(map.default_vrf.as_str(), |(name, _)| name.as_str())
    };

    // VLAN domains and VLANs.
    for (id, row) in reader.rows("vlan_campuses").collect::<Vec<_>>() {
        let mut domain = item("vlan_campuses", id, "network/vlan-domain");
        set(
            &mut domain,
            "network/vlan-domain.name",
            json!(get(row, "name")),
        );
        net.push(domain);
    }
    for (id, row) in reader.rows("vlans").collect::<Vec<_>>() {
        let Some(vid) = get(row, "number")
            .parse::<u16>()
            .ok()
            .filter(|v| (1..=4094).contains(v))
        else {
            reader.problem(
                "vlans",
                id,
                format!("the number {} is no VLAN id", get(row, "number")),
            );
            continue;
        };
        let mut vlan = item("vlans", id, "network/vlan");
        set(&mut vlan, "network/vlan.vid", json!(vid));
        set(&mut vlan, "network/vlan.name", json!(get(row, "name")));
        match some_id(row, "vlan_campus_id") {
            Some(campus) => refer(&mut vlan, "network/vlan.domain", "vlan_campuses", campus),
            None => {
                reader.problem("vlans", id, "the VLAN has no campus");
                continue;
            }
        }
        net.push(vlan);
    }

    // Blocks that are containers, then subnets.
    let mut subnets: BTreeMap<&str, IpNet> = BTreeMap::new();
    let mut ranges = Vec::new();
    for (id, row) in reader.rows("blocks").collect::<Vec<_>>() {
        let (Some(first), Some(last)) =
            (ip(get(row, "ip_addr_start")), ip(get(row, "ip_addr_end")))
        else {
            reader.problem("blocks", id, "the block has no valid addresses");
            continue;
        };
        let name = get(row, "name");
        match map.blocks.get(name).copied().unwrap_or(BlockAs::Container) {
            BlockAs::Container => {
                let Some(cidr) = cidr_of(first, last) else {
                    reader.problem(
                        "blocks",
                        id,
                        format!("{first} - {last} is no CIDR; map the block {name} as a range"),
                    );
                    continue;
                };
                let mut prefix = item("blocks", id, "network/prefix");
                set(&mut prefix, "network/prefix.cidr", json!(cidr.to_string()));
                set(&mut prefix, "network/prefix.role", json!("container"));
                refer(&mut prefix, "network/prefix.vrf", "vrf", vrf_of(&cidr));
                owner(&mut prefix, "network/prefix");
                net.push(prefix);
            }
            BlockAs::Range => ranges.push((id, first, last)),
        }
    }
    for (id, row) in reader.rows("subnets").collect::<Vec<_>>() {
        let Some(address) = ip(get(row, "ip_addr")) else {
            reader.problem("subnets", id, "the subnet has no valid address");
            continue;
        };
        let Some(cidr) = prefix_len(address, get(row, "ip_mask"))
            .and_then(|len| IpNet::new(address, len).ok())
            .filter(|net| net.network() == address)
        else {
            reader.problem("subnets", id, "the mask does not fit the address");
            continue;
        };
        let mut prefix = item("subnets", id, "network/prefix");
        set(&mut prefix, "network/prefix.cidr", json!(cidr.to_string()));
        set(&mut prefix, "network/prefix.role", json!("subnet"));
        refer(&mut prefix, "network/prefix.vrf", "vrf", vrf_of(&cidr));
        if let Some(vlan) = some_id(row, "vlan_id") {
            refer(&mut prefix, "network/prefix.vlan", "vlans", vlan);
        }
        owner(&mut prefix, "network/prefix");
        let name = get(row, "name");
        if !name.is_empty() {
            attribute(&mut prefix, "name", name);
        }
        subnets.insert(id, cidr);
        net.push(prefix);
    }
    let subnet_of = |first: IpAddr, last: IpAddr| {
        subnets
            .iter()
            .find(|(_, net)| net.contains(&first) && net.contains(&last))
            .map(|(id, _)| *id)
    };
    for (id, first, last) in ranges {
        let Some(subnet) = subnet_of(first, last) else {
            reader.problem("blocks", id, format!("no subnet holds {first} - {last}"));
            continue;
        };
        let mut range = item("blocks", id, "network/range");
        set(&mut range, "network/range.first", json!(first.to_string()));
        set(&mut range, "network/range.last", json!(last.to_string()));
        set(
            &mut range,
            "network/range.purpose",
            json!(map.block_purpose),
        );
        refer(&mut range, "network/range.subnet", "subnets", subnet);
        net.push(range);
    }
    for (id, row) in reader.rows("dhcp_pools").collect::<Vec<_>>() {
        let (Some(first), Some(last)) =
            (ip(get(row, "ip_addr_start")), ip(get(row, "ip_addr_end")))
        else {
            reader.problem("dhcp_pools", id, "the pool has no valid addresses");
            continue;
        };
        let Some(subnet) = some_id(row, "subnet_id").filter(|s| subnets.contains_key(s)) else {
            reader.problem("dhcp_pools", id, "the pool has no imported subnet");
            continue;
        };
        let mut range = item("dhcp_pools", id, "network/range");
        set(&mut range, "network/range.first", json!(first.to_string()));
        set(&mut range, "network/range.last", json!(last.to_string()));
        set(&mut range, "network/range.purpose", json!("dhcp-pool"));
        refer(&mut range, "network/range.subnet", "subnets", subnet);
        net.push(range);
    }

    // Zones: domains with a server and the domains of the map.
    let served: BTreeSet<&str> = reader
        .tables
        .get("dns_server_domains")
        .into_iter()
        .flatten()
        .filter_map(|row| some_id(row, "domain_id"))
        .collect();
    let dns = reader.by_id("dns");
    let mut zone_views: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for row in dns.values() {
        if let (Some(domain), Some(view)) = (some_id(row, "domain_id"), view_of(row)) {
            zone_views.entry(domain).or_default().insert(view);
        }
    }
    let mut zones = BTreeSet::new();
    for (id, name) in &domains {
        let is_zone = (served.contains(id.as_str()) || map.zones.contains(name))
            && !map.not_zones.contains(name);
        if !is_zone {
            continue;
        }
        let mut zone = item("domains", id, "network/zone");
        set(&mut zone, "network/zone.name", json!(name));
        if let Some(views) = zone_views.get(id.as_str()) {
            set(&mut zone, "network/zone.views", json!(views));
        }
        zones.insert(id.clone());
        net.push(zone);
    }

    // DHCP scopes: one per subnet with a server.
    let hosts = reader.by_id("hosts");
    let fqdn_of_dns = |id: &str| -> Option<String> {
        let row = dns.get(id)?;
        let domain = domains.get(get(row, "domain_id"))?;
        let name = get(row, "name").to_lowercase();
        Some(if name.is_empty() {
            domain.clone()
        } else {
            format!("{name}.{domain}")
        })
    };
    let host_fqdn = |id: &str| {
        hosts
            .get(id)
            .and_then(|h| some_id(h, "primary_dns_id"))
            .and_then(fqdn_of_dns)
    };
    let options: BTreeMap<&str, &str> = reader
        .rows("dhcp_options")
        .map(|(id, row)| (id, get(row, "name")))
        .collect();
    let mut scopes: BTreeMap<&str, (&str, BTreeSet<String>)> = BTreeMap::new();
    for (id, row) in reader.rows("dhcp_server_subnets").collect::<Vec<_>>() {
        let Some(subnet) = some_id(row, "subnet_id").filter(|s| subnets.contains_key(s)) else {
            reader.problem("dhcp_server_subnets", id, "no imported subnet");
            continue;
        };
        let entry = scopes.entry(subnet).or_insert((id, BTreeSet::new()));
        if let Some(server) = some_id(row, "host_id").and_then(host_fqdn) {
            entry.1.insert(server);
        }
    }
    let mut scope_options: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    for (id, row) in reader.rows("dhcp_option_entries").collect::<Vec<_>>() {
        let Some(name) = some_id(row, "dhcp_option_id").and_then(|o| options.get(o)) else {
            reader.problem("dhcp_option_entries", id, "no option of this id");
            continue;
        };
        if let Some(subnet) = some_id(row, "subnet_id") {
            if scopes.contains_key(subnet) {
                scope_options
                    .entry(subnet)
                    .or_default()
                    .insert((*name).to_owned(), get(row, "value").to_owned());
            } else {
                reader.problem("dhcp_option_entries", id, "the subnet has no DHCP server");
            }
        } else {
            reader.problem(
                "dhcp_option_entries",
                id,
                format!("{name} is an option of a host or a server; set it on the scope by hand"),
            );
        }
    }
    for (subnet, (id, servers)) in &scopes {
        let mut scope = item("dhcp_server_subnets", id, "network/dhcp-scope");
        refer(&mut scope, "network/dhcp-scope.subnet", "subnets", subnet);
        if !servers.is_empty() {
            set(&mut scope, "network/dhcp-scope.servers", json!(servers));
        }
        if let Some(options) = scope_options.get(subnet) {
            set(&mut scope, "network/dhcp-scope.options", json!(options));
        }
        net.push(scope);
    }

    // Hosts, interfaces and addresses.
    let interfaces = reader.by_id("interfaces");
    // The A or AAAA record of each interface that is the primary name of
    // its host; the other names give problems.
    let mut primary: BTreeMap<&str, String> = BTreeMap::new();
    for (id, row) in &dns {
        let rtype = get(row, "type").to_uppercase();
        if rtype != "A" && rtype != "AAAA" {
            continue;
        }
        let Some(interface) = some_id(row, "interface_id").and_then(|i| interfaces.get(i)) else {
            continue;
        };
        let host = get(interface, "host_id");
        let is_primary = hosts
            .get(host)
            .and_then(|h| some_id(h, "primary_dns_id"))
            .is_some_and(|p| p == *id);
        let Some(fqdn) = fqdn_of_dns(id) else {
            continue;
        };
        let host_name = host_fqdn(host);
        if is_primary || host_name.as_ref() == Some(&fqdn) {
            primary.insert(get(interface, "id"), fqdn);
        } else {
            let target = host_name.unwrap_or_else(|| "the primary name".into());
            reader.problem(
                "dns",
                id,
                format!("{fqdn} is a second name of the address; add a CNAME to {target}"),
            );
        }
    }
    for id in hosts.keys() {
        let mut host = item("hosts", id, "config/host");
        match host_fqdn(id) {
            Some(fqdn) => set(&mut host, "config/host.fqdn", json!(fqdn)),
            None => {
                reader.problem("hosts", id, "the host has no primary name");
                continue;
            }
        }
        owner(&mut host, "config/host");
        cfg.push(host);
    }
    let imported_hosts: BTreeSet<String> = cfg.iter().map(|i| i.key.clone()).collect();
    // One interface per host and MAC, or per host and name without a MAC.
    let mut groups: BTreeMap<(String, String), Vec<&str>> = BTreeMap::new();
    for (id, row) in &interfaces {
        let host = get(row, "host_id");
        if !imported_hosts.contains(&key("hosts", host)) {
            reader.problem(
                "interfaces",
                id,
                "the host of the interface is not imported",
            );
            continue;
        }
        let group = match mac(get(row, "mac_addr")) {
            Some(mac) => format!("mac:{mac}"),
            None => format!("name:{}", get(row, "name")),
        };
        groups.entry((host.to_owned(), group)).or_default().push(id);
    }
    let mut group_of: BTreeMap<&str, &str> = BTreeMap::new();
    let mut interface_items = Vec::new();
    for ((host, _), ids) in &groups {
        let first = ids
            .iter()
            .min_by_key(|id| id.parse::<u64>().unwrap_or(u64::MAX))
            .copied()
            .unwrap_or_default();
        let row = interfaces[first];
        let mut interface = item("interfaces", first, "config/interface");
        refer(&mut interface, "config/interface.host", "hosts", host);
        let name = get(row, "name");
        if !name.is_empty() {
            set(&mut interface, "config/interface.name", json!(name));
        }
        if let Some(mac) = mac(get(row, "mac_addr")) {
            set(&mut interface, "config/interface.mac", json!(mac));
        }
        interface_items.push(interface);
        for id in ids {
            group_of.insert(id, first);
        }
    }
    interface_items.sort_by(|a, b| a.key.cmp(&b.key));
    cfg.extend(interface_items);
    for (id, row) in &interfaces {
        let Some(group) = group_of.get(id) else {
            continue;
        };
        let Some(address) = ip(get(row, "ip_addr")) else {
            reader.problem("interfaces", id, "the interface has no valid address");
            continue;
        };
        let Some(cidr) = some_id(row, "subnet_id").and_then(|s| subnets.get(s)) else {
            reader.problem(
                "interfaces",
                id,
                "the subnet of the address is not imported",
            );
            continue;
        };
        let mut item = item("interfaces", id, "network/address");
        item.key = key("addresses", id);
        set(&mut item, "network/address.ip", json!(address.to_string()));
        set(&mut item, "network/address.status", json!("allocated"));
        refer(&mut item, "network/address.vrf", "vrf", vrf_of(cidr));
        refer(&mut item, "network/address.interface", "interfaces", group);
        if let Some(fqdn) = primary.get(id) {
            set(&mut item, "network/address.fqdn", json!(fqdn));
        }
        net.push(item);
    }

    // Other DNS records.
    for (id, row) in &dns {
        let rtype = get(row, "type").to_uppercase();
        let data = match rtype.as_str() {
            "A" | "AAAA" | "PTR" => continue,
            "CNAME" | "NS" => some_id(row, "dns_id")
                .and_then(fqdn_of_dns)
                .map(|t| format!("{t}.")),
            "MX" => some_id(row, "dns_id")
                .and_then(fqdn_of_dns)
                .map(|t| format!("{} {t}.", get(row, "mx_preference"))),
            "SRV" => some_id(row, "dns_id").and_then(fqdn_of_dns).map(|t| {
                format!(
                    "{} {} {} {t}.",
                    get(row, "srv_pri"),
                    get(row, "srv_weight"),
                    get(row, "srv_port")
                )
            }),
            "TXT" => Some(get(row, "txt").to_owned()),
            other => {
                reader.problem("dns", id, format!("the type {other} is not imported"));
                continue;
            }
        };
        let Some(data) = data else {
            reader.problem("dns", id, "the record names no target");
            continue;
        };
        let Some(domain) = some_id(row, "domain_id").filter(|d| zones.contains(*d)) else {
            reader.problem("dns", id, "the domain of the record is not a zone");
            continue;
        };
        let mut record = item("dns", id, "network/dns-record");
        let name = get(row, "name").to_lowercase();
        set(
            &mut record,
            "network/dns-record.name",
            json!(if name.is_empty() { "@".into() } else { name }),
        );
        set(&mut record, "network/dns-record.type", json!(rtype));
        set(&mut record, "network/dns-record.data", json!(data));
        if let Ok(ttl) = get(row, "ttl").parse::<u32>()
            && ttl > 0
        {
            set(&mut record, "network/dns-record.ttl", json!(ttl));
        }
        if let Some(view) = view_of(row) {
            set(&mut record, "network/dns-record.view", json!(view));
        }
        refer(&mut record, "network/dns-record.zone", "domains", domain);
        net.push(record);
    }

    // Custom attributes on the records of their rows.
    let types: BTreeMap<&str, &str> = reader
        .rows("custom_attribute_types")
        .map(|(id, row)| (id, get(row, "name")))
        .collect();
    for (id, row) in reader.rows("custom_attributes").collect::<Vec<_>>() {
        let table = get(row, "table_name_ref");
        let target = key(table, get(row, "table_id_ref"));
        let name = some_id(row, "custom_attribute_type_id")
            .and_then(|t| types.get(t))
            .copied()
            .unwrap_or_default();
        let found = cfg
            .iter_mut()
            .chain(net.iter_mut())
            .find(|item| item.key == target);
        let message = match found {
            Some(item) => {
                if attribute(item, name, get(row, "value")) {
                    continue;
                }
                format!("the attribute {name} has no field; map `attributes`")
            }
            None => format!("the attribute {name} names {target}, which is not imported"),
        };
        reader.problem("custom_attributes", id, message);
    }

    let file = |space: &SpaceName, items: Vec<Item>| CommandFile {
        format: FORMAT,
        source: "bembel import ona".into(),
        space: space.clone(),
        branch: branch.to_owned(),
        change_set: None,
        key: KEY.into(),
        items,
    };
    let mut problems = reader.problems;
    problems.sort();
    Output {
        cfg: file(cfg_space, cfg),
        net: file(net_space, net),
        problems,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_addresses() {
        assert_eq!(ip("3221225985").unwrap().to_string(), "192.0.2.1");
        assert_eq!(
            ip("42540766411282592856903984951653826561")
                .unwrap()
                .to_string(),
            "2001:db8::1"
        );
        let address = ip("3221225984").unwrap();
        assert_eq!(prefix_len(address, "4294967040"), Some(24));
        let first = ip("3221225984").unwrap();
        let last = ip("3221226239").unwrap();
        assert_eq!(cidr_of(first, last).unwrap().to_string(), "192.0.2.0/24");
        assert_eq!(cidr_of(first, ip("3221226238").unwrap()), None);
    }

    #[test]
    fn tsv_of_the_mysql_client() {
        let rows = read_tsv("id\tname\tnotes\n1\ta\\tb\tNULL\n").unwrap();
        assert_eq!(rows[0]["name"], "a\tb");
        assert!(!rows[0].contains_key("notes"));
        assert!(read_tsv("id\tname\n1\n").is_err());
    }

    #[test]
    fn macs_and_attribute_names() {
        assert_eq!(mac("00005E005322").unwrap(), "00:00:5e:00:53:22");
        assert_eq!(mac(""), None);
        assert_eq!(attribute_name("Asset Tag").unwrap(), "asset-tag");
        assert_eq!(attribute_name("1st"), None);
    }
}
