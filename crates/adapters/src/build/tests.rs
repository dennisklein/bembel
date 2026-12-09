//! Golden bundles from hand-made models, the serial rule and the last good
//! content of a bad zone.

use std::collections::BTreeMap;

use bembel_core::dto::exports::{Manifest, TargetDeclaration, TargetKind, TargetName};
use bembel_core::id::ThingId;
use bembel_engine::export::{
    DhcpModel, DhcpReservation, DhcpSubnet, DnsData, DnsModel, DnsRecord, DnsZone, Skipped,
};
use jiff::civil::Date;
use serde_json::json;

use super::*;
use crate::bundle::{self, Files, Signer, Unsealed};

fn thing(kind: &str, n: u8) -> ThingId {
    format!(
        "dc1/net:{kind}/01JF3Z7T5K8M2Q9W4X6Y1B0C3{}",
        (b'A' + n) as char
    )
    .parse()
    .unwrap()
}

fn rec(name: &str, data: DnsData) -> DnsRecord {
    DnsRecord {
        name: name.into(),
        ttl: None,
        data,
    }
}

fn forward(view: &str) -> DnsZone {
    DnsZone {
        thing: thing("zone", 0),
        name: "example.org".into(),
        view: view.into(),
        ttl: 3600,
        primary: "ns1.example.org".into(),
        mailbox: "hostmaster.example.org".into(),
        refresh: 3600,
        retry: 900,
        expire: 604800,
        minimum: 300,
        records: vec![
            rec("@", DnsData::Ns("ns1.example.org".into())),
            rec("ns1", DnsData::A("192.0.2.53".parse().unwrap())),
            rec("cn-017", DnsData::A("192.0.2.17".parse().unwrap())),
            rec(
                "cn-017",
                DnsData::Aaaa("2001:db8:4200::17".parse().unwrap()),
            ),
            DnsRecord {
                name: "_kerberos".into(),
                ttl: Some(300),
                data: DnsData::Txt("EXAMPLE.ORG".into()),
            },
        ],
    }
}

fn reverse() -> DnsZone {
    DnsZone {
        thing: thing("zone", 1),
        name: "2.0.192.in-addr.arpa".into(),
        view: "default".into(),
        records: vec![
            rec("@", DnsData::Ns("ns1.example.org".into())),
            rec("17", DnsData::Ptr("cn-017.example.org".into())),
            rec("53", DnsData::Ptr("ns1.example.org".into())),
        ],
        ..forward("default")
    }
}

fn dns_model() -> DnsModel {
    DnsModel {
        zones: vec![forward("default"), reverse(), forward("internal")],
        skipped: vec![Skipped {
            thing: thing("address", 9),
            reason: "network/ready-to-export misses network/address.fqdn".into(),
        }],
    }
}

fn dhcp_model() -> DhcpModel {
    DhcpModel {
        subnets: vec![
            DhcpSubnet {
                thing: thing("dhcp-scope", 2),
                id: 42,
                subnet: "198.51.100.0/24".into(),
                pools: vec![("198.51.100.100".into(), "198.51.100.199".into())],
                options: BTreeMap::from([("routers".into(), json!("198.51.100.1"))]),
                reservations: vec![],
            },
            DhcpSubnet {
                thing: thing("dhcp-scope", 3),
                id: 7,
                subnet: "192.0.2.0/24".into(),
                pools: vec![],
                options: BTreeMap::new(),
                reservations: vec![DhcpReservation {
                    thing: thing("address", 4),
                    ip: "192.0.2.17".into(),
                    hostname: Some("cn-017.example.org".into()),
                    duid: None,
                    client_id: None,
                    hw_address: Some("00:00:5e:00:53:22".into()),
                }],
            },
        ],
        skipped: Vec::new(),
    }
}

fn declaration(kind: &str) -> TargetDeclaration {
    serde_json::from_value(json!({"kind": kind})).unwrap()
}

fn today() -> Date {
    jiff::civil::date(2026, 12, 7)
}

struct State {
    previous: Files,
    serials: BTreeMap<String, SerialState>,
}

impl State {
    fn new() -> Self {
        Self {
            previous: Files::new(),
            serials: BTreeMap::new(),
        }
    }

    fn render(&self, declaration: &TargetDeclaration, content: &Content, day: Date) -> Rendered {
        let target = target_of(declaration.kind);
        let paths = BTreeMap::new();
        let cx = Context {
            target: &target,
            declaration,
            today: day,
            previous: &self.previous,
            previous_paths: &paths,
            serials: &self.serials,
        };
        render(&cx, content).unwrap()
    }

    /// Renders and keeps the result as the build before.
    fn build(&mut self, declaration: &TargetDeclaration, content: &Content, day: Date) -> Rendered {
        let rendered = self.render(declaration, content, day);
        self.previous = rendered.files.clone();
        for (key, state) in &rendered.serials {
            self.serials.insert(key.clone(), state.clone());
        }
        rendered
    }
}

