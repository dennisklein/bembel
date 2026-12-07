//! The CEL engine: the check, each function of `reference/cel`, the
//! refusals and the limits.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bembel_core::field::FieldDef;
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName, WordRef};
use bembel_core::record::{ObservedValue, Record};
use bembel_core::time::Timestamp;
use bembel_core::word::{Declaration, Word, WordState};
use bembel_rules::{
    CelError, CelRules, CheckEnv, Checked, EvalError, EvalInput, FindValue, FunctionDef, Relation,
    RuleContext, RuleEngine, RuleLimits, Snapshot, Usage, Value, WordLookup,
};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;

const WORDS: &[&str] = &[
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

struct Words(BTreeMap<WordName, Word>);

impl Words {
    fn new() -> Self {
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

fn now() -> Timestamp {
    // A Monday.
    time("2026-12-07T12:00:00Z")
}

fn time(text: &str) -> Timestamp {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

fn id(kind: &str, n: u128) -> ThingId {
    ThingId::new("example", "dc".parse().unwrap(), kind, Ulid::from(n)).unwrap()
}

fn record(kind: &str, n: u128, values: serde_json::Value) -> Record {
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

const SITE: u128 = 1;
const RACK: u128 = 10;
const D1: u128 = 20;
const D2: u128 = 21;
const CABLE: u128 = 30;
const POOL: u128 = 40;
const MEMBER: u128 = 41;

fn u(n: u128) -> Ulid {
    Ulid::from(n)
}

struct Fixture {
    words: Words,
    rules: CelRules,
    snapshot: Snapshot,
    ctx: RuleContext,
}

impl Fixture {
    fn new() -> Self {
        Self::with(CelRules::new(RuleLimits::default(), vec![twice()]))
    }

    fn with(rules: CelRules) -> Self {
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
                    as_of: now() - TimeDelta::days(1),
                },
                ObservedValue {
                    value: json!("d1.example.org"),
                    source: "chef".into(),
                    as_of: now() - TimeDelta::days(1),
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
                as_of: now() - TimeDelta::days(30),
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

    fn check_as(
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

    fn check(&self, on: &str, source: &str) -> Result<Checked, CelError> {
        self.check_as(on, Usage::Compute, false, source)
    }

    /// Checks and evaluates an expression for one record of the snapshot.
    fn eval(&self, on: &str, thing: u128, source: &str) -> Result<Value, EvalError> {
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
    fn eval_as(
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
    fn describe(&mut self) {
        for word in self.words.0.values() {
            for (name, def) in word.declaration.fields().into_iter().flatten() {
                let path = FieldPath::new(word.name.clone(), name).unwrap();
                self.snapshot.describe(path, def);
            }
        }
    }

    fn yes(&self, on: &str, thing: u128, source: &str) {
        assert_eq!(
            self.eval(on, thing, source),
            Ok(Value::Bool(true)),
            "{source}"
        );
    }

    /// The check refuses the expression with a position.
    fn refused(&self, on: &str, source: &str, reason: &str) -> CelError {
        self.refused_as(on, Usage::Compute, false, source, reason)
    }

    fn refused_as(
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

fn params() -> BTreeMap<String, FieldDef> {
    BTreeMap::from([(
        "min".to_owned(),
        FieldDef::of(bembel_core::field::FieldType::Integer),
    )])
}

/// A pack function: twice an int.
fn twice() -> FunctionDef {
    FunctionDef::new("twice", (1, 1), 1, |args, _| match args {
        [Value::Int(n)] => Ok(Value::Int(n * 2)),
        _ => Err("twice() takes an int".into()),
    })
}

const RACK_KIND: &str = "phys/rack";
const DEVICE: &str = "phys/device";

// Relation functions.

#[test]
fn ref_reads_the_target_record() {
    let fx = Fixture::new();
    fx.yes(DEVICE, D1, "ref(self, 'device.rack').rack.name == 'r1'");
    fx.yes(RACK_KIND, RACK, "ref(self, 'rack.site').site.code == 'S1'");
    fx.yes(
        DEVICE,
        D1,
        "ref(ref(self, 'device.rack'), 'rack.site').site.name == 'Site one'",
    );
    fx.refused(DEVICE, "ref(self, 'device.name')", "not a ref field");
}

#[test]
fn parent_and_ancestors_follow_the_tree() {
    let fx = Fixture::new();
    fx.yes(DEVICE, D1, "parent(self).rack.name == 'r1'");
    fx.yes(RACK_KIND, RACK, "parent(parent(self)) == null");
    fx.yes(
        DEVICE,
        D1,
        "ancestors(self).map(a, a.kind) == ['phys/rack', 'phys/site']",
    );
    let checked = fx.check(DEVICE, "size(ancestors(self)) > 1").unwrap();
    assert!(checked.impacts_all, "ancestors reads more than 3 hops");
}

#[test]
fn children_lists_the_child_records() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "size(children(self, 'phys/device')) == 2");
    fx.yes(
        RACK_KIND,
        RACK,
        "!(children(self, 'phys/device').exists(d, d.cooling.airflow == 'front-to-back') && \
         children(self, 'phys/device').exists(d, d.cooling.airflow == 'back-to-front')) == false",
    );
    let checked = fx
        .check(
            RACK_KIND,
            "children(self, 'phys/device').all(d, has(d.device.name))",
        )
        .unwrap();
    assert_eq!(checked.relations.len(), 1);
    assert_eq!(checked.relations[0].depth, 1);
    assert_eq!(
        checked.reads,
        vec!["phys/device".parse::<WordRef>().unwrap()]
    );
    assert!(checked.static_cost >= 1000);
    fx.refused(RACK_KIND, "children(self, 'phys/site')", "no parent field");
}

#[test]
fn backrefs_lists_the_records_that_point_here() {
    let fx = Fixture::new();
    fx.yes(
        RACK_KIND,
        RACK,
        "backrefs(self, 'device.rack').map(d, d.device.name) == ['d1', 'd2']",
    );
}

#[test]
fn edges_and_peer_walk_the_graph() {
    let fx = Fixture::new();
    fx.yes(DEVICE, D1, "size(edges(self, 'phys/cable')) == 1");
    fx.yes(
        DEVICE,
        D1,
        "edges(self, 'phys/cable').map(e, peer(e, self).device.name) == ['d2']",
    );
    fx.refused(DEVICE, "edges(self, 'phys/pool')", "not an edge kind");
}

#[test]
fn members_and_groups_read_memberships() {
    let fx = Fixture::new();
    fx.yes(
        "phys/pool",
        POOL,
        "members(self).map(m, m.device.name) == ['d1']",
    );
    fx.yes(
        DEVICE,
        D1,
        "groups(self).map(g, g.pool.name) == ['pool one']",
    );
}

#[test]
fn find_reads_keys_and_unique_fields() {
    let fx = Fixture::new();
    fx.yes(
        DEVICE,
        D1,
        "size(find('phys/rack', 'rack.serial', 'SN-1')) == 1",
    );
    fx.yes(
        DEVICE,
        D1,
        "find('phys/rack', 'rack.serial', 'SN-404') == []",
    );
    fx.yes(
        RACK_KIND,
        RACK,
        "find('phys/rack', 'rack.serial', self.rack.serial)[0].id == self.id",
    );
    let checked = fx
        .check(
            RACK_KIND,
            "size(find('phys/rack', 'rack.serial', self.rack.serial)) == 1",
        )
        .unwrap();
    assert!(matches!(
        &checked.relations[0].relation,
        Relation::Find { value: FindValue::Field(path), .. } if path.to_string() == "phys/rack.serial"
    ));
    assert!(checked.impacts_all);
    fx.refused(
        RACK_KIND,
        "find('phys/rack', 'rack.name', 'r1')",
        "not a key or a unique field",
    );
}

// Value functions.

#[test]
fn observed_gives_the_effective_value() {
    let fx = Fixture::new();
    fx.yes(
        DEVICE,
        D1,
        "observed(self, 'device.hostname').value == 'd1-old.example.org'",
    );
    fx.yes(
        DEVICE,
        D1,
        "observed(self, 'device.hostname').source == 'ansible'",
    );
    fx.yes(DEVICE, D1, "observed(self, 'device.hostname').as_of < now");
    // The only value is older than max_age.
    fx.yes(DEVICE, D2, "observed(self, 'device.hostname') == null");
    fx.refused(DEVICE, "observed(self, 'device.name')", "mode intended");
}

#[test]
fn drift_compares_intended_and_observed() {
    let fx = Fixture::new();
    fx.yes(DEVICE, D1, "drift(self, 'device.hostname')");
    fx.yes(DEVICE, D2, "!drift(self, 'device.hostname')");
    fx.refused(DEVICE, "drift(self, 'device.os')", "needs both");
}

#[test]
fn estimate_reads_the_estimated_paths() {
    let fx = Fixture::new();
    fx.yes(
        DEVICE,
        D1,
        "estimate(self, 'device.weight') && !estimate(self, 'device.name')",
    );
    fx.yes(DEVICE, D1, "self.estimates == ['phys/device.weight']");
}

#[test]
fn passes_reads_the_profile_result() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "passes(self, 'phys/ready')");
    assert!(matches!(
        fx.eval(DEVICE, D1, "passes(ref(self, 'device.rack'), 'phys/ready') && passes(self, 'phys/ready')"),
        Err(EvalError::Error(message)) if message.contains("not in the snapshot")
    ));
    fx.refused_as(
        RACK_KIND,
        Usage::Profile,
        false,
        "passes(self, 'phys/ready')",
        "not allowed in a profile",
    );
    fx.refused(RACK_KIND, "passes(self, 'phys/rack')", "not a profile");
}

#[test]
fn quantity_converts_units() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "quantity(self.rack.power, 'W') == 12500.0");
    fx.yes(
        RACK_KIND,
        RACK,
        "self.rack.power.value == 12.5 && self.rack.power.unit == 'kW'",
    );
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, "quantity(self.rack.power, 'kg')"),
        Err(EvalError::Error(message)) if message.contains("cannot convert")
    ));
    fx.refused(
        RACK_KIND,
        "quantity(self.rack.power, 'parsec')",
        "unknown unit",
    );
}

#[test]
fn sum_adds_numbers() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "sum([1, 2, 3]) == 6");
    fx.yes(RACK_KIND, RACK, "sum([1.5, 2.5]) == 4.0");
    fx.yes(RACK_KIND, RACK, "sum([]) == 0");
    fx.yes(RACK_KIND, RACK, "sum([self.rack.height, 8]) == 50");
    fx.refused(RACK_KIND, "sum('abc')", "list of numbers");
}

