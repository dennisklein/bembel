//! The fixture of the CEL tests: the words, a snapshot with one site, one
//! rack, two devices, a cable and a pool, and helpers to check and
//! evaluate expressions.

// Each test crate uses a part of the fixture.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use bembel_core::field::FieldDef;
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName, WordRef};
use bembel_core::record::{ObservedValue, Record};
use bembel_core::time::{Timestamp, days};
use bembel_core::word::{Declaration, Word, WordState};
use bembel_rules::{
    CelError, CelRules, CheckEnv, Checked, EvalError, EvalInput, FunctionDef, Relation,
    RuleContext, RuleEngine, RuleLimits, Snapshot, Usage, Value, WordLookup,
};
use serde_json::json;

pub const WORDS: &[&str] = &[
    "{word: list, name: phys/airflow, description: Airflow directions., values: [front-to-back, back-to-front]}",
    "{word: kind, name: phys/site, description: A site., fields: {name: {type: string}, code: {type: string, key: site-code}}}",
    "
word: kind
name: phys/rack
description: A rack.
fields:
  name: {type: string, required: true}
  site: {type: ref, target: phys/site, parent: true}
  height: {type: integer}
  power: {type: quantity, unit: kW}
  serial: {type: string, unique: space}
  maint: {type: window}
  tags: {type: set}
  notes: {type: text, sensitive: true}
  airflow: {type: enum, list: phys/airflow}
",
    "
word: kind
name: phys/device
description: A device.
fields:
  name: {type: string}
  rack: {type: ref, target: phys/rack, parent: true}
  weight: {type: decimal}
  installed: {type: timestamp}
  warranty: {type: duration}
  hostname: {type: string, mode: both, sources: [ansible, chef]}
  os: {type: string, mode: observed, sources: [ansible]}
  secret: {type: secret-ref}
",
    "{word: aspect, name: phys/cooling, description: Cooling data., applies_to: [phys/device], fields: {airflow: {type: enum, list: phys/airflow}}}",
    "
word: kind
name: phys/cable
description: A cable between two devices.
fields:
  a: {type: ref, target: phys/device, end: a}
  b: {type: ref, target: phys/device, end: b}
",
    "{word: kind, name: phys/pool, description: A group of devices., fields: {name: {type: string}}}",
    "
word: kind
name: phys/member
description: A member of a pool.
fields:
  a: {type: ref, target: phys/device, end: a, max: none}
  b: {type: ref, target: phys/pool, end: b, max: none}
",
    "{word: profile, name: phys/ready, description: A rack that is ready., applies_to: [phys/rack], requires: [phys/rack.name]}",
    "{word: aspect, name: other/pool, description: An aspect with the alias of a kind., applies_to: [phys/pool], fields: {fan: {type: integer}}}",
];

pub struct Words(pub BTreeMap<WordName, Word>);

impl Words {
    pub fn new() -> Self {
        let words = WORDS
            .iter()
            .map(|yaml| {
                let declaration: Declaration = bembel_core::yaml::from_str(yaml).unwrap();
                Word {
                    name: declaration.name().clone(),
                    wtype: declaration.word_type(),
                    release: 1,
                    revision: 1,
                    state: WordState::Active,
                    published: false,
                    seq: 1,
                    declaration,
                }
            })
            .map(|w| (w.name.clone(), w))
            .collect();
        Self(words)
    }
}

impl WordLookup for Words {
    fn word(&self, name: &WordRef) -> Option<&Word> {
        self.0.get(&name.name)
    }

    fn field(&self, path: &FieldPath) -> Option<&FieldDef> {
        self.0
            .get(&path.word)?
            .declaration
            .fields()?
            .get(&path.field)
    }

    fn aspects_of(&self, kind: &WordRef) -> Vec<&Word> {
        self.0
            .values()
            .filter(|w| match &w.declaration {
                Declaration::Aspect(a) => a.applies_to.iter().any(|k| k.name == kind.name),
                _ => false,
            })
            .collect()
    }

    fn list_has(&self, list: &WordRef, value: &str) -> Option<bool> {
        match &self.0.get(&list.name)?.declaration {
            Declaration::List(l) => Some(l.values.iter().any(|v| v.value == value)),
            _ => None,
        }
    }
}

pub fn now() -> Timestamp {
    // A Monday.
    time("2026-12-07T12:00:00Z")
}

pub fn time(text: &str) -> Timestamp {
    text.parse().unwrap()
}

pub fn id(kind: &str, n: u128) -> ThingId {
    ThingId::new("example", "dc".parse().unwrap(), kind, Ulid::from(n)).unwrap()
}

