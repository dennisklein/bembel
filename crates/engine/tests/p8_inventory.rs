//! The Ansible inventory and the Chef node data against the examples of
//! `design/integrations`.

mod p8_seed;

use std::sync::Arc;

use bembel_core::access::Actor;
use bembel_core::dto::read::{ChefNodeQuery, InventoryQuery, QueryDecl};
use bembel_core::id::{ThingId, Ulid};
use bembel_core::{Code, Config};
use bembel_rules::{CelRules, RuleLimits};
use bembel_testkit::fixtures::ROLE;
use p8_seed::{HideSpaces, Seed, name, seed, seed_with};
use serde_json::{Value, json};
use sqlx::PgPool;

const WORDS: [&str; 8] = [
    "
word: kind
name: config/rack
description: A rack.
fields:
  name: {type: string}
  site: {type: ref, target: phy:physical/site@1}
",
    "
word: kind
name: config/group
description: A group of hosts.
fields:
  name: {type: string}
",
    "
word: kind
name: config/service
description: A service that hosts run.
fields:
  name: {type: string}
",
    "
word: kind
name: config/host
description: A host.
keys: [fqdn]
fields:
  fqdn: {type: string, key: fqdn}
  role: {type: enum, list: config/role}
  os-image: {type: string, mode: both, sources: [ansible, chef]}
  rack: {type: ref, target: config/rack}
  primary-address: {type: ref, target: config/address}
  service: {type: ref, target: config/service}
  maintenance-window: {type: window}
  bmc-password: {type: secret-ref}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
",
    "
word: kind
name: config/interface
description: A network interface.
fields:
  name: {type: string}
  mac: {type: string, mode: both, sources: [chef]}
  host: {type: ref, target: config/host}
",
    "
word: kind
name: config/address
description: An IP address of a host or an interface.
fields:
  ip: {type: string}
  interface: {type: ref, target: config/interface}
  host: {type: ref, target: config/host}
",
    "
word: kind
name: config/membership
description: A host in a group.
fields:
  host: {type: ref, target: config/host, end: a}
  group: {type: ref, target: config/group, end: b}
",
    ROLE,
];

const SITE: &str = "
word: kind
name: physical/site
description: A site.
published: true
fields:
  name: {type: string}
";

const HOST_ULID: &str = "01JF3Z7T5K8M2Q9W4X6Y1B0C3D";

