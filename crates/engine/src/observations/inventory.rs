//! The Ansible inventory and the Chef node data. See
//! `design/integrations#ansible` and `design/integrations#chef-and-cinc`.
//!
//! Both read the facts of hosts by name conventions of the words:
//!
//! - `fqdn`, `role`, `os-image` (or `image`) and `primary-address` are
//!   fields of the host kind. A `ref` gives the label of its target.
//! - Location: `ref` fields named `device`, `rack`, `row`, `room`, `site`
//!   or with `parent: true`, followed up to six steps. A record of a kind
//!   `…/rack` gives `rack`, of a kind `…/site` gives `site`.
//! - Interfaces: records of a kind with a `name` field and a `ref` to the
//!   host kind. Addresses: records with an `ip` field and a `ref` to an
//!   interface kind or the host kind.
//! - Groups and services: `ref` fields of the host, and edge kinds with
//!   one end on the host, whose target kind is `…group` or `…service`.
//! - The first `window` field gives the maintenance window; each
//!   `secret-ref` field gives a secret reference.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Arc;

use bembel_core::dto::read::{ChefNode, ChefNodeQuery, ContextParams, InventoryQuery};
use bembel_core::field::FieldType;
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName};
use bembel_core::record::Record;
use bembel_core::value::REDACTED;
use bembel_core::word::WordType;
use bembel_core::{Actor, Context, Permission, Problem, Result, SpaceName};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Map, Value, json};

use crate::engine::Engine;
use crate::query::saved::{parse_pin, with_defaults};
use crate::query::{Columns, Plan, PlanInput, resolve_path};
use crate::read::{ReadCx, SpaceView, record_of_row};
use crate::wordset::WordSet;

/// Field names of the location chain.
const LOCATION_FIELDS: [&str; 5] = ["device", "rack", "row", "room", "site"];

/// Field names that label a record, in order.
const LABEL_FIELDS: [&str; 5] = ["ip", "cidr", "name", "fqdn", "vid"];

/// The most steps of the location chain.
const LOCATION_DEPTH: usize = 6;

/// The most interfaces, addresses or edges of one read.
const PART_LIMIT: i64 = 100_000;

/// Hosts of one inventory step.
const HOST_PAGE: u32 = 1000;

/// The facts of one host that the inventory and the node data share.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostFacts {
    pub id: String,
    pub fqdn: Option<String>,
    pub state: Option<String>,
    pub role: Option<Value>,
    pub image: Option<Value>,
    pub site: Option<String>,
    pub rack: Option<String>,
    pub primary_address: Option<String>,
    pub addresses: Vec<String>,
    pub interfaces: Vec<Value>,
    pub groups: Vec<String>,
    pub services: Vec<String>,
    pub window: Option<Value>,
    pub secret_refs: BTreeMap<String, Value>,
}

/// The value of a field by its name: the own word of the kind first, then
/// an aspect, then the first observed value.
fn value_named<'a>(record: &'a Record, name: &str) -> Option<&'a Value> {
    let own = record
        .values
        .iter()
        .find(|(p, _)| p.field == name && p.word == record.kind);
    own.or_else(|| record.values.iter().find(|(p, _)| p.field == name))
        .map(|(_, v)| v)
        .or_else(|| {
            record
                .observed
                .iter()
                .find(|(p, _)| p.field == name)
                .and_then(|(_, list)| list.first())
                .map(|o| &o.value)
        })
        .filter(|v| !v.is_null())
}

/// A value as text: strings as they are, numbers in decimal.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The label of a record: the first of `ip`, `cidr`, `name`, `fqdn`,
/// `vid`, else its id.
pub fn label(record: &Record) -> String {
    LABEL_FIELDS
        .iter()
        .find_map(|name| value_named(record, name).and_then(text))
        .unwrap_or_else(|| record.id.to_string())
}

/// The id that a `ref` value holds.
fn ref_target(value: Option<&Value>) -> Option<ThingId> {
    value?.as_str()?.parse().ok()
}

