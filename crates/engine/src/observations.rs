//! Observed values and drift. See `design/data-model#intended-and-observed-values`.
//!
//! An observation goes to the raw table and to the latest value of its
//! source. A field of mode `both` keeps a `drift` row while the intended
//! value in main and the effective observed value differ. After
//! `drift.after` the row gives the event `drift.detected`, the finding
//! `drift` and, with `task: true`, a task.

pub mod collector;
pub mod inventory;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bembel_core::access::SubjectKind;
use bembel_core::dto::read::{
    DriftItem, DriftQuery, ObservationEntry, ObservationList, ObservationsQuery,
};
use bembel_core::event::EventType;
use bembel_core::field::{FieldDef, Mode};
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName};
use bembel_core::record::{
    Level, ObservationBatch, ObservationItem, ObservationResult, ObservedValue,
    RejectedObservation, finding_rule,
};
use bembel_core::time::{SignedDuration, days, parse_iso_duration};
use bembel_core::value::{REDACTED, check_value};
use bembel_core::{
    Actor, BranchSel, Code, Page, Permission, Problem, Result, SpaceName, Timestamp,
};
use bembel_rules::WordLookup;
use bembel_store::landscape::SpaceRow;
use bembel_store::state;
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::engine::Engine;
use crate::query::PageToken;
use crate::read::observed_rows;
use crate::tasks::{self, NewTask};
use crate::wordset::WordSet;
use crate::write::WriteCx;

/// The most items of one `observations.post`.
pub const ITEMS_PER_POST: usize = 1000;

/// The default of `max_age`.
const MAX_AGE: SignedDuration = days(7);

/// How far "as of" may lie after the server clock.
const CLOCK_SKEW: SignedDuration = SignedDuration::from_mins(5);

/// The most raw rows that `observations.list` returns.
const RAW_ROWS: i64 = 1000;

/// One accepted observation.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub thing: Uuid,
    pub path: FieldPath,
    /// The canonical value.
    pub value: Value,
    pub as_of: Timestamp,
}

/// The fields of the kinds of a space, by kind. Observations of one call
/// share it.
#[derive(Default)]
pub struct KindFields {
    by_kind: HashMap<WordName, BTreeMap<FieldPath, FieldDef>>,
}

impl KindFields {
    pub fn of(&mut self, words: &WordSet, kind: &WordName) -> &BTreeMap<FieldPath, FieldDef> {
        self.by_kind.entry(kind.clone()).or_insert_with(|| {
            words
                .fields_of(kind)
                .into_iter()
                .map(|(path, def)| (path, def.clone()))
                .collect()
        })
    }
}

/// Checks one observed value of a field of a kind: the field takes
/// observations from the source and the value fits its type. It returns
/// the canonical value or the reason of the refusal.
pub fn check_observed(
    words: &WordSet,
    fields: &BTreeMap<FieldPath, FieldDef>,
    path: &FieldPath,
    source: &str,
    value: &Value,
) -> std::result::Result<Value, String> {
    let def = fields
        .get(path)
        .ok_or_else(|| format!("the kind has no field {path}"))?;
    if def.mode == Mode::Intended {
        return Err(format!("the field {path} is not observed"));
    }
    if !def.sources.is_empty() && !def.sources.iter().any(|s| s == source) {
        return Err(format!("the field {path} takes no source {source}"));
    }
    check_value(def, value, words)
}

/// The `max_age` of a field.
fn max_age(def: &FieldDef) -> SignedDuration {
    def.max_age
        .as_deref()
        .and_then(parse_iso_duration)
        .unwrap_or(MAX_AGE)
}

/// The time after which drift of a field gives a finding.
fn drift_after(def: &FieldDef) -> SignedDuration {
    def.drift
        .as_ref()
        .and_then(|d| d.after.as_deref())
        .and_then(parse_iso_duration)
        .unwrap_or_default()
}

/// The level of the drift finding of a field.
fn drift_level(def: &FieldDef) -> Level {
    def.drift.as_ref().map_or(Level::Warning, |d| d.level)
}

/// One latest value of a source.
#[derive(Debug, Clone, FromRow)]
struct LatestRow {
    source: String,
    value: Option<Value>,
    as_of: Timestamp,
}

/// The effective observed value: the newest value of the first source in
/// `sources` whose "as of" time is inside `max_age`. A field without
/// `sources` takes the newest value of each source.
fn effective<'a>(
    def: &FieldDef,
    rows: impl IntoIterator<Item = (&'a str, Option<&'a Value>, Timestamp)> + Clone,
    now: Timestamp,
) -> Option<(&'a str, &'a Value, Timestamp)> {
    let max_age = max_age(def);
    let fresh = rows
        .into_iter()
        .filter_map(|(source, value, as_of)| Some((source, value?, as_of)))
        .filter(|(_, _, as_of)| now - *as_of <= max_age);
    if def.sources.is_empty() {
        return fresh.max_by_key(|(_, _, as_of)| *as_of);
    }
    let fresh: Vec<_> = fresh.collect();
    def.sources.iter().find_map(|s| {
        fresh
            .iter()
            .find(|(source, _, _)| *source == s.as_str())
            .copied()
    })
}

