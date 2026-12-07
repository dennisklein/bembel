//! Reads of records: get, history, backlinks, contexts. See `design/data-model#history`.
//!
//! A read resolves its context once per call: for each space it reads, the
//! main branch, the branch overlay and the `seq` of an `as_of` read. See
//! `design/data-model#contexts-and-as-of`.

pub mod requests;
pub mod screens;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bembel_core::access::SubjectKind;
use bembel_core::dto::read::{ContextParams, HistoryQuery, RecordGetQuery, RecordView};
use bembel_core::event::{CloudEvent, Event, EventType};
use bembel_core::id::{BranchId, ChangeSetId, CommandId, FieldPath, ThingId, Ulid, WordName};
use bembel_core::record::{Backlink, ObservedValue, Record};
use bembel_core::word::Declaration;
use bembel_core::{
    Actor, BranchSel, Code, Context, Page, PageParams, Permission, Problem, Result, SpaceName,
    SubjectId, Timestamp, Values,
};
use bembel_rules::RuleContext;
use bembel_store::landscape::{self, SpaceRow};
use bembel_store::state::{self, BranchRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::branches::readable;
use crate::commands::EventWords;
use crate::engine::Engine;
use crate::query::{Columns, PageToken};
use crate::wordset::WordSet;

/// One space as a read sees it.
#[derive(Debug, Clone)]
pub struct SpaceView {
    pub row: SpaceRow,
    pub name: SpaceName,
    /// The id of the main branch.
    pub main: Uuid,
    /// The branch overlay. `None` reads main.
    pub branch: Option<BranchRow>,
    /// The `seq` of an `as_of` read of main.
    pub as_of_seq: Option<i64>,
    /// The words of the space as the context sees them.
    pub words: WordSet,
}

impl SpaceView {
    pub fn id(&self) -> i16 {
        self.row.id
    }

    /// The branch whose rows win: the overlay, else main.
    pub fn overlay(&self) -> Uuid {
        self.branch.as_ref().map_or(self.main, |b| b.id)
    }

    /// The variable `ctx` of expressions in this space.
    pub fn rule_context(&self) -> RuleContext {
        RuleContext {
            space: self.name.clone(),
            branch: self.branch.as_ref().map_or_else(
                || "main".to_owned(),
                |b| BranchId::from_uuid(b.id).to_string(),
            ),
            change_set: self
                .branch
                .as_ref()
                .and_then(|b| b.change_set)
                .map(|cs| ChangeSetId::from_uuid(cs).to_string()),
        }
    }
}

/// The context of one read call: the views of the spaces that it reads.
pub struct ReadCx<'a> {
    pub actor: &'a Actor,
    pub params: ContextParams,
    /// The space of the call. `as_of_seq` applies to it.
    pub call_space: Option<SpaceName>,
    branch: Option<BranchRow>,
    change_set: Vec<BranchRow>,
    views: HashMap<SpaceName, Option<Arc<SpaceView>>>,
}

impl ReadCx<'_> {
    pub fn context(&self) -> Context {
        self.params.context.unwrap_or_default()
    }

    /// True for an `as_of` read. Edits are off.
    pub fn is_as_of(&self) -> bool {
        self.params.as_of.is_some() || self.params.as_of_seq.is_some()
    }

    /// The `seq` of each space that an `as_of` read used.
    pub fn as_of_seqs(&self) -> BTreeMap<SpaceName, i64> {
        self.views
            .iter()
            .filter_map(|(name, view)| Some((name.clone(), view.as_ref()?.as_of_seq?)))
            .collect()
    }

    /// The views that the call loaded, by name.
    pub fn loaded(&self) -> impl Iterator<Item = &Arc<SpaceView>> {
        self.views.values().flatten()
    }
}

/// A record row as reads load it, with its registry columns.
#[derive(Debug, Clone, FromRow)]
pub struct ReadRow {
    pub thing: Uuid,
    pub id_text: String,
    pub kind: String,
    pub is_home: bool,
    pub vals: Value,
    pub estimates: Vec<String>,
    pub sketch: bool,
    pub lc_state: Option<String>,
    pub seq: i64,
    pub deleted: bool,
}

macro_rules! read_columns {
    ($seq:literal) => {
        concat!(
            "r.thing, t.id_text, t.kind, r.is_home, r.vals, r.estimates, r.sketch, r.lc_state, ",
            $seq,
            " AS seq, r.deleted"
        )
    };
}

const MANY_CURRENT: &str = concat!(
    "SELECT DISTINCT ON (r.thing) ",
    read_columns!("r.seq"),
    " FROM record r JOIN thing t ON t.ulid = r.thing ",
    "WHERE r.space = $1 AND r.thing = ANY($2) AND r.branch IN ($3, $4) ",
    "ORDER BY r.thing, (r.branch = $3) DESC"
);

