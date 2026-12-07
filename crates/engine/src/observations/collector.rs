//! The Chef data collector: run reports as observations. See
//! `design/integrations#run-reports`.
//!
//! Only `run_converge` makes observations. The endpoint keeps only the
//! members of the design table and stores no raw message.

use std::collections::BTreeMap;

use bembel_core::dto::read::ContextParams;
use bembel_core::field::FieldType;
use bembel_core::id::{FieldPath, WordName};
use bembel_core::{Actor, Permission, Problem, Result, SpaceName, Timestamp};
use bembel_store::{Conn, DbResultExt};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{KindFields, Observation, check_observed};
use crate::engine::Engine;
use crate::tasks::{self, NewTask};

/// The source of collector observations.
pub const SOURCE: &str = "chef";

/// The space of run reports when the token names none.
const DEFAULT_SPACE: &str = "cfg";

/// The longest error text.
const ERROR_BYTES: usize = 1024;

/// The cause of the task for an unknown node.
pub const UNKNOWN_NODE: &str = "chef.unknown-node";

/// The members of a run message that Bembel reads.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RunMessage {
    pub message_type: String,
    pub node_name: Option<String>,
    pub entity_uuid: Option<String>,
    pub status: Option<String>,
    pub end_time: Option<String>,
    pub policy_name: Option<String>,
    pub policy_group: Option<String>,
    pub total_resource_count: Option<i64>,
    pub updated_resource_count: Option<i64>,
    pub error: Option<RunError>,
    pub node: Option<NodeData>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RunError {
    pub class: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NodeData {
    pub automatic: Automatic,
}

/// The facts of the fact map in `node.automatic`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Automatic {
    pub platform: Option<String>,
    pub platform_version: Option<String>,
    pub kernel: Option<Kernel>,
    pub network: Option<Network>,
    pub dmi: Option<Dmi>,
    pub memory: Option<Memory>,
    pub cpu: Option<Cpu>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Kernel {
    pub release: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Network {
    pub interfaces: BTreeMap<String, Interface>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Interface {
    pub addresses: BTreeMap<String, Address>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Address {
    pub family: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Dmi {
    pub system: Option<DmiSystem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DmiSystem {
    pub serial_number: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub total: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Cpu {
    pub total: Option<i64>,
}

/// A fact value that counts: not `NA`, `None` or empty.
fn fact(value: Option<&str>) -> Option<&str> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "NA" && *v != "None")
}

/// `memory.total` of Ohai (`"16384000kB"`) in MiB.
fn memory_mib(total: &str) -> Option<i64> {
    let digits = total
        .trim()
        .trim_end_matches("kB")
        .trim_end_matches("KB")
        .trim();
    digits.parse::<i64>().ok().map(|kb| kb / 1024)
}

/// The run status: `failure` gives `failed`; `success` with updated
/// resources gives `changed`; else `ok`.
fn run_status(message: &RunMessage) -> &'static str {
    match message.status.as_deref() {
        Some("failure") => "failed",
        Some("success") if message.updated_resource_count.unwrap_or(0) > 0 => "changed",
        _ => "ok",
    }
}

/// Cuts a text to at most `max` bytes on a character boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// The facts of a run message as field names and values. `host` names
/// fields of the host kind, `run` fields of the aspect `<team>/run`.
pub fn run_facts(message: &RunMessage, host: &WordName) -> Vec<(FieldPath, Value)> {
    let run = WordName {
        team: host.team.clone(),
        name: "run".into(),
    };
    let field = |word: &WordName, name: &str| FieldPath::new(word.clone(), name).ok();
    let mut out: Vec<(Option<FieldPath>, Value)> =
        vec![(field(&run, "status"), json!(run_status(message)))];
    if let Some(v) = fact(message.policy_name.as_deref()) {
        out.push((field(host, "policy-name"), json!(v)));
    }
    if let Some(v) = fact(message.policy_group.as_deref()) {
        out.push((field(host, "policy-group"), json!(v)));
    }
    if let Some(n) = message.total_resource_count {
        out.push((field(&run, "total-resources"), json!(n)));
    }
    if let Some(n) = message.updated_resource_count {
        out.push((field(&run, "updated-resources"), json!(n)));
    }
    if let Some(error) = &message.error {
        let text = match (fact(error.class.as_deref()), fact(error.message.as_deref())) {
            (Some(c), Some(m)) => format!("{c}: {m}"),
            (Some(t), None) | (None, Some(t)) => t.to_owned(),
            (None, None) => String::new(),
        };
        if !text.is_empty() {
            out.push((field(&run, "error"), json!(cut(&text, ERROR_BYTES))));
        }
    }
    if let Some(auto) = message.node.as_ref().map(|n| &n.automatic) {
        if let (Some(p), Some(v)) = (
            fact(auto.platform.as_deref()),
            fact(auto.platform_version.as_deref()),
        ) {
            out.push((
                field(host, "os-image"),
                json!(format!("{}-{v}", p.to_lowercase())),
            ));
        }
        if let Some(k) = fact(auto.kernel.as_ref().and_then(|k| k.release.as_deref())) {
            out.push((field(host, "kernel"), json!(k)));
        }
        let serial = auto
            .dmi
            .as_ref()
            .and_then(|d| d.system.as_ref())
            .and_then(|s| s.serial_number.as_deref());
        if let Some(s) = fact(serial) {
            out.push((field(host, "serial"), json!(s)));
        }
        if let Some(n) = auto.cpu.as_ref().and_then(|c| c.total) {
            out.push((field(host, "vcpus"), json!(n)));
        }
        if let Some(mib) =
            fact(auto.memory.as_ref().and_then(|m| m.total.as_deref())).and_then(memory_mib)
        {
            out.push((field(host, "memory"), json!(mib)));
        }
    }
    out.into_iter().filter_map(|(p, v)| Some((p?, v))).collect()
}

/// The MAC addresses of the interfaces of a run message, by name.
pub fn run_macs(message: &RunMessage) -> BTreeMap<String, String> {
    let Some(network) = message
        .node
        .as_ref()
        .and_then(|n| n.automatic.network.as_ref())
    else {
        return BTreeMap::new();
    };
    network
        .interfaces
        .iter()
        .filter_map(|(name, iface)| {
            let mac = iface
                .addresses
                .iter()
                .find(|(_, a)| a.family.as_deref() == Some("lladdr"))
                .map(|(mac, _)| mac.to_lowercase())?;
            fact(Some(&mac))?;
            Some((name.clone(), mac))
        })
        .collect()
}

/// The value of a fact in the form of its field: a memory size in MiB
/// becomes a quantity for a `quantity` field.
fn shaped(ty: FieldType, path: &FieldPath, value: Value) -> Value {
    match (ty, path.field.as_str(), &value) {
        (FieldType::Quantity, "memory", Value::Number(n)) => {
            json!({"value": n.to_string(), "unit": "MiB"})
        }
        (FieldType::String, _, Value::Number(n)) => json!(n.to_string()),
        _ => value,
    }
}

impl Engine {
    /// The space of run reports of a call: the space of the record of a
    /// record-bound token, else the space of the service, else `cfg`.
    async fn collector_space(&self, conn: &mut Conn, actor: &Actor) -> Result<SpaceName> {
        if let Some(record) = &actor.record {
            return Ok(record.space.clone());
        }
        let name: Option<String> = sqlx::query_scalar(
            "SELECT s.name FROM service sv JOIN space s ON s.id = sv.space WHERE sv.subject = $1",
        )
        .bind(actor.subject.uuid())
        .fetch_optional(conn)
        .await
        .db()?;
        name.unwrap_or_else(|| DEFAULT_SPACE.to_owned())
            .parse()
            .map_err(Problem::internal)
    }

    /// `chef.data-collector`: one run message. Messages other than
    /// `run_converge` are accepted and dropped.
    pub async fn chef_data_collector(&self, actor: &Actor, body: &[u8]) -> Result<()> {
        let message: RunMessage = serde_json::from_slice(body)
            .map_err(|e| Problem::invalid_request(format!("the run message is not valid: {e}")))?;
        if message.message_type != "run_converge" {
            return Ok(());
        }
        let node = message
            .node_name
            .clone()
            .filter(|n| !n.is_empty())
            .ok_or_else(|| Problem::validation("/node_name", "a run message names its node"))?;
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let space = self.collector_space(conn, actor).await?;
        let row = self.space(conn, &space).await?;
        if !self
            .access
            .can(conn, actor, Some(&space), Permission::ObserveWrite)
            .await?
        {
            return Err(Problem::denied(Permission::ObserveWrite));
        }
        let thing = self.thing_by_key(conn, "fqdn", &node).await?;
        if let Some(own) = &actor.record
            && thing.as_ref().is_none_or(|t| t.ulid != own.uuid())
        {
            return Err(Problem::denied(Permission::ObserveWrite)
                .detail("the node name does not resolve to the record of the token"));
        }
        let now = self.clock.now();
        let Some(thing) = thing else {
            let owner = row.owner_team;
            let title = format!("Unknown Chef node {node}");
            let dedupe = format!("{UNKNOWN_NODE}:{node}:{}", now.format("%Y-%m-%d"));
            tasks::open(
                conn,
                &*self.ids,
                &NewTask {
                    space: row.id,
                    thing: None,
                    cause: UNKNOWN_NODE,
                    owner_team: owner,
                    title: &title,
                    dedupe: &dedupe,
                    due: None,
                },
            )
            .await?;
            return Ok(());
        };
        let (main, words) = self.main_words(conn, &space, &row).await?;
        let kind: Option<String> = sqlx::query_scalar(
            "SELECT t.kind FROM record r JOIN thing t ON t.ulid = r.thing \
             WHERE r.space = $1 AND r.branch = $2 AND r.thing = $3 AND NOT r.deleted",
        )
        .bind(row.id)
        .bind(main)
        .bind(thing.ulid)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        let Some(kind) = kind.and_then(|k| k.parse::<WordName>().ok()) else {
            return Ok(());
        };
        let status_path = FieldPath::new(
            WordName {
                team: kind.team.clone(),
                name: "run".into(),
            },
            "status",
        )
        .map_err(Problem::internal)?;
        // At most one run report per node and minute.
        let recent: Option<bool> = sqlx::query_scalar(
            "SELECT true FROM observed_value WHERE space = $1 AND thing = $2 AND field = $3 \
             AND source = $4 AND received_at > now() - interval '1 minute'",
        )
        .bind(row.id)
        .bind(thing.ulid)
        .bind(status_path.to_string())
        .bind(SOURCE)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        if recent.is_some() {
            return Ok(());
        }
        let as_of: Timestamp = message
            .end_time
            .as_deref()
            .and_then(|t| t.parse().ok())
            .filter(|t| *t <= now)
            .unwrap_or(now);
        let mut fields = KindFields::default();
        let mut items = Vec::new();
        let defs = fields.of(&words, &kind).clone();
        for (path, value) in run_facts(&message, &kind) {
            let Some(def) = defs.get(&path) else {
                continue;
            };
            let value = shaped(def.ty, &path, value);
            if let Ok(value) = check_observed(&words, &defs, &path, SOURCE, &value) {
                items.push(Observation {
                    thing: thing.ulid,
                    path,
                    value,
                    as_of,
                });
            }
        }
        let macs = run_macs(&message);
        if !macs.is_empty() {
            let mut rx = self
                .read_cx(conn, actor, Some(&space), ContextParams::default())
                .await?;
            let view = self.view_trusted(conn, &mut rx, &space).await?;
            let hosts = self.read_records(conn, &rx, &view, &[thing.ulid]).await?;
            for (_, iface) in self.interfaces_of(conn, &rx, &view, &hosts).await? {
                let name = iface
                    .values
                    .iter()
                    .find(|(p, _)| p.field == "name")
                    .and_then(|(_, v)| v.as_str());
                let Some(mac) = name.and_then(|n| macs.get(n)) else {
                    continue;
                };
                let Ok(path) = FieldPath::new(iface.kind.clone(), "mac") else {
                    continue;
                };
                let defs = fields.of(&words, &iface.kind);
                if let Ok(value) = check_observed(&words, defs, &path, SOURCE, &json!(mac)) {
                    items.push(Observation {
                        thing: iface.id.uuid(),
                        path,
                        value,
                        as_of,
                    });
                }
            }
        }
        self.observe(actor, &space, &row, main, &words, SOURCE, &items)
            .await?;
        self.meter
            .observations(&space, SOURCE, "accepted", items.len() as u64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> RunMessage {
        serde_json::from_value(json!({
            "message_type": "run_converge",
            "node_name": "cn-017.example.org",
            "entity_uuid": "0f4c8e3a-2f1b-4d6e-9a5c-1b2d3e4f5a6b",
            "status": "success",
            "end_time": "2029-12-31T23:00:00Z",
            "policy_name": "compute",
            "policy_group": "prod",
            "total_resource_count": 120,
            "updated_resource_count": 3,
            "run_list": ["recipe[base]"],
            "node": {"automatic": {
                "platform": "Rocky", "platform_version": "9.5",
                "kernel": {"release": "5.14.0-503.el9.x86_64"},
                "dmi": {"system": {"serial_number": "NA"}},
                "memory": {"total": "16384000kB"},
                "cpu": {"total": 64},
                "network": {"interfaces": {
                    "eno1": {"addresses": {
                        "00:00:5E:00:53:22": {"family": "lladdr"},
                        "192.0.2.17": {"family": "inet"}
                    }},
                    "lo": {"addresses": {"127.0.0.1": {"family": "inet"}}}
                }}
            }}
        }))
        .unwrap()
    }

    #[test]
    fn a_run_message_gives_facts() {
        let host: WordName = "config/host".parse().unwrap();
        let facts: BTreeMap<String, Value> = run_facts(&message(), &host)
            .into_iter()
            .map(|(p, v)| (p.to_string(), v))
            .collect();
        assert_eq!(facts["config/run.status"], json!("changed"));
        assert_eq!(facts["config/host.os-image"], json!("rocky-9.5"));
        assert_eq!(facts["config/host.policy-name"], json!("compute"));
        assert_eq!(facts["config/host.memory"], json!(16000));
        assert_eq!(facts["config/host.vcpus"], json!(64));
        assert_eq!(facts["config/run.updated-resources"], json!(3));
        assert!(!facts.contains_key("config/host.serial"), "NA is skipped");
        let macs = run_macs(&message());
        assert_eq!(macs.len(), 1);
        assert_eq!(macs["eno1"], "00:00:5e:00:53:22");
    }

    #[test]
    fn run_status_and_errors() {
        let mut m = message();
        m.status = Some("failure".into());
        m.error = Some(RunError {
            class: Some("Chef::Exceptions::Exec".into()),
            message: Some("x".repeat(2000)),
        });
        assert_eq!(run_status(&m), "failed");
        let host: WordName = "config/host".parse().unwrap();
        let error = run_facts(&m, &host)
            .into_iter()
            .find(|(p, _)| p.field == "error")
            .unwrap()
            .1;
        assert_eq!(error.as_str().unwrap().len(), ERROR_BYTES);
        m.status = Some("success".into());
        m.updated_resource_count = Some(0);
        assert_eq!(run_status(&m), "ok");
    }

    #[test]
    fn small_helpers() {
        assert_eq!(cut("äbc", 1), "");
        assert_eq!(memory_mib("2048kB"), Some(2));
        assert_eq!(fact(Some(" None ")), None);
        let path: FieldPath = "config/host.memory".parse().unwrap();
        assert_eq!(
            shaped(FieldType::Quantity, &path, json!(16000)),
            json!({"value": "16000", "unit": "MiB"})
        );
    }
}