/// The order of addresses: IPv4 before IPv6, then by value.
fn sort_addresses(list: &mut Vec<String>) {
    let key = |text: &String| {
        let bare = text.split('/').next().unwrap_or(text);
        match bare.parse::<IpAddr>() {
            Ok(IpAddr::V4(a)) => (0u8, u128::from(u32::from(a)), text.clone()),
            Ok(IpAddr::V6(a)) => (1, u128::from(a), text.clone()),
            Err(_) => (2, 0, text.clone()),
        }
    };
    list.sort_by_key(key);
    list.dedup();
}

/// An Ansible group name: `[a-z0-9_]` only.
pub fn group_name(prefix: &str, value: &str) -> String {
    let clean: String = value
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("bembel_{prefix}_{clean}")
}

/// A membership: a group or a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Member {
    Group,
    Service,
}

fn member_of(kind: &WordName) -> Option<Member> {
    let name = kind.name.as_str();
    if name == "service" || name.ends_with("-service") {
        Some(Member::Service)
    } else if name == "group" || name.ends_with("-group") {
        Some(Member::Group)
    } else {
        None
    }
}

/// The kinds of a view with a `ref` field whose target is one of
/// `targets`, and a field `need`. It gives the kind, the path of the
/// `ref` field and its target.
fn ref_kinds(
    words: &WordSet,
    targets: &BTreeSet<WordName>,
    need: &str,
) -> Vec<(WordName, FieldPath, WordName)> {
    let mut out = Vec::new();
    for word in words.iter().filter(|w| w.wtype == WordType::Kind) {
        let Some(fields) = word.declaration.fields() else {
            continue;
        };
        if !fields.contains_key(need) {
            continue;
        }
        for (name, def) in fields {
            let Some(target) = def.target.as_ref().filter(|_| def.ty == FieldType::Ref) else {
                continue;
            };
            let local = target.space.as_ref().is_none_or(|s| s == words.space());
            if local
                && targets.contains(&target.name)
                && let Ok(path) = FieldPath::new(word.name.clone(), name)
            {
                out.push((word.name.clone(), path, target.name.clone()));
            }
        }
    }
    out
}

/// An edge kind with one end on a host: the kind, the path of the host
/// end, and the paths and target kinds of the other ends.
type EdgeKind = (WordName, FieldPath, Vec<(FieldPath, WordName)>);

/// The edge kinds with one end on one of `hosts`.
fn edge_kinds(words: &WordSet, hosts: &BTreeSet<WordName>) -> Vec<EdgeKind> {
    let mut out = Vec::new();
    for word in words.iter().filter(|w| w.wtype == WordType::Kind) {
        let Some(fields) = word.declaration.fields() else {
            continue;
        };
        let ends: Vec<(FieldPath, WordName)> = fields
            .iter()
            .filter(|(_, def)| def.end.is_some() && def.ty == FieldType::Ref)
            .filter_map(|(name, def)| {
                Some((
                    FieldPath::new(word.name.clone(), name).ok()?,
                    def.target.as_ref()?.name.clone(),
                ))
            })
            .collect();
        for (path, target) in &ends {
            if hosts.contains(target) {
                let others = ends.iter().filter(|(p, _)| p != path).cloned().collect();
                out.push((word.name.clone(), path.clone(), others));
            }
        }
    }
    out
}

impl HostFacts {
    /// The variables of the example of `design/integrations#script-format`.
    pub fn default_vars(&self) -> Map<String, Value> {
        let mut vars = Map::new();
        vars.insert("bembel_id".into(), json!(self.id));
        let mut put = |name: &str, value: Option<Value>| {
            if let Some(value) = value {
                vars.insert(name.into(), value);
            }
        };
        put("bembel_state", self.state.clone().map(Value::String));
        put("bembel_role", self.role.clone());
        put("bembel_image", self.image.clone());
        put("bembel_site", self.site.clone().map(Value::String));
        put("bembel_rack", self.rack.clone().map(Value::String));
        put(
            "bembel_primary_address",
            self.primary_address.clone().map(Value::String),
        );
        put("bembel_addresses", Some(json!(self.addresses)));
        put("bembel_interfaces", Some(json!(self.interfaces)));
        put("bembel_groups", Some(json!(self.groups)));
        put("bembel_services", Some(json!(self.services)));
        put("bembel_maintenance_window", self.window.clone());
        put("bembel_secret_refs", Some(json!(self.secret_refs)));
        vars
    }

