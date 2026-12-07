//! The robustness of the rule language: known CEL traps, and expressions
//! from a grammar over random record values. Each check and each
//! evaluation ends without a panic and without a stack overflow, within the
//! cost and time limits, with a value or a typed error. The check refuses
//! what the evaluation cannot run. See `design/rules#cost-limits`.

mod cel_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bembel_rules::{CelError, CelRules, EvalError, EvalInput, RuleEngine, RuleLimits, Value};
use cel_support::*;
use serde_json::json;

/// The stack of a thread of the blocking pool, and of a test thread.
const STACK: usize = 2 * 1024 * 1024;

/// The time that one evaluation can take: the deadline of 50 ms, one step
/// that does not poll it, and a margin for a slow machine.
const MAX_EVAL: Duration = Duration::from_secs(2);

/// Parts of an evaluation error that show a gap of the check: the
/// evaluation found something that the check must refuse.
const NOT_CHECKED: &[&str] = &[
    "Undeclared reference",
    "unknown function",
    "has no evaluation",
    "not supported",
    "Unsupported function call",
    "InternalError",
    "Invalid argument count",
    "Missing argument",
];

/// What happened to one expression.
#[derive(Debug)]
enum Run {
    Refused(CelError),
    Done(Result<Value, EvalError>, Duration),
}

/// Checks and evaluates an expression for the rack on a thread with the
/// stack of the blocking pool. A stack overflow aborts the test process.
fn run(fx: &Fixture, source: &str) -> Run {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(scope, || {
                let checked = match fx.check(RACK_KIND, source) {
                    Ok(checked) => checked,
                    Err(error) => return Run::Refused(error),
                };
                let this = fx.snapshot.record(u(RACK)).unwrap().clone();
                let input = EvalInput {
                    this: &this,
                    now: now(),
                    ctx: &fx.ctx,
                    params: None,
                    snapshot: &fx.snapshot,
                };
                let started = Instant::now();
                let result = fx.rules.eval(&checked, &input);
                Run::Done(result, started.elapsed())
            })
            .unwrap()
            .join()
            .unwrap_or_else(|_| panic!("{source}: the check or the evaluation panicked"))
    })
}

/// The longest list and the longest string of a value.
fn sizes(value: &Value) -> (usize, usize) {
    let longest = |a: (usize, usize), b: (usize, usize)| (a.0.max(b.0), a.1.max(b.1));
    match value {
        Value::String(text) => (0, text.len()),
        Value::Bytes(bytes) => (0, bytes.len()),
        Value::List(items) => items.iter().map(sizes).fold((items.len(), 0), longest),
        Value::Map(map) => map.values().map(sizes).fold((map.len(), 0), longest),
        _ => (0, 0),
    }
}

/// Checks the outcome of an expression: a refusal with a position, or an
/// evaluation within the limits that gives a value or a typed error.
fn bounded(fx: &Fixture, source: &str) -> Result<Run, String> {
    let outcome = run(fx, source);
    match &outcome {
        Run::Refused(error) => {
            if error.position.is_none() || error.reason.is_empty() {
                return Err(format!("{source}: a refusal without a position: {error:?}"));
            }
        }
        Run::Done(result, took) => {
            if *took > MAX_EVAL {
                return Err(format!("{source}: the evaluation took {took:?}"));
            }
            match result {
                Ok(value) => {
                    let (list, text) = sizes(value);
                    if list > 10_000 || text > 64 * 1024 {
                        return Err(format!("{source}: a list of {list}, a text of {text}"));
                    }
                }
                Err(EvalError::CostExceeded) => {}
                Err(EvalError::Error(message)) => {
                    if message.is_empty() {
                        return Err(format!("{source}: an error without a message"));
                    }
                    if let Some(gap) = NOT_CHECKED.iter().find(|gap| message.contains(*gap)) {
                        return Err(format!("{source}: the check let pass {gap:?}: {message}"));
                    }
                }
            }
        }
    }
    Ok(outcome)
}

/// A fixture whose rack has notes of 60 KiB and one more byte.
fn long_notes(limits: RuleLimits) -> Fixture {
    let mut fx = Fixture::with(CelRules::new(limits, vec![twice()]));
    let mut rack = (**fx.snapshot.record(u(RACK)).unwrap()).clone();
    rack.values.insert(
        "phys/rack.notes".parse().unwrap(),
        json!(format!("{}b", "a".repeat(60 * 1024))),
    );
    fx.snapshot.insert(Arc::new(rack));
    fx
}

fn refused(fx: &Fixture, source: &str, reason: &str) {
    match bounded(fx, source).unwrap() {
        Run::Refused(error) => assert!(error.reason.contains(reason), "{source}: {error:?}"),
        other => panic!("{source}: {other:?}"),
    }
}

