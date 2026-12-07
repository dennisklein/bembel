//! The command catalogue. Every change to words and data is a command on a
//! branch. See `design/branch-and-join#command-catalogue`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::event::CloudEvent;
use crate::id::{FieldPath, HoldId, PoolRef, ThingRef, WordName, WordRef};
use crate::limits;
use crate::macros::text_enum;
use crate::problem::Problem;
use crate::record::FindingsDelta;
use crate::value::{Patch, Values};
use crate::word::Declaration;

fn is_false(b: &bool) -> bool {
    !*b
}

/// `record.create`: a home record (`kind`) or a facet (`thing`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordCreate {
    /// The kind of a new thing. The record becomes the home record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<WordRef>,
    /// The thing of a new facet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing: Option<ThingRef>,
    #[serde(default, skip_serializing_if = "Values::is_empty")]
    pub set: Values,
    /// The paths whose values are estimates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub estimate: Vec<FieldPath>,
    /// True: the record is a sketch and may miss required fields.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sketch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<WordRef>,
    /// The first life-cycle state. Default: the initial state of the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// `record.update`. See the patch rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordUpdate {
    pub thing: ThingRef,
    #[serde(default, skip_serializing_if = "Values::is_empty")]
    pub set: Values,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<FieldPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub estimate: Vec<FieldPath>,
    /// The paths whose estimate marks go.
    #[serde(default, rename = "final", skip_serializing_if = "Vec::is_empty")]
    pub final_: Vec<FieldPath>,
    /// `false` ends a sketch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sketch: Option<bool>,
    /// Fail with `409 record.changed` when the record changed after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_seq: Option<i64>,
}

/// `record.set-state`: a life-cycle transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordSetState {
    pub thing: ThingRef,
    pub state: String,
}

/// `record.adopt`: copies the effective observed value into the intended
/// value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordAdopt {
    pub thing: ThingRef,
    pub field: FieldPath,
    /// Take the value of this source. Default: the effective value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// `record.retire` and `record.delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordTarget {
    pub thing: ThingRef,
}

/// `edge.connect`: an edge is a thing of an edge kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgeConnect {
    pub kind: WordRef,
    pub a: ThingRef,
    pub b: ThingRef,
    #[serde(default, skip_serializing_if = "Values::is_empty")]
    pub set: Values,
}

/// `edge.disconnect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgeDisconnect {
    pub edge: ThingRef,
}

text_enum! {
    /// How the server chooses a span.
    Strategy, "strategy" {
        First => "first",
        Last => "last",
        BestFit => "best-fit",
        Exact => "exact",
    }
}

/// The size of an allocation: a count, or a pack form such as `"/26"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PoolSize {
    Count(u64),
    Text(String),
}

/// `pool.allocate`: the server chooses the span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PoolAllocate {
    pub pool: PoolRef,
    pub holder: ThingRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<PoolSize>,
    /// The named span of the strategy `exact`, in the form of the pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Strategy>,
    /// Take the span inside this change set hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<HoldId>,
    /// Fail with `409 record.changed` when the holder changed after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_seq: Option<i64>,
}

/// `pool.release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PoolRelease {
    pub pool: PoolRef,
    pub holder: ThingRef,
    /// ISO 8601 duration that the span stays reserved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace: Option<String>,
}

/// `word.put`: create or change a word.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WordPut {
    pub declaration: Declaration,
}

/// `word.deprecate` and `word.retire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WordTarget {
    pub name: WordName,
}

/// `word.publish`: adds the word to the front door, or removes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WordPublish {
    pub name: WordName,
    pub published: bool,
}

text_enum! {
    /// Which side a conflict resolution takes.
    Take, "take" {
        Ours => "ours",
        Theirs => "theirs",
        Value => "value",
    }
}

/// `conflict.resolve`: clears one conflict of the last forecast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConflictResolve {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thing: Option<ThingRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word: Option<WordName>,
    /// The field path of a record, or the JSON pointer into a word.
    pub path: String,
    pub take: Take,
    /// The value of `take: value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// One command. The member `op` names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op")]