#[test]
fn lower_upper_and_trim_change_strings() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "lower('AbC') == 'abc'");
    fx.yes(RACK_KIND, RACK, "upper(self.rack.name) == 'R1'");
    fx.yes(RACK_KIND, RACK, "trim('  r1 ') == 'r1'");
}

#[test]
fn split_and_join_convert_lists() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "split('a,b,c', ',') == ['a', 'b', 'c']");
    fx.yes(RACK_KIND, RACK, "join(self.rack.tags, '+') == 'a+b'");
    fx.yes(RACK_KIND, RACK, "join(split('x y', ' '), '-') == 'x-y'");
}

#[test]
fn in_window_and_next_window_read_windows() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "inWindow(now, self.rack.maint)");
    fx.yes(
        RACK_KIND,
        RACK,
        "!inWindow(now + duration('3h'), self.rack.maint)",
    );
    fx.yes(
        RACK_KIND,
        RACK,
        "nextWindow(now, self.rack.maint) == timestamp('2026-12-14T10:00:00Z')",
    );
    fx.refused(
        RACK_KIND,
        "inWindow(self.rack.name, self.rack.maint)",
        "takes a timestamp",
    );
}

// Pack functions.

#[test]
fn pack_functions_take_part() {
    let fx = Fixture::new();
    fx.yes(RACK_KIND, RACK, "twice(self.rack.height) == 84");
    fx.refused(RACK_KIND, "twice(1, 2)", "takes 1 arguments");
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, "twice('x')"),
        Err(EvalError::Error(message)) if message.contains("takes an int")
    ));
    // A pack function cannot take a name of the grammar.
    let rules = CelRules::new(
        RuleLimits::default(),
        vec![FunctionDef::new("size", (1, 1), 1, |_, _| Ok(Value::Null))],
    );
    assert!(rules.pack_functions().is_empty());
}