fn failed(fx: &Fixture, source: &str, reason: &str) {
    match bounded(fx, source).unwrap() {
        Run::Done(Err(EvalError::Error(message)), _) => {
            assert!(message.contains(reason), "{source}: {message}");
        }
        other => panic!("{source}: {other:?}"),
    }
}

fn exceeded(fx: &Fixture, source: &str) {
    match bounded(fx, source).unwrap() {
        Run::Done(Err(EvalError::CostExceeded), _) => {}
        other => panic!("{source}: {other:?}"),
    }
}

fn gives(fx: &Fixture, source: &str, expected: Value) {
    match bounded(fx, source).unwrap() {
        Run::Done(Ok(value), _) => assert_eq!(value, expected, "{source}"),
        other => panic!("{source}: {other:?}"),
    }
}

/// Limits whose deadline does not end the evaluations of a test that is
/// about other limits.
fn slow() -> RuleLimits {
    RuleLimits {
        eval_timeout: Duration::from_secs(5),
        ..RuleLimits::default()
    }
}

// Known traps.

#[test]
fn deep_nesting_ends_with_a_refusal() {
    let fx = Fixture::new();
    let deep = |open: &str, middle: &str, close: &str, n: usize| {
        format!("{}{middle}{}", open.repeat(n), close.repeat(n))
    };
    // Parentheses: the parser stops at its recursion limit.
    gives(&fx, &deep("(", "1", ")", 90), Value::Int(1));
    for n in [100, 2000] {
        refused(&fx, &deep("(", "1", ")", n), "nests too deep");
    }
    // Each level that the evaluation recurses counts.
    for (open, middle, close) in [
        ("[", "1", "]"),
        ("{'a': ", "1", "}"),
        ("-(", "1", ")"),
        ("int(", "1", ")"),
        ("lower(", "'a'", ")"),
        ("string(", "1", ")"),
        ("twice(", "1", ")"),
        ("(1 + ", "1", ")"),
        ("('a' + ", "'a'", ")"),
    ] {
        for n in [33, 600] {
            let source = deep(open, middle, close, n);
            if source.len() <= 4096 {
                refused(&fx, &source, "nests");
            }
        }
        assert!(matches!(
            bounded(&fx, &deep(open, middle, close, 12)),
            Ok(Run::Done(Ok(_), _))
        ));
    }
    // Long chains of operators and of selections.
    refused(&fx, &format!("1{}", " + 1".repeat(1000)), "nests");
    refused(&fx, &format!("self{}", ".rack".repeat(800)), "nests");
    gives(&fx, &format!("{}true", "!".repeat(4000)), Value::Bool(true));
    gives(&fx, &format!("{}1", "-".repeat(4000)), Value::Int(1));
    // `||` and `&&` chains balance.
    gives(
        &fx,
        &format!("false{}", " || false".repeat(400)),
        Value::Bool(false),
    );
}