const MANY_AS_OF: &str = concat!(
    "SELECT ",
    read_columns!("lower(r.seqs)"),
    " FROM record_history r JOIN thing t ON t.ulid = r.thing ",
    "WHERE r.space = $1 AND r.thing = ANY($2) AND r.branch = $3 AND r.seqs @> $4::bigint ",
    "ORDER BY r.thing"
);

/// The records of a kind on one branch, in ULID order, after a ULID. The
/// rows of a branch overlay include its tombstones.
const KIND_PAGE: &str = concat!(
    "SELECT ",
    read_columns!("r.seq"),
    " FROM thing t JOIN record r ON r.space = $1 AND r.branch = $2 AND r.thing = t.ulid ",
    "WHERE t.home_space = $3 AND t.kind = $4 AND t.ulid > $5 ORDER BY t.ulid LIMIT $6"
);

const KIND_PAGE_AS_OF: &str = concat!(
    "SELECT ",
    read_columns!("lower(r.seqs)"),
    " FROM thing t JOIN record_history r ON r.space = $1 AND r.branch = $2 AND r.thing = t.ulid ",
    "AND r.seqs @> $7::bigint ",
    "WHERE t.home_space = $3 AND t.kind = $4 AND t.ulid > $5 AND NOT r.deleted ",
    "ORDER BY t.ulid LIMIT $6"
);

const KIND_COUNT: &str = concat!(
    "SELECT count(*) FROM (SELECT DISTINCT ON (r.thing) r.deleted ",
    "FROM thing t JOIN record r ON r.space = $1 AND r.branch IN ($2, $3) AND r.thing = t.ulid ",
    "WHERE t.home_space = $4 AND t.kind = $5 ORDER BY r.thing, (r.branch = $2) DESC) x ",
    "WHERE NOT x.deleted"
);

const KIND_COUNT_AS_OF: &str = concat!(
    "SELECT count(*) FROM thing t JOIN record_history r ON r.space = $1 AND r.branch = $2 ",
    "AND r.thing = t.ulid AND r.seqs @> $5::bigint ",
    "WHERE t.home_space = $3 AND t.kind = $4 AND NOT r.deleted"
);

/// One page of candidates of a kind.
#[derive(Debug, Clone, Default)]
pub struct KindPage {
    pub rows: Vec<ReadRow>,
    /// The last ULID that the page covers. The next page starts after it.
    pub last: Option<Uuid>,
    /// True when more candidates may follow.
    pub more: bool,
}

/// The thing a kind names in a read: its home space and its full name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindKey {
    pub home: i16,
    pub kind: WordName,
}

/// The record answer of a row. A bad row is a fault.
pub fn record_of_row(view: &SpaceView, row: &ReadRow) -> Result<Record> {
    let fault = |what: &str| Problem::internal(format!("record {}: bad {what}", row.thing));
    Ok(Record {
        id: row.id_text.parse().map_err(|_| fault("id"))?,
        space: view.name.clone(),
        kind: row.kind.parse().map_err(|_| fault("kind"))?,
        state: row.lc_state.clone(),
        sketch: row.sketch,
        seq: row.seq,
        is_home: row.is_home,
        values: serde_json::from_value::<Values>(row.vals.clone()).map_err(|_| fault("values"))?,
        estimates: row
            .estimates
            .iter()
            .map(|p| p.parse().map_err(|_| fault("estimates")))
            .collect::<Result<_>>()?,
        observed: BTreeMap::new(),
        fields: BTreeMap::new(),
        allowed: Vec::new(),
        denied: Vec::new(),
    })
}

/// True when the path names a `sensitive` or `secret-ref` field.
pub(crate) fn is_redacted(words: &WordSet, path: &FieldPath) -> bool {
    use bembel_rules::WordLookup;
    WordLookup::field(words, path).is_some_and(|def| def.is_redacted_for_agents())
}

/// Replaces the `sensitive` and `secret-ref` values of a value map with
/// `"[redacted]"`.
pub(crate) fn redact_values(words: &WordSet, values: &mut Values) {
    for (path, value) in values.iter_mut() {
        if is_redacted(words, path) {
            *value = Value::String(bembel_core::value::REDACTED.into());
        }
    }
}

/// Replaces `sensitive` and `secret-ref` values with `"[redacted]"`. Every
/// answer to an agent passes it.
pub fn redact(words: &WordSet, record: &mut Record) {
    redact_values(words, &mut record.values);
    for (path, observed) in record.observed.iter_mut() {
        if is_redacted(words, path) {
            for item in observed {
                item.value = Value::String(bembel_core::value::REDACTED.into());
            }
        }
    }
}

/// A row of `observed_value`, or the newest raw row of a source.
#[derive(Debug, Clone, FromRow)]
pub struct ObservedRow {
    pub thing: Uuid,
    pub field: String,
    pub source: String,
    pub value: Option<Value>,
    pub as_of: Timestamp,
    pub received_at: Timestamp,
}