/// A difference of an intended and an effective observed value.
#[derive(Debug, Clone, PartialEq)]
struct DriftNow {
    intended: Value,
    observed: Value,
    source: String,
    as_of: Timestamp,
}

/// The drift of one field of a thing now: `None` when the values agree,
/// the field has no intended value or no effective observed value.
async fn drift_now(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    def: &FieldDef,
    thing: Uuid,
    path: &FieldPath,
    now: Timestamp,
) -> Result<Option<DriftNow>> {
    let intended: Option<Option<Value>> = sqlx::query_scalar(
        "SELECT vals -> $4 FROM record WHERE space = $1 AND branch = $2 AND thing = $3 \
         AND NOT deleted",
    )
    .bind(space)
    .bind(main)
    .bind(thing)
    .bind(path.to_string())
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let Some(intended) = intended.flatten().filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let rows: Vec<LatestRow> = sqlx::query_as(
        "SELECT source, value, as_of FROM observed_value \
         WHERE space = $1 AND thing = $2 AND field = $3",
    )
    .bind(space)
    .bind(thing)
    .bind(path.to_string())
    .fetch_all(conn)
    .await
    .db()?;
    let pick = effective(
        def,
        rows.iter()
            .map(|r| (r.source.as_str(), r.value.as_ref(), r.as_of)),
        now,
    );
    Ok(match pick {
        Some((source, observed, as_of)) if *observed != intended => Some(DriftNow {
            intended,
            observed: observed.clone(),
            source: source.to_owned(),
            as_of,
        }),
        _ => None,
    })
}

/// What a drift row needs from the write step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DriftStep {
    None,
    /// The drift is due: report it.
    Report,
    /// A reported drift ended: clear it.
    Clear,
}

/// Brings the drift row of a field up to date. In the write step
/// (`apply`) it also marks a due drift as reported and deletes a cleared
/// row; before it, it only finds them.
#[allow(clippy::too_many_arguments)]
async fn refresh_row(
    conn: &mut Conn,
    space: i16,
    thing: Uuid,
    path: &FieldPath,
    def: &FieldDef,
    found: Option<&DriftNow>,
    now: Timestamp,
    apply: bool,
) -> Result<DriftStep> {
    let row: Option<(Timestamp, bool)> = sqlx::query_as(
        "SELECT since, reported FROM drift WHERE space = $1 AND thing = $2 AND field = $3 \
         FOR UPDATE",
    )
    .bind(space)
    .bind(thing)
    .bind(path.to_string())
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let Some(found) = found else {
        let Some((_, reported)) = row else {
            return Ok(DriftStep::None);
        };
        if reported && !apply {
            return Ok(DriftStep::Clear);
        }
        sqlx::query("DELETE FROM drift WHERE space = $1 AND thing = $2 AND field = $3")
            .bind(space)
            .bind(thing)
            .bind(path.to_string())
            .execute(conn)
            .await
            .db()?;
        return Ok(if reported {
            DriftStep::Clear
        } else {
            DriftStep::None
        });
    };
    let (since, reported) = row.unwrap_or((now, false));
    let due = !reported && since + drift_after(def) <= now;
    sqlx::query(
        "INSERT INTO drift (space, thing, field, intended, observed, source, as_of, since, \
         reported) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (space, thing, field) DO UPDATE SET intended = EXCLUDED.intended, \
         observed = EXCLUDED.observed, source = EXCLUDED.source, as_of = EXCLUDED.as_of, \
         reported = EXCLUDED.reported",
    )
    .bind(space)
    .bind(thing)
    .bind(path.to_string())
    .bind(&found.intended)
    .bind(&found.observed)
    .bind(&found.source)
    .bind(found.as_of)
    .bind(since)
    .bind(reported || (due && apply))
    .execute(conn)
    .await
    .db()?;
    Ok(if due {
        DriftStep::Report
    } else {
        DriftStep::None
    })
}

/// Refreshes the drift rows of fields of things and returns the pairs that
/// need the write step.
async fn refresh_drift(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    words: &WordSet,
    pairs: &BTreeSet<(Uuid, FieldPath)>,
    now: Timestamp,
) -> Result<Vec<(Uuid, FieldPath)>> {
    let mut pending = Vec::new();
    for (thing, path) in pairs {
        let Some(def) = WordLookup::field(words, path) else {
            continue;
        };
        if def.mode != Mode::Both {
            continue;
        }
        let found = drift_now(conn, space, main, def, *thing, path, now).await?;
        let step = refresh_row(conn, space, *thing, path, def, found.as_ref(), now, false).await?;
        if step != DriftStep::None {
            pending.push((*thing, path.clone()));
        }
    }
    Ok(pending)
}

