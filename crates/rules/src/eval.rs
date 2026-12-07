//! The evaluation of a checked program over a snapshot.
//!
//! The `cel` crate takes only `'static` functions. One bridge function
//! serves all Bembel and pack functions: it puts its name and arguments in a
//! thread-local mailbox and asks the variable resolver of the evaluation for
//! a hidden variable. The resolver borrows the snapshot, charges the budget
//! and calls the function.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bembel_core::id::{FieldPath, Ulid, WordRef};
use bembel_core::record::{ObservedValue, Record};
use bembel_core::time::{SignedDuration, Timestamp};
use bembel_core::units;
use cel::common::ast::{CallExpr, EntryExpr, Expr, IdedExpr, operators};
use cel::common::value::{CowVal, Val};
use cel::context::VariableResolver;
use cel::extractors::Arguments;
use cel::{Context, Deadline, ExecutionError, FunctionContext, RuntimeOptions, Value as Cel};

use crate::builtin::Builtin;
use crate::checker::MAX_TREE_HOPS;
use crate::convert;
use crate::env::RuleLimits;
use crate::function::FunctionDef;
use crate::program::Program;
use crate::snapshot::Relation;
use crate::value::{EvalError, EvalInput, Value};
use crate::window::Window;

/// The hidden variable that the bridge function asks for.
const CALL: &str = "\0call";
/// The budget units of one function call.
const CALL_COST: u64 = 10;
/// A string result has at most this many bytes.
pub(crate) const MAX_STRING: usize = 64 * 1024;
/// A list result of `split` has at most this many items.
const MAX_SPLIT: usize = 1000;
/// A list that `+` builds has at most this many items.
pub(crate) const MAX_LIST: usize = 10_000;
/// A string or bytes value that the evaluation builds charges 1 unit for
/// each this many bytes.
const BYTES_PER_UNIT: usize = 64;
/// A list that `+` builds charges 1 unit for each this many items.
const ITEMS_PER_UNIT: usize = 8;
/// The function that the check puts in place of each `+` of the source.
/// It bounds and charges the strings and lists that `+` builds.
pub(crate) const ADD: &str = "@add";
/// The function that the check puts around the argument of `string()` and
/// `bytes()`, and around each item of a list and each value of a map that
/// the source builds. It charges the budget for the copy of the value.
const METER: &str = "@meter";
/// The function that the check puts in place of each `matches()`. It
/// compiles the pattern with the limits of [`regex`].
const MATCHES: &str = "@matches";
/// A regular expression compiles to at most this many bytes, the default
/// of the `regex` crate. Common Unicode patterns such as `^\w{1,64}$` need
/// more than 1 MiB. The width of a pattern and the deadline bound the cost
/// of a match; see [`Pattern`].
pub(crate) const MAX_REGEX: usize = 10 * 1024 * 1024;
/// A pattern that compiles to at most this many bytes takes 1 unit of the
/// [`PatternCache`], a larger one [`HEAVY_UNITS`].
const LIGHT_REGEX: usize = 1024 * 1024;
/// The units of a pattern that compiles to more than [`LIGHT_REGEX`] bytes.
const HEAVY_UNITS: usize = 8;
/// The units that the [`PatternCache`] holds: at most 64 light patterns or
/// 8 heavy ones, so about 80 MiB of compiled patterns.
pub(crate) const CACHE_UNITS: usize = 64;

/// A compiled pattern of `matches()` and its width: the number of
/// characters and classes that it can match at the same time, with each
/// repetition counted out. One match does at most about `width` steps for
/// each byte of the text, also in the lazy DFA, which builds its states as
/// it goes.
pub(crate) struct Pattern {
    regex: regex::Regex,
    width: u64,
    /// The units of the pattern in the [`PatternCache`].
    units: usize,
}

/// The error of a pattern that does not parse. The text of a syntax error
/// repeats the pattern, which can hold a sensitive value.
const BAD_PATTERN: &str = "the pattern is not a valid regular expression";

/// Compiles a regular expression of `matches()` with the size limit. A
/// first try with the limit of a light pattern gives the units of the
/// pattern in the [`PatternCache`].
pub(crate) fn regex(pattern: &str) -> Result<Pattern, String> {
    let hir = regex_syntax::Parser::new()
        .parse(pattern)
        .map_err(|_| BAD_PATTERN.to_owned())?;
    let build = |limit| regex::RegexBuilder::new(pattern).size_limit(limit).build();
    let fault = |error| match error {
        regex::Error::CompiledTooBig(_) => format!(
            "the regular expression compiles to more than {} MiB",
            MAX_REGEX / (1024 * 1024)
        ),
        _ => BAD_PATTERN.to_owned(),
    };
    let (regex, units) = match build(LIGHT_REGEX) {
        Ok(regex) => (regex, 1),
        Err(regex::Error::CompiledTooBig(_)) => (build(MAX_REGEX).map_err(fault)?, HEAVY_UNITS),
        Err(error) => return Err(fault(error)),
    };
    Ok(Pattern {
        regex,
        width: width(&hir).max(1),
        units,
    })
}

