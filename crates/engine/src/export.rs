//! The export model: what a pack reads from one snapshot for an export
//! target. The adapters render it to bytes. See `design/integrations#build`.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use async_trait::async_trait;
use bembel_core::Result;
use bembel_core::id::ThingId;
use bembel_store::Conn;
use serde_json::Value;

/// What one build asks of a source.
#[derive(Debug, Clone)]
pub struct ExportRequest<'a> {
    pub space: i16,
    /// The `seq` of the snapshot. The source reads main as of this number.
    pub seq: i64,
    /// `bind`, `kea-dhcp4`, `kea-dhcp6`.
    pub target_kind: &'a str,
    /// The name of the target. A zone lists the targets that serve it.
    pub target: &'a str,
    /// The settings of the target declaration.
    pub settings: &'a Value,
}

/// A record that the build leaves out, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub thing: ThingId,
    pub reason: String,
}

/// The typed data of one DNS record.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum DnsData {
    A(Ipv4Addr),
    Aaaa(Ipv6Addr),
    Ptr(String),
    Cname(String),
    Ns(String),
    Mx {
        preference: u16,
        exchange: String,
    },
    Srv {
        priority: u16,
        weight: u16,
        port: u16,
        target: String,
    },
    Txt(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DnsRecord {
    /// The owner name relative to the zone; `@` is the apex.
    pub name: String,
    pub ttl: Option<u32>,
    pub data: DnsData,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsZone {
    pub thing: ThingId,
    /// The zone name without the last dot.
    pub name: String,
    pub view: String,
    pub ttl: u32,
    /// The primary name server and the mailbox of the SOA record.
    pub primary: String,
    pub mailbox: String,
    pub refresh: u32,
    pub retry: u32,
    pub expire: u32,
    pub minimum: u32,
    /// In a stable order: the same data gives the same bytes.
    pub records: Vec<DnsRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DnsModel {
    pub zones: Vec<DnsZone>,
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpReservation {
    pub thing: ThingId,
    pub ip: String,
    pub hostname: Option<String>,
    /// DHCPv6 only.
    pub duid: Option<String>,
    pub client_id: Option<String>,
    pub hw_address: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DhcpSubnet {
    pub thing: ThingId,
    /// The `kea-id` of the scope.
    pub id: u32,
    pub subnet: String,
    /// Inclusive address ranges.
    pub pools: Vec<(String, String)>,
    /// Option name to value, as Kea `option-data`.
    pub options: BTreeMap<String, Value>,
    pub reservations: Vec<DhcpReservation>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DhcpModel {
    pub subnets: Vec<DhcpSubnet>,
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExportModel {
    Dns(DnsModel),
    Dhcp(DhcpModel),
}

/// Reads the model of an export target from one snapshot.
#[async_trait]
pub trait ExportSource: Send + Sync + 'static {
    /// The target kinds that the source serves.
    fn target_kinds(&self) -> &'static [&'static str];

    /// The model of the target. It holds only records that pass the export
    /// gate profile of the target; `skipped` lists the others.
    async fn model(&self, conn: &mut Conn, request: &ExportRequest<'_>) -> Result<ExportModel>;
}