pub enum Command {
    #[serde(rename = "record.create")]
    RecordCreate(RecordCreate),
    #[serde(rename = "record.update")]
    RecordUpdate(RecordUpdate),
    #[serde(rename = "record.set-state")]
    RecordSetState(RecordSetState),
    #[serde(rename = "record.adopt")]
    RecordAdopt(RecordAdopt),
    #[serde(rename = "record.retire")]
    RecordRetire(RecordTarget),
    #[serde(rename = "record.delete")]
    RecordDelete(RecordTarget),
    #[serde(rename = "edge.connect")]
    EdgeConnect(EdgeConnect),
    #[serde(rename = "edge.disconnect")]
    EdgeDisconnect(EdgeDisconnect),
    #[serde(rename = "pool.allocate")]
    PoolAllocate(PoolAllocate),
    #[serde(rename = "pool.release")]
    PoolRelease(PoolRelease),
    #[serde(rename = "word.put")]
    WordPut(WordPut),
    #[serde(rename = "word.deprecate")]
    WordDeprecate(WordTarget),
    #[serde(rename = "word.retire")]
    WordRetire(WordTarget),
    #[serde(rename = "word.publish")]
    WordPublish(WordPublish),
    #[serde(rename = "conflict.resolve")]
    ConflictResolve(ConflictResolve),
}

