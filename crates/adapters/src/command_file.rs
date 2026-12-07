//! The command file: the format that each import gives to
//! `imports.create`. See `design/integrations#imports`.
//!
//! A command file holds items. Each item is one record of a source row and
//! carries a landscape key value, for example `dcim:devices.csv:17`. The
//! server finds the record of each key: a known key gives
//! `record.update`, a new key gives `record.create`. So a second import of
//! the same source updates the records of the first one.
//!
//! References between items use key values too. The server resolves them
//! to thing ids, or to `$n` in the same batch.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::command::{
    Command, CommandBatch, EdgeConnect, PoolAllocate, RecordCreate, RecordUpdate, Strategy,
};
use bembel_core::id::{
    ChangeSetId, FieldPath, PoolRef, ThingId, ThingRef, WordName, is_branch_name,
};
use bembel_core::{Problem, Result, SpaceName, Values, limits};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The format number of this module.
pub const FORMAT: u32 = 1;

/// The most items in one file.
pub const MAX_ITEMS: usize = 200_000;

/// The multipart part of `imports.create` that holds the file.
pub const PART: &str = "file";

/// A reference to the record of a landscape key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeyRef {
    /// A value of the key of the file.
    Same(String),
    /// A value of another landscape key, for example `fqdn`.
    Named { key: String, value: String },
}

/// A span that the record of an item takes in a pool of a referenced
/// record, with the strategy `exact`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    /// The `ref` field of the item that names the pool thing, with the
    /// pool name: `physical/device.rack#front`.
    pub pool: String,
    /// The span in the form of the pool.
    pub span: Value,
    /// The field that holds the span, for example
    /// `physical/device.position`. A known record gets the span as a value
    /// of this field; the pack moves its span.
    pub field: FieldPath,
}

/// The two ends of an edge item: `edge.connect` makes a new edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ends {
    pub a: KeyRef,
    pub b: KeyRef,
}

impl Allocation {
    /// The `ref` field and the pool name.
    pub fn parts(&self) -> Result<(FieldPath, String), String> {
        let (field, name) = self.pool.split_once('#').unwrap_or((&self.pool, ""));
        let field: FieldPath = field
            .parse()
            .map_err(|_| format!("{} is not <ref field>#<pool>", self.pool))?;
        Ok((field, name.to_owned()))
    }
}

/// One record of a source row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// The source row, for example `devices.csv:12` or `hosts:17`.
    pub origin: String,
    pub kind: WordName,
    /// The value of the key of the file.
    pub key: String,
    #[serde(default, skip_serializing_if = "Values::is_empty")]
    pub set: Values,
    /// `ref` fields whose value is the record of a key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub refs: BTreeMap<FieldPath, KeyRef>,
    /// The first life-cycle state of a new record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Spans of a new record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allocate: Vec<Allocation>,
    /// The ends of an item of an edge kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<Ends>,
}

/// The content of an import for one space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandFile {
    pub format: u32,
    /// The tool that wrote the file, for example `bembel import csv`.
    pub source: String,
    pub space: SpaceName,
    /// The name of the import branch.
    pub branch: String,
    /// An open change set that the import branch joins. The items can then
    /// name the proposed records of the other branches of the set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_set: Option<ChangeSetId>,
    /// The landscape key name of the items, for example `dcim-ref`.
    pub key: String,
    pub items: Vec<Item>,
}

/// A problem of one source row. The helpers print them; the row stays out
/// of the file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RowProblem {
    /// The source row, for example `devices.csv:12`.
    pub origin: String,
    pub message: String,
}

impl std::fmt::Display for RowProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.origin, self.message)
    }
}