fn target_of(kind: TargetKind) -> TargetName {
    match kind {
        TargetKind::Bind => "dns-primary".parse().unwrap(),
        TargetKind::Git => "hosts".parse().unwrap(),
        _ => "dhcp-a".parse().unwrap(),
    }
}

/// The golden form of a bundle: each file, the manifest and the signature.
fn golden(kind: TargetKind, rendered: &Rendered) -> String {
    let manifest = Manifest {
        format: 0,
        kind,
        target: target_of(kind),
        instance: "dc1".into(),
        space: "net".parse().unwrap(),
        build: "build_01JF5B2X9Q8M2Q9W4X6Y1B0C3D".parse().unwrap(),
        generation: 12,
        snapshot: BTreeMap::from([("net".into(), 48213)]),
        key_id: String::new(),
        bundle_sha256: String::new(),
        files: BTreeMap::new(),
        serials: rendered.manifest_serials(),
        root: None,
        change_sets: Vec::new(),
    };
    let signer = Signer::new(ed25519_dalek::SigningKey::from_bytes(&[7; 32]), "test-1");
    let sealed = bundle::seal(
        Unsealed {
            manifest,
            files: rendered.files.clone(),
        },
        &signer,
    )
    .unwrap();
    let mut out = String::new();
    for (path, data) in &rendered.files {
        out.push_str(&format!("==> {path}\n{}", String::from_utf8_lossy(data)));
    }
    let manifest = bundle::manifest_bytes(&sealed.manifest).unwrap();
    out.push_str(&format!(
        "==> {}\n{}\n==> {}\n{}\n",
        bundle::MANIFEST,
        String::from_utf8(manifest).unwrap(),
        bundle::SIGNATURE,
        hex::encode(&sealed.signature)
    ));
    out
}

#[test]
fn golden_bind_bundle() {
    let rendered = State::new().render(&declaration("bind"), &Content::Dns(dns_model()), today());
    assert!(rendered.report.failed.is_empty(), "{:?}", rendered.report);
    assert_eq!(rendered.report.held_back.len(), 1);
    assert_eq!(rendered.report.files.added, 5);
    insta::assert_snapshot!(golden(TargetKind::Bind, &rendered));
}

#[test]
fn golden_kea_bundle() {
    let rendered = State::new().render(
        &declaration("kea-dhcp4"),
        &Content::Dhcp(dhcp_model()),
        today(),
    );
    assert!(rendered.report.failed.is_empty(), "{:?}", rendered.report);
    insta::assert_snapshot!(golden(TargetKind::KeaDhcp4, &rendered));
}

#[test]
fn same_model_same_bytes() {
    let bind = declaration("bind");
    let a = State::new().render(&bind, &Content::Dns(dns_model()), today());
    let mut shuffled = dns_model();
    shuffled.zones.reverse();
    for zone in &mut shuffled.zones {
        zone.records.reverse();
    }
    let b = State::new().render(&bind, &Content::Dns(shuffled), today());
    assert_eq!(a.files, b.files);
    assert_eq!(
        bundle::tar(&a.files).unwrap(),
        bundle::tar(&b.files).unwrap()
    );

    let kea = declaration("kea-dhcp4");
    let a = State::new().render(&kea, &Content::Dhcp(dhcp_model()), today());
    let mut shuffled = dhcp_model();
    shuffled.subnets.reverse();
    let b = State::new().render(&kea, &Content::Dhcp(shuffled), today());
    assert_eq!(
        bundle::tar(&a.files).unwrap(),
        bundle::tar(&b.files).unwrap()
    );
}

#[test]
fn the_serial_rule() {
    let bind = declaration("bind");
    let key = "default/example.org";
    let mut state = State::new();
    let first = state.build(&bind, &Content::Dns(dns_model()), today());
    assert_eq!(first.serials[key].serial, 2026120700);

    // The same body keeps its serial, also on a later day.
    let tomorrow = today().tomorrow().unwrap();
    let same = state.build(&bind, &Content::Dns(dns_model()), tomorrow);
    assert_eq!(same.serials[key].serial, 2026120700);
    assert_eq!(same.files, first.files);
    assert_eq!(same.report.files, Default::default());

    // A change on the same day: last serial + 1.
    let mut changed = dns_model();
    changed.zones[0]
        .records
        .push(rec("cn-018", DnsData::A("192.0.2.18".parse().unwrap())));
    let second = state.build(&bind, &Content::Dns(changed.clone()), today());
    assert_eq!(second.serials[key].serial, 2026120701);
    assert_eq!(
        second.serials["default/2.0.192.in-addr.arpa"].serial,
        2026120700
    );
    assert_eq!(second.report.files.changed, 1);

    // A change on a later day: YYYYMMDD00.
    changed.zones[0]
        .records
        .push(rec("cn-019", DnsData::A("192.0.2.19".parse().unwrap())));
    let third = state.build(&bind, &Content::Dns(changed), tomorrow);
    assert_eq!(third.serials[key].serial, 2026120800);

    // A puller that served a higher serial: the next change goes above it.
    assert_eq!(
        next_serial(
            Some(&SerialState {
                serial: 2027010105,
                body_hash: None
            }),
            "x",
            today()
        ),
        2027010106
    );
    assert_eq!(day_serial(today()), 2026120700);
}