const OBSERVED_LATEST: &str = "SELECT thing, field, source, value, as_of, received_at \
     FROM observed_value WHERE space = $1 AND thing = ANY($2) ORDER BY thing, field, source";

const OBSERVED_AS_OF: &str = "SELECT DISTINCT ON (thing, field, source) thing, field, source, \
     value, as_of, received_at FROM (\
       SELECT thing, field, source, value, as_of, received_at FROM observation \
       WHERE space = $1 AND thing = ANY($2) AND as_of <= $3 \
       UNION ALL \
       SELECT thing, field, source, value, as_of, received_at FROM observed_value \
       WHERE space = $1 AND thing = ANY($2) AND as_of <= $3) o \
     ORDER BY thing, field, source, as_of DESC, received_at DESC";

/// The latest observed values of things, now or as of a time.
pub async fn observed_rows(
    conn: &mut Conn,
    space: i16,
    things: &[Uuid],
    as_of: Option<Timestamp>,
) -> Result<Vec<ObservedRow>> {
    match as_of {
        None => sqlx::query_as(OBSERVED_LATEST)
            .bind(space)
            .bind(things)
            .fetch_all(conn)
            .await
            .db(),
        Some(at) => sqlx::query_as(OBSERVED_AS_OF)
            .bind(space)
            .bind(things)
            .bind(at)
            .fetch_all(conn)
            .await
            .db(),
    }
}

/// The time of an `as_of` read of a view, for observed values.
fn view_time(rx: &ReadCx<'_>) -> Option<Timestamp> {
    rx.params.as_of
}

/// Sorts observed values by the priority order of the sources of their
/// field. Sources that the field does not list come last, by name.
pub fn order_by_sources(words: &WordSet, path: &FieldPath, items: &mut [ObservedValue]) {
    use bembel_rules::WordLookup;
    let sources: Vec<String> = WordLookup::field(words, path)
        .map(|def| def.sources.clone())
        .unwrap_or_default();
    let rank = |source: &str| {
        sources
            .iter()
            .position(|s| s == source)
            .unwrap_or(sources.len())
    };
    items.sort_by(|a, b| {
        rank(&a.source)
            .cmp(&rank(&b.source))
            .then_with(|| a.source.cmp(&b.source))
    });
}

impl Engine {
    /// True when the actor may read the space.
    pub async fn can_read(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
    ) -> Result<bool> {
        self.access
            .can(conn, actor, Some(space), Permission::SpaceRead)
            .await
    }

    /// Refuses a space that the actor cannot read with `404`.
    pub async fn require_read(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
    ) -> Result<()> {
        if self.can_read(conn, actor, space).await? {
            Ok(())
        } else {
            Err(Problem::not_found(format!("no space {space}")))
        }
    }