fn is_key_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl CommandFile {
    /// Reads a file and checks its shape.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let file: Self = serde_json::from_slice(bytes)
            .map_err(|e| Problem::validation("/file", format!("not a command file: {e}")))?;
        file.check()?;
        Ok(file)
    }

    /// The bytes of the file: pretty JSON with sorted maps and an LF at
    /// the end. The same items give the same bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = serde_json::to_vec_pretty(self).unwrap_or_default();
        out.push(b'\n');
        out
    }

    /// Checks what needs no words and no state.
    pub fn check(&self) -> Result<()> {
        if self.format != FORMAT {
            return Err(Problem::validation(
                "/format",
                format!("the format is {FORMAT}"),
            ));
        }
        if !is_branch_name(&self.branch) || self.branch == "main" {
            return Err(Problem::validation(
                "/branch",
                "a branch name matches ^[a-z0-9][a-z0-9._/-]{0,63}$ and is not main",
            ));
        }
        if !is_key_name(&self.key) {
            return Err(Problem::validation("/key", "a key name is [a-z0-9-]{1,63}"));
        }
        if self.items.is_empty() || self.items.len() > MAX_ITEMS {
            return Err(Problem::validation(
                "/items",
                format!("a command file holds 1 to {MAX_ITEMS} items"),
            ));
        }
        let mut keys = BTreeSet::new();
        for (i, item) in self.items.iter().enumerate() {
            let fail = |member: &str, message: String| {
                Err(Problem::validation(format!("/items/{i}/{member}"), message))
            };
            if item.key.is_empty() {
                return fail("key", "the key value is empty".into());
            }
            if !keys.insert(item.key.as_str()) {
                return fail("key", format!("two items have the key {}", item.key));
            }
            for field in item.set.keys() {
                if item.refs.contains_key(field) {
                    return fail("refs", format!("{field} is in set and in refs"));
                }
            }
            for (n, allocation) in item.allocate.iter().enumerate() {
                match allocation.parts() {
                    Ok((field, _)) if item.refs.contains_key(&field) => {}
                    Ok((field, _)) => {
                        return fail(
                            &format!("allocate/{n}/pool"),
                            format!("the pool field {field} is not in refs"),
                        );
                    }
                    Err(message) => return fail(&format!("allocate/{n}/pool"), message),
                }
            }
            if let Some(KeyRef::Named { key, .. }) = item
                .refs
                .values()
                .find(|r| matches!(r, KeyRef::Named { key, .. } if !is_key_name(key)))
            {
                return fail("refs", format!("{key} is not a key name"));
            }
        }
        Ok(())
    }

    /// The key references of all items, by key name: the input of the
    /// lookup of existing records.
    pub fn lookups(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for item in &self.items {
            out.entry(self.key.clone())
                .or_default()
                .insert(item.key.clone());
            let ends = item.ends.iter().flat_map(|e| [&e.a, &e.b]);
            for r in item.refs.values().chain(ends) {
                let (name, value) = self.key_of(r);
                out.entry(name.to_owned())
                    .or_default()
                    .insert(value.to_owned());
            }
        }
        out
    }

    fn key_of<'a>(&'a self, r: &'a KeyRef) -> (&'a str, &'a str) {
        match r {
            KeyRef::Same(value) => (&self.key, value),
            KeyRef::Named { key, value } => (key, value),
        }
    }
}

/// The record that a planned item names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// A record that exists.
    Thing(ThingId),
    /// The new record of an item of the same file, by its place.
    Item(usize),
}

/// An item with its keys resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    /// The place of the item in the file.
    pub index: usize,
    pub kind: WordName,
    /// The record of the key, when it exists.
    pub existing: Option<ThingId>,
    /// The values, with the key field for a new record.
    pub set: Values,
    pub refs: BTreeMap<FieldPath, Subject>,
    pub state: Option<String>,
    /// `(ref field, pool name, span)`. Only for a new record.
    pub allocate: Vec<(FieldPath, String, Value)>,
    /// The ends of a new edge.
    pub ends: Option<(Subject, Subject)>,
}

impl Planned {
    fn commands(&self) -> usize {
        1 + if self.existing.is_none() {
            self.allocate.len()
        } else {
            0
        }
    }
}