pub fn record(kind: &str, n: u128, values: serde_json::Value) -> Record {
    let short = kind.split('/').nth(1).unwrap();
    Record {
        id: id(short, n),
        space: "dc".parse().unwrap(),
        kind: kind.parse().unwrap(),
        state: Some("active".into()),
        sketch: false,
        seq: 1,
        is_home: true,
        values: values
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.parse().unwrap(), v.clone()))
            .collect(),
        estimates: Vec::new(),
        observed: BTreeMap::new(),
        fields: BTreeMap::new(),
        allowed: Vec::new(),
        denied: Vec::new(),
    }
}

pub const SITE: u128 = 1;
pub const RACK: u128 = 10;
pub const D1: u128 = 20;
pub const D2: u128 = 21;
pub const CABLE: u128 = 30;
pub const POOL: u128 = 40;
pub const MEMBER: u128 = 41;

pub fn u(n: u128) -> Ulid {
    Ulid::from(n)
}

pub struct Fixture {
    pub words: Words,
    pub rules: CelRules,
    pub snapshot: Snapshot,
    pub ctx: RuleContext,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with(CelRules::new(RuleLimits::default(), vec![twice()]))
    }

    pub fn with(rules: CelRules) -> Self {
        let mut snapshot = Snapshot::new();
        let site = record(
            "phys/site",
            SITE,
            json!({"phys/site.name": "Site one", "phys/site.code": "S1"}),
        );
        let rack = record(
            "phys/rack",
            RACK,
            json!({
                "phys/rack.name": "r1",
                "phys/rack.site": id("site", SITE).to_string(),
                "phys/rack.height": 42,
                "phys/rack.power": {"value": "12.5", "unit": "kW"},
                "phys/rack.serial": "SN-1",
                "phys/rack.maint": {"rrule": "FREQ=WEEKLY;BYDAY=MO", "start": "10:00", "duration": "PT4H"},
                "phys/rack.tags": ["a", "b"],
                "phys/rack.notes": "a note",
                "phys/rack.airflow": "front-to-back",
            }),
        );
        let mut d1 = record(
            "phys/device",
            D1,
            json!({
                "phys/device.name": "d1",
                "phys/device.rack": id("rack", RACK).to_string(),
                "phys/device.weight": "12.5",
                "phys/device.installed": "2026-01-01T00:00:00Z",
                "phys/device.warranty": "P365D",
                "phys/device.hostname": "d1.example.org",
                "phys/cooling.airflow": "front-to-back",
            }),
        );
        d1.estimates = vec!["phys/device.weight".parse().unwrap()];
        d1.observed.insert(
            "phys/device.hostname".parse().unwrap(),
            vec![
                ObservedValue {
                    value: json!("d1-old.example.org"),
                    source: "ansible".into(),
                    as_of: now() - days(1),
                },
                ObservedValue {
                    value: json!("d1.example.org"),
                    source: "chef".into(),
                    as_of: now() - days(1),
                },
            ],
        );
        let mut d2 = record(
            "phys/device",
            D2,
            json!({
                "phys/device.name": "d2",
                "phys/device.rack": id("rack", RACK).to_string(),
                "phys/device.hostname": "d2.example.org",
                "phys/cooling.airflow": "back-to-front",
            }),
        );
        d2.observed.insert(
            "phys/device.hostname".parse().unwrap(),
            vec![ObservedValue {
                value: json!("d2-stale.example.org"),
                source: "ansible".into(),
                as_of: now() - days(30),
            }],
        );
        let cable = record(
            "phys/cable",
            CABLE,
            json!({"phys/cable.a": id("device", D1).to_string(), "phys/cable.b": id("device", D2).to_string()}),
        );
        let pool = record("phys/pool", POOL, json!({"phys/pool.name": "pool one"}));
        let member = record(
            "phys/member",
            MEMBER,
            json!({"phys/member.a": id("device", D1).to_string(), "phys/member.b": id("pool", POOL).to_string()}),
        );
        for r in [site, rack, d1, d2, cable, pool, member] {
            snapshot.insert(Arc::new(r));
        }
        snapshot.relate(u(SITE), Relation::Parent, vec![]);
        snapshot.relate(u(RACK), Relation::Parent, vec![u(SITE)]);
        snapshot.relate(u(D1), Relation::Parent, vec![u(RACK)]);
        snapshot.relate(u(D2), Relation::Parent, vec![u(RACK)]);
        let device: WordRef = "phys/device".parse().unwrap();
        snapshot.relate(u(RACK), Relation::Children(device), vec![u(D1), u(D2)]);
        snapshot.relate(
            u(RACK),
            Relation::Backrefs("phys/device.rack".parse().unwrap()),
            vec![u(D1), u(D2)],
        );
        snapshot.relate(
            u(D1),
            Relation::Edges("phys/cable".parse().unwrap()),
            vec![u(CABLE)],
        );
        snapshot.relate(u(CABLE), Relation::Ends, vec![u(D1), u(D2)]);
        snapshot.relate(u(POOL), Relation::Members, vec![u(D1)]);
        snapshot.relate(u(D1), Relation::Groups, vec![u(POOL)]);
        snapshot.found(
            "phys/rack".parse().unwrap(),
            "phys/rack.serial".parse().unwrap(),
            "SN-1".into(),
            vec![u(RACK)],
        );
        snapshot.found(
            "phys/rack".parse().unwrap(),
            "phys/rack.serial".parse().unwrap(),
            "SN-404".into(),
            vec![],
        );
        snapshot.set_passes(u(RACK), "phys/ready".parse().unwrap(), true);
        Self {
            words: Words::new(),
            rules,
            snapshot,
            ctx: RuleContext {
                space: "dc".parse().unwrap(),
                branch: "main".into(),
                change_set: None,
            },
        }
    }

    pub fn check_as(
        &self,
        on: &str,
        usage: Usage,
        agent: bool,
        source: &str,
    ) -> Result<Checked, CelError> {
        let on: WordRef = on.parse().unwrap();
        let (uses, params) = (BTreeMap::new(), params());
        let env = CheckEnv {
            words: &self.words,
            on: &on,
            usage,
            uses: &uses,
            params: &params,
            agent,
        };
        self.rules.check(source, &env)
    }

    pub fn check(&self, on: &str, source: &str) -> Result<Checked, CelError> {
        self.check_as(on, Usage::Compute, false, source)
    }

    /// Checks and evaluates an expression for one record of the snapshot.
    pub fn eval(&self, on: &str, thing: u128, source: &str) -> Result<Value, EvalError> {
        let checked = self
            .check(on, source)
            .unwrap_or_else(|e| panic!("{source}: {e:?}"));
        let this = self.snapshot.record(u(thing)).unwrap().clone();
        let input = EvalInput {
            this: &this,
            now: now(),
            ctx: &self.ctx,
            params: None,
            snapshot: &self.snapshot,
        };
        self.rules.eval(&checked, &input)
    }

    /// Checks and evaluates an expression as an agent or a person.
    pub fn eval_as(
        &self,
        on: &str,
        thing: u128,
        usage: Usage,
        agent: bool,
        source: &str,
    ) -> Result<Value, EvalError> {
        let checked = self
            .check_as(on, usage, agent, source)
            .unwrap_or_else(|e| panic!("{source}: {e:?}"));
        let this = self.snapshot.record(u(thing)).unwrap().clone();
        let params = BTreeMap::new();
        let input = EvalInput {
            this: &this,
            now: now(),
            ctx: &self.ctx,
            params: usage.has_params().then_some(&params),
            snapshot: &self.snapshot,
        };
        self.rules.eval(&checked, &input)
    }

    /// Describes the fields of all words in the snapshot, as the loader
    /// does.
    pub fn describe(&mut self) {
        for word in self.words.0.values() {
            for (name, def) in word.declaration.fields().into_iter().flatten() {
                let path = FieldPath::new(word.name.clone(), name).unwrap();
                self.snapshot.describe(path, def);
            }
        }
    }

    pub fn yes(&self, on: &str, thing: u128, source: &str) {
        assert_eq!(
            self.eval(on, thing, source),
            Ok(Value::Bool(true)),
            "{source}"
        );
    }

    /// The check refuses the expression with a position.
    pub fn refused(&self, on: &str, source: &str, reason: &str) -> CelError {
        self.refused_as(on, Usage::Compute, false, source, reason)
    }

    pub fn refused_as(
        &self,
        on: &str,
        usage: Usage,
        agent: bool,
        source: &str,
        reason: &str,
    ) -> CelError {
        let error = self.check_as(on, usage, agent, source).expect_err(source);
        assert!(
            error.position.is_some(),
            "{source}: no position in {error:?}"
        );
        assert!(
            error.reason.contains(reason),
            "{source}: {:?} does not contain {reason:?}",
            error.reason
        );
        let problem: bembel_core::Problem = error.clone().into();
        assert_eq!(problem.status, 422);
        error
    }
}

pub fn params() -> BTreeMap<String, FieldDef> {
    BTreeMap::from([(
        "min".to_owned(),
        FieldDef::of(bembel_core::field::FieldType::Integer),
    )])
}

/// A pack function: twice an int.
pub fn twice() -> FunctionDef {
    FunctionDef::new("twice", (1, 1), 1, |args, _| match args {
        [Value::Int(n)] => n
            .checked_mul(2)
            .map(Value::Int)
            .ok_or_else(|| "twice() overflows".into()),
        _ => Err("twice() takes an int".into()),
    })
}

pub const RACK_KIND: &str = "phys/rack";
pub const DEVICE: &str = "phys/device";
