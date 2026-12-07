//! The export model of the Network pack: one zone for `bind` and one
//! scope for `kea-dhcp4`, read from main as of a `seq`.

mod p5_common;

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use bembel_core::BranchSel;
use bembel_core::id::{ThingId, Ulid, WordName};
use bembel_engine::Pack;
use bembel_engine::export::{
    DhcpReservation, DhcpSubnet, DnsData, DnsRecord, ExportModel, ExportRequest, ExportSource,
};
use bembel_packs::Network;
use bembel_packs::network::export::{Bind, Kea};
use bembel_store::MIGRATOR;
use bembel_store::state::{self, RecordRow, ThingRow};
use bembel_testkit::db;
use p5_common::{Fixture, create, update};
use serde_json::json;
use sqlx::PgPool;

/// An interface with a MAC in a space of the config team, on its main.
async fn interface(fx: &mut Fixture) -> ThingId {
    let team = db::team(&mut fx.conn, "config").await;
    let space = db::space(&mut fx.conn, "cfg", &team, &[]).await;
    let main = state::main_branch(&mut fx.conn, space.id).await.unwrap();
    let kind: WordName = "config/interface".parse().unwrap();
    let id = fx
        .engine
        .thing_id(&"cfg".parse().unwrap(), &kind, Ulid::from_parts(7, 7))
        .unwrap();
    state::insert_thing(
        &mut fx.conn,
        &ThingRow {
            ulid: id.uuid(),
            id_text: id.to_string(),
            home_space: space.id,
            kind: kind.to_string(),
            state: "active".into(),
            branch: None,
            merged_into: None,
        },
    )
    .await
    .unwrap();
    state::put_record(
        &mut fx.conn,
        &RecordRow {
            space: space.id,
            branch: main.id,
            thing: id.uuid(),
            is_home: true,
            vals: json!({"config/interface.name": "eth0", "config/interface.mac": "02-00-5E-10-00-01"}),
            estimates: Vec::new(),
            sketch: false,
            lc_state: None,
            deleted: false,
            base: None,
            base_seq: None,
            seq: 1,
        },
    )
    .await
    .unwrap();
    id
}

async fn head(fx: &mut Fixture) -> i64 {
    sqlx::query_scalar("SELECT max(seq) FROM event WHERE space = $1")
        .bind(fx.space.id)
        .fetch_one(&mut *fx.conn)
        .await
        .unwrap()
}

