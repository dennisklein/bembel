//! The query steps of `records.query`. See `design/contract#pagination` and `design/screens#saved-queries`.
//!
//! A query runs in three steps: SQL reads candidates of the kind `of` in
//! the context, in ULID order; the engine evaluates `where` in Rust over
//! the rule snapshot; it stops at `page_size` hits or after
//! `query.max_scan` candidates.

pub mod saved;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use bembel_core::dto::read::{CountMode, RecordPage, RecordQuery};
use bembel_core::field::{FieldDef, FieldType};
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName, WordRef};
use bembel_core::record::Record;
use bembel_core::word::{Declaration, WordType};
use bembel_core::{Actor, Code, PageParams, Problem, Result, SpaceName};
use bembel_rules::{
    CheckEnv, Checked, EvalInput, Relation, RelationCall, Snapshot, Usage, Value as RuleValue,
    WordLookup,
};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::engine::Engine;
use crate::read::{KindKey, ReadCx, ReadRow, SpaceView, record_of_row, redact};
use crate::wordset::WordSet;

/// How long a page token is valid.
const TOKEN_HOURS: i64 = 24;

/// Candidates that one SQL step reads.
const BATCH: i64 = 200;

/// An opaque page token: the last sort key, a hash of the filter and the
/// time it was made. See `design/contract#pagination`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PageToken {
    /// The key after which the next page starts.
    pub k: Vec<Value>,
    /// A hash of the filter of the call.
    pub h: String,
    /// The time it was made, in seconds since 1970.
    pub t: i64,
}

impl PageToken {
    /// The hash of a filter: the first 16 bytes of the SHA-256 of its
    /// canonical JSON.
    pub fn hash(filter: &Value) -> String {
        let text = serde_json_canonicalizer::to_vec(filter).unwrap_or_default();
        hex::encode(&Sha256::digest(&text)[..16])
    }

    /// A token for the key after which the next page starts.
    pub fn write(engine: &Engine, filter: &Value, key: Vec<Value>) -> String {
        let token = PageToken {
            k: key,
            h: Self::hash(filter),
            t: engine.clock.now().timestamp(),
        };
        hex::encode(serde_json::to_vec(&token).unwrap_or_default())
    }

    /// The key of a token. A bad or old token, or a token of another
    /// filter, gives `400`.
    pub fn read(
        engine: &Engine,
        token: Option<&str>,
        filter: &Value,
    ) -> Result<Option<Vec<Value>>> {
        let Some(text) = token else {
            return Ok(None);
        };
        let bad = || Problem::invalid_request("page_token is not valid");
        let bytes = hex::decode(text).map_err(|_| bad())?;
        let token: PageToken = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if token.h != Self::hash(filter) {
            return Err(Problem::invalid_request(
                "page_token belongs to another filter",
            ));
        }
        let age = engine.clock.now().timestamp() - token.t;
        if !(0..=TOKEN_HOURS * 3600).contains(&age) {
            return Err(Problem::invalid_request("page_token is too old"));
        }
        Ok(Some(token.k))
    }
}

/// Orders two JSON values for a sort: numbers by value, then text, then
/// booleans; `null` and absent values come last.
pub fn cmp_json(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    fn rank(v: Option<&Value>) -> u8 {
        match v {
            Some(Value::Number(_)) => 0,
            Some(Value::String(_)) => 1,
            Some(Value::Bool(_)) => 2,
            Some(Value::Array(_) | Value::Object(_)) => 3,
            Some(Value::Null) | None => 4,
        }
    }
    match (a, b) {
        (Some(Value::Number(x)), Some(Value::Number(y))) => x
            .as_f64()
            .unwrap_or_default()
            .total_cmp(&y.as_f64().unwrap_or_default()),
        (Some(Value::String(x)), Some(Value::String(y))) => x.cmp(y),
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x.cmp(y),
        (Some(x @ (Value::Array(_) | Value::Object(_))), Some(y)) if rank(Some(y)) == 3 => {
            x.to_string().cmp(&y.to_string())
        }
        _ => rank(a).cmp(&rank(b)),
    }
}