/// The finding `drift` of a thing in main: one finding for all reported
/// fields at the highest level. No reported field removes it.
pub(crate) async fn put_drift_finding(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    words: &WordSet,
    thing: Uuid,
    seq: i64,
) -> Result<()> {
    let fields: Vec<String> = sqlx::query_scalar(
        "SELECT field FROM drift WHERE space = $1 AND thing = $2 AND reported ORDER BY field",
    )
    .bind(space)
    .bind(thing)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    if fields.is_empty() {
        sqlx::query(
            "DELETE FROM finding WHERE space = $1 AND branch = $2 AND thing = $3 AND rule = $4",
        )
        .bind(space)
        .bind(main)
        .bind(thing)
        .bind(finding_rule::DRIFT)
        .execute(conn)
        .await
        .db()?;
        return Ok(());
    }
    let level = fields
        .iter()
        .filter_map(|f| f.parse::<FieldPath>().ok())
        .filter_map(|p| WordLookup::field(words, &p).map(drift_level))
        .max()
        .unwrap_or(Level::Warning);
    let message = format!(
        "observed values differ from intended values: {}",
        fields.join(", ")
    );
    sqlx::query(
        "INSERT INTO finding (space, branch, thing, rule, level, message, first_seq) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (space, branch, thing, rule) \
         DO UPDATE SET level = EXCLUDED.level, message = EXCLUDED.message",
    )
    .bind(space)
    .bind(main)
    .bind(thing)
    .bind(finding_rule::DRIFT)
    .bind(level.to_string())
    .bind(message)
    .bind(seq)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Brings the drift rows of fields of things up to date in a write on
/// main: it reports due drift with an event, a task when the field asks
/// for one, and the finding `drift`; it clears ended drift. It returns
/// the things with a new event and the `seq` of their first event.
pub(crate) async fn apply_drift(
    cx: &mut WriteCx<'_>,
    pending: &[(Uuid, FieldPath)],
) -> Result<BTreeMap<Uuid, i64>> {
    let now = cx.engine.clock.now();
    let mut changed: BTreeMap<Uuid, i64> = BTreeMap::new();
    for (thing, path) in pending {
        let Some(def) = WordLookup::field(&*cx.words, path).cloned() else {
            continue;
        };
        let found = drift_now(cx.conn, cx.space.id, cx.main, &def, *thing, path, now).await?;
        let step = refresh_row(
            cx.conn,
            cx.space.id,
            *thing,
            path,
            &def,
            found.as_ref(),
            now,
            true,
        )
        .await?;
        let etype = match step {
            DriftStep::None => continue,
            DriftStep::Report => EventType::DriftDetected,
            DriftStep::Clear => EventType::DriftCleared,
        };
        let Some(row) = state::thing(cx.conn, *thing).await.db()? else {
            continue;
        };
        let id: ThingId = row.id_text.parse().map_err(Problem::internal)?;
        let payload = drift_payload(&def, path, found.as_ref());
        let seq = cx.emit(etype, Some(&id), None, payload).await?;
        changed.entry(*thing).or_insert(seq);
        let task = def.drift.as_ref().is_some_and(|d| d.task);
        if step == DriftStep::Report && task {
            let owner = owner_team(cx.conn, &path.word, cx.space).await?;
            let title = format!("Drift of {path} on {id}");
            let dedupe = format!("drift:{}:{path}", id.ulid);
            let task = NewTask {
                space: cx.space.id,
                thing: Some(*thing),
                cause: finding_rule::DRIFT,
                owner_team: owner,
                title: &title,
                dedupe: &dedupe,
                due: None,
            };
            tasks::open_in(cx, &task, Some(&id)).await?;
        }
    }
    for (thing, seq) in &changed {
        put_drift_finding(cx.conn, cx.space.id, cx.main, cx.words, *thing, *seq).await?;
    }
    Ok(changed)
}

/// The fields of mode `both` of the words, and the (thing, field) pairs
/// of a space that have observed values or a drift row for them.
pub(crate) async fn drift_pairs(
    conn: &mut Conn,
    space: i16,
    words: &WordSet,
) -> Result<BTreeSet<(Uuid, FieldPath)>> {
    let both: Vec<String> = words
        .iter()
        .flat_map(|word| {
            word.declaration
                .fields()
                .into_iter()
                .flatten()
                .filter(|(_, def)| def.mode == Mode::Both)
                .filter_map(|(name, _)| FieldPath::new(word.name.clone(), name).ok())
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT thing, field FROM observed_value WHERE space = $1 AND field = ANY($2) \
         UNION SELECT thing, field FROM drift WHERE space = $1",
    )
    .bind(space)
    .bind(&both)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .filter_map(|(thing, field)| Some((thing, field.parse().ok()?)))
        .collect())
}

/// The team that owns a field: the team of its word, else the owner of
/// the space.
pub async fn owner_team(conn: &mut Conn, word: &WordName, space: &SpaceRow) -> Result<Uuid> {
    let team: Option<Uuid> = sqlx::query_scalar("SELECT id FROM team WHERE handle = $1")
        .bind(&word.team)
        .fetch_optional(conn)
        .await
        .db()?;
    Ok(team.unwrap_or(space.owner_team))
}

/// The payload of a drift event. A sensitive field gives no values.
fn drift_payload(def: &FieldDef, path: &FieldPath, found: Option<&DriftNow>) -> Value {
    let mut payload = json!({"field": path});
    if let Some(found) = found {
        payload["source"] = json!(found.source);
        payload["as_of"] = json!(found.as_of);
        if !def.is_redacted_for_agents() {
            payload["intended"] = found.intended.clone();
            payload["observed"] = found.observed.clone();
        }
    }
    payload
}

/// The last-value write of one observation. An equal value only moves
/// "as of"; an older value adds only a raw row.
async fn store(conn: &mut Conn, space: i16, source: &str, obs: &Observation) -> Result<()> {
    let latest: Option<(Option<Value>, Timestamp)> = sqlx::query_as(
        "SELECT value, as_of FROM observed_value \
         WHERE space = $1 AND thing = $2 AND field = $3 AND source = $4 FOR UPDATE",
    )
    .bind(space)
    .bind(obs.thing)
    .bind(obs.path.to_string())
    .bind(source)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    match latest {
        Some((Some(value), at)) if value == obs.value => {
            if obs.as_of > at {
                sqlx::query(
                    "UPDATE observed_value SET as_of = $5, received_at = now() \
                     WHERE space = $1 AND thing = $2 AND field = $3 AND source = $4",
                )
                .bind(space)
                .bind(obs.thing)
                .bind(obs.path.to_string())
                .bind(source)
                .bind(obs.as_of)
                .execute(conn)
                .await
                .db()?;
            }
            return Ok(());
        }
        _ => {}
    }
    sqlx::query(
        "INSERT INTO observation (space, thing, field, source, value, as_of) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(space)
    .bind(obs.thing)
    .bind(obs.path.to_string())
    .bind(source)
    .bind(&obs.value)
    .bind(obs.as_of)
    .execute(&mut *conn)
    .await
    .db()?;
    if latest.is_some_and(|(_, at)| obs.as_of < at) {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO observed_value (space, thing, field, source, value, as_of, received_at) \
         VALUES ($1, $2, $3, $4, $5, $6, now()) ON CONFLICT (space, thing, field, source) \
         DO UPDATE SET value = EXCLUDED.value, as_of = EXCLUDED.as_of, \
         received_at = EXCLUDED.received_at",
    )
    .bind(space)
    .bind(obs.thing)
    .bind(obs.path.to_string())
    .bind(source)
    .bind(&obs.value)
    .bind(obs.as_of)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

#[derive(Debug, Clone, FromRow)]
struct RawRow {
    field: String,
    source: String,
    value: Option<Value>,
    as_of: Timestamp,
    received_at: Timestamp,
}

#[derive(Debug, Clone, FromRow)]
struct DriftRow {
    thing: Uuid,
    id_text: String,
    kind: String,
    field: String,
    intended: Value,
    observed: Value,
    source: String,
    as_of: Timestamp,
    since: Timestamp,
    reported: bool,
}

const DRIFT_PAGE: &str = "SELECT d.thing, t.id_text, t.kind, d.field, d.intended, d.observed, \
     d.source, d.as_of, d.since, d.reported FROM drift d JOIN thing t ON t.ulid = d.thing \
     WHERE d.space = $1 AND ($2::text IS NULL OR t.kind = $2) \
     AND ($3::text IS NULL OR d.field = $3) AND (d.thing, d.field) > ($4, $5) \
     ORDER BY d.thing, d.field LIMIT $6";

const RAW_ROWS_SQL: &str = "SELECT field, source, value, as_of, received_at FROM observation \
     WHERE space = $1 AND thing = $2 AND ($3::text IS NULL OR field = $3) \
     AND ($4::text IS NULL OR source = $4) AND ($5::timestamptz IS NULL OR as_of <= $5) \
     AND received_at >= now() - make_interval(secs => $6) \
     ORDER BY received_at DESC, as_of DESC LIMIT $7";

impl Engine {
    /// The words of main of a space, with packs and secret schemes.
    pub async fn main_words(
        &self,
        conn: &mut Conn,
        space: &SpaceName,
        row: &SpaceRow,
    ) -> Result<(Uuid, WordSet)> {
        let main = state::main_branch(conn, row.id).await.db()?.id;
        let words = WordSet::load(conn, space, row.id, main, main)
            .await?
            .with_packs(self.packs.clone())
            .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
        Ok((main, words))
    }

    /// Refuses a source that the service of the call does not list.
    async fn check_source(&self, conn: &mut Conn, actor: &Actor, source: &str) -> Result<()> {
        if actor.kind() != SubjectKind::Service {
            return Ok(());
        }
        let sources: Option<Vec<String>> =
            sqlx::query_scalar("SELECT sources FROM service WHERE subject = $1")
                .bind(actor.subject.uuid())
                .fetch_optional(conn)
                .await
                .db()?;
        if sources.is_some_and(|list| list.iter().any(|s| s == source)) {
            Ok(())
        } else {
            Err(Problem::new(Code::ObserveSource)
                .detail(format!("the service may not report the source {source}")))
        }
    }

    /// The thing of an observation item: by id or by a key. The thing
    /// needs a record in main of the space.
    async fn item_target(
        &self,
        conn: &mut Conn,
        space: i16,
        main: Uuid,
        item: &ObservationItem,
    ) -> Result<std::result::Result<(Uuid, WordName), String>> {
        let thing = match (&item.thing, &item.key) {
            (Some(id), None) => Some(id.uuid()),
            (None, Some(key)) => {
                let Some((name, value)) = key.split_once(':') else {
                    return Ok(Err("a key is <name>:<value>".into()));
                };
                self.thing_by_key(conn, name, value)
                    .await?
                    .map(|row| row.ulid)
            }
            _ => return Ok(Err("give thing or key".into())),
        };
        let Some(thing) = thing else {
            return Ok(Err("no such thing".into()));
        };
        let kind: Option<String> = sqlx::query_scalar(
            "SELECT t.kind FROM record r JOIN thing t ON t.ulid = r.thing \
             WHERE r.space = $1 AND r.branch = $2 AND r.thing = $3 AND NOT r.deleted",
        )
        .bind(space)
        .bind(main)
        .bind(thing)
        .fetch_optional(conn)
        .await
        .db()?;
        match kind.and_then(|k| k.parse().ok()) {
            Some(kind) => Ok(Ok((thing, kind))),
            None => Ok(Err("the thing has no record in main of the space".into())),
        }
    }

    /// The interface of a host by its `name`: a record in main that
    /// refers to the host. See [`Engine::interfaces_of`].
    async fn interface_target(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
        host: Uuid,
        name: &str,
    ) -> Result<std::result::Result<(Uuid, WordName), String>> {
        let mut rx = self
            .read_cx(conn, actor, Some(space), Default::default())
            .await?;
        let view = self.view_trusted(conn, &mut rx, space).await?;
        let hosts = self.read_records(conn, &rx, &view, &[host]).await?;
        let found = self
            .interfaces_of(conn, &rx, &view, &hosts)
            .await?
            .into_iter()
            .map(|(_, iface)| iface)
            .find(|iface| {
                iface
                    .values
                    .iter()
                    .any(|(p, v)| p.field == "name" && v.as_str() == Some(name))
            });
        Ok(match found {
            Some(iface) => Ok((iface.id.uuid(), iface.kind)),
            None => Err(format!("the thing has no interface {name}")),
        })
    }

    /// `observations.post`: stores the observations of one source. A bad
    /// item goes to `rejected`; the others count as `accepted`. The meter
    /// counts both only for a call that succeeds, so a retry of a failed
    /// call counts its items once.
    pub async fn observations_post(
        &self,
        actor: &Actor,
        space: &SpaceName,
        batch: &ObservationBatch,
    ) -> Result<ObservationResult> {
        if batch.items.len() > ITEMS_PER_POST {
            return Err(Problem::validation(
                "/items",
                format!("at most {ITEMS_PER_POST} items"),
            ));
        }
        if !bembel_core::id::is_short_name(&batch.source) {
            return Err(Problem::validation("/source", "a source is a short name"));
        }
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let row = self.space(conn, space).await?;
        if !self
            .access
            .can(conn, actor, Some(space), Permission::ObserveWrite)
            .await?
        {
            return Err(Problem::denied(Permission::ObserveWrite));
        }
        self.check_source(conn, actor, &batch.source).await?;
        let (main, words) = self.main_words(conn, space, &row).await?;
        let now = self.clock.now();
        let mut fields = KindFields::default();
        let mut result = ObservationResult::default();
        let mut accepted = Vec::new();
        for (index, item) in batch.items.iter().enumerate() {
            let mut target = self.item_target(conn, row.id, main, item).await?;
            if let (Ok((host, _)), Some(name)) = (&target, &item.interface) {
                target = self
                    .interface_target(conn, actor, space, *host, name)
                    .await?;
            }
            let checked = match target {
                Err(reason) => Err(reason),
                Ok(_) if item.as_of > now + CLOCK_SKEW => {
                    Err("as_of lies in the future".to_owned())
                }
                Ok((thing, kind)) => {
                    let defs = fields.of(&words, &kind);
                    check_observed(&words, defs, &item.field, &batch.source, &item.value).map(
                        |value| Observation {
                            thing,
                            path: item.field.clone(),
                            value,
                            as_of: item.as_of,
                        },
                    )
                }
            };
            match checked {
                Ok(obs) => accepted.push(obs),
                Err(reason) => result.rejected.push(RejectedObservation { index, reason }),
            }
        }
        result.accepted = accepted.len();
        self.observe(actor, space, &row, main, &words, &batch.source, &accepted)
            .await?;
        self.meter
            .observations(space, &batch.source, "accepted", accepted.len() as u64);
        self.meter.observations(
            space,
            &batch.source,
            "rejected",
            result.rejected.len() as u64,
        );
        Ok(result)
    }

    /// Stores checked observations of one source and refreshes the drift
    /// of their fields. The caller counts them when the call succeeds.
    #[allow(clippy::too_many_arguments)]
    pub async fn observe(
        &self,
        actor: &Actor,
        space: &SpaceName,
        row: &SpaceRow,
        main: Uuid,
        words: &WordSet,
        source: &str,
        items: &[Observation],
    ) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let now = self.clock.now();
        let mut tx = self.pool.begin().await.db()?;
        let mut pairs = BTreeSet::new();
        for obs in items {
            store(&mut tx, row.id, source, obs).await?;
            pairs.insert((obs.thing, obs.path.clone()));
        }
        let pending = refresh_drift(&mut tx, row.id, main, words, &pairs, now).await?;
        tx.commit().await.db()?;
        if !pending.is_empty() {
            self.drift_apply(actor, space, &pending).await?;
        }
        Ok(())
    }

    /// The write step of drift: reports due drift and clears ended drift
    /// in one write on main. It returns the count of events.
    async fn drift_apply(
        &self,
        actor: &Actor,
        space: &SpaceName,
        pending: &[(Uuid, FieldPath)],
    ) -> Result<usize> {
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let changed = apply_drift(cx, pending).await?;
                Ok(changed.len())
            })
        })
        .await
    }

    /// The spaces that have observed values or drift rows.
    pub async fn drift_spaces(&self) -> Result<Vec<SpaceName>> {
        let mut conn = self.pool.acquire().await.db()?;
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT s.name FROM space s WHERE \
             EXISTS (SELECT 1 FROM observed_value o WHERE o.space = s.id) \
             OR EXISTS (SELECT 1 FROM drift d WHERE d.space = s.id) ORDER BY s.name",
        )
        .fetch_all(&mut *conn)
        .await
        .db()?;
        names
            .iter()
            .map(|n| n.parse().map_err(Problem::internal))
            .collect()
    }

    /// Recomputes the drift of a space: rows that exist and fields of mode
    /// `both` with observed values. It reports drift that became due and
    /// clears drift that ended, for example when an observation became
    /// older than `max_age`. Workers call it. It returns the count of
    /// things with a new drift event.
    pub async fn drift_sweep(&self, actor: &Actor, space: &SpaceName) -> Result<usize> {
        let mut tx = self.pool.begin().await.db()?;
        let row = self.space(&mut tx, space).await?;
        let (main, words) = self.main_words(&mut tx, space, &row).await?;
        let pairs = drift_pairs(&mut tx, row.id, &words).await?;
        let now = self.clock.now();
        let pending = refresh_drift(&mut tx, row.id, main, &words, &pairs, now).await?;
        // The worker checks its lease here.
        crate::write::before_commit(&mut tx, &()).await?;
        tx.commit().await.db()?;
        if pending.is_empty() {
            return Ok(0);
        }
        self.drift_apply(actor, space, &pending).await
    }

    /// `observations.list`: the latest value of each source and the raw
    /// rows inside the retention of one record.
    pub async fn observations_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        thing: Ulid,
        query: &ObservationsQuery,
    ) -> Result<ObservationList> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        self.require_read(conn, actor, space).await?;
        let row = self.space(conn, space).await?;
        let uuid = bembel_core::id::to_uuid(thing);
        self.check_thing_visible(conn, actor, uuid).await?;
        let (main, words) = self.main_words(conn, space, &row).await?;
        let thing_row = state::thing(conn, uuid)
            .await
            .db()?
            .ok_or_else(|| Problem::not_found(format!("no thing {thing}")))?;
        let present: Option<bool> = sqlx::query_scalar(
            "SELECT deleted FROM record WHERE space = $1 AND branch = $2 AND thing = $3",
        )
        .bind(row.id)
        .bind(main)
        .bind(uuid)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        if present != Some(false) {
            return Err(Problem::not_found(format!("no record {thing} in {space}")));
        }
        let field = query.field.as_ref().map(ToString::to_string);
        let wanted = |path: &str, source: &str| {
            field.as_deref().is_none_or(|f| f == path)
                && query.source.as_deref().is_none_or(|s| s == source)
        };
        let latest: Vec<_> = observed_rows(conn, row.id, &[uuid], query.as_of)
            .await?
            .into_iter()
            .filter(|r| wanted(&r.field, &r.source))
            .collect();
        let now = query.as_of.unwrap_or_else(|| self.clock.now());
        let mut chosen: BTreeMap<&str, String> = BTreeMap::new();
        for path in latest.iter().map(|r| r.field.as_str()) {
            if chosen.contains_key(path) {
                continue;
            }
            let Some(def) = path
                .parse::<FieldPath>()
                .ok()
                .and_then(|p| WordLookup::field(&words, &p).cloned())
            else {
                continue;
            };
            let rows = latest
                .iter()
                .filter(|r| r.field == path)
                .map(|r| (r.source.as_str(), r.value.as_ref(), r.as_of));
            if let Some((source, _, _)) = effective(&def, rows, now) {
                chosen.insert(path, source.to_owned());
            }
        }
        let redact = |path: &str, value: Option<Value>| -> Value {
            let hidden = actor.is_agent()
                && path
                    .parse::<FieldPath>()
                    .ok()
                    .and_then(|p| {
                        WordLookup::field(&words, &p).map(FieldDef::is_redacted_for_agents)
                    })
                    .unwrap_or(false);
            if hidden {
                Value::String(REDACTED.into())
            } else {
                value.unwrap_or(Value::Null)
            }
        };
        let fault = |what: &str| Problem::internal(format!("observation of {thing}: bad {what}"));
        let mut entries = Vec::new();
        for r in &latest {
            entries.push(ObservationEntry {
                field: r.field.parse().map_err(|_| fault("field"))?,
                effective: chosen.get(r.field.as_str()) == Some(&r.source),
                source: r.source.clone(),
                value: redact(&r.field, r.value.clone()),
                as_of: r.as_of,
                received_at: r.received_at,
            });
        }
        let retention = self.config.observations.retention.as_secs_f64();
        let raw: Vec<RawRow> = sqlx::query_as(RAW_ROWS_SQL)
            .bind(row.id)
            .bind(uuid)
            .bind(&field)
            .bind(&query.source)
            .bind(query.as_of)
            .bind(retention)
            .bind(RAW_ROWS)
            .fetch_all(conn)
            .await
            .db()?;
        let raw = raw
            .into_iter()
            .map(|r| {
                Ok(ObservationEntry {
                    field: r.field.parse().map_err(|_| fault("field"))?,
                    effective: false,
                    value: redact(&r.field, r.value),
                    source: r.source,
                    as_of: r.as_of,
                    received_at: r.received_at,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ObservationList {
            thing: thing_row.id_text.parse().map_err(|_| fault("id"))?,
            latest: entries,
            raw,
        })
    }

    /// `drift.list`: the drift rows of a space, in thing order.
    pub async fn drift_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &DriftQuery,
    ) -> Result<Page<DriftItem>> {
        let size = bembel_core::dto::read::page_size(query.page_size)?;
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        self.require_read(conn, actor, space).await?;
        let row = self.space(conn, space).await?;
        let filter = json!({"op": "drift.list", "space": space, "kind": query.kind,
            "field": query.field});
        let bad_token = || Problem::invalid_request("page_token is not valid");
        let (thing, field) =
            match PageToken::read(self, query.page_token.as_deref(), &filter)?.as_deref() {
                Some([Value::String(t), Value::String(f)]) => {
                    (t.parse::<Uuid>().map_err(|_| bad_token())?, f.clone())
                }
                Some(_) => return Err(bad_token()),
                None => (Uuid::nil(), String::new()),
            };
        let rows: Vec<DriftRow> = sqlx::query_as(DRIFT_PAGE)
            .bind(row.id)
            .bind(query.kind.as_ref().map(ToString::to_string))
            .bind(query.field.as_ref().map(ToString::to_string))
            .bind(thing)
            .bind(field)
            .bind(i64::from(size) + 1)
            .fetch_all(&mut *conn)
            .await
            .db()?;
        let words = if actor.is_agent() {
            Some(self.main_words(conn, space, &row).await?.1)
        } else {
            None
        };
        let more = rows.len() > size as usize;
        let fault = |what: &str| Problem::internal(format!("drift row: bad {what}"));
        let mut items = Vec::new();
        for r in rows.iter().take(size as usize) {
            let path: FieldPath = r.field.parse().map_err(|_| fault("field"))?;
            let hidden = words.as_ref().is_some_and(|w| {
                WordLookup::field(w, &path).is_none_or(FieldDef::is_redacted_for_agents)
            });
            let shown = |v: &Value| {
                if hidden {
                    Value::String(REDACTED.into())
                } else {
                    v.clone()
                }
            };
            items.push(DriftItem {
                thing: r.id_text.parse().map_err(|_| fault("id"))?,
                kind: r.kind.parse().map_err(|_| fault("kind"))?,
                field: path,
                intended: shown(&r.intended),
                observed: ObservedValue {
                    value: shown(&r.observed),
                    source: r.source.clone(),
                    as_of: r.as_of,
                },
                since: r.since,
                reported: r.reported,
            });
        }
        let next = if more {
            rows.get(size as usize - 1)
                .map(|r| PageToken::write(self, &filter, vec![json!(r.thing), json!(r.field)]))
        } else {
            None
        };
        Ok(Page {
            items,
            next_page_token: next,
            count: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::field::{Drift, FieldType};

    fn at(hour: i8) -> Timestamp {
        jiff::civil::date(2030, 1, 1)
            .at(hour, 0, 0, 0)
            .in_tz("UTC")
            .unwrap()
            .timestamp()
            .into()
    }

    fn both(sources: &[&str]) -> FieldDef {
        FieldDef {
            mode: Mode::Both,
            sources: sources.iter().map(|s| (*s).to_owned()).collect(),
            ..FieldDef::of(FieldType::String)
        }
    }

    #[test]
    fn the_first_fresh_source_wins() {
        let def = both(&["ansible", "chef"]);
        let a = json!("rocky-9.4");
        let c = json!("rocky-9.5");
        let rows = vec![("chef", Some(&c), at(10)), ("ansible", Some(&a), at(8))];
        let pick = effective(&def, rows.clone(), at(12)).unwrap();
        assert_eq!(pick.0, "ansible");
        // Older than max_age: the next source wins.
        let later =
            at(12) + days(7) + SignedDuration::from_hours(1) - SignedDuration::from_hours(3);
        let pick = effective(&def, rows, later).unwrap();
        assert_eq!(pick.0, "chef");
    }

    #[test]
    fn without_sources_the_newest_value_wins() {
        let def = both(&[]);
        let a = json!(1);
        let b = json!(2);
        let rows = vec![("a", Some(&a), at(8)), ("b", Some(&b), at(9))];
        assert_eq!(effective(&def, rows, at(10)).unwrap().0, "b");
        let none: Vec<(&str, Option<&Value>, Timestamp)> = vec![("a", None, at(8))];
        assert!(effective(&def, none, at(10)).is_none());
    }

    #[test]
    fn drift_settings_have_defaults() {
        let mut def = both(&["ansible"]);
        assert_eq!(drift_after(&def), SignedDuration::ZERO);
        assert_eq!(drift_level(&def), Level::Warning);
        assert_eq!(max_age(&def), days(7));
        def.drift = Some(Drift {
            level: Level::Stop,
            task: true,
            after: Some("PT2H".into()),
        });
        def.max_age = Some("P1D".into());
        assert_eq!(drift_after(&def), SignedDuration::from_hours(2));
        assert_eq!(drift_level(&def), Level::Stop);
        assert_eq!(max_age(&def), days(1));
    }

    #[test]
    fn observed_values_are_checked() {
        let words = WordSet::new("cfg".parse().unwrap(), Vec::new());
        let path: FieldPath = "config/host.os-image".parse().unwrap();
        let mut fields = BTreeMap::new();
        fields.insert(path.clone(), both(&["ansible"]));
        let ok = check_observed(&words, &fields, &path, "ansible", &json!("rocky-9.5"));
        assert_eq!(ok.unwrap(), json!("rocky-9.5"));
        let err = check_observed(&words, &fields, &path, "chef", &json!("rocky-9.5"));
        assert!(err.unwrap_err().contains("no source chef"));
        let err = check_observed(&words, &fields, &path, "ansible", &json!(7));
        assert!(err.is_err());
        let other: FieldPath = "config/host.fqdn".parse().unwrap();
        fields.insert(other.clone(), FieldDef::of(FieldType::String));
        let err = check_observed(&words, &fields, &other, "ansible", &json!("x"));
        assert!(err.unwrap_err().contains("not observed"));
    }
}