/// The compiled patterns of `matches()`, by pattern text, for all
/// evaluations of a [`Runtime`]. A pattern compiles once, not once for
/// each evaluation. The cache holds at most [`CACHE_UNITS`] units. A new
/// pattern drops the least recently used patterns until it fits.
#[derive(Default)]
pub(crate) struct PatternCache {
    state: Mutex<CacheState>,
}

#[derive(Default)]
struct CacheState {
    /// The compiled pattern and the tick of its last use, by pattern text.
    entries: HashMap<String, (Arc<Pattern>, u64)>,
    units: usize,
    tick: u64,
    /// The count of compiles, for the tests.
    #[cfg(test)]
    compiles: u64,
}

impl PatternCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The compiled pattern: from the cache, else compiled now and kept.
    /// The compile runs outside the lock. A pattern that does not compile
    /// stays out of the cache.
    pub(crate) fn get(&self, pattern: &str) -> Result<Arc<Pattern>, String> {
        {
            let mut state = self.lock();
            state.tick += 1;
            let tick = state.tick;
            if let Some((compiled, used)) = state.entries.get_mut(pattern) {
                *used = tick;
                return Ok(compiled.clone());
            }
        }
        let compiled = Arc::new(regex(pattern)?);
        let mut state = self.lock();
        #[cfg(test)]
        {
            state.compiles += 1;
        }
        state.insert(pattern, compiled.clone());
        Ok(compiled)
    }

    /// The count of compiles since the start.
    #[cfg(test)]
    pub(crate) fn compiles(&self) -> u64 {
        self.lock().compiles
    }

    /// The count of patterns and their units in the cache.
    #[cfg(test)]
    fn size(&self) -> (usize, usize) {
        let state = self.lock();
        (state.entries.len(), state.units)
    }
}

impl CacheState {
    fn insert(&mut self, pattern: &str, compiled: Arc<Pattern>) {
        // Two evaluations can compile the same pattern at the same time.
        if let Some((old, _)) = self.entries.remove(pattern) {
            self.units -= old.units;
        }
        while self.units + compiled.units > CACHE_UNITS {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(text, _)| text.clone());
            let Some((old, _)) = oldest.and_then(|text| self.entries.remove(&text)) else {
                break;
            };
            self.units -= old.units;
        }
        self.tick += 1;
        self.units += compiled.units;
        self.entries
            .insert(pattern.to_owned(), (compiled, self.tick));
    }
}

/// The width of a pattern; see [`Pattern`].
fn width(hir: &regex_syntax::hir::Hir) -> u64 {
    use regex_syntax::hir::HirKind;
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => 0,
        HirKind::Literal(literal) => literal.0.len() as u64,
        HirKind::Class(_) => 1,
        HirKind::Repetition(repetition) => {
            let times = repetition.max.unwrap_or(repetition.min).max(1);
            width(&repetition.sub).saturating_mul(u64::from(times))
        }
        HirKind::Capture(capture) => width(&capture.sub),
        HirKind::Concat(items) | HirKind::Alternation(items) => {
            items.iter().map(width).fold(0, u64::saturating_add)
        }
    }
}

/// Wraps an expression in a call of [`METER`].
fn metered(expr: &mut IdedExpr) {
    if matches!(expr.expr, Expr::Literal(_)) {
        return;
    }
    let inner = std::mem::take(expr);
    *expr = IdedExpr {
        id: inner.id,
        expr: Expr::Call(CallExpr {
            func_name: METER.to_owned(),
            target: None,
            args: vec![inner],
        }),
    };
}

/// Puts [`ADD`] in place of each `+` of the source, [`MATCHES`] in place of
/// each `matches()`, and [`METER`] around the argument of each `string()`
/// and `bytes()` and around each item that a list or a map copies. The `+`
/// of the macro steps stays: it appends to the accumulator `@result`, which
/// the comprehension and the iteration limit bound. The item that it
/// appends is in a list, and thus metered.
pub(crate) fn meter(expr: &mut IdedExpr) {
    match &mut expr.expr {
        Expr::Call(call) => {
            let of_macro = matches!(
                call.args.first().map(|a| &a.expr),
                Some(Expr::Ident(name)) if name.starts_with('@')
            );
            if call.func_name == operators::ADD && call.target.is_none() && !of_macro {
                call.func_name = ADD.to_owned();
            }
            if call.func_name == "matches" {
                if let Some(target) = call.target.take() {
                    call.args.insert(0, *target);
                }
                call.func_name = MATCHES.to_owned();
            }
            let copies = matches!(call.func_name.as_str(), "string" | "bytes");
            if copies && call.target.is_none() && call.args.len() == 1 {
                metered(&mut call.args[0]);
            }
            if let Some(target) = &mut call.target {
                meter(target);
            }
            call.args.iter_mut().for_each(meter);
        }
        Expr::Comprehension(c) => {
            for part in [
                &mut c.iter_range,
                &mut c.accu_init,
                &mut c.loop_cond,
                &mut c.loop_step,
                &mut c.result,
            ] {
                meter(part);
            }
        }
        Expr::List(list) => {
            for element in &mut list.elements {
                meter(element);
                metered(element);
            }
        }
        Expr::Map(map) => {
            for entry in &mut map.entries {
                if let EntryExpr::MapEntry(entry) = &mut entry.expr {
                    meter(&mut entry.key);
                    meter(&mut entry.value);
                    metered(&mut entry.value);
                }
            }
        }
        Expr::Select(select) => meter(&mut select.operand),
        Expr::Unspecified | Expr::Ident(_) | Expr::Literal(_) | Expr::Struct(_) => {}
    }
}