/// The example of `design/integrations#script-format`.
fn script_example() -> Value {
    json!({
      "_meta": {"hostvars": {
        "cn-017.example.org": {
          "bembel_id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
          "bembel_state": "active", "bembel_role": "compute", "bembel_image": "rocky-9.5",
          "bembel_site": "site-a", "bembel_rack": "R07",
          "bembel_primary_address": "192.0.2.17",
          "bembel_addresses": ["192.0.2.17", "2001:db8:4200::17"],
          "bembel_interfaces": [{"name": "eno1", "mac": "00:00:5e:00:53:22", "addresses": ["192.0.2.17"]}],
          "bembel_groups": ["slurm-gpu"], "bembel_services": ["batch"],
          "bembel_maintenance_window": {"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "UTC"},
          "bembel_secret_refs": {"bmc_password": "vault:kv/hpc/bmc/cn-017#password"},
          "bembel_context": "main", "bembel_words_version": 42
        }}},
      "all": {"children": ["ungrouped", "bembel_role_compute", "bembel_group_slurm_gpu"]},
      "bembel_role_compute": {"hosts": ["cn-017.example.org"]},
      "bembel_group_slurm_gpu": {"hosts": ["cn-017.example.org"]}
    })
}

/// The example of `design/integrations#node-json`.
fn node_example() -> Value {
    json!({
      "bembel": {
        "id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
        "fqdn": "cn-017.example.org",
        "state": "active", "role": "compute", "image": "rocky-9.5",
        "site": "site-a", "rack": "R07",
        "interfaces": [{"name": "eno1", "mac": "00:00:5e:00:53:22", "addresses": ["192.0.2.17"]}],
        "groups": ["slurm-gpu"],
        "maintenance_window": {"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "UTC"},
        "secret_refs": {"bmc_password": "vault:kv/hpc/bmc/cn-017#password"},
        "context": "main", "words_version": 42
      }
    })
}

/// The landscape of the examples. It returns the host.
async fn landscape(s: &Seed) -> ThingId {
    s.space("cfg").await;
    s.space("phy").await;
    s.words("phy", &[SITE]).await;
    s.words("cfg", &WORDS).await;
    let site = s
        .create(
            "phy",
            "physical/site",
            json!({"physical/site.name": "site-a"}),
        )
        .await;
    let rack = s
        .create(
            "cfg",
            "config/rack",
            json!({"config/rack.name": "R07", "config/rack.site": site.to_string()}),
        )
        .await;
    let group = s
        .create(
            "cfg",
            "config/group",
            json!({"config/group.name": "slurm-gpu"}),
        )
        .await;
    s.create(
        "cfg",
        "config/group",
        json!({"config/group.name": "unused"}),
    )
    .await;
    let service = s
        .create(
            "cfg",
            "config/service",
            json!({"config/service.name": "batch"}),
        )
        .await;
    let ulid: Ulid = HOST_ULID.parse().unwrap();
    // The address and the host refer to each other: the host comes first
    // and gets its primary address in an update.
    let mut values = json!({
        "config/host.fqdn": "cn-017.example.org",
        "config/host.role": "compute",
        "config/host.os-image": "rocky-9.5",
        "config/host.rack": rack.to_string(),
        "config/host.service": service.to_string(),
        "config/host.maintenance-window":
            {"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "UTC"},
        "config/host.bmc-password": "vault:kv/hpc/bmc/cn-017#password"
    });
    let host = s
        .create_as(
            "cfg",
            "config/host",
            Some(ulid),
            values.clone(),
            Some("active"),
        )
        .await;
    s.key(&host, "fqdn", "cn-017.example.org").await;
    let nic = s
        .create(
            "cfg",
            "config/interface",
            json!({"config/interface.name": "eno1", "config/interface.mac": "00:00:5e:00:53:22",
                   "config/interface.host": host.to_string()}),
        )
        .await;
    let v4 = s
        .create(
            "cfg",
            "config/address",
            json!({"config/address.ip": "192.0.2.17", "config/address.interface": nic.to_string()}),
        )
        .await;
    s.create(
        "cfg",
        "config/address",
        json!({"config/address.ip": "2001:db8:4200::17", "config/address.host": host.to_string()}),
    )
    .await;
    s.create(
        "cfg",
        "config/membership",
        json!({"config/membership.host": host.to_string(), "config/membership.group": group.to_string()}),
    )
    .await;
    values["config/host.primary-address"] = json!(v4.to_string());
    s.update(
        "cfg",
        &bembel_core::BranchSel::Main,
        &host,
        values,
        Some("active"),
    )
    .await;
    sqlx::query("UPDATE space SET words_version = 42 WHERE name = 'cfg'")
        .execute(&s.pool)
        .await
        .unwrap();
    host
}

async fn team_query(s: &Seed, vars: Value) {
    let decl: QueryDecl = serde_json::from_value(json!({
        "query": "ansible-hosts", "reach": "team", "team": "infra",
        "of": "cfg:config/host@1", "vars": vars
    }))
    .unwrap();
    s.engine
        .query_put(&s.actor, "ansible-hosts", &decl, None)
        .await
        .unwrap();
}

fn inventory(pin: &str) -> InventoryQuery {
    InventoryQuery {
        query: pin.into(),
        ..InventoryQuery::default()
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_ansible_inventory_matches_the_example(pool: PgPool) {
    let s = seed(pool).await;
    landscape(&s).await;
    team_query(&s, json!({})).await;
    let cfg = name("cfg");
    let out = s
        .engine
        .inventory_ansible(&s.actor, &cfg, &inventory("ansible-hosts@1"))
        .await
        .unwrap();
    let example = script_example();
    assert_eq!(out["_meta"], example["_meta"]);
    for group in ["bembel_role_compute", "bembel_group_slurm_gpu"] {
        assert_eq!(out[group], example[group], "{group}");
    }
    // The server also makes the state and site groups.
    assert_eq!(
        out["all"]["children"],
        json!([
            "ungrouped",
            "bembel_role_compute",
            "bembel_state_active",
            "bembel_site_site_a",
            "bembel_group_slurm_gpu"
        ])
    );
    assert_eq!(
        out["bembel_site_site_a"]["hosts"],
        json!(["cn-017.example.org"])
    );

    let host = s
        .engine
        .inventory_ansible_host(
            &s.actor,
            &cfg,
            "cn-017.example.org",
            &inventory("ansible-hosts@1"),
        )
        .await
        .unwrap();
    assert_eq!(host, example["_meta"]["hostvars"]["cn-017.example.org"]);
    let problem = s
        .engine
        .inventory_ansible_host(
            &s.actor,
            &cfg,
            "cn-404.example.org",
            &inventory("ansible-hosts@1"),
        )
        .await
        .unwrap_err();
    assert!(problem.is(Code::NotFound));

    let problem = s
        .engine
        .inventory_ansible(&s.actor, &cfg, &inventory("ansible-hosts"))
        .await
        .unwrap_err();
    assert!(problem.is(Code::ValidationFailed), "an unpinned query");
    let problem = s
        .engine
        .inventory_ansible(&s.actor, &cfg, &inventory("ansible-hosts@9"))
        .await
        .unwrap_err();
    assert!(problem.is(Code::NotFound));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn query_vars_name_the_variables(pool: PgPool) {
    let s = seed(pool).await;
    landscape(&s).await;
    team_query(&s, json!({})).await;
    team_query(
        &s,
        json!({"bembel_role": "host.role", "bembel_primary_address": "host.primary-address"}),
    )
    .await;
    let cfg = name("cfg");
    let out = s
        .engine
        .inventory_ansible(&s.actor, &cfg, &inventory("ansible-hosts@2"))
        .await
        .unwrap();
    assert_eq!(
        out["_meta"]["hostvars"]["cn-017.example.org"],
        json!({
            "bembel_id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D", "bembel_state": "active",
            "bembel_role": "compute", "bembel_primary_address": "192.0.2.17",
            "bembel_context": "main", "bembel_words_version": 42
        })
    );
    // The first revision keeps working for its consumers.
    let old = s
        .engine
        .inventory_ansible(&s.actor, &cfg, &inventory("ansible-hosts@1"))
        .await
        .unwrap();
    assert_eq!(old["_meta"], script_example()["_meta"]);

    // A variable from a space that the token cannot read fails the call.
    let hidden = s
        .engine
        .clone()
        .with_access(Arc::new(HideSpaces(vec!["phy"])));
    let problem = hidden
        .inventory_ansible(&s.actor, &cfg, &inventory("ansible-hosts@1"))
        .await
        .unwrap_err();
    assert!(problem.is(Code::PermissionDenied));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_chef_node_matches_the_example(pool: PgPool) {
    let s = seed(pool).await;
    let host = landscape(&s).await;
    let cfg = name("cfg");
    let with_refs = ChefNodeQuery {
        secret_refs: true,
        ..ChefNodeQuery::default()
    };
    let node = s
        .engine
        .inventory_chef_node(&s.actor, &cfg, "cn-017.example.org", &with_refs)
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(&node).unwrap(), node_example());
    let plain = s
        .engine
        .inventory_chef_node(
            &s.actor,
            &cfg,
            "cn-017.example.org",
            &ChefNodeQuery::default(),
        )
        .await
        .unwrap();
    assert!(plain.bembel.get("secret_refs").is_none());

    // A node token reads its own record with the read grants of its
    // service.
    let hidden = s
        .engine
        .clone()
        .with_access(Arc::new(HideSpaces(vec!["phy"])));
    let token = Actor {
        record: Some(host.clone()),
        ..s.actor.clone()
    };
    let own = hidden
        .inventory_chef_node(
            &token,
            &cfg,
            "cn-017.example.org",
            &ChefNodeQuery::default(),
        )
        .await
        .unwrap();
    assert_eq!(own.bembel["rack"], json!("R07"));
    assert!(
        own.bembel.get("site").is_none(),
        "the site is in a space it cannot read"
    );
    let other = Actor {
        record: Some(
            s.engine
                .thing_id(
                    &cfg,
                    &"config/host".parse().unwrap(),
                    Ulid::from_parts(9, 9),
                )
                .unwrap(),
        ),
        ..s.actor.clone()
    };
    let problem = hidden
        .inventory_chef_node(
            &other,
            &cfg,
            "cn-017.example.org",
            &ChefNodeQuery::default(),
        )
        .await
        .unwrap_err();
    assert!(problem.is(Code::PermissionDenied));
    // A record of another space with the same ULID is not the own record.
    let elsewhere = Actor {
        record: Some(ThingId {
            space: name("phy"),
            ..host.clone()
        }),
        ..s.actor.clone()
    };
    let problem = hidden
        .inventory_chef_node(
            &elsewhere,
            &cfg,
            "cn-017.example.org",
            &ChefNodeQuery::default(),
        )
        .await
        .unwrap_err();
    assert!(problem.is(Code::PermissionDenied));

    // Without a read grant in the space, the own record is not found.
    let blind = s
        .engine
        .clone()
        .with_access(Arc::new(HideSpaces(vec!["cfg", "phy"])));
    for actor in [&token, &s.actor] {
        let problem = blind
            .inventory_chef_node(actor, &cfg, "cn-017.example.org", &ChefNodeQuery::default())
            .await
            .unwrap_err();
        assert!(problem.is(Code::NotFound), "{problem}");
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_pinned_query_reads_relations_and_computed_fields(pool: PgPool) {
    let rules = CelRules::new(RuleLimits::default(), Vec::new());
    let s = seed_with(
        pool,
        Config::default(),
        Arc::new(rules),
        Arc::new(bembel_engine::AllowAll),
    )
    .await;
    landscape(&s).await;
    let rack = s
        .create("cfg", "config/rack", json!({"config/rack.name": "R08"}))
        .await;
    s.create(
        "cfg",
        "config/host",
        json!({"config/host.fqdn": "cn-018.example.org", "config/host.rack": rack.to_string()}),
    )
    .await;
    let decl: QueryDecl = serde_json::from_value(json!({
        "query": "rack-r07", "reach": "team", "team": "infra", "of": "cfg:config/host@1",
        "where": "ref(self, 'host.rack').rack.name == 'R07'",
        "fields": ["host.fqdn", "ref(self, 'host.rack').rack.name"]
    }))
    .unwrap();
    s.engine
        .query_put(&s.actor, "rack-r07", &decl, None)
        .await
        .unwrap();
    let seq: i64 = sqlx::query_scalar("SELECT last_seq FROM space WHERE name = 'cfg'")
        .fetch_one(&s.pool)
        .await
        .unwrap();

    let rows = s
        .engine
        .pinned_query_rows(&s.actor, &name("cfg"), "rack-r07@1", seq)
        .await
        .unwrap();
    let paths: Vec<&str> = rows.paths.iter().map(|(spec, _)| spec.as_str()).collect();
    assert_eq!(paths, ["host.fqdn"]);
    assert_eq!(rows.computed, ["ref(self, 'host.rack').rack.name"]);
    assert_eq!(rows.records.len(), 1, "{:?}", rows.records);
    let host = &rows.records[0];
    assert_eq!(
        host.values[&"config/host.fqdn".parse().unwrap()],
        json!("cn-017.example.org")
    );
    assert_eq!(
        host.fields["ref(self, 'host.rack').rack.name"],
        json!("R07")
    );

    // An unknown pin is no result.
    let problem = s
        .engine
        .pinned_query_rows(&s.actor, &name("cfg"), "rack-r07@2", seq)
        .await
        .unwrap_err();
    assert!(problem.is(Code::NotFound), "{problem}");
}
