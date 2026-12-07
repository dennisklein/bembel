//! The export sources of the Network pack: DNS zones for `bind`, DHCP
//! subnets for `kea-dhcp4` and `kea-dhcp6`. They read main as of the `seq`
//! of the build. See `design/integrations#dns-and-dhcp-exports`.

use std::collections::BTreeMap;
use std::net::IpAddr;

use async_trait::async_trait;
use bembel_core::{Result, Values};
use bembel_engine::export::{
    DhcpModel, DhcpReservation, DhcpSubnet, DnsModel, ExportModel, ExportRequest, ExportSource,
    Skipped,
};
use bembel_store::Conn;
use uuid::Uuid;

use super::addr::{self, Family};
use super::dns;
use super::model::{self, Net};
use crate::overlay::get_str;

/// The DNS zones of a `bind` target.
#[derive(Debug, Default, Clone, Copy)]
pub struct Bind;

/// The DHCP subnets of a `kea-dhcp4` or `kea-dhcp6` target.
#[derive(Debug, Default, Clone, Copy)]
pub struct Kea;

/// The zones that list the target, one for each of their views, in the
/// order of view and name.
pub fn dns_model(net: &Net, target: &str) -> DnsModel {
    let mut out = DnsModel::default();
    for zone in net
        .zones
        .iter()
        .filter(|z| z.targets.iter().any(|t| t == target))
    {
        for view in &zone.views {
            match dns::zone_in_view(net, zone, view) {
                Ok((built, skipped)) => {
                    out.zones.push(built);
                    out.skipped.extend(skipped);
                }
                Err(reason) => out.skipped.push(Skipped {
                    thing: zone.id.clone(),
                    reason: format!("view {view}: {reason}"),
                }),
            }
        }
    }
    out.zones
        .sort_by(|a, b| (&a.view, &a.name).cmp(&(&b.view, &b.name)));
    out.skipped.sort_by(|a, b| a.thing.cmp(&b.thing));
    out
}

/// The MAC, DUID and client id of the interface or port of an address.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identifiers {
    pub hw_address: Option<String>,
    pub duid: Option<String>,
    pub client_id: Option<String>,
}

/// The identifiers from the intended values of an interface or a port.
pub fn identifiers(interface: Option<&Values>, port: Option<&Values>) -> Identifiers {
    let mac = |values: Option<&Values>, field: &str| {
        values
            .and_then(|v| get_str(v, field))
            .and_then(|m| addr::parse_mac(m).ok())
    };
    Identifiers {
        hw_address: mac(interface, "config/interface.mac").or(mac(port, "physical/port.mac")),
        duid: interface
            .and_then(|v| get_str(v, "config/interface.duid"))
            .map(str::to_owned),
        client_id: interface
            .and_then(|v| get_str(v, "config/interface.client-id"))
            .map(str::to_owned),
    }
}

/// The subnets of a Kea target of one family, in the order of `kea-id`.
/// `homes` holds the values of the interfaces and ports of the addresses.
pub fn dhcp_model(
    net: &Net,
    target: &str,
    family: Family,
    homes: &BTreeMap<Uuid, Values>,
) -> DhcpModel {
    let mut out = DhcpModel::default();
    for scope in net
        .scopes
        .iter()
        .filter(|s| s.servers.iter().any(|t| t == target))
    {
        let Some(subnet) = net.prefix(scope.subnet).filter(|p| p.subnet) else {
            out.skipped.push(Skipped {
                thing: scope.id.clone(),
                reason: "the subnet of the scope is not a subnet prefix".into(),
            });
            continue;
        };
        if Family::of(subnet.cidr.addr()) != family {
            continue;
        }
        let Some(id) = scope.kea_id.and_then(|id| u32::try_from(id).ok()) else {
            out.skipped.push(Skipped {
                thing: scope.id.clone(),
                reason: "the scope has no kea-id".into(),
            });
            continue;
        };
        let mut pools: Vec<(IpAddr, IpAddr)> = net
            .ranges
            .iter()
            .filter(|r| r.subnet == scope.subnet && r.purpose == "dhcp-pool")
            .map(|r| (r.first, r.last))
            .collect();
        pools.sort_by_key(|(first, _)| addr::to_int(*first));
        let mut reservations = Vec::new();
        let mut addresses: Vec<_> = net
            .addresses
            .iter()
            .filter(|a| a.is_live() && a.vrf == subnet.vrf && subnet.cidr.contains(&a.ip))
            .filter(|a| {
                net.subnet_of(a.vrf, a.ip)
                    .is_some_and(|p| p.id == subnet.id)
            })
            .collect();
        addresses.sort_by_key(|a| addr::to_int(a.ip));
        for address in addresses {
            let ids = identifiers(
                address
                    .interface
                    .as_ref()
                    .and_then(|i| homes.get(&i.uuid())),
                address.port.as_ref().and_then(|p| homes.get(&p.uuid())),
            );
            let duid = ids.duid.filter(|_| family == Family::V6);
            if ids.hw_address.is_none() && duid.is_none() && ids.client_id.is_none() {
                continue;
            }
            reservations.push(DhcpReservation {
                thing: address.id.clone(),
                ip: address.ip.to_string(),
                hostname: address.fqdn.clone(),
                duid,
                client_id: ids.client_id,
                hw_address: ids.hw_address,
            });
        }
        out.subnets.push(DhcpSubnet {
            thing: scope.id.clone(),
            id,
            subnet: addr::cidr_text(&subnet.cidr),
            pools: pools
                .into_iter()
                .map(|(first, last)| (first.to_string(), last.to_string()))
                .collect(),
            options: scope.options.clone(),
            reservations,
        });
    }
    out.subnets.sort_by_key(|s| s.id);
    out.skipped.sort_by(|a, b| a.thing.cmp(&b.thing));
    out
}

const DNS_KINDS: &[&str] = &[
    "network/vrf",
    "network/prefix",
    "network/address",
    "network/zone",
    "network/dns-record",
];

const DHCP_KINDS: &[&str] = &[
    "network/vrf",
    "network/prefix",
    "network/range",
    "network/address",
    "network/dhcp-scope",
];

#[async_trait]
impl ExportSource for Bind {
    fn target_kinds(&self) -> &'static [&'static str] {
        &["bind"]
    }

    async fn model(&self, conn: &mut Conn, request: &ExportRequest<'_>) -> Result<ExportModel> {
        let records = model::load_as_of(conn, request.space, request.seq, DNS_KINDS).await?;
        Ok(ExportModel::Dns(dns_model(
            &Net::of(records),
            request.target,
        )))
    }
}

#[async_trait]
impl ExportSource for Kea {
    fn target_kinds(&self) -> &'static [&'static str] {
        &["kea-dhcp4", "kea-dhcp6"]
    }

    async fn model(&self, conn: &mut Conn, request: &ExportRequest<'_>) -> Result<ExportModel> {
        let family = if request.target_kind == "kea-dhcp6" {
            Family::V6
        } else {
            Family::V4
        };
        let records = model::load_as_of(conn, request.space, request.seq, DHCP_KINDS).await?;
        let net = Net::of(records);
        // The interfaces and ports live in other spaces. The build reads
        // their main.
        let links: Vec<Uuid> = net
            .addresses
            .iter()
            .flat_map(|a| [&a.interface, &a.port])
            .flatten()
            .map(|id| id.uuid())
            .collect();
        let homes = model::load_homes(conn, &links).await?;
        Ok(ExportModel::Dhcp(dhcp_model(
            &net,
            request.target,
            family,
            &homes,
        )))
    }
}