enum Mail {
    Call { name: String, args: Arc<Vec<Cel>> },
    Failed(Failure),
}

enum Failure {
    Error(String),
    Cost,
}

type Outcome<T> = Result<T, Failure>;

fn fail<T>(message: impl Into<String>) -> Outcome<T> {
    Err(Failure::Error(message.into()))
}

thread_local! {
    static MAILBOX: RefCell<Option<Mail>> = const { RefCell::new(None) };
}

fn post(mail: Mail) {
    MAILBOX.with(|m| *m.borrow_mut() = Some(mail));
}

fn take() -> Option<Mail> {
    MAILBOX.with(|m| m.borrow_mut().take())
}

/// The function that the context calls for each Bembel and pack function.
fn bridge(ftx: &FunctionContext, Arguments(args): Arguments) -> Result<Cel, ExecutionError> {
    post(Mail::Call {
        name: ftx.name.to_owned(),
        args,
    });
    let answer = ftx.ptx.get_variable(CALL);
    let name = match ftx.name {
        ADD => "_+_",
        METER => "string",
        MATCHES => "matches",
        other => other,
    };
    match answer {
        Some(value) => Cel::try_from(value.as_ref()),
        None => match take() {
            Some(Mail::Failed(Failure::Cost)) => Err(ExecutionError::Interrupted),
            Some(Mail::Failed(Failure::Error(message))) => {
                Err(ExecutionError::function_error(name, message))
            }
            _ => Err(ExecutionError::function_error(
                name,
                "the function has no evaluation",
            )),
        },
    }
}

/// The CEL environment with the iteration limit, and the compiled
/// patterns of `matches()`.
pub(crate) struct Runtime {
    env: Arc<cel::Env>,
    limits: RuleLimits,
    pub(crate) patterns: PatternCache,
}

impl Runtime {
    pub(crate) fn new(limits: RuleLimits) -> Self {
        let mut env = cel::Env::stdlib().with_optional_support(false);
        env.set_options(RuntimeOptions::default().with_max_iterations(limits.max_runtime_cost));
        Self {
            env: Arc::new(env),
            limits,
            patterns: PatternCache::default(),
        }
    }

    pub(crate) fn env(&self) -> &cel::Env {
        &self.env
    }

    pub(crate) fn eval(
        &self,
        pack: &[FunctionDef],
        program: &Program,
        input: &EvalInput<'_>,
    ) -> Result<Value, EvalError> {
        let deadline = Instant::now() + self.limits.eval_timeout;
        let state = State {
            program,
            input,
            pack,
            spent: AtomicU64::new(0),
            limit: self.limits.max_runtime_cost,
            deadline,
            records: Mutex::new(HashMap::new()),
            regexes: Mutex::new(HashMap::new()),
            patterns: &self.patterns,
        };
        let interrupt = Deadline::at(deadline);
        let mut ctx = Context::with_env(self.env.clone());
        let names = Builtin::ALL
            .iter()
            .map(|b| b.name())
            .chain(pack.iter().map(|f| f.name))
            .chain([ADD, METER, MATCHES]);
        for name in names {
            ctx.add_function(name, bridge)
                .map_err(|e| EvalError::Error(e.to_string()))?;
        }
        for (name, function) in [
            (
                "max",
                cel::functions::max as fn(Arguments) -> cel::ResolveResult,
            ),
            ("min", cel::functions::min),
        ] {
            ctx.add_function(name, function)
                .map_err(|e| EvalError::Error(e.to_string()))?;
        }
        ctx.add_variable_from_value("self", state.record(input.this));
        ctx.add_variable_from_value("now", convert::timestamp(input.now));
        ctx.add_variable_from_value(
            "ctx",
            convert::map([
                (
                    "space".to_owned(),
                    convert::string(input.ctx.space.to_string()),
                ),
                (
                    "branch".to_owned(),
                    convert::string(input.ctx.branch.clone()),
                ),
                (
                    "change_set".to_owned(),
                    input
                        .ctx
                        .change_set
                        .clone()
                        .map_or(Cel::Null, convert::string),
                ),
            ]),
        );
        if let Some(params) = input.params {
            ctx.add_variable_from_value(
                "params",
                convert::map(
                    params
                        .iter()
                        .map(|(k, v)| (k.clone(), convert::to_cel(v, program, input.snapshot))),
                ),
            );
        }
        ctx.set_variable_resolver(&state);
        ctx.set_interrupt(&interrupt);
        take();
        let result = ctx.resolve(&program.expr);
        take();
        let value = match result {
            Ok(value) => value,
            Err(ExecutionError::Interrupted | ExecutionError::IterationBudgetExceeded { .. }) => {
                return Err(EvalError::CostExceeded);
            }
            Err(error) => return Err(EvalError::Error(error.to_string())),
        };
        let value =
            convert::to_value(&value, input.snapshot, input.this).map_err(EvalError::Error)?;
        if convert::longest_string(&value) > MAX_STRING {
            return Err(EvalError::Error(
                "a string or bytes result has more than 64 KiB".into(),
            ));
        }
        Ok(value)
    }
}

