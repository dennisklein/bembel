//! Network records in typed form: the input of the DNS derivation, the
//! findings and the export sources. The loaders read them as a branch
//! sees them, or from the history of main as of a `seq`.

use std::collections::BTreeMap;
use std::net::IpAddr;

use bembel_core::dto::packs::Soa;
use bembel_core::id::ThingId;
use bembel_core::{Problem, Result, Values};
use bembel_store::{Conn, DbResultExt};
use ipnet::IpNet;
use serde_json::Value;
use uuid::Uuid;

use super::addr;
use crate::overlay::{Scope, get, get_i64, get_ref, get_set, get_str};

/// The view of a VRF or a zone without `views`.
pub const DEFAULT_VIEW: &str = "default";

/// One loaded record.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub id: ThingId,
    pub kind: String,
    pub values: Values,
}

impl Loaded {
    pub fn uuid(&self) -> Uuid {
        self.id.uuid()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Vrf {
    pub id: ThingId,
    pub views: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prefix {
    pub id: ThingId,
    pub vrf: Uuid,
    pub cidr: IpNet,
    pub subnet: bool,
    /// `None`: the prefix does not narrow the views.
    pub views: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Range {
    pub id: ThingId,
    pub subnet: Uuid,
    pub first: IpAddr,
    pub last: IpAddr,
    pub purpose: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Address {
    pub id: ThingId,
    pub vrf: Uuid,
    pub ip: IpAddr,
    pub status: String,
    pub fqdn: Option<String>,
    pub interface: Option<ThingId>,
    pub port: Option<ThingId>,
}

impl Address {
    /// A deprecated address gives no DNS record and no reservation.
    pub fn is_live(&self) -> bool {
        self.status != "deprecated"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    pub id: ThingId,
    /// For a reverse zone, the name that `reverse-of` gives.
    pub name: String,
    pub views: Vec<String>,
    pub reverse_of: Option<IpNet>,
    pub soa: Soa,
    pub ns: Vec<String>,
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manual {
    pub id: ThingId,
    pub zone: Uuid,
    pub name: String,
    pub rtype: String,
    pub ttl: Option<i64>,
    pub data: String,
    pub view: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scope4 {
    pub id: ThingId,
    pub subnet: Uuid,
    pub servers: Vec<String>,
    pub options: BTreeMap<String, Value>,
    pub kea_id: Option<i64>,
}

/// The network records of one read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Net {
    pub vrfs: BTreeMap<Uuid, Vrf>,
    pub prefixes: Vec<Prefix>,
    pub ranges: Vec<Range>,
    pub addresses: Vec<Address>,
    pub zones: Vec<Zone>,
    pub manual: Vec<Manual>,
    pub scopes: Vec<Scope4>,
}

fn views(values: &Values, field: &str) -> Vec<String> {
    let views = get_set(values, field);
    if views.is_empty() {
        vec![DEFAULT_VIEW.to_owned()]
    } else {
        views
    }
}

fn uuid(values: &Values, field: &str) -> Option<Uuid> {
    get_ref(values, field).map(|id| id.uuid())
}

fn ip(values: &Values, field: &str) -> Option<IpAddr> {
    get_str(values, field).and_then(|t| addr::parse_ip(t).ok())
}

fn cidr(values: &Values, field: &str) -> Option<IpNet> {
    get_str(values, field).and_then(|t| addr::parse_cidr(t).ok())
}

impl Net {
    /// Adds a record. A record without the fields that the pack needs is
    /// left out; the value checks and the profiles name what it lacks.
    pub fn add(&mut self, record: Loaded) {
        let v = &record.values;
        let id = record.id.clone();
        match record.kind.as_str() {
            "network/vrf" => {
                self.vrfs.insert(
                    id.uuid(),
                    Vrf {
                        id,
                        views: views(v, "network/vrf.views"),
                    },
                );
            }
            "network/prefix" => {
                if let (Some(vrf), Some(cidr), Some(role)) = (
                    uuid(v, "network/prefix.vrf"),
                    cidr(v, "network/prefix.cidr"),
                    get_str(v, "network/prefix.role"),
                ) {
                    let narrow = get_set(v, "network/prefix.views");
                    self.prefixes.push(Prefix {
                        id,
                        vrf,
                        cidr,
                        subnet: role == "subnet",
                        views: (!narrow.is_empty()).then_some(narrow),
                    });
                }
            }
            "network/range" => {
                if let (Some(subnet), Some(first), Some(last), Some(purpose)) = (
                    uuid(v, "network/range.subnet"),
                    ip(v, "network/range.first"),
                    ip(v, "network/range.last"),
                    get_str(v, "network/range.purpose"),
                ) {
                    self.ranges.push(Range {
                        id,
                        subnet,
                        first,
                        last,
                        purpose: purpose.to_owned(),
                    });
                }
            }
            "network/address" => {
                if let (Some(vrf), Some(ip)) =
                    (uuid(v, "network/address.vrf"), ip(v, "network/address.ip"))
                {
                    self.addresses.push(Address {
                        id,
                        vrf,
                        ip,
                        status: get_str(v, "network/address.status")
                            .unwrap_or("allocated")
                            .to_owned(),
                        fqdn: get_str(v, "network/address.fqdn").map(str::to_owned),
                        interface: get_ref(v, "network/address.interface"),
                        port: get_ref(v, "network/address.port"),
                    });
                }
            }
            "network/zone" => {
                let reverse_of = cidr(v, "network/zone.reverse-of");
                let name = match reverse_of {
                    Some(net) => addr::reverse_zone(&net).ok(),
                    None => get_str(v, "network/zone.name").map(str::to_owned),
                };
                if let Some(name) = name {
                    let soa = get(v, "network/zone.soa")
                        .and_then(|s| serde_json::from_value(s.clone()).ok())
                        .unwrap_or_default();
                    self.zones.push(Zone {
                        id,
                        name,
                        views: views(v, "network/zone.views"),
                        reverse_of,
                        soa,
                        ns: get_set(v, "network/zone.ns"),
                        targets: get_set(v, "network/zone.targets"),
                    });
                }
            }
            "network/dns-record" => {
                if let (Some(zone), Some(name), Some(rtype), Some(data)) = (
                    uuid(v, "network/dns-record.zone"),
                    get_str(v, "network/dns-record.name"),
                    get_str(v, "network/dns-record.type"),
                    get_str(v, "network/dns-record.data"),
                ) {
                    self.manual.push(Manual {
                        id,
                        zone,
                        name: name.to_owned(),
                        rtype: rtype.to_owned(),
                        ttl: get_i64(v, "network/dns-record.ttl"),
                        data: data.to_owned(),
                        view: get_str(v, "network/dns-record.view").map(str::to_owned),
                    });
                }
            }
            "network/dhcp-scope" => {
                if let Some(subnet) = uuid(v, "network/dhcp-scope.subnet") {
                    let options = get(v, "network/dhcp-scope.options")
                        .and_then(Value::as_object)
                        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                        .unwrap_or_default();
                    self.scopes.push(Scope4 {
                        id,
                        subnet,
                        servers: get_set(v, "network/dhcp-scope.servers"),
                        options,
                        kea_id: get_i64(v, "network/dhcp-scope.kea-id"),
                    });
                }
            }
            _ => {}
        }
    }

    pub fn of(records: impl IntoIterator<Item = Loaded>) -> Self {
        let mut net = Net::default();
        for record in records {
            net.add(record);
        }
        net
    }

    pub fn prefix(&self, thing: Uuid) -> Option<&Prefix> {
        self.prefixes.iter().find(|p| p.id.uuid() == thing)
    }

    pub fn zone(&self, thing: Uuid) -> Option<&Zone> {
        self.zones.iter().find(|z| z.id.uuid() == thing)
    }

    /// The smallest prefix of a VRF that holds an address.
    pub fn subnet_of(&self, vrf: Uuid, ip: IpAddr) -> Option<&Prefix> {
        self.prefixes
            .iter()
            .filter(|p| p.vrf == vrf && p.cidr.contains(&ip))
            .max_by_key(|p| p.cidr.prefix_len())
    }

    /// The DNS views of an address: the views of its VRF, narrowed by the
    /// smallest prefix that holds it and has `views`.
    pub fn views_of(&self, vrf: Uuid, ip: IpAddr) -> Vec<String> {
        let Some(base) = self.vrfs.get(&vrf) else {
            return Vec::new();
        };
        let narrow = self
            .prefixes
            .iter()
            .filter(|p| p.vrf == vrf && p.cidr.contains(&ip) && p.views.is_some())
            .max_by_key(|p| p.cidr.prefix_len())
            .and_then(|p| p.views.as_ref());
        match narrow {
            Some(narrow) => base
                .views
                .iter()
                .filter(|v| narrow.contains(v))
                .cloned()
                .collect(),
            None => base.views.clone(),
        }
    }
}

type Row = (Uuid, String, String, Value);

fn loaded(rows: Vec<Row>) -> Result<Vec<Loaded>> {
    rows.into_iter()
        .map(|(thing, id_text, kind, vals)| {
            let fault = || Problem::internal(format!("record {thing}: bad row"));
            Ok(Loaded {
                id: id_text.parse().map_err(|_| fault())?,
                kind,
                values: serde_json::from_value(vals).map_err(|_| fault())?,
            })
        })
        .collect()
}

/// The records of some kinds that a branch sees.
pub async fn load_seen(conn: &mut Conn, sc: &Scope, kinds: &[&str]) -> Result<Vec<Loaded>> {
    let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT r.thing, t.id_text, t.kind, r.vals FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND NOT r.deleted AND t.kind = ANY($4) \
         AND (r.branch = $2 OR (r.branch = $3 AND NOT EXISTS ( \
           SELECT 1 FROM record o WHERE o.space = $1 AND o.branch = $2 AND o.thing = r.thing))) \
         ORDER BY r.thing",
    )
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(&kinds)
    .fetch_all(conn)
    .await
    .db()?;
    loaded(rows)
}

/// The records that a branch sees whose values contain `probe`.
pub async fn load_with(conn: &mut Conn, sc: &Scope, probe: &Value) -> Result<Vec<Loaded>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT r.thing, t.id_text, t.kind, r.vals FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND NOT r.deleted AND r.vals @> $4 \
         AND (r.branch = $2 OR (r.branch = $3 AND NOT EXISTS ( \
           SELECT 1 FROM record o WHERE o.space = $1 AND o.branch = $2 AND o.thing = r.thing))) \
         ORDER BY r.thing",
    )
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(probe)
    .fetch_all(conn)
    .await
    .db()?;
    loaded(rows)
}

/// The records of some things that a branch sees.
pub async fn load_things(conn: &mut Conn, sc: &Scope, things: &[Uuid]) -> Result<Vec<Loaded>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT r.thing, t.id_text, t.kind, r.vals FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND NOT r.deleted AND r.thing = ANY($4) \
         AND (r.branch = $2 OR (r.branch = $3 AND NOT EXISTS ( \
           SELECT 1 FROM record o WHERE o.space = $1 AND o.branch = $2 AND o.thing = r.thing))) \
         ORDER BY r.thing",
    )
    .bind(sc.space)
    .bind(sc.branch)
    .bind(sc.main)
    .bind(things)
    .fetch_all(conn)
    .await
    .db()?;
    loaded(rows)
}

/// The records of some kinds of main as of a `seq`, from the history.
pub async fn load_as_of(
    conn: &mut Conn,
    space: i16,
    seq: i64,
    kinds: &[&str],
) -> Result<Vec<Loaded>> {
    let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT h.thing, t.id_text, t.kind, h.vals FROM record_history h \
         JOIN thing t ON t.ulid = h.thing \
         JOIN branch b ON b.id = h.branch AND b.is_main AND b.space = h.space \
         WHERE h.space = $1 AND h.seqs @> $2::bigint AND NOT h.deleted AND t.kind = ANY($3) \
         ORDER BY h.thing",
    )
    .bind(space)
    .bind(seq)
    .bind(&kinds)
    .fetch_all(conn)
    .await
    .db()?;
    loaded(rows)
}

/// The values of records of other spaces on their main, for example the
/// interfaces of addresses.
pub async fn load_homes(conn: &mut Conn, things: &[Uuid]) -> Result<BTreeMap<Uuid, Values>> {
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT r.thing, r.vals FROM record r JOIN branch b ON b.id = r.branch AND b.is_main \
         WHERE r.thing = ANY($1) AND r.is_home AND NOT r.deleted",
    )
    .bind(things)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|(thing, vals)| {
            let values = serde_json::from_value(vals)
                .map_err(|_| Problem::internal(format!("record {thing}: bad values")))?;
            Ok((thing, values))
        })
        .collect()
}