    /// The Ansible groups of the host: role, state, site and groups.
    pub fn group_names(&self) -> [Vec<String>; 4] {
        let role = self.role.as_ref().and_then(text);
        [
            role.iter().map(|r| group_name("role", r)).collect(),
            self.state.iter().map(|s| group_name("state", s)).collect(),
            self.site.iter().map(|s| group_name("site", s)).collect(),
            self.groups.iter().map(|g| group_name("group", g)).collect(),
        ]
    }

    /// The node data of `design/integrations#node-json`, without the
    /// context members.
    pub fn node(&self, secret_refs: bool) -> Map<String, Value> {
        let mut node = Map::new();
        node.insert("id".into(), json!(self.id));
        let mut put = |name: &str, value: Option<Value>| {
            if let Some(value) = value {
                node.insert(name.into(), value);
            }
        };
        put("fqdn", self.fqdn.clone().map(Value::String));
        put("state", self.state.clone().map(Value::String));
        put("role", self.role.clone());
        put("image", self.image.clone());
        put("site", self.site.clone().map(Value::String));
        put("rack", self.rack.clone().map(Value::String));
        put("interfaces", Some(json!(self.interfaces)));
        put("groups", Some(json!(self.groups)));
        put("maintenance_window", self.window.clone());
        if secret_refs {
            put("secret_refs", Some(json!(self.secret_refs)));
        }
        node
    }
}

impl Engine {
    /// Loads the targets of `ref` values by ulid. With `strict`, a target
    /// in a space that the actor cannot read gives `403`.
    async fn load_targets(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        ids: Vec<ThingId>,
        strict: bool,
    ) -> Result<HashMap<Ulid, Record>> {
        let mut unique: Vec<ThingId> = ids;
        unique.sort();
        unique.dedup();
        if strict {
            let spaces: BTreeSet<SpaceName> = unique.iter().map(|id| id.space.clone()).collect();
            for space in spaces {
                if let Ok(None) = self.view(conn, rx, &space).await {
                    return Err(Problem::denied(Permission::SpaceRead)
                        .detail(format!("a variable reads the space {space}")));
                }
            }
        }
        Ok(self
            .load_ids(conn, rx, &unique)
            .await?
            .into_iter()
            .map(|r| (r.id.ulid, r))
            .collect())
    }