/// Resolves the keys of a file. `key_fields` gives the field of each kind
/// that holds the key of the file; `existing` gives the thing of each
/// known `(key name, value)`.
pub fn plan(
    file: &CommandFile,
    key_fields: &BTreeMap<WordName, FieldPath>,
    existing: &BTreeMap<(String, String), ThingId>,
) -> Result<Vec<Planned>> {
    let mut place: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, item) in file.items.iter().enumerate() {
        place.insert(&item.key, i);
    }
    let mut out = Vec::with_capacity(file.items.len());
    for (i, item) in file.items.iter().enumerate() {
        let fail = |member: &str, message: String| {
            Problem::validation(format!("/items/{i}/{member}"), message)
        };
        let field = key_fields.get(&item.kind).ok_or_else(|| {
            fail(
                "kind",
                format!(
                    "{}: no field of {} holds the key {}",
                    item.origin, item.kind, file.key
                ),
            )
        })?;
        let found = existing.get(&(file.key.clone(), item.key.clone())).cloned();
        let mut set = item.set.clone();
        if found.is_none() {
            set.insert(field.clone(), Value::String(item.key.clone()));
        }
        let resolve = |what: &str, r: &KeyRef| -> Result<Subject> {
            let (name, value) = file.key_of(r);
            if let Some(thing) = existing.get(&(name.to_owned(), value.to_owned())) {
                return Ok(Subject::Thing(thing.clone()));
            }
            match (name == file.key, place.get(value)) {
                (true, Some(&j)) if j < i => Ok(Subject::Item(j)),
                (true, Some(_)) => Err(fail(
                    "refs",
                    format!(
                        "{}: {what} names {value}, which comes later in the file",
                        item.origin
                    ),
                )),
                _ => Err(fail(
                    "refs",
                    format!(
                        "{}: {what}: no record has the key {name}:{value}",
                        item.origin
                    ),
                )),
            }
        };
        let mut refs = BTreeMap::new();
        for (path, r) in &item.refs {
            refs.insert(path.clone(), resolve(&path.to_string(), r)?);
        }
        let ends = match (&item.ends, &found) {
            (Some(ends), None) => Some((resolve("a", &ends.a)?, resolve("b", &ends.b)?)),
            _ => None,
        };
        let mut allocate = Vec::new();
        for allocation in &item.allocate {
            let (field, name) = allocation.parts().map_err(|m| fail("allocate", m))?;
            if found.is_none() {
                allocate.push((field, name, allocation.span.clone()));
            } else {
                set.insert(allocation.field.clone(), allocation.span.clone());
            }
        }
        out.push(Planned {
            index: i,
            kind: item.kind.clone(),
            existing: found,
            set,
            refs,
            state: item.state.clone(),
            allocate,
            ends,
        });
    }
    Ok(out)
}

/// One batch of the import.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub batch: CommandBatch,
    /// The item of each `record.create` of the batch, in order. The
    /// `record.created` events of the answer come in the same order.
    pub creates: Vec<usize>,
    pub updates: usize,
}

/// Splits planned items into batches of at most 500 commands. An item
/// never spans two batches.
pub fn chunks(planned: &[Planned]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (i, item) in planned.iter().enumerate() {
        let n = item.commands();
        if size + n > limits::COMMANDS_PER_BATCH && i > start {
            out.push(start..i);
            (start, size) = (i, 0);
        }
        size += n;
    }
    if start < planned.len() {
        out.push(start..planned.len());
    }
    out
}