// Standard functions, macros and operators.

#[test]
fn standard_functions() {
    let fx = Fixture::new();
    for source in [
        "size('abc') == 3 && 'abc'.size() == 3 && size([1, 2]) == 2 && size({'a': 1}) == 1",
        "'abc'.contains('b') && 'abc'.startsWith('a') && 'abc'.endsWith('c')",
        "'r1'.matches('^r[0-9]+$') && matches(self.rack.name, 'r')",
        "string(42) == '42' && int('7') == 7 && uint(7) == 7u && double(1) == 1.0",
        "bytes('a') == b'a'",
        "timestamp('2026-01-01T00:00:00Z') < now && duration('1h') < duration('2h')",
        "max(1, 5, 3) == 5 && min([4, 2, 8]) == 2",
        "now - timestamp('2026-12-07T11:00:00Z') == duration('1h')",
        "now + duration('24h') > now",
    ] {
        fx.yes(RACK_KIND, RACK, source);
    }
}

#[test]
fn macros_and_operators() {
    let fx = Fixture::new();
    for source in [
        "has(self.rack.name) && has(self.rack.tags)",
        "[1, 2, 3].all(x, x > 0) && [1, 2, 3].exists(x, x == 2)",
        "[1, 2, 3].exists_one(x, x > 2)",
        "[1, 2, 3].map(x, x * 2) == [2, 4, 6] && [1, 2, 3].filter(x, x % 2 == 1) == [1, 3]",
        "(1 + 2) * 3 - 4 / 2 == 7 && 7 % 4 == 3",
        "self.rack.airflow == 'front-to-back' ? true : false",
        "'a' in self.rack.tags && 'rack' in self && {'k': 1}['k'] == 1",
        "self.rack.height >= 42 && self.rack.height <= 42 && self.rack.height != 1",
        "self.state != 'retired' && self.kind == 'phys/rack' && self.space == 'dc' && !self.sketch",
        "ctx.branch == 'main' && ctx.space == 'dc' && ctx.change_set == null",
        "self.rack.`name` == 'r1'",
    ] {
        fx.yes(RACK_KIND, RACK, source);
    }
    fx.yes(
        DEVICE,
        D1,
        "self.device.weight == 12.5 && self.device.warranty == duration('8760h')",
    );
    fx.yes(
        DEVICE,
        D1,
        "self.device.installed == timestamp('2026-01-01T00:00:00Z')",
    );
}