/// The state of one evaluation.
struct State<'a> {
    program: &'a Program,
    input: &'a EvalInput<'a>,
    pack: &'a [FunctionDef],
    spent: AtomicU64,
    limit: u64,
    deadline: Instant,
    /// The CEL values of the records, by thing.
    records: Mutex<HashMap<Ulid, Cel>>,
    /// The patterns of `matches()` that this evaluation used, by pattern.
    /// The first use of a pattern in an evaluation charges the budget.
    regexes: Mutex<HashMap<String, Arc<Pattern>>>,
    patterns: &'a PatternCache,
}

impl VariableResolver for State<'_> {
    fn resolve<'b>(&'b self, variable: &str) -> Option<CowVal<'b, 'b>> {
        if variable != CALL {
            return None;
        }
        let Some(Mail::Call { name, args }) = take() else {
            return None;
        };
        let answer = self.call(&name, &args).and_then(|value| {
            Box::<dyn Val>::try_from(value).map_err(|e| Failure::Error(e.to_string()))
        });
        match answer {
            Ok(value) => Some(CowVal::Owned(value)),
            Err(failure) => {
                post(Mail::Failed(failure));
                None
            }
        }
    }
}

fn type_name(value: &Cel) -> &'static str {
    match value {
        Cel::List(_) => "a list",
        Cel::Map(_) => "a map",
        Cel::Function(..) => "a function",
        Cel::Int(_) => "an int",
        Cel::UInt(_) => "a uint",
        Cel::Float(_) => "a double",
        Cel::String(_) => "a string",
        Cel::Bytes(_) => "bytes",
        Cel::Bool(_) => "a bool",
        Cel::Duration(_) => "a duration",
        Cel::Timestamp(_) => "a timestamp",
        Cel::Opaque(_) => "an opaque value",
        Cel::Struct(_) => "a message",
        Cel::Null => "null",
    }
}

impl<'a> State<'a> {
    fn charge(&self, units: u64) -> Outcome<()> {
        let spent = self
            .spent
            .fetch_add(units, Ordering::Relaxed)
            .saturating_add(units);
        if spent > self.limit || Instant::now() >= self.deadline {
            return Err(Failure::Cost);
        }
        Ok(())
    }