/// Resolves a plain field path in an expression form: `team/name.field`,
/// or `alias.field` with the alias of a kind or an aspect. `None`: the
/// text is no plain path.
pub fn resolve_path(
    words: &WordSet,
    on: &WordName,
    uses: &BTreeMap<String, WordRef>,
    text: &str,
) -> Option<FieldPath> {
    if let Ok(path) = text.parse::<FieldPath>() {
        return WordLookup::field(words, &path).map(|_| path);
    }
    let (alias, field) = text.split_once('.')?;
    if !bembel_core::id::is_short_name(alias) || !bembel_core::id::is_short_name(field) {
        return None;
    }
    let candidates: Vec<&WordName> = match uses.get(alias) {
        Some(word) => vec![&word.name],
        None => {
            let mut list: Vec<&WordName> = Vec::new();
            if on.alias() == alias {
                list.push(on);
            }
            for word in words.iter() {
                let fields = matches!(word.wtype, WordType::Kind | WordType::Aspect);
                if fields && word.name.alias() == alias && &word.name != on {
                    list.push(&word.name);
                }
            }
            list
        }
    };
    let word = candidates.first()?;
    let path = FieldPath::new((*word).clone(), field).ok()?;
    WordLookup::field(words, &path).map(|_| path)
}

/// The typed definitions of query parameters, from their values.
pub fn param_defs(params: &BTreeMap<String, Value>) -> BTreeMap<String, FieldDef> {
    params
        .iter()
        .map(|(name, value)| {
            let ty = match value {
                Value::Bool(_) => FieldType::Boolean,
                Value::Number(n) if n.is_i64() => FieldType::Integer,
                Value::Number(_) => FieldType::Decimal,
                Value::Array(_) => FieldType::Set,
                Value::Object(_) => FieldType::Json,
                Value::String(_) | Value::Null => FieldType::String,
            };
            (name.clone(), FieldDef::of(ty))
        })
        .collect()
}

/// Checks parameter values against their declared types.
pub fn check_params(
    defs: &BTreeMap<String, FieldDef>,
    values: &BTreeMap<String, Value>,
    words: &WordSet,
) -> Result<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for (name, value) in values {
        let def = defs.get(name).ok_or_else(|| {
            Problem::validation(format!("/params/{name}"), "the query has no such parameter")
        })?;
        let canonical = bembel_core::value::check_value(def, value, words)
            .map_err(|m| Problem::validation(format!("/params/{name}"), m))?;
        out.insert(name.clone(), canonical);
    }
    Ok(out)
}

/// The CEL form of the parameters.
pub fn rule_params(values: &BTreeMap<String, Value>) -> BTreeMap<String, RuleValue> {
    values
        .iter()
        .map(|(k, v)| (k.clone(), RuleValue::from_json(v)))
        .collect()
}

/// One column of `fields`.
#[derive(Debug, Clone)]
enum Column {
    /// A plain field path of the record.
    Path(String, FieldPath),
    /// A CEL expression.
    Cel(String, Checked),
    /// An expression that reads a space that the actor cannot read.
    Denied(String),
}

/// The columns of `fields`: plain paths and computed columns.
#[derive(Debug, Clone, Default)]
pub struct Columns {
    items: Vec<Column>,
}

/// The spaces that an expression reads besides the space of its view.
fn crossed_spaces(checked: &Checked, view: &SpaceView) -> BTreeSet<SpaceName> {
    checked
        .reads
        .iter()
        .chain(checked.relations.iter().map(|c| &c.from))
        .filter_map(|word| word.space.clone())
        .filter(|space| *space != view.name)
        .collect()
}