#[test]
fn an_absent_field_is_an_error_and_has_tests_it() {
    let fx = Fixture::new();
    fx.yes(DEVICE, D2, "!has(self.device.weight)");
    assert!(matches!(
        fx.eval(DEVICE, D2, "self.device.weight > 1.0"),
        Err(EvalError::Error(_))
    ));
    assert_eq!(EvalError::Error(String::new()).finding_rule(), "rule.error");
}

#[test]
fn the_check_compares_types_and_list_values() {
    let fx = Fixture::new();
    fx.refused(RACK_KIND, "self.rack.airflow == 'sideways'", "has no value");
    fx.refused(
        RACK_KIND,
        "self.rack.airflow in ['front-to-back', 'up']",
        "has no value",
    );
    fx.refused(RACK_KIND, "self.rack.height == 'tall'", "cannot compare");
    fx.refused(RACK_KIND, "self.rack.name + 1", "no operator");
    fx.refused(RACK_KIND, "self.rack.height + 1.5", "convert one side");
    fx.refused(RACK_KIND, "self.rack.colour", "has no field colour");
    fx.refused(RACK_KIND, "self.plane.name", "no alias plane");
    fx.refused("phys/pool", "self.pool.name == ''", "names two words");
    let on: WordRef = "phys/pool".parse().unwrap();
    let uses = BTreeMap::from([("pool".to_owned(), on.clone())]);
    let params = params();
    let env = CheckEnv {
        words: &fx.words,
        on: &on,
        usage: Usage::Compute,
        uses: &uses,
        params: &params,
        agent: false,
    };
    assert!(fx.rules.check("self.pool.name == ''", &env).is_ok());
    fx.refused_as(
        RACK_KIND,
        Usage::RuleCheck,
        false,
        "self.rack.height",
        "must give a bool",
    );
    fx.refused_as(
        RACK_KIND,
        Usage::When,
        false,
        "self.rack.name",
        "must give a bool",
    );
    assert!(
        fx.check_as(RACK_KIND, Usage::Compute, false, "self.rack.height")
            .is_ok()
    );
}

#[test]
fn variables_and_params() {
    let fx = Fixture::new();
    fx.refused(RACK_KIND, "rack.name == 'r1'", "unknown identifier rack");
    fx.refused(RACK_KIND, "params.min > 1", "only in the filters");
    let checked = fx
        .check_as(
            RACK_KIND,
            Usage::Filter,
            false,
            "self.rack.height > params.min",
        )
        .unwrap();
    let this = fx.snapshot.record(u(RACK)).unwrap().clone();
    let params = BTreeMap::from([("min".to_owned(), Value::Int(40))]);
    let input = EvalInput {
        this: &this,
        now: now(),
        ctx: &fx.ctx,
        params: Some(&params),
        snapshot: &fx.snapshot,
    };
    assert_eq!(fx.rules.eval(&checked, &input), Ok(Value::Bool(true)));
    fx.refused_as(
        RACK_KIND,
        Usage::Filter,
        false,
        "params.max > 1",
        "no member max",
    );
}

#[test]
fn results_convert_to_values() {
    let fx = Fixture::new();
    assert_eq!(
        fx.eval(RACK_KIND, RACK, "self.rack.height * 2"),
        Ok(Value::Int(84))
    );
    assert_eq!(
        fx.eval(RACK_KIND, RACK, "self.rack.tags"),
        Ok(Value::List(vec![
            Value::String("a".into()),
            Value::String("b".into())
        ]))
    );
    let Ok(Value::Record(parent)) = fx.eval(DEVICE, D1, "parent(self)") else {
        panic!("not a record");
    };
    assert_eq!(parent.id, id("rack", RACK));
    assert_eq!(fx.eval(RACK_KIND, RACK, "now"), Ok(Value::Timestamp(now())));
}

// Refusals of reference/cel.