    /// Resolves the context of a read call. `space` is the space of the
    /// call; `as_of_seq` applies to it.
    pub async fn read_cx<'a>(
        &self,
        conn: &mut Conn,
        actor: &'a Actor,
        space: Option<&SpaceName>,
        params: ContextParams,
    ) -> Result<ReadCx<'a>> {
        let context = params.context.unwrap_or_default();
        let as_of = params.as_of.is_some() || params.as_of_seq.is_some();
        if as_of && context != Context::Main {
            let pointer = if params.as_of.is_some() {
                "/as_of"
            } else {
                "/as_of_seq"
            };
            return Err(Problem::validation(
                pointer,
                "as_of works on main only in this release",
            ));
        }
        if params.as_of_seq.is_some_and(|seq| seq < 0) {
            return Err(Problem::validation("/as_of_seq", "a seq is 0 or more"));
        }
        let mut rx = ReadCx {
            actor,
            params,
            call_space: space.cloned(),
            branch: None,
            change_set: Vec::new(),
            views: HashMap::new(),
        };
        match context {
            Context::Main => {}
            Context::Branch(id) => {
                let row = state::branch(conn, id.uuid())
                    .await
                    .db()?
                    .filter(|row| readable(actor, row))
                    .ok_or_else(|| Problem::not_found(format!("no branch {id}")))?;
                let space = landscape::space_by_id(conn, row.space)
                    .await
                    .db()?
                    .ok_or_else(|| Problem::not_found(format!("no branch {id}")))?;
                let name: SpaceName = space.name.parse().map_err(Problem::internal)?;
                self.require_read(conn, actor, &name)
                    .await
                    .map_err(|_| Problem::not_found(format!("no branch {id}")))?;
                if row.state == "joined" || row.state == "closed" {
                    return Err(Problem::new(Code::BranchNotOpen)
                        .detail(format!("the branch {id} is {}", row.state)));
                }
                rx.branch = Some(row);
            }
            Context::ChangeSet(id) => {
                let exists: Option<(Option<Timestamp>,)> =
                    sqlx::query_as("SELECT stopped_at FROM change_set WHERE id = $1")
                        .bind(id.uuid())
                        .fetch_optional(&mut *conn)
                        .await
                        .db()?;
                if exists.is_none() {
                    return Err(Problem::not_found(format!("no change set {id}")));
                }
                rx.change_set = sqlx::query_as(
                    "SELECT id, space, name, is_main, author, acts_for, change_set, visibility, \
                     state, opened_seq, joined_seq, head_seq, head_at FROM branch \
                     WHERE change_set = $1 AND state NOT IN ('joined', 'closed')",
                )
                .bind(id.uuid())
                .fetch_all(&mut *conn)
                .await
                .db()?;
            }
        }
        Ok(rx)
    }

    /// The view of a space in the context of the call. `None`: the actor
    /// cannot read the space. An unknown space gives `404`.
    pub async fn view(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        space: &SpaceName,
    ) -> Result<Option<Arc<SpaceView>>> {
        self.view_with(conn, rx, space, true).await
    }

    /// The view of a space without the read check. Only a caller that
    /// checked the access in another way uses it, for example for the
    /// record of a record-bound token.
    pub async fn view_trusted(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        space: &SpaceName,
    ) -> Result<Arc<SpaceView>> {
        self.view_with(conn, rx, space, false)
            .await?
            .ok_or_else(|| Problem::not_found(format!("no space {space}")))
    }

    async fn view_with(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        space: &SpaceName,
        check: bool,
    ) -> Result<Option<Arc<SpaceView>>> {
        if let Some(Some(view)) = rx.views.get(space) {
            return Ok(Some(view.clone()));
        }
        if check && rx.views.contains_key(space) {
            return Ok(None);
        }
        let row = self.space(conn, space).await?;
        if check && !self.can_read(conn, rx.actor, space).await? {
            rx.views.insert(space.clone(), None);
            return Ok(None);
        }
        let main = state::main_branch(conn, row.id).await.db()?.id;
        let branch = match &rx.branch {
            Some(b) if b.space == row.id => Some(b.clone()),
            _ => rx
                .change_set
                .iter()
                .find(|b| b.space == row.id && readable(rx.actor, b))
                .cloned(),
        };
        let as_of_seq = match (rx.params.as_of_seq, rx.params.as_of) {
            (Some(seq), _) if rx.call_space.as_ref() == Some(space) => Some(seq.min(row.last_seq)),
            (_, Some(at)) => Some(self.seq_at(conn, row.id, at).await?),
            _ => None,
        };
        let overlay = branch.as_ref().map_or(main, |b| b.id);
        // An `as_of` read reads main with the words of that time.
        let words = match as_of_seq {
            Some(seq) => WordSet::load_as_of(conn, space, row.id, main, seq).await?,
            None => WordSet::load(conn, space, row.id, overlay, main).await?,
        };
        let words = words
            .with_packs(self.packs.clone())
            .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
        let view = Arc::new(SpaceView {
            name: space.clone(),
            row,
            main,
            branch,
            as_of_seq,
            words,
        });
        rx.views.insert(space.clone(), Some(view.clone()));
        Ok(Some(view))
    }

    /// The view of the space of the call. A space that the actor cannot
    /// read gives `404`.
    pub async fn call_view(
        &self,
        conn: &mut Conn,
        rx: &mut ReadCx<'_>,
        space: &SpaceName,
    ) -> Result<Arc<SpaceView>> {
        self.view(conn, rx, space)
            .await?
            .ok_or_else(|| Problem::not_found(format!("no space {space}")))
    }

    /// The last `seq` of a space whose event time is at or before `at`.
    pub async fn seq_at(&self, conn: &mut Conn, space: i16, at: Timestamp) -> Result<i64> {
        sqlx::query_scalar("SELECT coalesce(max(seq), 0) FROM event WHERE space = $1 AND at <= $2")
            .bind(space)
            .bind(at)
            .fetch_one(conn)
            .await
            .db()
    }

    /// The rows of some things of a view. Tombstones and missing things
    /// are left out.
    pub async fn read_rows(
        &self,
        conn: &mut Conn,
        view: &SpaceView,
        things: &[Uuid],
    ) -> Result<Vec<ReadRow>> {
        let rows = self.view_rows(conn, view, things).await?;
        Ok(rows.into_iter().filter(|r| !r.deleted).collect())
    }

    /// The rows of some things of a view, with the tombstones of a branch
    /// and of the history.
    pub async fn view_rows(
        &self,
        conn: &mut Conn,
        view: &SpaceView,
        things: &[Uuid],
    ) -> Result<Vec<ReadRow>> {
        if things.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<ReadRow> = match view.as_of_seq {
            Some(seq) => {
                sqlx::query_as(MANY_AS_OF)
                    .bind(view.id())
                    .bind(things)
                    .bind(view.main)
                    .bind(seq)
                    .fetch_all(conn)
                    .await
            }
            None => {
                sqlx::query_as(MANY_CURRENT)
                    .bind(view.id())
                    .bind(things)
                    .bind(view.overlay())
                    .bind(view.main)
                    .fetch_all(conn)
                    .await
            }
        }
        .db()?;
        Ok(rows)
    }

    /// The records of some things of a view, with their observed values.
    pub async fn read_records(
        &self,
        conn: &mut Conn,
        rx: &ReadCx<'_>,
        view: &SpaceView,
        things: &[Uuid],
    ) -> Result<Vec<Record>> {
        let rows = self.read_rows(conn, view, things).await?;
        let mut records = rows
            .iter()
            .map(|row| record_of_row(view, row))
            .collect::<Result<Vec<_>>>()?;
        self.attach_observed(conn, rx, view, &mut records).await?;
        Ok(records)
    }

    /// One page of the candidates of a kind in a view, in ULID order.
    pub async fn kind_page(
        &self,
        conn: &mut Conn,
        view: &SpaceView,
        kind: &KindKey,
        after: Option<Uuid>,
        limit: i64,
    ) -> Result<KindPage> {
        let after = after.unwrap_or(Uuid::nil());
        let kind_text = kind.kind.to_string();
        let page = |rows: &Vec<ReadRow>| rows.len() as i64 >= limit;
        if let Some(seq) = view.as_of_seq {
            let rows: Vec<ReadRow> = sqlx::query_as(KIND_PAGE_AS_OF)
                .bind(view.id())
                .bind(view.main)
                .bind(kind.home)
                .bind(&kind_text)
                .bind(after)
                .bind(limit)
                .bind(seq)
                .fetch_all(conn)
                .await
                .db()?;
            let more = page(&rows);
            return Ok(KindPage {
                last: rows.last().map(|r| r.thing),
                rows,
                more,
            });
        }
        let main_rows: Vec<ReadRow> = sqlx::query_as(KIND_PAGE)
            .bind(view.id())
            .bind(view.main)
            .bind(kind.home)
            .bind(&kind_text)
            .bind(after)
            .bind(limit)
            .fetch_all(&mut *conn)
            .await
            .db()?;
        let Some(branch) = &view.branch else {
            let more = page(&main_rows);
            return Ok(KindPage {
                last: main_rows.last().map(|r| r.thing),
                rows: main_rows,
                more,
            });
        };
        let overlay_rows: Vec<ReadRow> = sqlx::query_as(KIND_PAGE)
            .bind(view.id())
            .bind(branch.id)
            .bind(kind.home)
            .bind(&kind_text)
            .bind(after)
            .bind(limit)
            .fetch_all(conn)
            .await
            .db()?;
        // A full list may miss rows after its last thing; the page ends at
        // the lower of the two bounds.
        let bound = [&main_rows, &overlay_rows]
            .iter()
            .filter(|rows| page(rows))
            .filter_map(|rows| rows.last().map(|r| r.thing))
            .min();
        let mut merged: BTreeMap<Uuid, ReadRow> = BTreeMap::new();
        for row in main_rows.into_iter().chain(overlay_rows) {
            merged.insert(row.thing, row);
        }
        let last = bound.or_else(|| merged.keys().next_back().copied());
        let rows = merged
            .into_values()
            .filter(|r| bound.is_none_or(|b| r.thing <= b))
            .filter(|r| !r.deleted)
            .collect();
        Ok(KindPage {
            rows,
            last,
            more: bound.is_some(),
        })
    }

    /// The count of the records of a kind in a view.
    pub async fn kind_count(
        &self,
        conn: &mut Conn,
        view: &SpaceView,
        kind: &KindKey,
    ) -> Result<u64> {
        let count: i64 = match view.as_of_seq {
            Some(seq) => {
                sqlx::query_scalar(KIND_COUNT_AS_OF)
                    .bind(view.id())
                    .bind(view.main)
                    .bind(kind.home)
                    .bind(kind.kind.to_string())
                    .bind(seq)
                    .fetch_one(conn)
                    .await
            }
            None => {
                sqlx::query_scalar(KIND_COUNT)
                    .bind(view.id())
                    .bind(view.overlay())
                    .bind(view.main)
                    .bind(kind.home)
                    .bind(kind.kind.to_string())
                    .fetch_one(conn)
                    .await
            }
        }
        .db()?;
        Ok(u64::try_from(count).unwrap_or_default())
    }

    /// Adds the observed values to records of one view: now, or as of the
    /// time of the read.
    pub async fn attach_observed(
        &self,
        conn: &mut Conn,
        rx: &ReadCx<'_>,
        view: &SpaceView,
        records: &mut [Record],
    ) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let things: Vec<Uuid> = records.iter().map(|r| r.id.uuid()).collect();
        let rows = observed_rows(conn, view.id(), &things, view_time(rx)).await?;
        let mut by_thing: HashMap<Uuid, BTreeMap<FieldPath, Vec<ObservedValue>>> = HashMap::new();
        for row in rows {
            let (Ok(path), Some(value)) = (row.field.parse::<FieldPath>(), row.value) else {
                continue;
            };
            by_thing
                .entry(row.thing)
                .or_default()
                .entry(path)
                .or_default()
                .push(ObservedValue {
                    value,
                    source: row.source,
                    as_of: row.as_of,
                });
        }
        for record in records.iter_mut() {
            if let Some(mut observed) = by_thing.remove(&record.id.uuid()) {
                for (path, items) in observed.iter_mut() {
                    order_by_sources(&view.words, path, items);
                }
                record.observed = observed;
            }
        }
        Ok(())
    }

    /// The command ops that the actor may send for records of a view.
    pub async fn allowed_ops(
        &self,
        conn: &mut Conn,
        rx: &ReadCx<'_>,
        view: &SpaceView,
        records: &mut [Record],
    ) -> Result<()> {
        if rx.is_as_of() || records.is_empty() {
            return Ok(());
        }
        let can_write = self
            .access
            .can(conn, rx.actor, Some(&view.name), Permission::BranchWrite)
            .await?;
        if !can_write {
            return Ok(());
        }
        for record in records.iter_mut() {
            let mut ops = vec!["record.update".to_owned()];
            if !record.observed.is_empty() {
                ops.push("record.adopt".into());
            }
            let has_life_cycle = matches!(
                view.words.get(&record.kind).map(|w| &w.declaration),
                Some(Declaration::Kind(kind)) if kind.life_cycle.is_some()
            );
            if record.is_home && has_life_cycle {
                ops.push("record.set-state".into());
            }
            if record.is_home {
                ops.push("record.retire".into());
            }
            record.allowed = ops;
        }
        Ok(())
    }

    /// `records.get`: one record in a context, with observed values,
    /// computed columns, `allowed` and `denied`.
    pub async fn record_get(
        &self,
        actor: &Actor,
        space: &SpaceName,
        thing: Ulid,
        query: &RecordGetQuery,
    ) -> Result<RecordView> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let mut rx = self
            .read_cx(conn, actor, Some(space), query.context_params())
            .await?;
        let view = self.call_view(conn, &mut rx, space).await?;
        let uuid = bembel_core::id::to_uuid(thing);
        self.check_thing_visible(conn, actor, uuid).await?;
        let mut records = self.read_records(conn, &rx, &view, &[uuid]).await?;
        if records.is_empty() {
            return Err(Problem::not_found(format!("no record {thing} in {space}")));
        }
        let kind_ref = records[0].kind.clone().into();
        let columns = Columns::resolve(
            self,
            conn,
            &mut rx,
            &view,
            &kind_ref,
            &query.fields,
            &Default::default(),
            "/fields",
        )
        .await?;
        columns
            .fill(self, conn, &mut rx, &view, &mut records, None)
            .await?;
        self.allowed_ops(conn, &rx, &view, &mut records).await?;
        let mut record = records.remove(0);
        if actor.is_agent() {
            redact(&view.words, &mut record);
        }
        Ok(RecordView {
            record,
            as_of_seq: rx.as_of_seqs(),
        })
    }

    /// `410` for a discarded thing; `404` for an unknown thing.
    pub async fn check_thing_visible(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        thing: Uuid,
    ) -> Result<()> {
        let row = state::thing(conn, thing)
            .await
            .db()?
            .ok_or_else(|| Problem::not_found("no such thing"))?;
        match row.state.as_str() {
            "discarded" => Err(Problem::new(Code::Gone).detail("the thing was discarded")),
            "proposed" => {
                let branch = match row.branch {
                    Some(id) => state::branch(conn, id).await.db()?,
                    None => None,
                };
                if branch.is_some_and(|b| readable(actor, &b)) {
                    Ok(())
                } else {
                    Err(Problem::not_found("no such thing"))
                }
            }
            _ => Ok(()),
        }
    }

    /// `records.history`: the events of one record, newest first. An
    /// agent gets `[redacted]` for `sensitive` and `secret-ref` values.
    pub async fn record_history(
        &self,
        actor: &Actor,
        space: &SpaceName,
        thing: Ulid,
        query: &HistoryQuery,
    ) -> Result<Page<CloudEvent>> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let row = self.space(conn, space).await?;
        self.require_read(conn, actor, space).await?;
        let uuid = bembel_core::id::to_uuid(thing);
        self.check_thing_visible(conn, actor, uuid).await?;
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()?;
        let filter = json!({"op": "records.history", "space": space, "thing": thing.to_string(),
            "branch": query.branch.map(|b| b.to_string())});
        let token = PageToken::read(self, query.page_token.as_deref(), &filter)?;
        let before = match token.as_ref().and_then(|t| t.first()) {
            Some(value) => value
                .as_i64()
                .ok_or_else(|| Problem::invalid_request("page_token is not valid"))?,
            None => i64::MAX,
        };
        let branch = match query.branch {
            None => None,
            Some(sel) => {
                let row = self.branch(conn, &row, &sel).await?;
                if !readable(actor, &row) {
                    // The answer of an unknown branch.
                    return Err(Problem::not_found(format!("no branch {sel} in {space}")));
                }
                Some(row.id)
            }
        };
        let rows: Vec<HistoryRow> = sqlx::query_as(HISTORY)
            .bind(row.id)
            .bind(uuid)
            .bind(branch)
            .bind(before)
            .bind(i64::from(size))
            .fetch_all(&mut *conn)
            .await
            .db()?;
        let next = (rows.len() as u32 >= size)
            .then(|| rows.last().map(|r| r.seq))
            .flatten();
        let rows: Vec<HistoryRow> = rows
            .into_iter()
            .filter(|r| r.is_main || r.readable(actor))
            .collect();
        // An agent gets `[redacted]` for hidden values, as in `events.list`.
        let words = if actor.is_agent() {
            let branches = rows.iter().map(|r| r.branch);
            Some(EventWords::load(conn, space, row.id, branches).await?)
        } else {
            None
        };
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let mut event = row.cloud_event(self, space)?;
            if let Some(words) = &words {
                words.redact(row.branch, &mut event.data);
            }
            items.push(event);
        }
        Ok(Page {
            items,
            next_page_token: next.map(|seq| PageToken::write(self, &filter, vec![json!(seq)])),
            count: None,
        })
    }

    /// `records.backlinks`: the records of main in readable spaces whose
    /// value names the thing.
    pub async fn backlinks(
        &self,
        actor: &Actor,
        space: &SpaceName,
        thing: Ulid,
        page: &PageParams,
    ) -> Result<Page<Backlink>> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        self.space(conn, space).await?;
        self.require_read(conn, actor, space).await?;
        let uuid = bembel_core::id::to_uuid(thing);
        self.check_thing_visible(conn, actor, uuid).await?;
        let id_text: String = state::thing(conn, uuid)
            .await
            .db()?
            .map(|t| t.id_text)
            .ok_or_else(|| Problem::not_found("no such thing"))?;
        let size = page.size()?;
        let filter = json!({"op": "records.backlinks", "thing": thing.to_string()});
        let token = PageToken::read(self, page.page_token.as_deref(), &filter)?;
        let (after_space, after_thing, after_field) = match token.as_deref() {
            Some([s, t, f]) => (
                s.as_i64().and_then(|s| i16::try_from(s).ok()),
                t.as_str().and_then(|t| t.parse::<Uuid>().ok()),
                f.as_str().map(str::to_owned),
            ),
            Some(_) => return Err(Problem::invalid_request("page_token is not valid")),
            None => (Some(i16::MIN), Some(Uuid::nil()), Some(String::new())),
        };
        let (Some(after_space), Some(after_thing), Some(after_field)) =
            (after_space, after_thing, after_field)
        else {
            return Err(Problem::invalid_request("page_token is not valid"));
        };
        let rows: Vec<(i16, Uuid, String, String)> = sqlx::query_as(BACKLINKS)
            .bind(&id_text)
            .bind(uuid)
            .bind(after_space)
            .bind(after_thing)
            .bind(&after_field)
            .bind(i64::from(size))
            .bind(thing.to_string())
            .fetch_all(&mut *conn)
            .await
            .db()?;
        let next = (rows.len() as u32 >= size)
            .then(|| {
                rows.last()
                    .map(|(s, t, _, f)| vec![json!(s), json!(t), json!(f)])
            })
            .flatten();
        let mut readable: HashMap<i16, Option<SpaceName>> = HashMap::new();
        let mut items = Vec::new();
        for (space_id, _, id_text, field) in rows {
            if let std::collections::hash_map::Entry::Vacant(entry) = readable.entry(space_id) {
                let name = match landscape::space_by_id(conn, space_id).await.db()? {
                    Some(row) => row.name.parse::<SpaceName>().ok(),
                    None => None,
                };
                let name = match name {
                    Some(name) if self.can_read(conn, actor, &name).await? => Some(name),
                    _ => None,
                };
                entry.insert(name);
            }
            let Some(Some(space)) = readable.get(&space_id) else {
                continue;
            };
            let (Ok(thing), Ok(field)) = (id_text.parse::<ThingId>(), field.parse::<FieldPath>())
            else {
                continue;
            };
            items.push(Backlink {
                space: space.clone(),
                thing,
                field,
            });
        }
        Ok(Page {
            items,
            next_page_token: next.map(|key| PageToken::write(self, &filter, key)),
            count: None,
        })
    }
}