impl Columns {
    /// Resolves the specs of `fields`. A failed check gives `422
    /// cel.invalid`; `pointer` names the input.
    #[allow(clippy::too_many_arguments)]
    pub async fn resolve(
        engine: &Engine,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        view: &SpaceView,
        on: &WordRef,
        specs: &[String],
        params: &BTreeMap<String, FieldDef>,
        pointer: &str,
    ) -> Result<Self> {
        let mut items = Vec::with_capacity(specs.len());
        let uses = BTreeMap::new();
        for (index, spec) in specs.iter().enumerate() {
            if let Some(path) = resolve_path(&view.words, &on.name, &uses, spec) {
                items.push(Column::Path(spec.clone(), path));
                continue;
            }
            // The check environment holds no lock or borrow across an await.
            let checked = {
                let env = CheckEnv {
                    words: &view.words,
                    on,
                    usage: Usage::Column,
                    uses: &uses,
                    params,
                    agent: rx.actor.is_agent(),
                };
                engine.rules.check(spec, &env)
            }
            .map_err(|e| Problem::from(e).with("pointer", format!("{pointer}/{index}")))?;
            let mut denied = false;
            for space in crossed_spaces(&checked, view) {
                if engine.view(conn, rx, &space).await?.is_none() {
                    denied = true;
                }
            }
            items.push(if denied {
                Column::Denied(spec.clone())
            } else {
                Column::Cel(spec.clone(), checked)
            });
        }
        Ok(Self { items })
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The relation calls of the computed columns.
    fn relations(&self) -> Vec<RelationCall> {
        self.items
            .iter()
            .filter_map(|c| match c {
                Column::Cel(_, checked) => Some(checked.relations.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// Fills `fields` and `denied` of records of one view.
    pub async fn fill(
        &self,
        engine: &Engine,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        view: &SpaceView,
        records: &mut [Record],
        params: Option<&BTreeMap<String, RuleValue>>,
    ) -> Result<()> {
        if self.items.is_empty() || records.is_empty() {
            return Ok(());
        }
        let mut snapshot = Snapshot::new();
        let arcs: Vec<Arc<Record>> = records.iter().map(|r| Arc::new(r.clone())).collect();
        for record in &arcs {
            snapshot.insert(record.clone());
        }
        let calls = self.relations();
        if !calls.is_empty() {
            let from: Vec<Ulid> = arcs.iter().map(|r| r.id.ulid).collect();
            load_relations(engine, conn, rx, view, &calls, &mut snapshot, &from).await?;
        }
        let ctx = view.rule_context();
        let now = engine.clock.now();
        for (record, this) in records.iter_mut().zip(&arcs) {
            for column in &self.items {
                match column {
                    Column::Path(spec, path) => {
                        let value = record.values.get(path).cloned().unwrap_or(Value::Null);
                        record.fields.insert(spec.clone(), value);
                    }
                    Column::Cel(spec, checked) => {
                        let input = EvalInput {
                            this,
                            now,
                            ctx: &ctx,
                            params,
                            snapshot: &snapshot,
                        };
                        let value = engine
                            .rules
                            .eval(checked, &input)
                            .map(|v| v.to_json())
                            .unwrap_or(Value::Null);
                        record.fields.insert(spec.clone(), value);
                    }
                    Column::Denied(spec) => record.denied.push(spec.clone()),
                }
            }
        }
        Ok(())
    }
}

/// A sort key: a field path, up or down.
#[derive(Debug, Clone)]
pub struct SortKey {
    pub path: FieldPath,
    pub down: bool,
}

/// What a query reads and how: the result of the plan step.
pub struct Plan {
    pub view: Arc<SpaceView>,
    pub of: WordRef,
    pub kind: KindKey,
    pub filter: Option<Checked>,
    pub params: BTreeMap<String, RuleValue>,
    pub columns: Columns,
    pub sort: Vec<SortKey>,
}

/// The input of a plan: the parts of a query that a saved query and a
/// call share.
pub struct PlanInput<'a> {
    pub of: &'a WordRef,
    pub filter: Option<&'a str>,
    pub params: &'a BTreeMap<String, Value>,
    /// Declared parameter types. `None`: the types follow the values.
    pub param_defs: Option<&'a BTreeMap<String, FieldDef>>,
    pub fields: &'a [String],
    pub sort: &'a [String],
}

/// The result of one query page.
pub struct QueryResult {
    pub records: Vec<Record>,
    /// The key after which the next page starts.
    pub next: Option<Vec<Value>>,
    /// Candidates that the page read, and hits among them.
    pub scanned: u64,
    pub hits: u64,
}

impl Engine {
    /// Resolves the kind of `of` in a view: a kind of the space, or a pin of
    /// a published kind of another space.
    pub async fn kind_of(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        view: &SpaceView,
        of: &WordRef,
    ) -> Result<KindKey> {
        let unknown = || Problem::new(Code::WordUnknown).detail(format!("no kind {of}"));
        let local = of.space.as_ref().is_none_or(|s| *s == view.name);
        if local {
            let word = view.words.get(&of.name).ok_or_else(unknown)?;
            if word.wtype != WordType::Kind || of.release.is_some_and(|r| r != word.release) {
                return Err(unknown());
            }
            return Ok(KindKey {
                home: view.id(),
                kind: of.name.clone(),
            });
        }
        let space = of.space.as_ref().ok_or_else(unknown)?;
        let home = self
            .view(conn, rx, space)
            .await
            .map_err(|_| unknown())?
            .ok_or_else(|| Problem::not_found(format!("no space {space}")))?;
        let word = home.words.get(&of.name).ok_or_else(unknown)?;
        if word.wtype != WordType::Kind
            || !word.published
            || of.release.is_some_and(|r| r != word.release)
        {
            return Err(unknown());
        }
        Ok(KindKey {
            home: home.id(),
            kind: of.name.clone(),
        })
    }

    /// The plan step of a query in the view of the call.
    pub async fn plan(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        view: Arc<SpaceView>,
        input: &PlanInput<'_>,
    ) -> Result<Plan> {
        let kind = self.kind_of(conn, rx, &view, input.of).await?;
        let defs = match input.param_defs {
            Some(defs) => defs.clone(),
            None => param_defs(input.params),
        };
        let params = match input.param_defs {
            Some(defs) => check_params(defs, input.params, &view.words)?,
            None => input.params.clone(),
        };
        let on = input.of.clone();
        let uses = BTreeMap::new();
        let filter = match input.filter {
            Some(text) => {
                let checked = {
                    let env = CheckEnv {
                        words: &view.words,
                        on: &on,
                        usage: Usage::Filter,
                        uses: &uses,
                        params: &defs,
                        agent: rx.actor.is_agent(),
                    };
                    self.rules.check(text, &env)
                }
                .map_err(|e| Problem::from(e).with("pointer", "/where"))?;
                for space in crossed_spaces(&checked, &view) {
                    if self.view(conn, rx, &space).await?.is_none() {
                        return Err(Problem::not_found(format!("no space {space}")));
                    }
                }
                Some(checked)
            }
            None => None,
        };
        let columns =
            Columns::resolve(self, conn, rx, &view, &on, input.fields, &defs, "/fields").await?;
        let mut sort = Vec::new();
        for (index, spec) in input.sort.iter().enumerate() {
            let (down, text) = match spec.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, spec.as_str()),
            };
            let path = resolve_path(&view.words, &on.name, &uses, text).ok_or_else(|| {
                Problem::validation(format!("/sort/{index}"), format!("no field {text}"))
            })?;
            sort.push(SortKey { path, down });
        }
        Ok(Plan {
            view,
            of: on,
            kind,
            filter,
            params: rule_params(&params),
            columns,
            sort,
        })
    }

    /// Evaluates the filter of a plan for a batch of candidates. An
    /// evaluation error is no match.
    pub(crate) async fn matches(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        plan: &Plan,
        rows: &[ReadRow],
    ) -> Result<Vec<Record>> {
        let view = &plan.view;
        let mut records = rows
            .iter()
            .map(|row| record_of_row(view, row))
            .collect::<Result<Vec<_>>>()?;
        self.attach_observed(conn, rx, view, &mut records).await?;
        let Some(filter) = &plan.filter else {
            return Ok(records);
        };
        let arcs: Vec<Arc<Record>> = records.into_iter().map(Arc::new).collect();
        let mut snapshot = Snapshot::new();
        for record in &arcs {
            snapshot.insert(record.clone());
        }
        if !filter.relations.is_empty() {
            let from: Vec<Ulid> = arcs.iter().map(|r| r.id.ulid).collect();
            load_relations(
                self,
                conn,
                rx,
                view,
                &filter.relations,
                &mut snapshot,
                &from,
            )
            .await?;
        }
        let ctx = view.rule_context();
        let now = self.clock.now();
        let mut hits = Vec::new();
        for this in &arcs {
            let input = EvalInput {
                this,
                now,
                ctx: &ctx,
                params: Some(&plan.params),
                snapshot: &snapshot,
            };
            if let Ok(RuleValue::Bool(true)) = self.rules.eval(filter, &input) {
                hits.push(Record::clone(this));
            }
        }
        Ok(hits)
    }

    /// Runs a plan for one page. `after` is the key of the page token.
    pub async fn run_plan(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        plan: &Plan,
        after: Option<&[Value]>,
        size: u32,
    ) -> Result<QueryResult> {
        let started = Instant::now();
        let limits = self.config.query.clone();
        let too_costly = |detail: String| Problem::new(Code::QueryTooCostly).detail(detail);
        let check_time = |started: &Instant| {
            if started.elapsed() > limits.timeout {
                Err(too_costly(format!(
                    "the query ran longer than {:?}",
                    limits.timeout
                )))
            } else {
                Ok(())
            }
        };
        let bad_token = || Problem::invalid_request("page_token is not valid");
        if plan.sort.is_empty() {
            let mut cursor = match after {
                Some([Value::String(id)]) => Some(id.parse::<Uuid>().map_err(|_| bad_token())?),
                Some(_) => return Err(bad_token()),
                None => None,
            };
            let mut hits: Vec<Record> = Vec::new();
            let mut scanned: u64 = 0;
            loop {
                check_time(&started)?;
                let left = u64::from(limits.max_scan).saturating_sub(scanned);
                let limit = BATCH.min(i64::try_from(left).unwrap_or(BATCH)).max(1);
                let page = self
                    .kind_page(conn, &plan.view, &plan.kind, cursor, limit)
                    .await?;
                let matched = self.matches(conn, rx, plan, &page.rows).await?;
                let mut matched = matched.into_iter().peekable();
                // Rows are in ULID order; stop at the hit that fills the page.
                for row in &page.rows {
                    scanned += 1;
                    cursor = Some(row.thing);
                    if matched.peek().is_some_and(|r| r.id.uuid() == row.thing) {
                        hits.extend(matched.next());
                        if hits.len() as u32 >= size {
                            return Ok(QueryResult {
                                records: hits,
                                next: Some(vec![json!(row.thing)]),
                                scanned,
                                hits: 0,
                            }
                            .counted());
                        }
                    }
                }
                cursor = page.last.or(cursor);
                if !page.more {
                    return Ok(QueryResult {
                        records: hits,
                        next: None,
                        scanned,
                        hits: 0,
                    }
                    .counted());
                }
                if scanned >= u64::from(limits.max_scan) {
                    return Ok(QueryResult {
                        records: hits,
                        next: cursor.map(|c| vec![json!(c)]),
                        scanned,
                        hits: 0,
                    }
                    .counted());
                }
            }
        }
        // A sort reads all matches, up to `query.max_sort`.
        let mut all: Vec<Record> = Vec::new();
        let mut cursor = None;
        let mut scanned: u64 = 0;
        loop {
            check_time(&started)?;
            let page = self
                .kind_page(conn, &plan.view, &plan.kind, cursor, BATCH)
                .await?;
            scanned += page.rows.len() as u64;
            all.extend(self.matches(conn, rx, plan, &page.rows).await?);
            if all.len() > limits.max_sort as usize {
                return Err(too_costly(format!(
                    "a sort works up to {} matches",
                    limits.max_sort
                )));
            }
            if scanned > u64::from(limits.max_scan) {
                return Err(too_costly(format!(
                    "a sort reads at most {} candidates",
                    limits.max_scan
                )));
            }
            cursor = page.last;
            if !page.more {
                break;
            }
        }
        let key_of = |record: &Record| -> Vec<Value> {
            let mut key: Vec<Value> = plan
                .sort
                .iter()
                .map(|s| record.values.get(&s.path).cloned().unwrap_or(Value::Null))
                .collect();
            key.push(json!(record.id.uuid()));
            key
        };
        let cmp_keys = |a: &[Value], b: &[Value]| -> Ordering {
            for (index, sort) in plan.sort.iter().enumerate() {
                let order = cmp_json(Some(&a[index]), Some(&b[index]));
                let order = if sort.down { order.reverse() } else { order };
                if order != Ordering::Equal {
                    return order;
                }
            }
            let n = plan.sort.len();
            a[n].as_str().cmp(&b[n].as_str())
        };
        let mut keyed: Vec<(Vec<Value>, Record)> =
            all.into_iter().map(|r| (key_of(&r), r)).collect();
        keyed.sort_by(|a, b| cmp_keys(&a.0, &b.0));
        if let Some(after) = after {
            if after.len() != plan.sort.len() + 1 {
                return Err(bad_token());
            }
            keyed.retain(|(key, _)| cmp_keys(key, after) == Ordering::Greater);
        }
        let more = keyed.len() > size as usize;
        keyed.truncate(size as usize);
        let next = more.then(|| keyed.last().map(|(k, _)| k.clone())).flatten();
        Ok(QueryResult {
            records: keyed.into_iter().map(|(_, r)| r).collect(),
            next,
            scanned,
            hits: 0,
        }
        .counted())
    }

    /// Finishes the records of a page: columns, `allowed`, redaction.
    pub async fn finish_records(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        plan: &Plan,
        records: &mut [Record],
    ) -> Result<()> {
        plan.columns
            .fill(self, conn, rx, &plan.view, records, Some(&plan.params))
            .await?;
        self.allowed_ops(conn, rx, &plan.view, records).await?;
        if rx.actor.is_agent() {
            for record in records.iter_mut() {
                redact(&plan.view.words, record);
            }
        }
        Ok(())
    }

    /// The total of a query. With a filter only an estimate works.
    pub async fn query_count(
        &self,
        conn: &mut Conn,
        plan: &Plan,
        mode: CountMode,
        result: &QueryResult,
    ) -> Result<u64> {
        let total = self.kind_count(conn, &plan.view, &plan.kind).await?;
        match (mode, &plan.filter) {
            (_, None) => Ok(total),
            (CountMode::Exact, Some(_)) => Err(Problem::invalid_request(
                "with a where only count=estimate works",
            )),
            (CountMode::Estimate, Some(_)) if result.scanned == 0 => Ok(0),
            (CountMode::Estimate, Some(_)) => {
                let ratio = result.hits as f64 / result.scanned as f64;
                Ok((total as f64 * ratio).round() as u64)
            }
        }
    }

    /// `records.query`: one page of the records of a kind in a context.
    pub async fn records_query(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &RecordQuery,
    ) -> Result<RecordPage> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let mut rx = self
            .read_cx(conn, actor, Some(space), query.context_params())
            .await?;
        let view = self.call_view(conn, &mut rx, space).await?;
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()?;
        let input = PlanInput {
            of: &query.of,
            filter: query.filter.as_deref(),
            params: &query.params,
            param_defs: None,
            fields: &query.fields,
            sort: &query.sort,
        };
        let plan = self.plan(conn, &mut rx, view, &input).await?;
        let filter = query_filter(space, query);
        let after = PageToken::read(self, query.page_token.as_deref(), &filter)?;
        let mut result = self
            .run_plan(conn, &mut rx, &plan, after.as_deref(), size)
            .await?;
        let count = match query.count {
            Some(mode) => Some(self.query_count(conn, &plan, mode, &result).await?),
            None => None,
        };
        self.finish_records(conn, &mut rx, &plan, &mut result.records)
            .await?;
        Ok(RecordPage {
            next_page_token: result.next.map(|key| PageToken::write(self, &filter, key)),
            items: result.records,
            count,
            as_of_seq: rx.as_of_seqs(),
        })
    }
}

impl QueryResult {
    fn counted(mut self) -> Self {
        self.hits = self.records.len() as u64;
        self
    }
}

/// The filter of a query call for its page token: all input but the page.
pub fn query_filter(space: &SpaceName, query: &RecordQuery) -> Value {
    let mut value = serde_json::to_value(query).unwrap_or_default();
    if let Value::Object(map) = &mut value {
        map.remove("page_size");
        map.remove("page_token");
        map.remove("count");
        map.insert("space".into(), json!(space));
    }
    value
}

/// The parent field of a kind: a `ref` field with `parent: true`.
pub fn parent_field(words: &WordSet, kind: &WordName) -> Option<FieldPath> {
    words
        .fields_of(kind)
        .into_iter()
        .find_map(|(path, def)| (def.ty == FieldType::Ref && def.parent).then_some(path))
}

const REFERRING_CURRENT: &str = concat!(
    "SELECT DISTINCT ON (r.thing) r.thing, t.id_text, t.kind, r.is_home, r.vals, r.estimates, ",
    "r.sketch, r.lc_state, r.seq, r.deleted FROM record r JOIN thing t ON t.ulid = r.thing ",
    "WHERE r.space = $1 AND r.branch IN ($2, $3) AND (r.vals ->> $4) = ANY($5) ",
    "AND ($6::text IS NULL OR t.kind = $6) ",
    "ORDER BY r.thing, (r.branch = $2) DESC LIMIT $7"
);

const REFERRING_AS_OF: &str = concat!(
    "SELECT r.thing, t.id_text, t.kind, r.is_home, r.vals, r.estimates, r.sketch, r.lc_state, ",
    "lower(r.seqs) AS seq, r.deleted FROM record_history r JOIN thing t ON t.ulid = r.thing ",
    "WHERE r.space = $1 AND r.branch = $2 AND r.seqs @> $3::bigint AND (r.vals ->> $4) = ANY($5) ",
    "AND ($6::text IS NULL OR t.kind = $6) ",
    "ORDER BY r.thing LIMIT $7"
);

impl Engine {
    /// The records of a view whose field `path` holds one of the ids,
    /// optionally of one kind. At most `limit` rows.
    pub async fn referring(
        &self,
        conn: &mut Conn,
        view: &SpaceView,
        path: &FieldPath,
        ids: &[String],
        kind: Option<&WordName>,
        limit: i64,
    ) -> Result<Vec<ReadRow>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let kind = kind.map(ToString::to_string);
        let rows: Vec<ReadRow> = match view.as_of_seq {
            Some(seq) => {
                sqlx::query_as(REFERRING_AS_OF)
                    .bind(view.id())
                    .bind(view.main)
                    .bind(seq)
                    .bind(path.to_string())
                    .bind(ids)
                    .bind(kind)
                    .bind(limit)
                    .fetch_all(conn)
                    .await
            }
            None => {
                sqlx::query_as(REFERRING_CURRENT)
                    .bind(view.id())
                    .bind(view.overlay())
                    .bind(view.main)
                    .bind(path.to_string())
                    .bind(ids)
                    .bind(kind)
                    .bind(limit)
                    .fetch_all(conn)
                    .await
            }
        }
        .db()?;
        Ok(rows.into_iter().filter(|r| !r.deleted).collect())
    }