#[test]
fn refused_features_give_a_position() {
    let fx = Fixture::new();
    let cases = [
        ("type(self) == 'x'", "type() is not supported"),
        (
            "self.rack.height == 1 || dyn(1) == 1",
            "dyn() is not supported",
        ),
        (
            "google.protobuf.Duration{seconds: 1}",
            "message types are not supported",
        ),
        ("self.rack.?name", "does not parse"),
        ("optional.of(1)", "optional values are not supported"),
        ("[?self.rack.name]", "does not parse"),
        ("math.greatest(1, 2)", "extension library math"),
        ("strings.quote('a')", "extension library strings"),
        ("sets.contains([1], [1])", "extension library sets"),
        ("base64.encode(b'a')", "extension library base64"),
        ("'abc'.lowerAscii()", "unknown function lowerAscii"),
        ("now.getFullYear() > 2000", "unknown function getFullYear"),
        ("unknown(1)", "unknown function unknown"),
        (
            "self.rack.name.children('x')",
            "call children() as a function",
        ),
        ("lower(1)", "takes strings"),
        ("size(1, 2)", "takes 1 argument"),
        ("children(self)", "takes 2 arguments"),
        ("children('x', 'phys/device')", "takes a record"),
        ("children(self, 'phys/' + 'device')", "string literal"),
        ("children(self, 'phys/nothing')", "unknown"),
        (
            "ref({'a': self}['a'], 'rack.site')",
            "must be self, a relation call",
        ),
        ("ref(ref(ref(self, 'rack.site'), 'site.name'), 'x.y')", ""),
        (
            "[1].all(a, [2].all(b, [3].all(c, a + b + c > 0)))",
            "nest at most 2 deep",
        ),
        ("self.rack.name.matches('(')", "bad regular expression"),
    ];
    for (source, reason) in cases {
        let error = fx
            .check_as(RACK_KIND, Usage::Compute, false, source)
            .expect_err(source);
        assert!(error.position.is_some(), "{source}: {error:?}");
        assert!(error.reason.contains(reason), "{source}: {error:?}");
    }
    let error = fx.refused(
        RACK_KIND,
        "self.rack.height == 1 || type(self) == 'x'",
        "type()",
    );
    // A call has the position of its parenthesis.
    assert_eq!(error.position, Some((1, 30)));
    let error = fx.refused(RACK_KIND, "true &&\n  self.rack.?name", "does not parse");
    assert_eq!(error.position.unwrap().0, 2);
}

#[test]
fn relation_calls_nest_at_most_two_deep() {
    let fx = Fixture::new();
    assert!(fx.check(DEVICE, "parent(parent(self)) != null").is_ok());
    fx.refused(
        DEVICE,
        "parent(parent(parent(self))) != null",
        "nest at most 2 deep",
    );
    fx.refused(
        RACK_KIND,
        "children(self, 'phys/device').exists(d, edges(d, 'phys/cable').exists(e, parent(peer(e, d)) != null))",
        "nest at most 2 deep",
    );
    // Value functions read one level more.
    assert!(
        fx.check(DEVICE, "passes(parent(parent(self)), 'phys/ready')")
            .is_ok()
    );
}

#[test]
fn an_agent_cannot_name_a_sensitive_field() {
    let fx = Fixture::new();
    fx.refused_as(
        RACK_KIND,
        Usage::Compute,
        true,
        "self.rack.notes == ''",
        "sensitive",
    );
    fx.refused_as(
        DEVICE,
        Usage::Compute,
        true,
        "has(self.device.secret)",
        "sensitive",
    );
    assert!(
        fx.check_as(RACK_KIND, Usage::Compute, false, "self.rack.notes == ''")
            .is_ok()
    );
    assert!(
        fx.check_as(RACK_KIND, Usage::Compute, true, "self.rack.name == ''")
            .is_ok()
    );
}

#[test]
fn text_and_tree_size_limits() {
    let fx = Fixture::new();
    let long = format!("'{}' == ''", "x".repeat(4200));
    fx.refused(RACK_KIND, &long, "more than 4096 bytes");
    let wide = format!("size([{}]) > 0", vec!["1"; 1000].join(","));
    fx.refused(RACK_KIND, &wide, "more than 1000 nodes");
}

// Limits.

#[test]
fn the_static_cost_has_a_limit() {
    let fx = Fixture::new();
    let checked = fx
        .check(
            RACK_KIND,
            "children(self, 'phys/device').all(d, d.id != '')",
        )
        .unwrap();
    assert!(checked.static_cost > 1000, "{}", checked.static_cost);
    let nested = "children(self, 'phys/device').all(a, children(self, 'phys/device').all(b, a.id != b.id || a == b))";
    fx.refused(RACK_KIND, nested, "static cost");
    let small = Fixture::with(CelRules::new(
        RuleLimits {
            max_static_cost: 100,
            ..RuleLimits::default()
        },
        Vec::new(),
    ));
    assert!(
        small
            .check(RACK_KIND, "[1, 2, 3].map(x, x * 2) == [2, 4, 6]")
            .is_ok()
    );
    small.refused(
        RACK_KIND,
        "children(self, 'phys/device').exists(d, has(d.device.name))",
        "static cost",
    );
}