    fn lookup(&self, thing: Ulid) -> Option<&'a Arc<Record>> {
        if thing == self.input.this.id.ulid {
            return Some(self.input.this);
        }
        self.input.snapshot.record(thing)
    }

    /// The CEL value of a record, built once for each evaluation.
    fn record(&self, record: &Arc<Record>) -> Cel {
        let thing = record.id.ulid;
        let mut cache = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache
            .entry(thing)
            .or_insert_with(|| {
                convert::record(
                    record,
                    self.program,
                    thing == self.input.this.id.ulid,
                    self.input.snapshot,
                )
            })
            .clone()
    }

    fn records(&self, records: &[&Arc<Record>]) -> Cel {
        convert::list(records.iter().map(|r| self.record(r)).collect())
    }

    fn record_arg(&self, builtin: Builtin, value: &Cel) -> Outcome<&'a Arc<Record>> {
        let Some(thing) = convert::thing_of(value) else {
            return fail(format!(
                "{}() takes a record, not {}",
                builtin.name(),
                type_name(value)
            ));
        };
        match self.lookup(thing) {
            Some(record) => Ok(record),
            None => fail(format!("the record {thing} is not in the snapshot")),
        }
    }

    fn text<'v>(&self, name: &str, value: &'v Cel) -> Outcome<&'v str> {
        match value {
            Cel::String(text) => Ok(text.as_str()),
            other => fail(format!("{name}() takes a string, not {}", type_name(other))),
        }
    }

    fn path(&self, builtin: Builtin, record: Option<&Record>, text: &str) -> Outcome<FieldPath> {
        let path = match record {
            Some(record) => self.program.resolve_path(&record.kind, text),
            None => self.program.resolve_free_path(text),
        };
        match path {
            Some(path) => Ok(path),
            None => fail(format!("{}(): unknown field {text:?}", builtin.name())),
        }
    }

    fn word(&self, builtin: Builtin, text: &str) -> Outcome<WordRef> {
        text.parse()
            .or_else(|_| fail(format!("{}(): {text:?} is not a word name", builtin.name())))
    }

    /// The records of a relation of a record, from the snapshot.
    fn related(
        &self,
        builtin: Builtin,
        from: &Record,
        relation: &Relation,
    ) -> Outcome<Vec<&'a Arc<Record>>> {
        let snapshot = self.input.snapshot;
        let thing = from.id.ulid;
        if snapshot.is_too_large(thing, relation) {
            return fail(format!(
                "{}() of {} has more than {} records",
                builtin.name(),
                from.id,
                builtin.max_size()
            ));
        }
        let Some(things) = snapshot.related(thing, relation) else {
            return fail(format!(
                "{}() of {} is not in the snapshot",
                builtin.name(),
                from.id
            ));
        };
        self.charge(things.len() as u64)?;
        things
            .iter()
            .map(|t| match self.lookup(*t) {
                Some(record) => Ok(record),
                None => fail(format!("the record {t} is not in the snapshot")),
            })
            .collect()
    }

    fn one(&self, records: &[&Arc<Record>]) -> Cel {
        records.first().map_or(Cel::Null, |r| self.record(r))
    }

    /// Charges the budget for the copy of a value: 1 unit for each
    /// [`ITEMS_PER_UNIT`] items of its lists and maps, nested items too,
    /// and 1 unit for each [`BYTES_PER_UNIT`] bytes of its strings and
    /// bytes. The count stops at the limit, so that it ends soon.
    fn charge_copy(&self, values: &[&Cel]) -> Outcome<()> {
        let left = self
            .limit
            .saturating_sub(self.spent.load(Ordering::Relaxed))
            .saturating_add(1);
        let (mut items, mut bytes) = (0u64, 0u64);
        let mut stack: Vec<&Cel> = values.to_vec();
        while let Some(value) = stack.pop() {
            match value {
                Cel::List(list) => {
                    items += list.len() as u64;
                    stack.extend(list.iter());
                }
                Cel::Map(map) => {
                    items += map.map.len() as u64;
                    stack.extend(map.map.values());
                }
                Cel::String(text) => bytes += text.len() as u64,
                Cel::Bytes(data) => bytes += data.len() as u64,
                _ => {}
            }
            let units = items / ITEMS_PER_UNIT as u64 + bytes / BYTES_PER_UNIT as u64;
            if units > left {
                return self.charge(units);
            }
        }
        self.charge(items / ITEMS_PER_UNIT as u64 + bytes / BYTES_PER_UNIT as u64)
    }

    /// `matches()`: the pattern compiles with the limits of [`regex`]; the
    /// [`PatternCache`] keeps it for the next evaluations. It charges the
    /// budget by the length of a pattern at its first use in the
    /// evaluation, also when the cache holds it, and by the length of the
    /// text times the width of the pattern.
    fn matches(&self, args: &[Cel]) -> Outcome<Cel> {
        let [Cel::String(text), Cel::String(pattern)] = args else {
            return fail("matches() takes a string and a pattern");
        };
        self.charge(CALL_COST)?;
        let cached = self
            .regexes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(pattern.as_str())
            .cloned();
        let compiled = match cached {
            Some(compiled) => compiled,
            None => {
                self.charge_bytes(pattern.len())?;
                let compiled = self.patterns.get(pattern).map_err(Failure::Error)?;
                self.regexes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(pattern.to_string(), compiled.clone());
                compiled
            }
        };
        // A wide pattern costs more for each byte of the text.
        let steps = (text.len() as u64).saturating_mul(compiled.width);
        self.charge(steps / BYTES_PER_UNIT as u64)?;
        Ok(Cel::Bool(compiled.regex.is_match(text)))
    }

    /// `+` of the source: a string, bytes or list result has a maximum
    /// size and charges the budget by its size.
    fn add(&self, args: &[Cel]) -> Outcome<Cel> {
        let [a, b] = args else {
            return fail("+ takes 2 arguments");
        };
        let units = match (a, b) {
            (Cel::String(x), Cel::String(y)) => {
                let len = x.len() + y.len();
                if len > MAX_STRING {
                    return fail("a string has more than 64 KiB");
                }
                len / BYTES_PER_UNIT
            }
            (Cel::Bytes(x), Cel::Bytes(y)) => {
                let len = x.len() + y.len();
                if len > MAX_STRING {
                    return fail("a bytes value has more than 64 KiB");
                }
                self.charge_bytes(len)?;
                // The `+` of the values of the `cel` crate has no bytes.
                return Ok(Cel::Bytes(Arc::new([x.as_slice(), y.as_slice()].concat())));
            }
            (Cel::List(x), Cel::List(y)) => {
                let len = x.len() + y.len();
                if len > MAX_LIST {
                    return fail(format!("a list has more than {MAX_LIST} items"));
                }
                // The result copies the items, nested items too.
                self.charge_copy(&[a, b])?;
                0
            }
            _ => 0,
        };
        self.charge(units as u64)?;
        (a.clone() + b.clone()).map_err(|e| Failure::Error(e.to_string()))
    }

    /// Charges the budget for a string that a function builds.
    fn charge_bytes(&self, len: usize) -> Outcome<()> {
        self.charge((len / BYTES_PER_UNIT) as u64)
    }

    fn call(&self, name: &str, args: &[Cel]) -> Outcome<Cel> {
        match (name, args) {
            (ADD, _) => return self.add(args),
            (METER, [value]) => {
                self.charge_copy(&[value])?;
                return Ok(value.clone());
            }
            (MATCHES, _) => return self.matches(args),
            _ => {}
        }
        self.charge(CALL_COST)?;
        if let Some(builtin) = Builtin::of(name) {
            if args.len() != builtin.args() {
                return fail(format!("{name}() takes {} arguments", builtin.args()));
            }
            return self.builtin(builtin, args);
        }
        let Some(function) = self.pack.iter().find(|f| f.name == name) else {
            return fail(format!("unknown function {name}()"));
        };
        let snapshot = self.input.snapshot;
        let values = args
            .iter()
            .map(|a| convert::to_value(a, snapshot, self.input.this))
            .collect::<Result<Vec<_>, _>>()
            .map_err(Failure::Error)?;
        let result = (function.call)(&values, snapshot).map_err(Failure::Error)?;
        self.charge(convert::record_count(&result))?;
        Ok(convert::to_cel(&result, self.program, snapshot))
    }

    fn builtin(&self, builtin: Builtin, args: &[Cel]) -> Outcome<Cel> {
        let name = builtin.name();
        match builtin {
            Builtin::Ref => {
                let record = self.record_arg(builtin, &args[0])?;
                let path = self.path(builtin, Some(record), self.text(name, &args[1])?)?;
                let relation = Relation::Ref(path.clone());
                if self
                    .input
                    .snapshot
                    .related(record.id.ulid, &relation)
                    .is_some()
                {
                    let found = self.related(builtin, record, &relation)?;
                    return Ok(self.one(&found));
                }
                let Some(value) = record.values.get(&path) else {
                    return Ok(Cel::Null);
                };
                let target = value
                    .as_str()
                    .and_then(|t| t.parse::<bembel_core::id::ThingId>().ok());
                let Some(target) = target else {
                    return fail(format!("{path} is not a ref field"));
                };
                self.charge(1)?;
                match self.lookup(target.ulid) {
                    Some(found) => Ok(self.record(found)),
                    None => fail(format!("the record {target} is not in the snapshot")),
                }
            }
            Builtin::Parent => {
                let record = self.record_arg(builtin, &args[0])?;
                let found = self.related(builtin, record, &Relation::Parent)?;
                Ok(self.one(&found))
            }
            Builtin::Ancestors => {
                let mut record = self.record_arg(builtin, &args[0])?;
                let mut chain: Vec<&Arc<Record>> = Vec::new();
                for _ in 0..MAX_TREE_HOPS {
                    let found = self.related(builtin, record, &Relation::Parent)?;
                    let Some(parent) = found.first() else {
                        break;
                    };
                    if chain.iter().any(|r| r.id.ulid == parent.id.ulid) {
                        return fail("ancestors(): the tree has a cycle");
                    }
                    chain.push(parent);
                    record = parent;
                }
                Ok(self.records(&chain))
            }
            Builtin::Children | Builtin::Edges => {
                let record = self.record_arg(builtin, &args[0])?;
                let kind = self.word(builtin, self.text(name, &args[1])?)?;
                let relation = if builtin == Builtin::Children {
                    Relation::Children(kind)
                } else {
                    Relation::Edges(kind)
                };
                let found = self.related(builtin, record, &relation)?;
                Ok(self.records(&found))
            }
            Builtin::Backrefs => {
                let record = self.record_arg(builtin, &args[0])?;
                let path = self.path(builtin, None, self.text(name, &args[1])?)?;
                let found = self.related(builtin, record, &Relation::Backrefs(path))?;
                Ok(self.records(&found))
            }
            Builtin::Peer => {
                let edge = self.record_arg(builtin, &args[0])?;
                let end = self.record_arg(builtin, &args[1])?;
                let ends = self.related(builtin, edge, &Relation::Ends)?;
                if !ends.iter().any(|r| r.id.ulid == end.id.ulid) {
                    return fail(format!("peer(): {} is not an end of {}", end.id, edge.id));
                }
                let other = ends
                    .iter()
                    .find(|r| r.id.ulid != end.id.ulid)
                    .copied()
                    .unwrap_or(end);
                Ok(self.record(other))
            }
            Builtin::Members | Builtin::Groups => {
                let record = self.record_arg(builtin, &args[0])?;
                let relation = if builtin == Builtin::Members {
                    Relation::Members
                } else {
                    Relation::Groups
                };
                let found = self.related(builtin, record, &relation)?;
                Ok(self.records(&found))
            }
            Builtin::Find => {
                let kind = self.word(builtin, self.text(name, &args[0])?)?;
                let path = self
                    .program
                    .resolve_path(&kind.name, self.text(name, &args[1])?);
                let Some(path) = path else {
                    return fail("find(): unknown field");
                };
                let value = match &args[2] {
                    Cel::String(text) => text.to_string(),
                    other => {
                        let value = convert::to_value(other, self.input.snapshot, self.input.this)
                            .map_err(Failure::Error)?;
                        bembel_core::value::canonical_text(&value.to_json())
                    }
                };
                let Some(things) = self.input.snapshot.find(&kind, &path, &value) else {
                    return fail(format!(
                        "find() of {kind} {path} {value:?} is not in the snapshot"
                    ));
                };
                if things.len() as u64 > builtin.max_size() {
                    return fail(format!(
                        "find() has more than {} records",
                        builtin.max_size()
                    ));
                }
                self.charge(things.len() as u64)?;
                let found = things
                    .iter()
                    .map(|t| match self.lookup(*t) {
                        Some(record) => Ok(record),
                        None => fail(format!("the record {t} is not in the snapshot")),
                    })
                    .collect::<Outcome<Vec<_>>>()?;
                Ok(self.records(&found))
            }
            Builtin::Observed => {
                let record = self.record_arg(builtin, &args[0])?;
                let path = self.path(builtin, Some(record), self.text(name, &args[1])?)?;
                Ok(match self.effective(record, &path) {
                    Some(observed) => convert::map([
                        ("value".to_owned(), self.field(&path, &observed.value)),
                        (
                            "source".to_owned(),
                            convert::string(observed.source.clone()),
                        ),
                        ("as_of".to_owned(), convert::timestamp(observed.as_of)),
                    ]),
                    None => Cel::Null,
                })
            }
            Builtin::Drift => {
                let record = self.record_arg(builtin, &args[0])?;
                let path = self.path(builtin, Some(record), self.text(name, &args[1])?)?;
                let intended = record
                    .values
                    .get(&path)
                    .filter(|_| !self.program.hides(&path, self.input.snapshot));
                let observed = self.effective(record, &path);
                Ok(Cel::Bool(match (intended, observed) {
                    (Some(intended), Some(observed)) => {
                        self.field(&path, intended) != self.field(&path, &observed.value)
                    }
                    _ => false,
                }))
            }
            Builtin::Estimate => {
                let record = self.record_arg(builtin, &args[0])?;
                let path = self.path(builtin, Some(record), self.text(name, &args[1])?)?;
                Ok(Cel::Bool(record.estimates.contains(&path)))
            }
            Builtin::Passes => {
                let record = self.record_arg(builtin, &args[0])?;
                let profile = self.word(builtin, self.text(name, &args[1])?)?;
                match self.input.snapshot.passes(record.id.ulid, &profile) {
                    Some(passes) => Ok(Cel::Bool(passes)),
                    None => fail(format!(
                        "passes() of {} and {profile} is not in the snapshot",
                        record.id
                    )),
                }
            }
            Builtin::Quantity => {
                let unit = self.text(name, &args[1])?;
                let (Some(Cel::Float(value)), Some(Cel::String(from))) = (
                    convert::member(&args[0], "value"),
                    convert::member(&args[0], "unit"),
                ) else {
                    return fail(format!(
                        "quantity() takes a quantity, not {}",
                        type_name(&args[0])
                    ));
                };
                match units::convert(*value, from, unit) {
                    Some(converted) => Ok(Cel::Float(converted)),
                    None => fail(format!("quantity(): cannot convert {from} to {unit}")),
                }
            }
            Builtin::Sum => sum(&args[0]),
            Builtin::Lower | Builtin::Upper | Builtin::Trim => {
                let text = self.text(name, &args[0])?;
                self.charge_bytes(text.len())?;
                let changed = match builtin {
                    Builtin::Lower => text.to_lowercase(),
                    Builtin::Upper => text.to_uppercase(),
                    _ => text.trim().to_owned(),
                };
                if changed.len() > MAX_STRING {
                    return fail(format!("{name}() gives a string of more than 64 KiB"));
                }
                Ok(convert::string(changed))
            }
            Builtin::Split => {
                let text = self.text(name, &args[0])?;
                let separator = self.text(name, &args[1])?;
                // Count the parts before they take memory.
                let count = if separator.is_empty() {
                    text.chars().take(MAX_SPLIT + 1).count()
                } else {
                    text.matches(separator).take(MAX_SPLIT).count() + 1
                };
                if count > MAX_SPLIT {
                    return fail(format!("split() gives more than {MAX_SPLIT} items"));
                }
                self.charge_bytes(text.len())?;
                self.charge(count as u64)?;
                let parts: Vec<Cel> = if separator.is_empty() {
                    text.chars()
                        .map(|c| convert::string(c.to_string()))
                        .collect()
                } else {
                    text.split(separator).map(convert::string).collect()
                };
                Ok(convert::list(parts))
            }
            Builtin::Join => {
                let Cel::List(items) = &args[0] else {
                    return fail(format!("join() takes a list, not {}", type_name(&args[0])));
                };
                let separator = self.text(name, &args[1])?;
                let parts = items
                    .iter()
                    .map(|item| self.text(name, item))
                    .collect::<Outcome<Vec<_>>>()?;
                // Measure the result before it takes memory.
                let len = parts.iter().map(|p| p.len()).sum::<usize>()
                    + separator.len() * parts.len().saturating_sub(1);
                if len > MAX_STRING {
                    return fail("join() gives a string of more than 64 KiB");
                }
                self.charge_bytes(len)?;
                Ok(convert::string(parts.join(separator)))
            }
            Builtin::InWindow | Builtin::NextWindow => {
                let Cel::Timestamp(time) = &args[0] else {
                    return fail(format!(
                        "{name}() takes a timestamp, not {}",
                        type_name(&args[0])
                    ));
                };
                let window = window(&args[1])?;
                // The methods of a CEL time need no name of its crate.
                let nanos = SignedDuration::from_nanos(i64::from(time.timestamp_subsec_nanos()));
                let Some(time) = Timestamp::from_second(time.timestamp()).map(|t| t + nanos) else {
                    return fail(format!(
                        "{name}() takes a timestamp inside the Bembel range"
                    ));
                };
                if builtin == Builtin::InWindow {
                    window.contains(time).map(Cel::Bool).map_err(Failure::Error)
                } else {
                    Ok(window
                        .next(time)
                        .map_err(Failure::Error)?
                        .map_or(Cel::Null, convert::timestamp))
                }
            }
        }
    }

    fn field(&self, path: &FieldPath, json: &serde_json::Value) -> Cel {
        convert::field_value(json, self.program.field_type(path, self.input.snapshot))
    }

    /// The effective observed value of a field: the first fresh value of an
    /// allowed source, in the priority order of the sources. An expression
    /// of an agent sees none of a redacted field.
    fn effective(&self, record: &'a Record, path: &FieldPath) -> Option<&'a ObservedValue> {
        if self.program.hides(path, self.input.snapshot) {
            return None;
        }
        let info = self.program.fields.get(path);
        record.observed.get(path)?.iter().find(|observed| {
            info.is_none_or(|info| {
                (info.sources.is_empty() || info.sources.contains(&observed.source))
                    && observed.as_of >= self.input.now - info.max_age
            })
        })
    }
}