async fn model(
    fx: &mut Fixture,
    source: &dyn ExportSource,
    kind: &str,
    target: &str,
    seq: i64,
) -> ExportModel {
    let settings = json!({});
    let request = ExportRequest {
        space: fx.space.id,
        seq,
        target_kind: kind,
        target,
        settings: &settings,
    };
    source.model(&mut fx.conn, &request).await.unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn one_zone_and_one_scope(pool: PgPool) {
    let mut fx = Fixture::new(pool, "net", &Network).await;
    let nic = interface(&mut fx).await;
    let (zone, bad, scope, web, dhcp) = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let vrf = create(cx, "network/vrf", json!({"network/vrf.name": "global"})).await?;
                let subnet = create(
                    cx,
                    "network/prefix",
                    json!({
                        "network/prefix.vrf": vrf.to_string(),
                        "network/prefix.cidr": "192.0.2.0/24",
                        "network/prefix.role": "subnet",
                    }),
                )
                .await?;
                create(
                    cx,
                    "network/range",
                    json!({
                        "network/range.subnet": subnet.to_string(),
                        "network/range.first": "192.0.2.100",
                        "network/range.last": "192.0.2.199",
                        "network/range.purpose": "dhcp-pool",
                    }),
                )
                .await?;
                let zone = create(
                    cx,
                    "network/zone",
                    json!({
                        "network/zone.name": "example.org",
                        "network/zone.ns": ["ns1.example.org"],
                        "network/zone.targets": ["ns-a"],
                    }),
                )
                .await?;
                let web = create(
                    cx,
                    "network/address",
                    json!({
                        "network/address.vrf": vrf.to_string(),
                        "network/address.ip": "192.0.2.10",
                        "network/address.fqdn": "web.example.org",
                        "network/address.interface": nic.to_string(),
                    }),
                )
                .await?;
                // No identifier: no reservation.
                create(
                cx,
                "network/address",
                json!({"network/address.vrf": vrf.to_string(), "network/address.ip": "192.0.2.11"}),
            )
            .await?;
                let record = |name: &str, rtype: &str, data: &str| {
                    json!({
                        "network/dns-record.zone": zone.to_string(),
                        "network/dns-record.name": name,
                        "network/dns-record.type": rtype,
                        "network/dns-record.data": data,
                    })
                };
                create(cx, "network/dns-record", record("www", "CNAME", "web")).await?;
                let bad = create(cx, "network/dns-record", record("web", "CNAME", "www")).await?;
                let scope = create(
                    cx,
                    "network/dhcp-scope",
                    json!({
                        "network/dhcp-scope.subnet": subnet.to_string(),
                        "network/dhcp-scope.servers": ["dhcp-a"],
                        "network/dhcp-scope.options": {"routers": "192.0.2.1"},
                    }),
                )
                .await?;
                let dhcp = Network
                    .export_sources()
                    .into_iter()
                    .map(|s| s.target_kinds().to_vec())
                    .collect::<Vec<_>>();
                Ok((zone, bad, scope, web, dhcp))
            })
        })
        .await
        .unwrap();
    assert_eq!(dhcp, [vec!["bind"], vec!["kea-dhcp4", "kea-dhcp6"]]);
    let seq = head(&mut fx).await;

    let ExportModel::Dns(dns) = model(&mut fx, &Bind, "bind", "ns-a", seq).await else {
        panic!("not a DNS model")
    };
    assert_eq!(dns.zones.len(), 1);
    let built = &dns.zones[0];
    assert_eq!(built.thing, zone);
    assert_eq!(
        (built.name.as_str(), built.view.as_str()),
        ("example.org", "default")
    );
    assert_eq!(
        (built.primary.as_str(), built.mailbox.as_str()),
        ("ns1.example.org", "hostmaster.example.org")
    );
    assert_eq!(
        (
            built.ttl,
            built.refresh,
            built.retry,
            built.expire,
            built.minimum
        ),
        (3600, 3600, 900, 1_209_600, 300)
    );
    let record = |name: &str, data: DnsData| DnsRecord {
        name: name.into(),
        ttl: None,
        data,
    };
    assert_eq!(
        built.records,
        [
            record("@", DnsData::Ns("ns1.example.org".into())),
            record("web", DnsData::A(Ipv4Addr::new(192, 0, 2, 10))),
            record("www", DnsData::Cname("web.example.org".into())),
        ]
    );
    assert_eq!(dns.skipped.len(), 1);
    assert_eq!(dns.skipped[0].thing, bad);
    let ExportModel::Dns(none) = model(&mut fx, &Bind, "bind", "ns-b", seq).await else {
        panic!("not a DNS model")
    };
    assert!(none.zones.is_empty());

    let ExportModel::Dhcp(dhcp) = model(&mut fx, &Kea, "kea-dhcp4", "dhcp-a", seq).await else {
        panic!("not a DHCP model")
    };
    assert!(dhcp.skipped.is_empty(), "{:?}", dhcp.skipped);
    let kea_id = fx.values(&BranchSel::Main, &scope).await.unwrap()
        [&"network/dhcp-scope.kea-id".parse().unwrap()]
        .as_u64()
        .unwrap();
    assert_eq!(
        dhcp.subnets,
        [DhcpSubnet {
            thing: scope.clone(),
            id: u32::try_from(kea_id).unwrap(),
            subnet: "192.0.2.0/24".into(),
            pools: vec![("192.0.2.100".into(), "192.0.2.199".into())],
            options: BTreeMap::from([("routers".to_owned(), json!("192.0.2.1"))]),
            reservations: vec![DhcpReservation {
                thing: web.clone(),
                ip: "192.0.2.10".into(),
                hostname: Some("web.example.org".into()),
                duid: None,
                client_id: None,
                hw_address: Some("02:00:5e:10:00:01".into()),
            }],
        }]
    );
    let ExportModel::Dhcp(v6) = model(&mut fx, &Kea, "kea-dhcp6", "dhcp-a", seq).await else {
        panic!("not a DHCP model")
    };
    assert!(v6.subnets.is_empty());

    // A later change is not in a model of an older seq. The rename also
    // frees the name `web` for its CNAME record.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &web,
                json!({"network/address.fqdn": "app.example.org"}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    let later = head(&mut fx).await;
    let names = |model: ExportModel| match model {
        ExportModel::Dns(dns) => dns.zones[0]
            .records
            .iter()
            .map(|r| r.name.clone())
            .collect::<Vec<_>>(),
        ExportModel::Dhcp(_) => panic!("not a DNS model"),
    };
    assert_eq!(
        names(model(&mut fx, &Bind, "bind", "ns-a", seq).await),
        ["@", "web", "www"]
    );
    assert_eq!(
        names(model(&mut fx, &Bind, "bind", "ns-a", later).await),
        ["@", "app", "web", "www"]
    );
}