const BACKLINKS: &str = "SELECT r.space, r.thing, t.id_text, kv.key \
     FROM record r JOIN branch b ON b.id = r.branch AND b.is_main \
     JOIN thing t ON t.ulid = r.thing \
     CROSS JOIN LATERAL jsonb_each(r.vals) kv \
     WHERE strpos(r.vals::text, $7) > 0 AND kv.value = to_jsonb($1::text) AND r.thing <> $2 \
     AND (r.space, r.thing, kv.key) > ($3, $4, $5) \
     ORDER BY r.space, r.thing, kv.key LIMIT $6";

const HISTORY: &str = "SELECT e.seq, e.branch, coalesce(b.is_main, false) AS is_main, \
     b.visibility, b.author, b.acts_for AS branch_acts_for, b.change_set, e.command, \
     e.type AS etype, t.id_text, e.word, e.payload, e.actor, sa.kind AS actor_kind, e.acts_for, \
     sf.kind AS acts_for_kind, e.origin, e.call_id, e.at \
     FROM event e LEFT JOIN branch b ON b.id = e.branch \
     LEFT JOIN thing t ON t.ulid = e.thing \
     LEFT JOIN subject sa ON sa.id = e.actor LEFT JOIN subject sf ON sf.id = e.acts_for \
     WHERE e.space = $1 AND e.thing = $2 AND ($3::uuid IS NULL OR e.branch = $3) AND e.seq < $4 \
     ORDER BY e.seq DESC LIMIT $5";