#[test]
fn string_and_list_growth_ends_at_the_limits() {
    let fx = Fixture::with(CelRules::new(slow(), Vec::new()));
    let stage = format!("map(a, {})", ["a"; 8].join(" + "));
    let chain = |start: &str, n: usize| format!("{start}{}", format!(".{stage}").repeat(n));
    // Strings: 8 times longer in each stage.
    failed(&fx, &format!("size({}[0])", chain("['xy']", 6)), "64 KiB");
    failed(
        &fx,
        &format!("size(join({}, ''))", chain("['xy', 'xy']", 5)),
        "64 KiB",
    );
    // Lists: the items of `+`.
    failed(
        &fx,
        &format!("size({}[0])", chain("[[1]]", 6)),
        "10000 items",
    );
    // A list of lists of one list: each copy charges its items.
    let ints = (0..100).map(|i| i.to_string()).collect::<Vec<_>>();
    let wide = format!(
        "[[{}]].map(a, {})[0]",
        ints.join(", "),
        ["a"; 10].join(" + ")
    );
    let square = format!("[{wide}].map(g, g.map(x, g))[0]");
    let cube = format!("[{square}].map(m, m.map(y, m))[0]");
    exceeded(&fx, &format!("size({square}) > 0"));
    exceeded(&fx, &format!("size({cube}) > 0"));
    exceeded(&fx, &format!("{cube} == {cube}"));
    // A list or a map literal charges for each item that it copies.
    let tight = Fixture::with(CelRules::new(
        RuleLimits {
            max_runtime_cost: 10_000,
            ..slow()
        },
        Vec::new(),
    ));
    let refs = |n: usize| vec!["w"; n].join(", ");
    let entries = |n: usize| {
        (0..n)
            .map(|i| format!("'{i}': w"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let list = |n: usize| format!("[{wide}].map(w, size([{}]))[0]", refs(n));
    let map = |n: usize| format!("[{wide}].map(w, size({{{}}}))[0]", entries(n));
    gives(&tight, &list(10), Value::Int(10));
    gives(&tight, &map(10), Value::Int(10));
    exceeded(&tight, &list(100));
    exceeded(&tight, &map(100));
    // `split` counts its parts before it builds them.
    failed(
        &fx,
        &format!("size(split({}[0], ''))", chain("['xy']", 4)),
        "more than 1000 items",
    );
    // Smaller values work.
    gives(
        &fx,
        &format!("size({}[0])", chain("['x']", 3)),
        Value::Int(512),
    );
    gives(&fx, &format!("size({wide})"), Value::Int(1000));
    let small = "[[1, 2, 3]].map(g, g.map(x, g))[0]";
    gives(&fx, &format!("size({small}[2])"), Value::Int(3));
}

#[test]
fn a_result_of_more_than_64_kib_is_an_error() {
    let mut fx = Fixture::with(CelRules::new(slow(), Vec::new()));
    let mut rack = (**fx.snapshot.record(u(RACK)).unwrap()).clone();
    rack.values.insert(
        "phys/rack.notes".parse().unwrap(),
        json!("x".repeat(64 * 1024 + 1)),
    );
    fx.snapshot.insert(Arc::new(rack));
    // A string, a bytes value and a value inside a map or a list.
    for source in [
        "self.rack.notes",
        "bytes(self.rack.notes)",
        "{(now == now): bytes(self.rack.notes)}",
        "[bytes(self.rack.notes)]",
    ] {
        failed(&fx, source, "64 KiB");
    }
    gives(
        &fx,
        "size(bytes(self.rack.notes))",
        Value::Int(64 * 1024 + 1),
    );
}

#[test]
fn integer_arithmetic_overflows_to_an_error() {
    let fx = Fixture::new();
    for source in [
        "9223372036854775807 + 1",
        "-9223372036854775807 - 2",
        "(-9223372036854775807 - 1) / -1",
        "(-9223372036854775807 - 1) % -1",
        "-(-9223372036854775807 - 1)",
        "4611686018427387904 * 2",
        "18446744073709551615u + 1u",
        "0u - 1u",
        "18446744073709551615u * 2u",
        "1 / 0",
        "1 % 0",
        "1u / 0u",
        "int(1e19)",
        "int(-1e19)",
        "int(1.0 / 0.0)",
        "int(0.0 / 0.0)",
        "uint(-1)",
        "uint(1e30)",
        "int(18446744073709551615u)",
        "int('99999999999999999999')",
        "uint('-1')",
        "sum([9223372036854775807, 1])",
        "sum([18446744073709551615u, 1u])",
        "twice(9223372036854775807)",
        "(size(self.rack.tags) + 1) * 9223372036854775807",
    ] {
        match bounded(&fx, source).unwrap() {
            Run::Done(Err(EvalError::Error(_)), _) => {}
            other => panic!("{source}: {other:?}"),
        }
    }
    refused(&fx, "99999999999999999999 > 0", "does not parse");
    gives(&fx, "-9223372036854775807 - 1", Value::Int(i64::MIN));
    gives(&fx, "1e308 * 10.0 > 1e308", Value::Bool(true));
}

#[test]
fn time_arithmetic_overflows_to_an_error() {
    let fx = Fixture::new();
    for source in [
        "timestamp('9999-12-31T23:59:59Z') + duration('1s')",
        "timestamp('0001-01-01T00:00:00Z') - duration('1s')",
        "now + duration('876000000h')",
        "duration('100000000000h')",
        "duration('9223372036854775807s')",
        "timestamp('2026-02-30T00:00:00Z')",
        "timestamp('bad')",
        "duration('bad')",
    ] {
        match bounded(&fx, source).unwrap() {
            Run::Done(Err(EvalError::Error(_)), _) => {}
            other => panic!("{source}: {other:?}"),
        }
    }
    for source in [
        "timestamp('9999-12-31T23:59:59Z') - timestamp('0001-01-01T00:00:00Z') + duration('876000h')",
        "nextWindow(timestamp('9999-12-31T23:59:59Z'), self.rack.maint)",
        "inWindow(timestamp('0001-01-01T00:00:00Z'), self.rack.maint)",
    ] {
        match bounded(&fx, source).unwrap() {
            Run::Done(Ok(_) | Err(EvalError::Error(_)), _) => {}
            other => panic!("{source}: {other:?}"),
        }
    }
}

#[test]
fn regular_expressions_are_bounded() {
    let fx = long_notes(slow());
    // A pattern that compiles to more than 10 MiB: the check refuses a
    // literal, the evaluation a built pattern.
    for pattern in [r"\w{300}b", r"(\w{50}){20}b", r"\w{1000}c"] {
        refused(
            &fx,
            &format!("self.rack.notes.matches(r'{pattern}')"),
            "more than 10 MiB",
        );
        failed(
            &fx,
            &format!("matches(self.rack.notes, trim(r'{pattern}'))"),
            "more than 10 MiB",
        );
    }
    // Common Unicode patterns compile, as a literal and as a built one.
    for (pattern, name_matches) in [
        (r"^\w{1,64}$", true),
        (r"^[\w.-]{1,63}$", true),
        (r"^(\w+\s?){1,50}$", true),
        (r"^\p{Lu}[\p{L} ]{1,200}$", false),
    ] {
        gives(
            &fx,
            &format!("self.rack.name.matches(r'{pattern}')"),
            Value::Bool(name_matches),
        );
        gives(
            &fx,
            &format!("matches(self.rack.name, trim(r'{pattern}'))"),
            Value::Bool(name_matches),
        );
    }
    // The error of a bad pattern does not repeat the pattern.
    failed(
        &fx,
        "matches(self.rack.notes, trim('(secret'))",
        "not a valid regular expression",
    );
    match bounded(&fx, "self.rack.notes.matches(trim('(secret'))").unwrap() {
        Run::Done(Err(EvalError::Error(message)), _) => {
            assert!(!message.contains("secret"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // Backtracking traps take linear time.
    for pattern in ["(a+)+$", "(a|aa)+$", "(a*)*c", "(a{10}){10}c"] {
        gives(
            &fx,
            &format!("self.rack.notes.matches(trim('{pattern}'))"),
            Value::Bool(false),
        );
    }
    // The steps of one match grow with the length of the text times the
    // width of the pattern. A wide pattern on a long text exceeds the
    // budget before the match.
    for pattern in ["((a{10}){10}){10}c", "a{3000}c"] {
        exceeded(&fx, &format!("self.rack.notes.matches(trim('{pattern}'))"));
    }
    let mut wide = Fixture::new();
    let mut rack = (**wide.snapshot.record(u(RACK)).unwrap()).clone();
    rack.values
        .insert("phys/rack.name".parse().unwrap(), json!("x".repeat(3858)));
    wide.snapshot.insert(Arc::new(rack));
    exceeded(
        &wide,
        "matches(join(['', ''], self.rack.name + self.rack.name), \
         self.rack.name + 'front-to-back')",
    );
    // A pattern in a loop compiles once; each match charges the budget
    // for the length of the text.
    let small = long_notes(RuleLimits {
        max_runtime_cost: 5_000,
        ..slow()
    });
    let items = ["1"; 10].join(", ");
    exceeded(
        &small,
        &format!("[{items}].all(i, self.rack.notes.matches(trim('^a+b$')))"),
    );
    gives(
        &small,
        "[1, 2].all(i, self.rack.notes.matches(trim('^a+b$')))",
        Value::Bool(true),
    );
    // The deadline ends a chain of matches without a comprehension.
    let chain = vec!["self.rack.notes.matches(trim('((a{10}){10}){10}c'))"; 60].join(" || ");
    let fast = long_notes(RuleLimits::default());
    match bounded(&fast, &chain).unwrap() {
        Run::Done(Err(EvalError::CostExceeded), took) => {
            assert!(took < Duration::from_secs(1), "{took:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn conversions_take_the_types_of_cel() {
    let fx = Fixture::new();
    for source in [
        "bytes(1)",
        "bytes(true)",
        "int(true)",
        "int(b'1')",
        "uint(now)",
        "double(duration('1s'))",
        "timestamp(1.5)",
        "duration(1)",
        "string(null)",
        "string([1])",
        "string({'a': 1})",
    ] {
        refused(&fx, source, "takes");
    }
    for source in [
        "string(1) + string(1u) + string(1.5) + string(true) + string(b'x')",
        "string(now) + string(duration('1s'))",
        "int(1u) + int(1.5) + int('1')",
        "int(now) > 0 && int(timestamp('2026-01-01T00:00:00Z')) == 1767225600",
        "uint(1) + uint(1.5) + uint('1')",
        "double(1) + double(1u) + double('1.5')",
        "bytes('x') + bytes(b'x')",
        "timestamp('2026-01-01T00:00:00Z') < timestamp(0) + duration('1h') + duration(duration('1s'))",
    ] {
        match bounded(&fx, source).unwrap() {
            Run::Done(Ok(_), _) => {}
            other => panic!("{source}: {other:?}"),
        }
    }
}

// Expressions from a grammar.

mod grammar {
    use super::*;
    use proptest::prelude::*;
    use proptest::strategy::BoxedStrategy;

    /// The cases: `PROPTEST_CASES` or 64. The nightly tier sets 10 000.
    fn cases() -> u32 {
        std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(64)
    }

    type S = BoxedStrategy<String>;

    /// The expressions of each type up to one depth.
    #[derive(Clone)]
    struct Level {
        bool: S,
        int: S,
        uint: S,
        double: S,
        string: S,
        bytes: S,
        ints: S,
        strings: S,
        time: S,
        duration: S,
    }

    /// A CEL string literal of a text.
    fn quote(text: &str) -> String {
        let mut out = String::from("'");
        for c in text.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                '\n' => out.push_str("\\n"),
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('\'');
        out
    }

    fn text() -> S {
        prop_oneof![
            4 => "[a-z]{0,4}",
            2 => "\\PC{0,8}",
            1 => Just("front-to-back".to_owned()),
            1 => (0usize..3).prop_map(|n| " a ".repeat(n)),
        ]
        .boxed()
    }

    fn int_literal() -> S {
        prop_oneof![
            4 => -10i64..10,
            1 => any::<i64>(),
            1 => prop_oneof![Just(i64::MAX), Just(i64::MIN + 1), Just(1 << 62)],
        ]
        .prop_map(|n| {
            if n < 0 {
                format!("({n})")
            } else {
                n.to_string()
            }
        })
        .boxed()
    }

    fn pick(items: &'static [&'static str]) -> S {
        proptest::sample::select(items)
            .prop_map(str::to_owned)
            .boxed()
    }

    fn binary(a: &S, op: &S, b: &S) -> S {
        (a.clone(), op.clone(), b.clone())
            .prop_map(|(a, o, b)| format!("({a} {o} {b})"))
            .boxed()
    }

    fn call(name: &'static str, a: &S) -> S {
        a.clone().prop_map(move |a| format!("{name}({a})")).boxed()
    }

    /// `k` times `open`, the expression, `k` times `close`.
    fn nested(open: &'static str, a: &S, close: &'static str) -> S {
        (1usize..40, a.clone())
            .prop_map(move |(k, a)| format!("{}{a}{}", open.repeat(k), close.repeat(k)))
            .boxed()
    }

    fn leaves() -> Level {
        Level {
            bool: pick(&[
                "true",
                "false",
                "self.sketch",
                "has(self.rack.height)",
                "has(self.rack.notes)",
                "estimate(self, 'rack.height')",
                "inWindow(now, self.rack.maint)",
                "self.rack.airflow == 'front-to-back'",
                "passes(self, 'phys/ready')",
            ]),
            int: prop_oneof![
                3 => int_literal(),
                1 => pick(&["self.rack.height", "size(self.rack.tags)", "size(self.rack.name)"]),
            ]
            .boxed(),
            uint: prop_oneof![0u64..10, any::<u64>()]
                .prop_map(|n| format!("{n}u"))
                .boxed(),
            double: prop_oneof![
                (-1e3f64..1e3).prop_map(|d| format!("{d:?}")),
                pick(&[
                    "1e308",
                    "-0.0",
                    "(0.0 / 0.0)",
                    "quantity(self.rack.power, 'W')"
                ]),
            ]
            .boxed(),
            string: prop_oneof![
                3 => text().prop_map(|t| quote(&t)),
                2 => pick(&[
                    "self.rack.name",
                    "self.rack.notes",
                    "self.id",
                    "self.kind",
                    "ctx.space",
                    "self.rack.airflow",
                ]),
            ]
            .boxed(),
            bytes: prop_oneof![
                text().prop_map(|t| format!("b{}", quote(&t))),
                Just("bytes(self.rack.name)".to_owned()),
            ]
            .boxed(),
            ints: prop_oneof![
                prop::collection::vec(-5i64..5, 0..4).prop_map(|v| format!("{v:?}")),
                Just(format!("{:?}", (0..100).collect::<Vec<_>>())),
            ]
            .boxed(),
            strings: prop_oneof![
                prop::collection::vec(text(), 0..4).prop_map(|v| {
                    let items: Vec<String> = v.iter().map(|t| quote(t)).collect();
                    format!("[{}]", items.join(", "))
                }),
                pick(&[
                    "self.rack.tags",
                    "self.estimates",
                    "children(self, 'phys/device').map(d, d.device.name)",
                ]),
            ]
            .boxed(),
            time: pick(&[
                "now",
                "timestamp('2026-01-01T00:00:00Z')",
                "timestamp('9999-12-31T23:59:59Z')",
                "timestamp('0001-01-01T00:00:00Z')",
            ]),
            duration: pick(&[
                "duration('1h')",
                "duration('-1s')",
                "duration('87600000h')",
                "duration('1.5s')",
                "duration('0s')",
            ]),
        }
    }

    fn bools(p: &Level) -> S {
        let (b, i, s, li, ls) = (&p.bool, &p.int, &p.string, &p.ints, &p.strings);
        let cmp = pick(&["==", "!=", "<", "<=", ">", ">="]);
        let patterns = pick(&[
            "'^[a-z0-9-]+$'",
            "r'(a+)+$'",
            r"r'\w{10}c'",
            r"r'\w{100}\w{100}b'",
            "'(a|aa)+$'",
            "r'((a{10}){10}){10}c'",
            "'['",
            "'.{200}c'",
        ]);
        prop_oneof![
            2 => b.clone(),
            1 => binary(i, &cmp, i),
            1 => binary(s, &cmp, s),
            1 => binary(&p.double, &cmp, &p.double),
            1 => binary(&p.time, &cmp, &p.time),
            1 => binary(&p.duration, &cmp, &p.duration),
            1 => binary(b, &pick(&["&&", "||"]), b),
            1 => b.clone().prop_map(|a| format!("!{a}")),
            1 => (s.clone(), pick(&["contains", "startsWith", "endsWith"]), s.clone())
                .prop_map(|(a, f, c)| format!("{a}.{f}({c})")),
            1 => (s.clone(), patterns).prop_map(|(a, r)| format!("{a}.matches({r})")),
            1 => (s.clone(), s.clone()).prop_map(|(a, r)| format!("matches({a}, {r})")),
            1 => (li.clone(), i.clone()).prop_map(|(l, n)| format!("{l}.all(x, x > {n})")),
            1 => (li.clone(), i.clone()).prop_map(|(l, n)| format!("{l}.exists(x, x == {n})")),
            1 => (li.clone(), i.clone())
                .prop_map(|(l, n)| format!("{l}.exists_one(x, x % 2 == {n})")),
            1 => (ls.clone(), s.clone())
                .prop_map(|(l, n)| format!("{l}.exists(x, x.startsWith({n}))")),
            1 => (li.clone(), li.clone())
                .prop_map(|(l, m)| format!("{l}.all(x, {m}.exists(y, x == y))")),
            1 => (li.clone(), li.clone(), li.clone())
                .prop_map(|(l, m, n)| format!("{l}.all(x, {m}.all(y, {n}.all(z, x == y)))")),
            1 => (i.clone(), li.clone()).prop_map(|(n, l)| format!("({n} in {l})")),
            1 => (s.clone(), ls.clone()).prop_map(|(n, l)| format!("({n} in {l})")),
            1 => (li.clone(), li.clone()).prop_map(|(l, m)| format!("({l} == {m})")),
            1 => s.clone().prop_map(|n| {
                format!("children(self, 'phys/device').exists(c, c.device.name == {n})")
            }),
            1 => p.time.clone().prop_map(|n| format!("inWindow({n}, self.rack.maint)")),
            1 => nested("!(", b, ")"),
        ]
        .boxed()
    }

    fn ints(p: &Level) -> S {
        let (i, li, s) = (&p.int, &p.ints, &p.string);
        let arith = pick(&["+", "-", "*", "/", "%"]);
        prop_oneof![
            3 => i.clone(),
            2 => binary(i, &arith, i),
            1 => i.clone().prop_map(|a| format!("-{a}")),
            1 => (p.bool.clone(), i.clone(), i.clone())
                .prop_map(|(c, a, e)| format!("({c} ? {a} : {e})")),
            1 => call("int", &p.double),
            1 => call("int", &p.uint),
            1 => call("int", s),
            1 => (li.clone(), i.clone()).prop_map(|(l, n)| format!("{l}[{n}]")),
            1 => call("sum", li),
            1 => call("size", s),
            1 => call("size", li),
            1 => call("size", &p.strings),
            1 => call("size", &p.bytes),
            1 => (li.clone(), li.clone()).prop_map(|(l, m)| format!("size({l}.map(x, {m}))")),
            1 => (i.clone(), i.clone()).prop_map(|(a, c)| format!("max({a}, {c})")),
            1 => call("twice", i),
            1 => nested("-(", i, ")"),
            1 => nested("[", i, "][0]"),
        ]
        .boxed()
    }

    fn strings(p: &Level) -> S {
        let (s, ls) = (&p.string, &p.strings);
        prop_oneof![
            3 => s.clone(),
            2 => binary(s, &Just("+".to_owned()).boxed(), s),
            1 => (pick(&["lower", "upper", "trim"]), s.clone())
                .prop_map(|(f, a)| format!("{f}({a})")),
            1 => (ls.clone(), s.clone()).prop_map(|(l, a)| format!("join({l}, {a})")),
            1 => call("string", &p.int),
            1 => call("string", &p.double),
            1 => call("string", &p.time),
            1 => call("string", &p.duration),
            1 => call("string", &p.bytes),
            1 => (ls.clone(), p.int.clone()).prop_map(|(l, n)| format!("{l}[{n}]")),
            1 => (p.bool.clone(), s.clone(), s.clone())
                .prop_map(|(c, a, e)| format!("({c} ? {a} : {e})")),
            1 => nested("lower(", s, ")"),
        ]
        .boxed()
    }

    /// One level deeper: each production takes expressions of `p`.
    fn deeper(p: &Level) -> Level {
        let (i, u, d, s) = (&p.int, &p.uint, &p.double, &p.string);
        let (y, li, ls, t, du) = (&p.bytes, &p.ints, &p.strings, &p.time, &p.duration);
        let arith = pick(&["+", "-", "*", "/", "%"]);
        let plus = Just("+".to_owned()).boxed();
        let minus = Just("-".to_owned()).boxed();
        Level {
            bool: bools(p),
            int: ints(p),
            uint: prop_oneof![
                3 => u.clone(),
                2 => binary(u, &arith, u),
                1 => call("uint", i),
                1 => call("uint", d),
            ]
            .boxed(),
            double: prop_oneof![
                3 => d.clone(),
                2 => binary(d, &pick(&["+", "-", "*", "/"]), d),
                1 => call("double", i),
                1 => call("double", s),
                1 => s.clone().prop_map(|a| format!("quantity({{'value': 1.5, 'unit': 'kW'}}, {a})")),
            ]
            .boxed(),
            string: strings(p),
            bytes: prop_oneof![
                2 => y.clone(),
                1 => binary(y, &plus, y),
                1 => call("bytes", s),
            ]
            .boxed(),
            ints: prop_oneof![
                3 => li.clone(),
                2 => binary(li, &plus, li),
                1 => prop::collection::vec(i.clone(), 0..4)
                    .prop_map(|v| format!("[{}]", v.join(", "))),
                1 => (li.clone(), arith, i.clone())
                    .prop_map(|(l, o, n)| format!("{l}.map(x, x {o} {n})")),
                1 => (li.clone(), i.clone()).prop_map(|(l, n)| format!("{l}.filter(x, x > {n})")),
                1 => li.clone().prop_map(|l| format!("{l}.map(x, x + x + x + x + x + x + x + x)")),
                1 => (li.clone(), li.clone())
                    .prop_map(|(l, m)| format!("{l}.map(x, size({m}.map(y, x * y)))")),
                1 => ls.clone().prop_map(|l| format!("{l}.map(x, size(x))")),
            ]
            .boxed(),
            strings: prop_oneof![
                3 => ls.clone(),
                2 => binary(ls, &plus, ls),
                1 => (s.clone(), s.clone()).prop_map(|(a, c)| format!("split({a}, {c})")),
                1 => prop::collection::vec(s.clone(), 0..4)
                    .prop_map(|v| format!("[{}]", v.join(", "))),
                1 => (ls.clone(), s.clone()).prop_map(|(l, a)| format!("{l}.map(x, x + {a})")),
                1 => ls.clone().prop_map(|l| format!("{l}.map(x, x + x + x + x + x + x + x + x)")),
                1 => (ls.clone(), s.clone()).prop_map(|(l, a)| format!("{l}.filter(x, x != {a})")),
                1 => li.clone().prop_map(|l| format!("{l}.map(x, string(x))")),
            ]
            .boxed(),
            time: prop_oneof![
                2 => t.clone(),
                1 => binary(t, &plus, du),
                1 => binary(t, &minus, du),
                1 => call("timestamp", s),
            ]
            .boxed(),
            duration: prop_oneof![
                2 => du.clone(),
                1 => binary(du, &plus, du),
                1 => binary(t, &minus, t),
                1 => call("duration", s),
            ]
            .boxed(),
        }
    }

    fn grammar(depth: usize) -> Level {
        (0..depth).fold(leaves(), |level, _| deeper(&level))
    }

    /// An expression of a known type.
    fn typed() -> S {
        let g = grammar(4);
        prop_oneof![
            4 => g.bool,
            1 => g.int,
            1 => g.uint,
            1 => g.double,
            1 => g.string,
            1 => g.bytes,
            1 => g.ints,
            1 => g.strings,
            1 => g.time,
            1 => g.duration,
        ]
        .boxed()
    }

    /// An expression of any type: parts of the grammar, joined without
    /// regard to types, and names that the check does not know.
    fn mixed() -> S {
        let g = grammar(2);
        let part = prop_oneof![
            g.bool,
            g.int,
            g.uint,
            g.double,
            g.string,
            g.bytes,
            g.ints,
            g.strings,
            g.time,
            g.duration,
            pick(&[
                "null",
                "{'a': 1}",
                "[]",
                "{}",
                "self",
                "self.rack",
                "ctx",
                "x",
                "params",
                "optional.none()",
                "math.greatest(1, 2)",
                "type(1)",
                "dyn(1)",
                "self.rack.nothing",
                "ref(self, 'rack.site')",
                "parent(self)",
                "ancestors(self)",
                "children(self, 'phys/device')",
                "backrefs(self, 'device.rack')",
                "members(self)",
                "groups(self)",
                "find('phys/rack', 'rack.serial', 'SN-1')",
                "observed(self, 'rack.name')",
                "self.rack.power",
                "self.rack.maint",
            ]),
        ]
        .boxed();
        let op = pick(&[
            "+", "-", "*", "/", "%", "==", "!=", "<", ">=", "&&", "||", "in",
        ]);
        let function = pick(&[
            "size",
            "string",
            "int",
            "uint",
            "double",
            "bytes",
            "timestamp",
            "duration",
            "lower",
            "upper",
            "trim",
            "sum",
            "max",
            "min",
            "has",
            "ref",
            "parent",
            "ancestors",
            "children",
            "split",
            "join",
            "quantity",
            "inWindow",
            "nextWindow",
            "twice",
            "matches",
            "contains",
            "nothing",
            "type",
        ]);
        let method = pick(&[
            "size",
            "contains",
            "startsWith",
            "endsWith",
            "matches",
            "all",
            "exists",
            "map",
            "filter",
            "exists_one",
            "lower",
            "nothing",
            "getHours",
        ]);
        prop_oneof![
            (part.clone(), op, part.clone()).prop_map(|(a, o, c)| format!("{a} {o} {c}")),
            (function.clone(), part.clone()).prop_map(|(f, a)| format!("{f}({a})")),
            (function, part.clone(), part.clone()).prop_map(|(f, a, c)| format!("{f}({a}, {c})")),
            (part.clone(), method.clone(), part.clone())
                .prop_map(|(a, m, c)| format!("{a}.{m}({c})")),
            (part.clone(), method, part.clone()).prop_map(|(a, m, c)| format!("{a}.{m}(x, {c})")),
            (part.clone(), part.clone()).prop_map(|(a, c)| format!("{a}[{c}]")),
            (part.clone(), part.clone()).prop_map(|(a, c)| format!("{{{a}: {c}}}")),
            (part.clone(), part.clone(), part).prop_map(|(a, c, e)| format!("{a} ? {c} : {e}")),
        ]
        .boxed()
    }

    /// The values of a rack, random where a rule can read them. Some
    /// fields are absent.
    fn rack() -> impl Strategy<Value = serde_json::Value> {
        let name = prop_oneof![
            4 => "\\PC{0,12}",
            1 => (1usize..70_000).prop_map(|n| "x".repeat(n)),
        ];
        let height = prop_oneof![-5i64..50, any::<i64>()];
        let power = (
            pick(&["12.5", "1e308", "-0", "abc", "0.000001"]),
            pick(&["kW", "W", "MW", "furlong"]),
        );
        let maint = (
            pick(&[
                "FREQ=WEEKLY;BYDAY=MO",
                "FREQ=DAILY",
                "FREQ=SECONDLY",
                "FREQ=MINUTELY;BYMINUTE=0,1,2,3",
                "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30",
                "garbage",
                "",
            ]),
            pick(&["10:00", "25:00", "x", "00:00"]),
            pick(&["PT4H", "P400D", "PT0S", "bad", "P1D"]),
        );
        let tags = prop::collection::vec("\\PC{0,6}", 0..20);
        let airflow = pick(&["front-to-back", "back-to-front", "sideways"]);
        let absent = any::<[bool; 4]>();
        (name, height, power, maint, tags, airflow, absent).prop_map(
            |(name, height, power, maint, tags, airflow, absent)| {
                let mut values = json!({
                    "phys/rack.name": name.clone(),
                    "phys/rack.site": id("site", SITE).to_string(),
                    "phys/rack.height": height,
                    "phys/rack.power": {"value": power.0, "unit": power.1},
                    "phys/rack.serial": "SN-1",
                    "phys/rack.maint": {"rrule": maint.0, "start": maint.1, "duration": maint.2},
                    "phys/rack.tags": tags,
                    "phys/rack.notes": name,
                    "phys/rack.airflow": airflow,
                });
                let map = values.as_object_mut().unwrap();
                let fields = [
                    "phys/rack.height",
                    "phys/rack.notes",
                    "phys/rack.maint",
                    "phys/rack.power",
                ];
                for (gone, field) in absent.iter().zip(fields) {
                    if *gone {
                        map.remove(field);
                    }
                }
                values
            },
        )
    }

    /// A fixture whose rack has the values.
    fn with_rack(values: &serde_json::Value) -> Fixture {
        let mut fx = Fixture::new();
        let mut rack = (**fx.snapshot.record(u(RACK)).unwrap()).clone();
        rack.values = values
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.parse().unwrap(), v.clone()))
            .collect();
        fx.snapshot.insert(Arc::new(rack));
        fx
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: cases(), ..ProptestConfig::default() })]

        /// An expression of the grammar ends within the limits, and the
        /// check refuses what the evaluation cannot run.
        #[test]
        fn typed_expressions_end_within_the_limits(source in typed(), values in rack()) {
            let fx = with_rack(&values);
            let outcome = bounded(&fx, &source).map_err(TestCaseError::fail)?;
            // The check knows each type here, so no call fails as an
            // overload that does not exist.
            if let Run::Done(Err(EvalError::Error(message)), _) = &outcome {
                prop_assert!(
                    !message.contains("no matching overload"),
                    "{}: {}", source, message
                );
            }
        }

        /// A mix of any parts ends within the limits too.
        #[test]
        fn mixed_expressions_end_within_the_limits(source in mixed(), values in rack()) {
            let fx = with_rack(&values);
            bounded(&fx, &source).map_err(TestCaseError::fail)?;
        }
    }
}