impl Command {
    /// All ops of the catalogue.
    pub const OPS: &'static [&'static str] = &[
        "record.create",
        "record.update",
        "record.set-state",
        "record.adopt",
        "record.retire",
        "record.delete",
        "edge.connect",
        "edge.disconnect",
        "pool.allocate",
        "pool.release",
        "word.put",
        "word.deprecate",
        "word.retire",
        "word.publish",
        "conflict.resolve",
    ];

    pub fn op(&self) -> &'static str {
        match self {
            Command::RecordCreate(_) => "record.create",
            Command::RecordUpdate(_) => "record.update",
            Command::RecordSetState(_) => "record.set-state",
            Command::RecordAdopt(_) => "record.adopt",
            Command::RecordRetire(_) => "record.retire",
            Command::RecordDelete(_) => "record.delete",
            Command::EdgeConnect(_) => "edge.connect",
            Command::EdgeDisconnect(_) => "edge.disconnect",
            Command::PoolAllocate(_) => "pool.allocate",
            Command::PoolRelease(_) => "pool.release",
            Command::WordPut(_) => "word.put",
            Command::WordDeprecate(_) => "word.deprecate",
            Command::WordRetire(_) => "word.retire",
            Command::WordPublish(_) => "word.publish",
            Command::ConflictResolve(_) => "conflict.resolve",
        }
    }

    /// True for the word ops. They need `word.write`.
    pub fn is_word_op(&self) -> bool {
        matches!(
            self,
            Command::WordPut(_)
                | Command::WordDeprecate(_)
                | Command::WordRetire(_)
                | Command::WordPublish(_)
        ) || matches!(self, Command::ConflictResolve(c) if c.word.is_some())
    }

    /// Checks what needs no words and no state: the patch rules and the
    /// exclusive members. `index` is the place in the batch.
    pub fn check_shape(&self, index: usize) -> Result<(), Problem> {
        let pointer = format!("/commands/{index}");
        let fail = |member: &str, message: &str| {
            Err(Problem::validation(format!("{pointer}/{member}"), message).at_command(index))
        };
        match self {
            Command::RecordCreate(c) => {
                if c.kind.is_some() == c.thing.is_some() {
                    return fail("kind", "give exactly one of kind and thing");
                }
                Patch {
                    set: &c.set,
                    unset: &[],
                }
                .check(&pointer)
                .map_err(|p| p.at_command(index))
            }
            Command::RecordUpdate(c) => Patch {
                set: &c.set,
                unset: &c.unset,
            }
            .check(&pointer)
            .map_err(|p| p.at_command(index)),
            Command::EdgeConnect(c) => Patch {
                set: &c.set,
                unset: &[],
            }
            .check(&pointer)
            .map_err(|p| p.at_command(index)),
            Command::PoolAllocate(c) => {
                if c.size.is_some() == c.span.is_some() {
                    return fail("size", "give exactly one of size and span");
                }
                if c.span.is_some() && c.strategy.is_some_and(|s| s != Strategy::Exact) {
                    return fail("strategy", "a span needs the strategy exact");
                }
                if c.span.is_none() && c.strategy == Some(Strategy::Exact) {
                    return fail("span", "the strategy exact needs a span");
                }
                Ok(())
            }
            Command::ConflictResolve(c) => {
                if c.thing.is_some() == c.word.is_some() {
                    return fail("thing", "give exactly one of thing and word");
                }
                if (c.take == Take::Value) != c.value.is_some() {
                    return fail("value", "give a value exactly with take: value");
                }
                if c.value.as_ref().is_some_and(Value::is_null) {
                    return fail("value", "null is not a value");
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// The body of `commands.submit`: an atomic batch for one branch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandBatch {
    /// The commands: 1 to 500. `$n` refers to the thing that an earlier
    /// command with the index `n` (from 0) creates.
    pub commands: Vec<Command>,
    /// True: run the batch and roll it back.
    #[serde(default)]
    pub dry_run: bool,
}

impl CommandBatch {
    /// Checks the batch size, each command shape and each `$n` reference.
    pub fn check_shape(&self) -> Result<(), Problem> {
        if self.commands.is_empty() || self.commands.len() > limits::COMMANDS_PER_BATCH {
            return Err(Problem::validation(
                "/commands",
                "a batch holds 1 to 500 commands",
            ));
        }
        for (index, command) in self.commands.iter().enumerate() {
            command.check_shape(index)?;
            for reference in command.batch_refs() {
                let creates = self
                    .commands
                    .get(reference as usize)
                    .is_some_and(Command::creates_thing);
                if reference as usize >= index || !creates {
                    return Err(Problem::validation(
                        format!("/commands/{index}"),
                        format!("${reference} names no earlier command that creates a thing"),
                    )
                    .at_command(index));
                }
            }
        }
        Ok(())
    }
}

impl Command {
    /// True when the command creates a thing that `$n` can name.
    pub fn creates_thing(&self) -> bool {
        matches!(self, Command::RecordCreate(c) if c.kind.is_some())
            || matches!(self, Command::EdgeConnect(_))
    }

    /// The `$n` references of the command members.
    pub fn batch_refs(&self) -> Vec<u32> {
        let things: Vec<&ThingRef> = match self {
            Command::RecordCreate(c) => c.thing.iter().collect(),
            Command::RecordUpdate(c) => vec![&c.thing],
            Command::RecordSetState(c) => vec![&c.thing],
            Command::RecordAdopt(c) => vec![&c.thing],
            Command::RecordRetire(c) | Command::RecordDelete(c) => vec![&c.thing],
            Command::EdgeConnect(c) => vec![&c.a, &c.b],
            Command::EdgeDisconnect(c) => vec![&c.edge],
            Command::PoolAllocate(c) => vec![&c.pool.thing, &c.holder],
            Command::PoolRelease(c) => vec![&c.pool.thing, &c.holder],
            Command::ConflictResolve(c) => c.thing.iter().collect(),
            _ => Vec::new(),
        };
        // The engine resolves `$n` in the values of `ref` fields itself.
        things
            .into_iter()
            .filter_map(|t| match t {
                ThingRef::Batch(n) => Some(*n),
                ThingRef::Thing(_) => None,
            })
            .collect()
    }
}

/// The answer of `commands.submit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandResult {
    pub events: Vec<CloudEvent>,
    /// The findings that the batch adds or clears.
    pub findings: FindingsDelta,
    /// The new head `seq` of the branch.
    pub head: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RACK: &str = "dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W";

    fn batch(value: Value) -> CommandBatch {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn batch_of_the_design_example() {
        let batch = batch(json!({"commands": [
            {"op": "record.create", "kind": "physical/device", "template": "physical/gpu-node-4u",
             "set": {"physical/device.name": "gpu-017", "physical/device.rack": RACK},
             "sketch": true, "estimate": ["physical/device.power"]},
            {"op": "pool.allocate", "pool": format!("{RACK}#front"), "holder": "$0", "size": 4, "strategy": "first"}
        ], "dry_run": false}));
        batch.check_shape().unwrap();
        assert_eq!(batch.commands[0].op(), "record.create");
        assert_eq!(batch.commands[1].batch_refs(), [0]);
        let Command::PoolAllocate(allocate) = &batch.commands[1] else {
            panic!("not pool.allocate")
        };
        assert_eq!(allocate.pool.name, "front");
        assert_eq!(allocate.size, Some(PoolSize::Count(4)));
    }

    #[test]
    fn every_op_has_a_variant() {
        let thing = format!("dc1/phy:device/{}", "01JF3Z7T5K8M2Q9W4X6Y1B0C3D");
        let bodies = [
            json!({"kind": "physical/device"}),
            json!({"thing": thing, "final": ["physical/device.power"], "sketch": false, "expect_seq": 7}),
            json!({"thing": thing, "state": "active"}),
            json!({"thing": thing, "field": "physical/device.serial", "source": "ansible"}),
            json!({"thing": thing}),
            json!({"thing": thing}),
            json!({"kind": "physical/cable", "a": thing, "b": "$0"}),
            json!({"edge": thing}),
            json!({"pool": RACK, "holder": thing, "span": {"from": 12, "to": 15}, "strategy": "exact"}),
            json!({"pool": RACK, "holder": thing, "grace": "P7D"}),
            json!({"declaration": {"word": "list", "name": "facility/airflow", "description": "x", "values": [{"value": "a"}]}}),
            json!({"name": "facility/airflow"}),
            json!({"name": "facility/airflow"}),
            json!({"name": "facility/airflow", "published": true}),
            json!({"thing": thing, "path": "physical/device.name", "take": "ours"}),
        ];
        assert_eq!(bodies.len(), Command::OPS.len());
        for (op, mut body) in Command::OPS.iter().zip(bodies) {
            body["op"] = json!(op);
            let command: Command = serde_json::from_value(body.clone()).unwrap();
            assert_eq!(command.op(), *op);
            assert_eq!(serde_json::to_value(&command).unwrap(), body, "{op}");
        }
    }

    #[test]
    fn unknown_members_are_refused() {
        let bad = json!({"op": "record.retire", "thing": "$0", "force": true});
        assert!(serde_json::from_value::<Command>(bad).is_err());
        let bad = json!({"op": "record.merge", "thing": "$0"});
        assert!(serde_json::from_value::<Command>(bad).is_err());
    }

    #[test]
    fn shape_errors_name_the_command() {
        let null = batch(json!({"commands": [
            {"op": "record.create", "kind": "physical/device", "set": {"physical/device.name": null}}
        ]}));
        let problem = null.check_shape().unwrap_err();
        assert_eq!(problem.code.as_str(), "validation.failed");
        assert_eq!(problem.extra["command_index"], 0);

        let forward = batch(json!({"commands": [
            {"op": "record.update", "thing": "$1"},
            {"op": "record.create", "kind": "physical/device"}
        ]}));
        assert!(forward.check_shape().is_err());

        let both = batch(json!({"commands": [
            {"op": "pool.allocate", "pool": RACK, "holder": "$0", "size": 1, "span": 3}
        ]}));
        assert!(both.check_shape().is_err());

        let empty = batch(json!({"commands": []}));
        assert!(empty.check_shape().is_err());
    }

    #[test]
    fn schema_is_a_choice_over_the_ops() {
        let schema = serde_json::to_value(schemars::schema_for!(CommandBatch)).unwrap();
        let text = schema.to_string();
        for op in Command::OPS {
            assert!(text.contains(op), "{op}");
        }
        assert_eq!(
            schema["$defs"]["Command"]["oneOf"]
                .as_array()
                .unwrap()
                .len(),
            15
        );
    }

    #[test]
    fn word_ops() {
        let put = batch(json!({"commands": [
            {"op": "word.publish", "name": "facility/cooling", "published": true}
        ]}));
        assert!(put.commands[0].is_word_op());
    }
}