/// The commands of a range of planned items. `created` holds the things
/// that earlier batches made, by item.
pub fn batch(planned: &[Planned], created: &BTreeMap<usize, ThingId>) -> Result<Batch> {
    let mut commands = Vec::new();
    let mut here: BTreeMap<usize, u32> = BTreeMap::new();
    let mut creates = Vec::new();
    let mut updates = 0;
    let resolve = |subject: &Subject, here: &BTreeMap<usize, u32>| -> Result<ThingRef> {
        match subject {
            Subject::Thing(thing) => Ok(ThingRef::Thing(thing.clone())),
            Subject::Item(j) => match (here.get(j), created.get(j)) {
                (Some(n), _) => Ok(ThingRef::Batch(*n)),
                (None, Some(thing)) => Ok(ThingRef::Thing(thing.clone())),
                (None, None) => Err(Problem::internal(format!(
                    "item {j} has no record before its use"
                ))),
            },
        }
    };
    for item in planned {
        let mut set = item.set.clone();
        for (path, subject) in &item.refs {
            let thing = resolve(subject, &here)?;
            set.insert(path.clone(), Value::String(thing.to_string()));
        }
        match &item.existing {
            Some(thing) => {
                updates += 1;
                commands.push(Command::RecordUpdate(RecordUpdate {
                    thing: ThingRef::Thing(thing.clone()),
                    set,
                    unset: Vec::new(),
                    estimate: Vec::new(),
                    final_: Vec::new(),
                    sketch: None,
                    expect_seq: None,
                }));
            }
            None => {
                let n = u32::try_from(commands.len()).map_err(Problem::internal)?;
                commands.push(match &item.ends {
                    Some((a, b)) => Command::EdgeConnect(EdgeConnect {
                        kind: item.kind.clone().into(),
                        a: resolve(a, &here)?,
                        b: resolve(b, &here)?,
                        set,
                    }),
                    None => Command::RecordCreate(RecordCreate {
                        kind: Some(item.kind.clone().into()),
                        set,
                        state: item.state.clone(),
                        ..RecordCreate::default()
                    }),
                });
                here.insert(item.index, n);
                creates.push(item.index);
                for (field, name, span) in &item.allocate {
                    let pool = item.refs.get(field).ok_or_else(|| {
                        Problem::validation(
                            format!("/items/{}/allocate", item.index),
                            format!("the pool field {field} is not in refs"),
                        )
                    })?;
                    commands.push(Command::PoolAllocate(PoolAllocate {
                        pool: PoolRef {
                            thing: resolve(pool, &here)?,
                            name: name.clone(),
                        },
                        holder: ThingRef::Batch(n),
                        size: None,
                        span: Some(span.clone()),
                        strategy: Some(Strategy::Exact),
                        hold: None,
                        expect_seq: None,
                    }));
                }
            }
        }
    }
    let batch = CommandBatch {
        commands,
        dry_run: false,
    };
    batch.check_shape()?;
    Ok(Batch {
        batch,
        creates,
        updates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RACK: &str = "dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W";

    fn pointer(problem: &Problem) -> &str {
        problem.extra["errors"][0]["pointer"].as_str().unwrap()
    }

    fn file() -> CommandFile {
        serde_json::from_value(json!({
            "format": 1,
            "source": "bembel import csv",
            "space": "phy",
            "branch": "import/dcim",
            "key": "dcim-ref",
            "items": [
                {"origin": "sites.csv:2", "kind": "physical/site", "key": "dcim:sites.csv:1",
                 "set": {"physical/site.name": "site-a"}},
                {"origin": "devices.csv:2", "kind": "physical/device", "key": "dcim:devices.csv:9",
                 "set": {"physical/device.name": "cn-017"},
                 "refs": {"physical/device.rack": "dcim:racks.csv:7",
                          "physical/device.site": "dcim:sites.csv:1"},
                 "allocate": [{"pool": "physical/device.rack#front", "span": 10,
                               "field": "physical/device.position"}]},
                {"origin": "devices.csv:3", "kind": "physical/device", "key": "dcim:devices.csv:10",
                 "set": {"physical/device.name": "cn-018"}}
            ]
        }))
        .unwrap()
    }

    fn key_fields() -> BTreeMap<WordName, FieldPath> {
        BTreeMap::from([
            (
                "physical/site".parse().unwrap(),
                "physical/site.dcim-ref".parse().unwrap(),
            ),
            (
                "physical/device".parse().unwrap(),
                "physical/device.dcim-ref".parse().unwrap(),
            ),
        ])
    }

    fn existing() -> BTreeMap<(String, String), ThingId> {
        let device: ThingId = "dc1/phy:device/01JF3Y4K2M7N8P9Q0R1S2T3V4X".parse().unwrap();
        BTreeMap::from([
            (
                ("dcim-ref".into(), "dcim:racks.csv:7".into()),
                RACK.parse().unwrap(),
            ),
            (("dcim-ref".into(), "dcim:devices.csv:10".into()), device),
        ])
    }

    #[test]
    fn the_file_round_trips() {
        let file = file();
        file.check().unwrap();
        let again = CommandFile::parse(&file.to_bytes()).unwrap();
        assert_eq!(again, file);
        assert_eq!(file.to_bytes(), again.to_bytes());
    }

    #[test]
    fn checks_of_the_shape() {
        let mut bad = file();
        bad.items[2].key = "dcim:sites.csv:1".into();
        assert_eq!(pointer(&bad.check().unwrap_err()), "/items/2/key");
        let mut bad = file();
        bad.branch = "main".into();
        assert!(bad.check().is_err());
        let mut bad = file();
        bad.items[1].allocate[0].pool = "physical/device.room#front".into();
        assert!(bad.check().is_err());
        let mut bad = file();
        bad.format = 2;
        assert!(bad.check().is_err());
    }

    #[test]
    fn known_keys_update_and_new_keys_create() {
        let file = file();
        let planned = plan(&file, &key_fields(), &existing()).unwrap();
        assert!(planned[0].existing.is_none());
        assert_eq!(
            planned[0].set[&"physical/site.dcim-ref".parse::<FieldPath>().unwrap()],
            json!("dcim:sites.csv:1")
        );
        assert_eq!(
            planned[1].refs[&"physical/device.site".parse::<FieldPath>().unwrap()],
            Subject::Item(0)
        );
        assert!(planned[2].existing.is_some());

        let out = batch(&planned, &BTreeMap::new()).unwrap();
        assert_eq!(out.creates, [0, 1]);
        assert_eq!(out.updates, 1);
        let value = serde_json::to_value(&out.batch).unwrap();
        assert_eq!(
            value["commands"][1]["set"]["physical/device.site"],
            json!("$0")
        );
        assert_eq!(value["commands"][2]["op"], json!("pool.allocate"));
        assert_eq!(value["commands"][2]["pool"], json!(format!("{RACK}#front")));
        assert_eq!(value["commands"][2]["holder"], json!("$1"));
        assert_eq!(value["commands"][3]["op"], json!("record.update"));
    }

    #[test]
    fn a_later_batch_uses_the_things_of_an_earlier_one() {
        let planned = plan(&file(), &key_fields(), &existing()).unwrap();
        let site: ThingId = "dc1/phy:site/01JF3Y4K2M7N8P9Q0R1S2T3V4Y".parse().unwrap();
        let out = batch(&planned[1..], &BTreeMap::from([(0, site.clone())])).unwrap();
        let value = serde_json::to_value(&out.batch).unwrap();
        assert_eq!(
            value["commands"][0]["set"]["physical/device.site"],
            json!(site.to_string())
        );
    }

    #[test]
    fn unknown_keys_and_kinds_fail() {
        let mut file = file();
        file.items[1].refs.insert(
            "physical/device.room".parse().unwrap(),
            KeyRef::Same("dcim:rooms.csv:3".into()),
        );
        let error = plan(&file, &key_fields(), &existing()).unwrap_err();
        assert_eq!(pointer(&error), "/items/1/refs");
        let mut fields = key_fields();
        fields.remove(&"physical/site".parse::<WordName>().unwrap());
        let error = plan(&self::file(), &fields, &existing()).unwrap_err();
        assert_eq!(pointer(&error), "/items/0/kind");
    }

    #[test]
    fn chunks_keep_an_item_in_one_batch() {
        let planned = plan(&file(), &key_fields(), &existing()).unwrap();
        let mut many = Vec::new();
        for _ in 0..300 {
            many.extend(planned.iter().cloned());
        }
        let ranges = chunks(&many);
        assert!(
            ranges
                .iter()
                .all(|r| { many[r.clone()].iter().map(Planned::commands).sum::<usize>() <= 500 })
        );
        assert_eq!(ranges.iter().map(|r| r.len()).sum::<usize>(), 900);
    }

    #[test]
    fn lookups_list_each_key() {
        let lookups = file().lookups();
        assert_eq!(lookups["dcim-ref"].len(), 4);
    }

    #[test]
    fn edges_connect_and_known_records_move_their_span() {
        let mut file = file();
        file.items[2].allocate = vec![Allocation {
            pool: "physical/device.rack#front".into(),
            span: json!(20),
            field: "physical/device.position".parse().unwrap(),
        }];
        file.items[2].refs.insert(
            "physical/device.rack".parse().unwrap(),
            KeyRef::Same("dcim:racks.csv:7".into()),
        );
        file.items.push(Item {
            origin: "cables.csv:2".into(),
            kind: "physical/cable".parse().unwrap(),
            key: "dcim:cables.csv:1".into(),
            set: Values::new(),
            refs: BTreeMap::new(),
            state: None,
            allocate: Vec::new(),
            ends: Some(Ends {
                a: KeyRef::Same("dcim:devices.csv:9".into()),
                b: KeyRef::Named {
                    key: "dcim-ref".into(),
                    value: "dcim:devices.csv:10".into(),
                },
            }),
        });
        file.check().unwrap();
        let mut fields = key_fields();
        fields.insert(
            "physical/cable".parse().unwrap(),
            "physical/cable.dcim-ref".parse().unwrap(),
        );
        let planned = plan(&file, &fields, &existing()).unwrap();
        let out = batch(&planned, &BTreeMap::new()).unwrap();
        let value = serde_json::to_value(&out.batch).unwrap();
        assert_eq!(
            value["commands"][3]["set"]["physical/device.position"],
            json!(20)
        );
        assert_eq!(value["commands"][4]["op"], json!("edge.connect"));
        assert_eq!(value["commands"][4]["a"], json!("$1"));
        assert_eq!(out.creates, [0, 1, 3]);
    }
}