#[test]
fn a_bad_zone_keeps_its_last_good_content() {
    let bind = declaration("bind");
    let mut state = State::new();
    let good = state.build(&bind, &Content::Dns(dns_model()), today());
    let mut bad = dns_model();
    bad.zones[0]
        .records
        .push(rec("bad", DnsData::Txt("a\nb".into())));
    bad.zones[1]
        .records
        .push(rec("18", DnsData::Ptr("cn-018.example.org".into())));
    let next = state.render(&bind, &Content::Dns(bad), today());
    let path = "zones/default/example.org.zone";
    assert_eq!(next.files[path], good.files[path]);
    assert_eq!(next.report.failed.len(), 1);
    let failed = &next.report.failed[0];
    assert_eq!(failed.name, "default/example.org");
    assert!(failed.kept && failed.reason.contains("CR or LF"));
    assert_eq!(next.serials["default/example.org"].serial, 2026120700);
    // The other zones go on.
    assert_eq!(
        next.serials["default/2.0.192.in-addr.arpa"].serial,
        2026120701
    );
    assert!(
        String::from_utf8_lossy(&next.files["zones/default.conf"]).contains("example.org.zone")
    );

    // Without a good build before, the zone stays out.
    let mut bad = dns_model();
    bad.zones[0].name = "bad name.example.org".into();
    let fresh = State::new().render(&bind, &Content::Dns(bad), today());
    assert!(!fresh.report.failed[0].kept);
    assert!(!fresh.files.keys().any(|p| p.contains("bad name")));
}

#[test]
fn a_pin_copies_the_content_with_higher_serials() {
    let bind = declaration("bind");
    let mut state = State::new();
    let old = state.build(&bind, &Content::Dns(dns_model()), today());
    let mut changed = dns_model();
    changed.zones[0]
        .records
        .push(rec("cn-018", DnsData::A("192.0.2.18".parse().unwrap())));
    state.build(&bind, &Content::Dns(changed), today());
    let pinned = repin(&old.files, &state.serials, today()).unwrap();
    let key = "default/example.org";
    assert_eq!(pinned.serials[key].serial, 2026120702);
    assert_eq!(
        pinned.serials["default/2.0.192.in-addr.arpa"].serial,
        2026120701
    );
    let path = "zones/default/example.org.zone";
    let text = String::from_utf8(pinned.files[path].clone()).unwrap();
    let old_text = String::from_utf8(old.files[path].clone()).unwrap();
    assert_eq!(text, old_text.replace(" 2026120700 ", " 2026120702 "));
    // The body hash of the pin is the hash of the old content.
    assert_eq!(pinned.serials[key].body_hash, old.serials[key].body_hash);
    assert_eq!(
        pinned.files["zones/default.conf"],
        old.files["zones/default.conf"]
    );
}

#[test]
fn a_model_of_another_kind_fails() {
    let target: TargetName = "t".parse().unwrap();
    let (files, paths, serials) = (Files::new(), BTreeMap::new(), BTreeMap::new());
    let bind = declaration("bind");
    let cx = Context {
        target: &target,
        declaration: &bind,
        today: today(),
        previous: &files,
        previous_paths: &paths,
        serials: &serials,
    };
    let error = render(&cx, &Content::Dhcp(dhcp_model())).unwrap_err();
    assert_eq!(error.code, "export.model");
}

#[test]
fn a_data_bag_refuses_secret_fields_and_computed_columns() {
    use crate::git::GitRow;
    use bembel_core::Values;
    let host = "
word: kind
name: config/host
description: A host.
fields:
  fqdn: {type: string}
  bmc-password: {type: string, sensitive: true}
";
    let words = bembel_engine::WordSet::new(
        "cfg".parse().unwrap(),
        [bembel_testkit::fixtures::word(host, 1)],
    );
    let row = |field: &str| {
        let mut values = Values::new();
        values.insert(field.parse().unwrap(), json!("x"));
        GitRow {
            thing: thing("host", 1),
            kind: "config/host".parse().unwrap(),
            state: None,
            values,
            columns: BTreeMap::new(),
            held: None,
        }
    };
    assert_eq!(
        super::run::refused_field(&[row("config/host.fqdn")], &words),
        None
    );
    let refused = super::run::refused_field(&[row("config/host.bmc-password")], &words).unwrap();
    assert!(refused.contains("config/host.bmc-password"), "{refused}");
    let mut computed = row("config/host.fqdn");
    computed
        .columns
        .insert("upper(host.fqdn)".into(), json!("X"));
    assert!(super::run::refused_field(&[computed], &words).is_some());
}