    /// The facts of hosts of one view.
    pub async fn host_facts(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        view: &Arc<SpaceView>,
        hosts: &[Record],
        strict: bool,
    ) -> Result<Vec<HostFacts>> {
        let mut facts: Vec<HostFacts> = Vec::with_capacity(hosts.len());
        let mut primary: Vec<(usize, ThingId)> = Vec::new();
        let mut members: Vec<(usize, ThingId, Member)> = Vec::new();
        for (i, host) in hosts.iter().enumerate() {
            let mut f = HostFacts {
                id: host.id.to_string(),
                fqdn: value_named(host, "fqdn").and_then(text),
                state: host.state.clone(),
                role: value_named(host, "role").cloned(),
                image: value_named(host, "os-image")
                    .or_else(|| value_named(host, "image"))
                    .cloned(),
                ..HostFacts::default()
            };
            for (path, def) in view.words.fields_of(&host.kind) {
                let Some(value) = host.values.get(&path) else {
                    continue;
                };
                match def.ty {
                    FieldType::Window => {
                        if f.window.is_none() || path.field == "maintenance-window" {
                            f.window = Some(value.clone());
                        }
                    }
                    FieldType::SecretRef => {
                        let shown = if rx.actor.is_agent() {
                            json!(REDACTED)
                        } else {
                            value.clone()
                        };
                        f.secret_refs.insert(path.field.replace('-', "_"), shown);
                    }
                    FieldType::Ref if path.field == "primary-address" => {
                        primary.extend(ref_target(Some(value)).map(|id| (i, id)));
                    }
                    FieldType::Ref => {
                        let class = def.target.as_ref().and_then(|t| member_of(&t.name));
                        let location = def.parent || LOCATION_FIELDS.contains(&path.field.as_str());
                        if let (Some(class), false) = (class, location) {
                            members.extend(ref_target(Some(value)).map(|id| (i, id, class)));
                        }
                    }
                    _ if path.field == "primary-address" => f.primary_address = text(value),
                    _ if path.field == "site" => f.site = text(value),
                    _ if path.field == "rack" => f.rack = text(value),
                    _ => {}
                }
            }
            facts.push(f);
        }
        let targets = self
            .load_targets(
                conn,
                rx,
                primary.iter().map(|(_, id)| id.clone()).collect(),
                strict,
            )
            .await?;
        for (i, id) in &primary {
            if let Some(record) = targets.get(&id.ulid) {
                facts[*i].primary_address = Some(label(record));
            }
        }
        self.locate(conn, rx, hosts, &mut facts, strict).await?;
        self.attach_interfaces(conn, rx, view, hosts, &mut facts)
            .await?;
        // Edges with one end on the host.
        let host_kinds: BTreeSet<WordName> = hosts.iter().map(|h| h.kind.clone()).collect();
        let index: HashMap<String, usize> = hosts
            .iter()
            .enumerate()
            .map(|(i, h)| (h.id.to_string(), i))
            .collect();
        let host_ids: Vec<String> = index.keys().cloned().collect();
        for (kind, host_end, others) in edge_kinds(&view.words, &host_kinds) {
            let rows = self
                .referring(conn, view, &host_end, &host_ids, Some(&kind), PART_LIMIT)
                .await?;
            for row in &rows {
                let edge = record_of_row(view, row)?;
                let Some(i) = edge
                    .values
                    .get(&host_end)
                    .and_then(Value::as_str)
                    .and_then(|id| index.get(id))
                else {
                    continue;
                };
                for (path, target) in &others {
                    if let (Some(class), Some(id)) =
                        (member_of(target), ref_target(edge.values.get(path)))
                    {
                        members.push((*i, id, class));
                    }
                }
            }
        }
        let targets = self
            .load_targets(
                conn,
                rx,
                members.iter().map(|(_, id, _)| id.clone()).collect(),
                strict,
            )
            .await?;
        for (i, id, class) in &members {
            if let Some(record) = targets.get(&id.ulid) {
                let list = match class {
                    Member::Group => &mut facts[*i].groups,
                    Member::Service => &mut facts[*i].services,
                };
                list.push(label(record));
            }
        }
        for f in &mut facts {
            f.groups.sort();
            f.groups.dedup();
            f.services.sort();
            f.services.dedup();
        }
        Ok(facts)
    }