    /// Loads the records that ids name, each in the view of its space. Ids
    /// of spaces that the actor cannot read stay out.
    pub async fn load_ids(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        ids: &[ThingId],
    ) -> Result<Vec<Record>> {
        let mut by_space: BTreeMap<SpaceName, Vec<Uuid>> = BTreeMap::new();
        for id in ids {
            by_space
                .entry(id.space.clone())
                .or_default()
                .push(id.uuid());
        }
        let mut out = Vec::new();
        for (space, things) in by_space {
            let view = match self.view(conn, rx, &space).await {
                Ok(Some(view)) => view,
                Ok(None) | Err(_) => continue,
            };
            out.extend(self.read_records(conn, rx, &view, &things).await?);
        }
        Ok(out)
    }
}

/// The id that a value of a `ref` field holds.
fn ref_id(value: Option<&Value>) -> Option<ThingId> {
    value?.as_str()?.parse().ok()
}

/// Loads the relations that the calls read into the snapshot: `ref`,
/// `parent`, `children` and `backrefs`. A relation of another kind is not
/// loaded; a lookup of it gives `rule.error`. Nested calls load in a second
/// pass. See `design/rules#rule-snapshot`.
pub async fn load_relations(
    engine: &Engine,
    conn: &mut Conn,
    rx: &mut ReadCx<'_>,
    view: &SpaceView,
    calls: &[RelationCall],
    snapshot: &mut Snapshot,
    from: &[Ulid],
) -> Result<()> {
    let mut sources: Vec<Ulid> = from.to_vec();
    for depth in 1..=2u8 {
        let mut loaded: Vec<Ulid> = Vec::new();
        for call in calls.iter().filter(|c| c.depth == depth) {
            let records: Vec<Arc<Record>> = sources
                .iter()
                .filter_map(|id| snapshot.record(*id).cloned())
                .collect();
            if records.is_empty() {
                continue;
            }
            let mut related: HashMap<Ulid, Vec<Ulid>> = HashMap::new();
            let fetched: Vec<Record>;
            match &call.relation {
                Relation::Ref(_) | Relation::Parent => {
                    let mut targets: Vec<ThingId> = Vec::new();
                    for record in &records {
                        let path = match &call.relation {
                            Relation::Ref(path) => Some(path.clone()),
                            _ => match engine.view(conn, rx, &record.space).await? {
                                Some(words) => parent_field(&words.words, &record.kind),
                                None => None,
                            },
                        };
                        let target = path.and_then(|p| ref_id(record.values.get(&p)));
                        related.insert(record.id.ulid, target.iter().map(|t| t.ulid).collect());
                        targets.extend(target);
                    }
                    let missing: Vec<ThingId> = targets
                        .into_iter()
                        .filter(|t| snapshot.record(t.ulid).is_none())
                        .collect();
                    fetched = engine.load_ids(conn, rx, &missing).await?;
                    let found: BTreeSet<Ulid> = fetched.iter().map(|r| r.id.ulid).collect();
                    // A target that the actor cannot read is no relation.
                    for targets in related.values_mut() {
                        targets.retain(|t| found.contains(t) || snapshot.record(*t).is_some());
                    }
                }
                Relation::Children(_) | Relation::Backrefs(_) => {
                    let target = match &call.relation {
                        Relation::Children(kind) => {
                            let space = kind.space.clone().unwrap_or_else(|| view.name.clone());
                            match engine.view(conn, rx, &space).await? {
                                Some(target) => parent_field(&target.words, &kind.name)
                                    .map(|path| (target, path, Some(kind.name.clone()))),
                                None => None,
                            }
                        }
                        Relation::Backrefs(path) => engine
                            .view(conn, rx, &view.name)
                            .await?
                            .map(|target| (target, path.clone(), None)),
                        _ => None,
                    };
                    let Some((target_view, path, kind_name)) = target else {
                        continue;
                    };
                    let limit = 1000;
                    let ids: Vec<String> = records.iter().map(|r| r.id.to_string()).collect();
                    let rows = engine
                        .referring(
                            conn,
                            &target_view,
                            &path,
                            &ids,
                            kind_name.as_ref(),
                            limit * ids.len() as i64,
                        )
                        .await?;
                    let mut found = rows
                        .iter()
                        .map(|row| record_of_row(&target_view, row))
                        .collect::<Result<Vec<_>>>()?;
                    engine
                        .attach_observed(conn, rx, &target_view, &mut found)
                        .await?;
                    for record in &records {
                        let text = record.id.to_string();
                        let list = found
                            .iter()
                            .filter(|r| r.values.get(&path).and_then(Value::as_str) == Some(&text))
                            .map(|r| r.id.ulid)
                            .collect();
                        related.insert(record.id.ulid, list);
                    }
                    fetched = found;
                }
                _ => continue,
            }
            for record in fetched {
                loaded.push(record.id.ulid);
                snapshot.insert(Arc::new(record));
            }
            for (id, list) in related {
                snapshot.relate(id, call.relation.clone(), list);
            }
        }
        sources = loaded;
    }
    Ok(())
}

/// The words of a kind that a declaration of type kind holds.
pub fn kind_decl<'a>(
    words: &'a WordSet,
    kind: &WordName,
) -> Option<&'a bembel_core::word::KindDecl> {
    match &words.get(kind)?.declaration {
        Declaration::Kind(decl) => Some(decl),
        _ => None,
    }
}