#[test]
fn the_runtime_budget_ends_the_evaluation() {
    let fx = Fixture::with(CelRules::new(
        RuleLimits {
            max_runtime_cost: 50,
            ..RuleLimits::default()
        },
        Vec::new(),
    ));
    fx.yes(RACK_KIND, RACK, "size(children(self, 'phys/device')) == 2");
    // Each call costs 10, and 1 for each of its 2 records: the fifth call
    // ends the budget.
    let many = "size(children(self, 'phys/device')) + size(children(self, 'phys/device')) + \
                size(children(self, 'phys/device')) + size(children(self, 'phys/device')) + \
                size(children(self, 'phys/device')) > 0";
    assert_eq!(fx.eval(RACK_KIND, RACK, many), Err(EvalError::CostExceeded));
    // The iteration limit counts comprehension steps.
    let steps = format!("[{}].all(x, x > 0)", vec!["1"; 60].join(", "));
    assert_eq!(
        fx.eval(RACK_KIND, RACK, &steps),
        Err(EvalError::CostExceeded)
    );
    // `||` does not hide an exceeded budget.
    let hidden = format!("true || {many}");
    assert_eq!(fx.eval(RACK_KIND, RACK, &hidden), Ok(Value::Bool(true)));
    let not_hidden = format!("{many} || true");
    assert_eq!(
        fx.eval(RACK_KIND, RACK, &not_hidden),
        Err(EvalError::CostExceeded)
    );
    assert_eq!(EvalError::CostExceeded.finding_rule(), "rule.cost-exceeded");
}

#[test]
fn the_deadline_ends_the_evaluation() {
    let fx = Fixture::with(CelRules::new(
        RuleLimits {
            eval_timeout: Duration::ZERO,
            ..RuleLimits::default()
        },
        Vec::new(),
    ));
    assert_eq!(
        fx.eval(RACK_KIND, RACK, "[1, 2, 3].all(x, x > 0)"),
        Err(EvalError::CostExceeded)
    );
    assert_eq!(
        fx.eval(RACK_KIND, RACK, "size(children(self, 'phys/device')) > 0"),
        Err(EvalError::CostExceeded)
    );
}

#[test]
fn a_string_result_has_at_most_64_kib() {
    let mut fx = Fixture::new();
    let mut rack = (**fx.snapshot.record(u(RACK)).unwrap()).clone();
    rack.values.insert(
        "phys/rack.notes".parse().unwrap(),
        json!("x".repeat(40 * 1024)),
    );
    fx.snapshot.insert(Arc::new(rack));
    assert!(fx.eval(RACK_KIND, RACK, "self.rack.notes + 'y'").is_ok());
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, "self.rack.notes + self.rack.notes"),
        Err(EvalError::Error(message)) if message.contains("64 KiB")
    ));
}

#[test]
fn a_lookup_that_misses_the_snapshot_is_an_error() {
    let fx = Fixture::new();
    assert!(matches!(
        fx.eval(DEVICE, D2, "size(edges(self, 'phys/cable')) == 0"),
        Err(EvalError::Error(message)) if message.contains("not in the snapshot")
    ));
    let mut fx = Fixture::new();
    fx.snapshot
        .mark_too_large(u(RACK), Relation::Children("phys/device".parse().unwrap()));
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, "size(children(self, 'phys/device'))"),
        Err(EvalError::Error(message)) if message.contains("more than 1000")
    ));
}

#[test]
fn an_aspect_rule_sees_the_kind_and_the_aspect() {
    let fx = Fixture::new();
    fx.yes(
        "phys/cooling",
        D1,
        "self.cooling.airflow == 'front-to-back' && self.device.name == 'd1'",
    );
}

#[test]
fn the_check_lists_fields_and_relations() {
    let fx = Fixture::new();
    let checked = fx
        .check(
            DEVICE,
            "ref(self, 'device.rack').rack.height > 10 && self.cooling.airflow == 'front-to-back'",
        )
        .unwrap();
    let fields: Vec<String> = checked.fields.iter().map(ToString::to_string).collect();
    assert_eq!(
        fields,
        [
            "phys/cooling.airflow",
            "phys/device.rack",
            "phys/rack.height"
        ]
    );
    assert_eq!(checked.relations.len(), 1);
    assert_eq!(
        checked.relations[0].relation,
        Relation::Ref("phys/device.rack".parse().unwrap())
    );
    assert!(!checked.impacts_all);
}