/// An event row with what its CloudEvents form needs.
#[derive(Debug, Clone, FromRow)]
pub struct HistoryRow {
    pub seq: i64,
    pub branch: Uuid,
    pub is_main: bool,
    pub visibility: Option<String>,
    pub author: Option<Uuid>,
    pub branch_acts_for: Option<Uuid>,
    pub change_set: Option<Uuid>,
    pub command: Option<Uuid>,
    pub etype: String,
    pub id_text: Option<String>,
    pub word: Option<String>,
    pub payload: Value,
    pub actor: Uuid,
    pub actor_kind: Option<String>,
    pub acts_for: Option<Uuid>,
    pub acts_for_kind: Option<String>,
    pub origin: String,
    pub call_id: Option<String>,
    pub at: Timestamp,
}

impl HistoryRow {
    fn readable(&self, actor: &Actor) -> bool {
        let row = BranchRow {
            id: self.branch,
            space: 0,
            name: String::new(),
            is_main: self.is_main,
            author: self.author,
            acts_for: self.branch_acts_for,
            change_set: self.change_set,
            visibility: self.visibility.clone().unwrap_or_else(|| "private".into()),
            state: String::new(),
            opened_seq: 0,
            joined_seq: None,
            head_seq: 0,
            head_at: None,
        };
        readable(actor, &row)
    }