    /// Follows the location chain of hosts and sets `rack` and `site`.
    async fn locate(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        hosts: &[Record],
        facts: &mut [HostFacts],
        strict: bool,
    ) -> Result<()> {
        let mut frontier: Vec<(usize, Record)> = hosts.iter().cloned().enumerate().collect();
        for _ in 0..LOCATION_DEPTH {
            let mut wanted: Vec<(usize, ThingId)> = Vec::new();
            for (i, record) in &frontier {
                let Ok(Some(rview)) = self.view(conn, rx, &record.space).await else {
                    continue;
                };
                for (path, def) in rview.words.fields_of(&record.kind) {
                    let location = def.parent || LOCATION_FIELDS.contains(&path.field.as_str());
                    if def.ty == FieldType::Ref && location {
                        wanted.extend(ref_target(record.values.get(&path)).map(|id| (*i, id)));
                    }
                }
            }
            if wanted.is_empty() {
                break;
            }
            let targets = self
                .load_targets(
                    conn,
                    rx,
                    wanted.iter().map(|(_, id)| id.clone()).collect(),
                    strict,
                )
                .await?;
            frontier = wanted
                .into_iter()
                .filter_map(|(i, id)| targets.get(&id.ulid).map(|r| (i, r.clone())))
                .collect();
            for (i, record) in &frontier {
                match record.kind.name.as_str() {
                    "rack" if facts[*i].rack.is_none() => facts[*i].rack = Some(label(record)),
                    "site" if facts[*i].site.is_none() => facts[*i].site = Some(label(record)),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// The interfaces of hosts of a view, by host. Each interface is a
    /// record with a `name` field and a `ref` to the host.
    pub async fn interfaces_of(
        &self,
        conn: &mut Conn,
        rx: &ReadCx<'_>,
        view: &SpaceView,
        hosts: &[Record],
    ) -> Result<Vec<(usize, Record)>> {
        let kinds: BTreeSet<WordName> = hosts.iter().map(|h| h.kind.clone()).collect();
        let index: HashMap<String, usize> = hosts
            .iter()
            .enumerate()
            .map(|(i, h)| (h.id.to_string(), i))
            .collect();
        let ids: Vec<String> = index.keys().cloned().collect();
        let mut out = Vec::new();
        for (kind, path, _) in ref_kinds(&view.words, &kinds, "name") {
            let rows = self
                .referring(conn, view, &path, &ids, Some(&kind), PART_LIMIT)
                .await?;
            let mut records = rows
                .iter()
                .map(|row| record_of_row(view, row))
                .collect::<Result<Vec<_>>>()?;
            self.attach_observed(conn, rx, view, &mut records).await?;
            for record in records {
                let owner = record.values.get(&path).and_then(Value::as_str);
                if let Some(i) = owner.and_then(|id| index.get(id)) {
                    out.push((*i, record));
                }
            }
        }
        Ok(out)
    }

    /// Sets the interfaces and addresses of hosts.
    async fn attach_interfaces(
        &self,
        conn: &mut Conn,
        rx: &ReadCx<'_>,
        view: &SpaceView,
        hosts: &[Record],
        facts: &mut [HostFacts],
    ) -> Result<()> {
        let interfaces = self.interfaces_of(conn, rx, view, hosts).await?;
        let host_kinds: BTreeSet<WordName> = hosts.iter().map(|h| h.kind.clone()).collect();
        let iface_kinds: BTreeSet<WordName> =
            interfaces.iter().map(|(_, r)| r.kind.clone()).collect();
        let mut owners: HashMap<String, (usize, Option<usize>)> = HashMap::new();
        for (i, host) in hosts.iter().enumerate() {
            owners.insert(host.id.to_string(), (i, None));
        }
        for (n, (i, iface)) in interfaces.iter().enumerate() {
            owners.insert(iface.id.to_string(), (*i, Some(n)));
        }
        let mut iface_addresses: Vec<Vec<String>> = vec![Vec::new(); interfaces.len()];
        let targets: BTreeSet<WordName> = host_kinds.union(&iface_kinds).cloned().collect();
        let ids: Vec<String> = owners.keys().cloned().collect();
        for (kind, path, _) in ref_kinds(&view.words, &targets, "ip") {
            let rows = self
                .referring(conn, view, &path, &ids, Some(&kind), PART_LIMIT)
                .await?;
            for row in &rows {
                let record = record_of_row(view, row)?;
                let Some(ip) = value_named(&record, "ip").and_then(text) else {
                    continue;
                };
                let owner = record.values.get(&path).and_then(Value::as_str);
                match owner.and_then(|id| owners.get(id)) {
                    Some((_, Some(n))) => iface_addresses[*n].push(ip),
                    Some((i, None)) => facts[*i].addresses.push(ip),
                    None => {}
                }
            }
        }
        let mut by_host: Vec<Vec<(String, Value)>> = vec![Vec::new(); hosts.len()];
        for ((i, iface), mut addresses) in interfaces.iter().zip(iface_addresses) {
            sort_addresses(&mut addresses);
            facts[*i].addresses.extend(addresses.iter().cloned());
            let name = value_named(iface, "name")
                .and_then(text)
                .unwrap_or_default();
            let mut item = Map::new();
            item.insert("name".into(), json!(name));
            if let Some(mac) = value_named(iface, "mac").and_then(text) {
                item.insert("mac".into(), json!(mac));
            }
            item.insert("addresses".into(), json!(addresses));
            by_host[*i].push((name, Value::Object(item)));
        }
        for (f, mut list) in facts.iter_mut().zip(by_host) {
            list.sort_by(|a, b| a.0.cmp(&b.0));
            f.interfaces = list.into_iter().map(|(_, v)| v).collect();
            sort_addresses(&mut f.addresses);
        }
        Ok(())
    }

    /// The plan of a pinned team query for the inventory.
    async fn inventory_plan(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        view: Arc<SpaceView>,
        pin: &str,
    ) -> Result<(Plan, BTreeMap<String, String>)> {
        let (name, revision) = parse_pin(pin)?;
        let saved = self.pinned_query(conn, view.id(), name, revision).await?;
        let decl = saved.declaration;
        let params = with_defaults(&decl.params, &BTreeMap::new())?;
        let input = PlanInput {
            of: &decl.of,
            filter: decl.filter.as_deref(),
            params: &params,
            param_defs: Some(&decl.params),
            fields: &[],
            sort: &[],
        };
        let plan = self.plan(conn, rx, view, &input).await?;
        Ok((plan, decl.vars))
    }

    /// The host variables of hosts: the default variables, or the `vars`
    /// of the query, with the context members.
    async fn host_vars(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        plan: &Plan,
        vars: &BTreeMap<String, String>,
        hosts: &mut [Record],
        facts: &[HostFacts],
    ) -> Result<Vec<Map<String, Value>>> {
        let view = plan.view.clone();
        let mut out: Vec<Map<String, Value>> = if vars.is_empty() {
            facts.iter().map(HostFacts::default_vars).collect()
        } else {
            let specs: Vec<String> = vars.values().cloned().collect();
            let defs = BTreeMap::new();
            let columns =
                Columns::resolve(self, conn, rx, &view, &plan.of, &specs, &defs, "/vars").await?;
            columns
                .fill(self, conn, rx, &view, hosts, Some(&plan.params))
                .await?;
            if let Some(denied) = hosts.iter().flat_map(|h| h.denied.first()).next() {
                return Err(Problem::denied(Permission::SpaceRead).detail(format!(
                    "the variable {denied} reads a space that the token cannot read"
                )));
            }
            // A `ref` path gives the label of its target.
            let uses = BTreeMap::new();
            let mut refs: Vec<(usize, String, ThingId)> = Vec::new();
            let mut maps = Vec::with_capacity(hosts.len());
            for (i, (host, f)) in hosts.iter().zip(facts).enumerate() {
                let mut map = Map::new();
                map.insert("bembel_id".into(), json!(f.id));
                if let Some(state) = &f.state {
                    map.insert("bembel_state".into(), json!(state));
                }
                for (name, spec) in vars {
                    let path = resolve_path(&view.words, &plan.of.name, &uses, spec);
                    let is_ref = path.as_ref().is_some_and(|p| {
                        bembel_rules::WordLookup::field(&view.words, p)
                            .is_some_and(|d| d.ty == FieldType::Ref)
                    });
                    let value = host.fields.get(spec).cloned().unwrap_or(Value::Null);
                    match ref_target(Some(&value)) {
                        Some(id) if is_ref => refs.push((i, name.clone(), id)),
                        _ => {
                            map.insert(name.clone(), value);
                        }
                    }
                }
                maps.push(map);
            }
            let targets = self
                .load_targets(
                    conn,
                    rx,
                    refs.iter().map(|(_, _, id)| id.clone()).collect(),
                    true,
                )
                .await?;
            for (i, name, id) in refs {
                let value = targets
                    .get(&id.ulid)
                    .map_or(Value::Null, |r| json!(label(r)));
                maps[i].insert(name, value);
            }
            for host in hosts.iter_mut() {
                host.fields.clear();
            }
            maps
        };
        let context = rx.context();
        for map in &mut out {
            map.insert("bembel_context".into(), json!(context.to_string()));
            map.insert("bembel_words_version".into(), json!(view.row.words_version));
            if let Context::ChangeSet(id) = context {
                map.insert("bembel_change_set".into(), json!(id.to_string()));
            }
        }
        Ok(out)
    }

    /// `inventory.ansible`: the Ansible script JSON of the hosts of a
    /// pinned team query.
    pub async fn inventory_ansible(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &InventoryQuery,
    ) -> Result<Value> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let params = ContextParams {
            context: query.context,
            as_of: query.as_of,
            as_of_seq: None,
        };
        let mut rx = self.read_cx(conn, actor, Some(space), params).await?;
        let view = self.call_view(conn, &mut rx, space).await?;
        let (plan, vars) = self
            .inventory_plan(conn, &mut rx, view.clone(), &query.query)
            .await?;
        let mut hosts: Vec<Record> = Vec::new();
        let mut after: Option<Vec<Value>> = None;
        loop {
            let page = self
                .run_plan(conn, &mut rx, &plan, after.as_deref(), HOST_PAGE)
                .await?;
            hosts.extend(page.records);
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        let facts = self.host_facts(conn, &mut rx, &view, &hosts, true).await?;
        let vars = self
            .host_vars(conn, &mut rx, &plan, &vars, &mut hosts, &facts)
            .await?;
        let mut hostvars = Map::new();
        let mut groups: [BTreeMap<String, BTreeSet<String>>; 4] = Default::default();
        for (f, v) in facts.iter().zip(vars) {
            let Some(fqdn) = &f.fqdn else {
                continue;
            };
            for (class, names) in f.group_names().into_iter().enumerate() {
                for name in names {
                    groups[class].entry(name).or_default().insert(fqdn.clone());
                }
            }
            hostvars.insert(fqdn.clone(), Value::Object(v));
        }
        let mut out = Map::new();
        out.insert("_meta".into(), json!({"hostvars": hostvars}));
        let mut children = vec![json!("ungrouped")];
        let mut members = Map::new();
        for class in groups {
            for (name, hosts) in class {
                children.push(json!(name));
                members.insert(name, json!({"hosts": hosts}));
            }
        }
        out.insert("all".into(), json!({"children": children}));
        out.extend(members);
        Ok(Value::Object(out))
    }

    /// `inventory.ansible-host`: the variables of one host of a pinned
    /// team query.
    pub async fn inventory_ansible_host(
        &self,
        actor: &Actor,
        space: &SpaceName,
        name: &str,
        query: &InventoryQuery,
    ) -> Result<Value> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let params = ContextParams {
            context: query.context,
            as_of: query.as_of,
            as_of_seq: None,
        };
        let mut rx = self.read_cx(conn, actor, Some(space), params).await?;
        let view = self.call_view(conn, &mut rx, space).await?;
        let (plan, vars) = self
            .inventory_plan(conn, &mut rx, view.clone(), &query.query)
            .await?;
        let not_found = || Problem::not_found(format!("no host {name} in the query"));
        let thing = self
            .thing_by_key(conn, "fqdn", name)
            .await?
            .ok_or_else(not_found)?;
        let rows: Vec<_> = self
            .read_rows(conn, &view, &[thing.ulid])
            .await?
            .into_iter()
            .filter(|r| r.kind == plan.kind.kind.to_string())
            .collect();
        let deadline = std::time::Instant::now() + self.config.query.timeout;
        let mut hosts = self.matches(conn, &mut rx, &plan, &rows, deadline).await?;
        if hosts.is_empty() {
            return Err(not_found());
        }
        let facts = self.host_facts(conn, &mut rx, &view, &hosts, true).await?;
        let mut vars = self
            .host_vars(conn, &mut rx, &plan, &vars, &mut hosts, &facts)
            .await?;
        Ok(Value::Object(vars.remove(0)))
    }

    /// `inventory.chef-node`: the node data of one host. A record-bound
    /// token reads only its own record, in the space of the record, with
    /// the read grants of its service.
    pub async fn inventory_chef_node(
        &self,
        actor: &Actor,
        space: &SpaceName,
        name: &str,
        query: &ChefNodeQuery,
    ) -> Result<ChefNode> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let params = ContextParams {
            context: query.context,
            as_of: None,
            as_of_seq: None,
        };
        let not_found = || Problem::not_found(format!("no node {name}"));
        let thing = self.thing_by_key(conn, "fqdn", name).await?;
        let mut rx = self.read_cx(conn, actor, Some(space), params).await?;
        if let Some(own) = &actor.record
            && (own.space != *space || thing.as_ref().is_none_or(|t| t.ulid != own.uuid()))
        {
            return Err(Problem::denied(Permission::SpaceRead)
                .detail("a record-bound token reads only its own record"));
        }
        let view = self.call_view(conn, &mut rx, space).await?;
        let thing = thing.ok_or_else(not_found)?;
        let hosts = self.read_records(conn, &rx, &view, &[thing.ulid]).await?;
        if hosts.is_empty() {
            return Err(not_found());
        }
        let facts = self.host_facts(conn, &mut rx, &view, &hosts, false).await?;
        let mut node = facts[0].node(query.secret_refs && !actor.is_agent());
        node.insert("context".into(), json!(rx.context().to_string()));
        node.insert("words_version".into(), json!(view.row.words_version));
        Ok(ChefNode {
            bembel: Value::Object(node),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_names_use_a_small_alphabet() {
        assert_eq!(group_name("group", "slurm-gpu"), "bembel_group_slurm_gpu");
        assert_eq!(group_name("site", "Site A.1"), "bembel_site_site_a_1");
    }

    #[test]
    fn addresses_sort_ipv4_first() {
        let mut list = vec![
            "2001:db8:4200::17".to_owned(),
            "192.0.2.17".to_owned(),
            "192.0.2.5".to_owned(),
            "192.0.2.17".to_owned(),
        ];
        sort_addresses(&mut list);
        assert_eq!(list, ["192.0.2.5", "192.0.2.17", "2001:db8:4200::17"]);
    }

    #[test]
    fn members_follow_kind_names() {
        let kind = |s: &str| s.parse::<WordName>().unwrap();
        assert_eq!(member_of(&kind("config/group")), Some(Member::Group));
        assert_eq!(member_of(&kind("config/slurm-group")), Some(Member::Group));
        assert_eq!(member_of(&kind("config/service")), Some(Member::Service));
        assert_eq!(member_of(&kind("config/rack")), None);
    }

    #[test]
    fn the_default_variables_match_the_example() {
        let facts = HostFacts {
            id: "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D".into(),
            fqdn: Some("cn-017.example.org".into()),
            state: Some("active".into()),
            role: Some(json!("compute")),
            groups: vec!["slurm-gpu".into()],
            ..HostFacts::default()
        };
        let vars = facts.default_vars();
        assert_eq!(vars["bembel_role"], json!("compute"));
        assert!(!vars.contains_key("bembel_site"));
        let groups = facts.group_names();
        assert_eq!(groups[0], ["bembel_role_compute"]);
        assert_eq!(groups[3], ["bembel_group_slurm_gpu"]);
        let node = facts.node(false);
        assert!(!node.contains_key("secret_refs"));
    }
}