// Agents, typed relation records and the bounds of one evaluation.

#[test]
fn an_agent_cannot_name_a_sensitive_field_of_a_relation_record() {
    let fx = Fixture::new();
    for (on, source) in [
        (
            DEVICE,
            "ancestors(self).filter(a, a.kind == 'phys/rack').map(a, a.rack.notes)",
        ),
        (
            DEVICE,
            "ancestors(self).exists(a, a.rack.notes.startsWith('a n'))",
        ),
        (
            "phys/pool",
            "members(self).exists(m, m.device.secret != '')",
        ),
        (
            DEVICE,
            "groups(self).exists(g, has(g.pool.name)) && parent(self).rack.notes == ''",
        ),
    ] {
        fx.refused_as(on, Usage::Filter, true, source, "sensitive");
    }
    // The aspect other/pool has no word `device` in its team: the check
    // cannot see the fields, so an agent cannot read the alias.
    fx.refused_as(
        "other/pool",
        Usage::Filter,
        true,
        "members(self).exists(m, m.device.name == 'd1')",
        "an agent cannot read the alias device",
    );
    assert!(
        fx.check_as(
            "other/pool",
            Usage::Filter,
            false,
            "members(self).exists(m, m.device.name == 'd1')"
        )
        .is_ok()
    );
    assert!(
        fx.check_as(
            DEVICE,
            Usage::Filter,
            true,
            "ancestors(self).exists(a, a.rack.name == 'r1')"
        )
        .is_ok()
    );
}

#[test]
fn an_agent_never_sees_a_redacted_value() {
    let mut fx = Fixture::new();
    fx.describe();
    let Ok(Value::Map(rack)) = fx.eval_as(DEVICE, D1, Usage::Column, true, "parent(self).rack")
    else {
        panic!("not a map");
    };
    assert!(
        rack.contains_key("name") && !rack.contains_key("notes"),
        "{rack:?}"
    );
    let Ok(Value::Map(rack)) =
        fx.eval_as(DEVICE, D1, Usage::Column, true, "ancestors(self)[0].rack")
    else {
        panic!("not a map");
    };
    assert!(
        rack.contains_key("name") && !rack.contains_key("notes"),
        "{rack:?}"
    );
    assert_eq!(
        fx.eval_as(RACK_KIND, RACK, Usage::Filter, true, "'notes' in self.rack"),
        Ok(Value::Bool(false))
    );
    // A person reads the value.
    assert_eq!(
        fx.eval_as(
            RACK_KIND,
            RACK,
            Usage::Filter,
            false,
            "'notes' in self.rack"
        ),
        Ok(Value::Bool(true))
    );
}

#[test]
fn relation_records_of_any_kind_have_typed_values() {
    let mut fx = Fixture::new();
    for (on, thing, source) in [
        (
            "phys/pool",
            POOL,
            "members(self).all(m, m.device.weight > 1.0)",
        ),
        (
            "phys/pool",
            POOL,
            "members(self).all(m, m.device.installed < now)",
        ),
        (
            DEVICE,
            D1,
            "ancestors(self).exists(a, a.kind == 'phys/rack' && quantity(a.rack.power, 'kW') > 1.0)",
        ),
    ] {
        fx.yes(on, thing, source);
    }
    // The team of other/pool has no word `device`: the snapshot gives the
    // values their type.
    let source = "members(self).all(m, m.device.weight > 1.0 && m.device.installed < now)";
    assert!(matches!(
        fx.eval("other/pool", POOL, source),
        Err(EvalError::Error(_))
    ));
    fx.describe();
    fx.yes("other/pool", POOL, source);
}

#[test]
fn plus_bounds_the_strings_and_lists_that_it_builds() {
    let fx = Fixture::new();
    let stage = format!("map(a, {})", vec!["a"; 30].join(" + "));
    let strings = format!("size(['x'].{stage}.{stage}.{stage}.{stage}.{stage}[0]) > 0");
    let started = std::time::Instant::now();
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, &strings),
        Err(EvalError::Error(message)) if message.contains("64 KiB")
    ));
    let lists = format!("size([[1]].{stage}.{stage}.{stage}[0]) > 0");
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, &lists),
        Err(EvalError::Error(message)) if message.contains("10000 items")
    ));
    assert!(started.elapsed() < Duration::from_secs(2));
    // Small values work as before.
    fx.yes(RACK_KIND, RACK, "self.rack.name + '-' + 'x' == 'r1-x'");
    fx.yes(RACK_KIND, RACK, "[1] + [2] == [1, 2] && 1 + 2 == 3");
    fx.yes(
        RACK_KIND,
        RACK,
        "now + duration('1h') > now && duration('1h') + duration('1h') == duration('2h')",
    );
    fx.yes(
        RACK_KIND,
        RACK,
        "['a', 'b'].map(x, x + '!') == ['a!', 'b!']",
    );
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, "9223372036854775807 + 1 > 0"),
        Err(EvalError::Error(_))
    ));
}