    /// The CloudEvents form. A subject that no table holds is a system
    /// worker.
    pub fn cloud_event(&self, engine: &Engine, space: &SpaceName) -> Result<CloudEvent> {
        let fault = |what: &str| Problem::internal(format!("event {}: bad {what}", self.seq));
        let subject = |id: Uuid, kind: Option<&String>| {
            let kind = kind
                .and_then(|k| k.parse::<SubjectKind>().ok())
                .unwrap_or(SubjectKind::System);
            SubjectId::new(kind, bembel_core::id::from_uuid(id))
        };
        let event = Event {
            space: space.clone(),
            seq: self.seq,
            branch: if self.is_main {
                "main".into()
            } else {
                BranchId::from_uuid(self.branch).to_string()
            },
            command: self.command.map(CommandId::from_uuid),
            etype: self.etype.parse::<EventType>().map_err(|_| fault("type"))?,
            thing: match &self.id_text {
                Some(text) => Some(text.parse().map_err(|_| fault("thing"))?),
                None => None,
            },
            word: match &self.word {
                Some(text) => Some(text.parse().map_err(|_| fault("word"))?),
                None => None,
            },
            payload: self.payload.clone(),
            actor: subject(self.actor, self.actor_kind.as_ref()),
            acts_for: self
                .acts_for
                .map(|id| subject(id, self.acts_for_kind.as_ref())),
            origin: self.origin.parse().map_err(|_| fault("origin"))?,
            change_set: self.change_set.map(ChangeSetId::from_uuid),
            call_id: self.call_id.clone(),
            at: self.at,
        };
        Ok(event.to_cloud_event(engine.instance(), &engine.config.public_url))
    }
}

/// The branch selector of a context for one space, for messages.
pub fn context_branch(view: &SpaceView) -> BranchSel {
    view.branch.as_ref().map_or(BranchSel::Main, |b| {
        BranchSel::Id(BranchId::from_uuid(b.id))
    })
}