fn window(value: &Cel) -> Outcome<Window> {
    let Cel::Map(map) = value else {
        return fail(format!("a window is a map, not {}", type_name(value)));
    };
    let mut members = BTreeMap::new();
    for (key, item) in map.map.iter() {
        if let (cel::objects::Key::String(key), Cel::String(item)) = (key, item) {
            members.insert(key.to_string(), item.to_string());
        }
    }
    Window::parse(&members).map_err(Failure::Error)
}

fn sum(value: &Cel) -> Outcome<Cel> {
    let Cel::List(items) = value else {
        return fail(format!("sum() takes a list, not {}", type_name(value)));
    };
    let (mut int, mut uint, mut float) = (0i64, 0u64, 0f64);
    let (mut ints, mut uints, mut floats) = (false, false, false);
    for item in items.iter() {
        match item {
            Cel::Int(i) => {
                ints = true;
                int = int
                    .checked_add(*i)
                    .ok_or(Failure::Error("sum() overflows".into()))?;
                float += *i as f64;
            }
            Cel::UInt(u) => {
                uints = true;
                uint = uint
                    .checked_add(*u)
                    .ok_or(Failure::Error("sum() overflows".into()))?;
                float += *u as f64;
            }
            Cel::Float(f) => {
                floats = true;
                float += f;
            }
            other => return fail(format!("sum() takes numbers, not {}", type_name(other))),
        }
    }
    Ok(match (ints, uints, floats) {
        (_, _, true) => Cel::Float(float),
        (true, true, false) => {
            return fail("sum() takes ints or uints, not both; convert with int() or uint()");
        }
        (false, true, false) => Cel::UInt(uint),
        _ => Cel::Int(int),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_compiles_once() {
        let cache = PatternCache::default();
        let first = cache.get("^a+b$").unwrap();
        let again = cache.get("^a+b$").unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(cache.compiles(), 1);
        // A bad pattern stays out of the cache.
        assert!(cache.get("(a").is_err());
        assert_eq!(cache.size(), (1, 1));
    }

    #[test]
    fn the_cache_stays_bounded() {
        let cache = PatternCache::default();
        for n in 0..200 {
            cache.get(&format!("^x{n}$")).unwrap();
            let (count, units) = cache.size();
            assert!(
                units <= CACHE_UNITS && count <= CACHE_UNITS,
                "{count} {units}"
            );
        }
        assert_eq!(cache.size(), (CACHE_UNITS, CACHE_UNITS));
        // A heavy pattern takes the units of the least recently used ones.
        let heavy = cache.get(r"^\w{1,64}$").unwrap();
        assert_eq!(heavy.units, HEAVY_UNITS);
        assert_eq!(cache.size(), (CACHE_UNITS - HEAVY_UNITS + 1, CACHE_UNITS));
    }

    #[test]
    fn the_least_recently_used_pattern_goes_first() {
        let cache = PatternCache::default();
        let pattern = |n: usize| format!("^y{n}$");
        for n in 0..CACHE_UNITS {
            cache.get(&pattern(n)).unwrap();
        }
        cache.get(&pattern(0)).unwrap();
        cache.get(&pattern(CACHE_UNITS)).unwrap();
        let compiles = cache.compiles();
        cache.get(&pattern(0)).unwrap();
        assert_eq!(cache.compiles(), compiles, "a recent pattern stays");
        cache.get(&pattern(1)).unwrap();
        assert_eq!(cache.compiles(), compiles + 1, "the oldest pattern went");
    }
}