#[test]
fn large_strings_charge_the_budget() {
    let mut fx = Fixture::with(CelRules::new(
        RuleLimits {
            max_runtime_cost: 100,
            ..RuleLimits::default()
        },
        Vec::new(),
    ));
    let mut rack = (**fx.snapshot.record(u(RACK)).unwrap()).clone();
    rack.values.insert(
        "phys/rack.notes".parse().unwrap(),
        json!("x".repeat(20 * 1024)),
    );
    fx.snapshot.insert(Arc::new(rack));
    for source in [
        "size(self.rack.notes + self.rack.notes) > 0",
        "size(upper(self.rack.notes)) > 0",
        "size(join([self.rack.notes, self.rack.notes], '')) > 0",
        "size(bytes(self.rack.notes)) > 0",
    ] {
        assert_eq!(
            fx.eval(RACK_KIND, RACK, source),
            Err(EvalError::CostExceeded),
            "{source}"
        );
    }
    fx.yes(
        RACK_KIND,
        RACK,
        "string(1) == '1' && string(b'ab') == 'ab' && bytes('ab') == b'ab'",
    );
    // split() counts the parts before it builds them.
    assert!(matches!(
        fx.eval(RACK_KIND, RACK, "size(split(self.rack.notes, '')) > 0"),
        Err(EvalError::Error(message)) if message.contains("more than 1000 items")
    ));
}

#[test]
fn window_rules_are_bounded() {
    let fx = Fixture::new();
    let window = |rule: &str, duration: &str| {
        format!("inWindow(now, {{'rrule': '{rule}', 'start': '00:00', 'duration': '{duration}'}})")
    };
    // A rule that never matches ends.
    let started = std::time::Instant::now();
    assert_eq!(
        fx.eval(
            RACK_KIND,
            RACK,
            &window("FREQ=SECONDLY;BYMONTH=2;BYMONTHDAY=30", "PT1H")
        ),
        Ok(Value::Bool(false))
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    // A very long window and a very long period give an error, not a panic.
    for (rule, duration, reason) in [
        ("FREQ=DAILY", "P99999999D", "at most 366 days"),
        ("FREQ=YEARLY;INTERVAL=2147483647", "PT1H", "too long"),
        ("FREQ=DAILY;BYSECOND=1", "PT1H", "no BYSECOND"),
        (
            "FREQ=YEARLY;BYHOUR=0,1,2,3,4,5,6,7,8,9,10,11;BYMINUTE=0,5,10,15,20,25,30,35,40,45,50,55",
            "PT1M",
            "start times",
        ),
    ] {
        assert!(
            matches!(
                fx.eval(RACK_KIND, RACK, &window(rule, duration)),
                Err(EvalError::Error(message)) if message.contains(reason)
            ),
            "{rule} {duration}"
        );
    }
}

#[test]
fn the_static_cost_counts_open_values_as_lists() {
    let fx = Fixture::new();
    fx.refused(
        DEVICE,
        "observed(self, 'device.hostname').value.all(a, observed(self, 'device.hostname').value.all(b, a == b))",
        "static cost",
    );
    fx.refused(
        RACK_KIND,
        "self.rack.tags.all(a, self.rack.tags.all(b, a == b))",
        "static cost",
    );
    let small = "params.min > 0 && [1, 2].all(a, [3, 4].all(b, a < b))";
    assert!(
        fx.check_as(RACK_KIND, Usage::Filter, false, small).is_ok(),
        "{small}"
    );
}

mod property {
    use super::*;
    use proptest::prelude::*;

    // The cases: `PROPTEST_CASES` or 256.
    proptest! {
        #![proptest_config(ProptestConfig::default())]

        /// The check never panics, and a refusal always has a position.
        #[test]
        fn the_check_never_panics(source in "[ -~]{0,48}") {
            let fx = Fixture::new();
            if let Err(error) = fx.check(RACK_KIND, &source) {
                prop_assert!(error.position.is_some());
            }
        }

        /// Integer arithmetic gives the result of Rust.
        #[test]
        fn arithmetic_matches(a in -1000i64..1000, b in 1i64..1000) {
            let fx = Fixture::new();
            let source = format!("({a} + {b}) * 2 - {a} % {b}");
            prop_assert_eq!(
                fx.eval(RACK_KIND, RACK, &source),
                Ok(Value::Int((a + b) * 2 - a % b))
            );
        }
    }
}
