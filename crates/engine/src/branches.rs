//! Branches: create, list, get, diff, close, and `conflict.resolve`. See
//! `design/branch-and-join#branches`.
//!
//! Each change of a branch runs in a write transaction on main of its
//! space: it holds the sequence lock. The events of the branch carry the
//! id of the branch.

use std::collections::BTreeSet;

use bembel_core::branch::{
    Branch, BranchState, DiffItem, HoldState, RecordDiff, Visibility, WordDiff,
};
use bembel_core::command::{ConflictResolve, Take};
use bembel_core::dto::branches::{AuthorFilter, BranchCreate, BranchesQuery, Reason};
use bembel_core::event::{Event, EventType};
use bembel_core::id::{
    BranchId, ChangeSetId, FieldPath, HoldId, SpaceName, ThingId, ThingRef, WordName, from_uuid,
    is_branch_name, to_uuid,
};
use bembel_core::page::{Page, PageParams};
use bembel_core::value::check_value;
use bembel_core::word::{Declaration, Word};
use bembel_core::{
    Actor, BranchSel, Code, Hold, Permission, Problem, Result, SubjectId, SubjectKind, Timestamp,
    Values,
};
use bembel_rules::WordLookup;
use bembel_store::landscape::SpaceRow;
use bembel_store::state::{self, BranchRow, RecordRow, WordRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::engine::Engine;
use crate::merge::{word_path_get, word_path_set};
use crate::pack::{HoldChange, RecordChange, RecordState};
use crate::project;
use crate::wordset::word_of_row;
use crate::write::WriteCx;

/// A branch row with the name of its space and the kinds of its subjects.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct BranchFull {
    #[sqlx(flatten)]
    pub row: BranchRow,
    pub space_name: String,
    pub author_kind: Option<String>,
    pub acts_for_kind: Option<String>,
}

/// The select of a [`BranchFull`], with a tail.
macro_rules! select_branch {
    ($tail:literal) => {
        concat!(
            "SELECT b.id, b.space, b.name, b.is_main, b.author, b.acts_for, b.change_set, ",
            "b.visibility, b.state, b.opened_seq, b.joined_seq, b.head_seq, b.head_at, ",
            "s.name AS space_name, sa.kind AS author_kind, sf.kind AS acts_for_kind ",
            "FROM branch b JOIN space s ON s.id = b.space ",
            "LEFT JOIN subject sa ON sa.id = b.author ",
            "LEFT JOIN subject sf ON sf.id = b.acts_for ",
            $tail
        )
    };
}

impl BranchFull {
    /// The contract form. A bad stored row is a fault.
    pub fn answer(&self) -> Result<Branch> {
        let row = &self.row;
        let subject = |id: Option<Uuid>, kind: &Option<String>| -> Result<Option<SubjectId>> {
            let Some(id) = id else { return Ok(None) };
            let kind = match kind {
                Some(kind) => kind.parse().map_err(Problem::internal)?,
                // A subject that no row holds; the id stays.
                None => SubjectKind::Person,
            };
            Ok(Some(SubjectId::new(kind, from_uuid(id))))
        };
        Ok(Branch {
            id: BranchId::from_uuid(row.id),
            space: self.space_name.parse().map_err(Problem::internal)?,
            name: row.name.clone(),
            is_main: row.is_main,
            author: subject(row.author, &self.author_kind)?,
            acts_for: subject(row.acts_for, &self.acts_for_kind)?,
            change_set: row.change_set.map(ChangeSetId::from_uuid),
            visibility: row.visibility.parse().map_err(Problem::internal)?,
            state: state_of(row)?,
            opened_seq: row.opened_seq,
            joined_seq: row.joined_seq,
        })
    }
}

/// The state of a branch row.
pub(crate) fn state_of(row: &BranchRow) -> Result<BranchState> {
    row.state.parse().map_err(Problem::internal)
}

/// Loads one branch with its answer data.
pub(crate) async fn load_branch(conn: &mut Conn, id: Uuid) -> Result<Option<BranchFull>> {
    sqlx::query_as(select_branch!("WHERE b.id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await
        .db()
}

/// The branches of a change set, in space name order.
pub(crate) async fn branches_of_change_set(conn: &mut Conn, cs: Uuid) -> Result<Vec<BranchFull>> {
    sqlx::query_as(select_branch!("WHERE b.change_set = $1 ORDER BY s.name"))
        .bind(cs)
        .fetch_all(conn)
        .await
        .db()
}

/// True when the actor opened the branch or is the person it acts for.
pub(crate) fn is_own(actor: &Actor, row: &BranchRow) -> bool {
    let me = Some(actor.subject.uuid());
    row.author == me || row.acts_for == me
}

/// True when the actor sees the branch. A private branch is seen only by
/// its author and the person it acts for.
pub(crate) fn sees(actor: &Actor, row: &BranchRow) -> bool {
    row.visibility != Visibility::Private.as_str() || is_own(actor, row)
}

/// The branch of a path that the actor sees, under the lock of `cx`, or
/// `404`.
pub(crate) async fn branch_in(cx: &mut WriteCx<'_>, branch: &BranchSel) -> Result<BranchRow> {
    let row = cx.engine.branch(cx.conn, cx.space, branch).await?;
    if sees(cx.actor, &row) {
        Ok(row)
    } else {
        Err(Problem::not_found(format!("no branch {branch}")))
    }
}

/// Refuses main for an operation of a branch.
pub(crate) fn not_main(row: &BranchRow, what: &str) -> Result<()> {
    if row.is_main {
        Err(Problem::invalid_request(format!("main has no {what}")))
    } else {
        Ok(())
    }
}

/// `409 branch.not-open` with the state of the branch.
pub(crate) fn wrong_state(row: &BranchRow, what: &str) -> Problem {
    Problem::new(Code::BranchNotOpen)
        .detail(format!("the branch is {}; {what}", row.state))
        .with("state", row.state.clone())
}

/// An agent changes only branches that it opened.
pub(crate) fn agent_owns(actor: &Actor, row: &BranchRow, permission: Permission) -> Result<()> {
    if actor.is_agent() && row.author != Some(actor.subject.uuid()) {
        Err(Problem::denied(permission).detail("an agent changes only branches that it opened"))
    } else {
        Ok(())
    }
}

/// Emits an event on a branch of the space of `cx` and moves the head of
/// that branch. `cx` stays on its own branch.
pub(crate) async fn emit_on(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    etype: EventType,
    thing: Option<&ThingId>,
    word: Option<&WordName>,
    payload: Value,
) -> Result<Event> {
    let mut on = WriteCx {
        engine: cx.engine,
        conn: &mut *cx.conn,
        actor: cx.actor,
        space: cx.space,
        space_name: cx.space_name.clone(),
        branch,
        main: cx.main,
        lock: &mut *cx.lock,
        words: &mut *cx.words,
        command: None,
        events: Vec::new(),
        touched: BTreeSet::new(),
        words_touched: BTreeSet::new(),
    };
    let seq = on.emit(etype, thing, word, payload).await?;
    let at = on.now();
    let event = on
        .events
        .pop()
        .ok_or_else(|| Problem::internal("no event"))?;
    state::set_branch_head(cx.conn, branch.id, seq, at)
        .await
        .db()?;
    Ok(event)
}

/// What a new branch gets.
#[derive(Debug, Clone)]
pub(crate) struct NewBranch {
    pub name: String,
    pub visibility: Visibility,
    pub change_set: Option<Uuid>,
}

/// Opens a branch in the space of `cx` with the event `branch.opened`.
/// The caller checks the name and the change set.
pub(crate) async fn open_branch(cx: &mut WriteCx<'_>, new: &NewBranch) -> Result<BranchRow> {
    let mut row = BranchRow {
        id: to_uuid(cx.engine.ids.ulid()),
        space: cx.space.id,
        name: new.name.clone(),
        is_main: false,
        author: Some(cx.actor.subject.uuid()),
        acts_for: cx.actor.acts_for.map(|s| s.uuid()),
        change_set: new.change_set,
        visibility: new.visibility.to_string(),
        state: BranchState::Open.to_string(),
        opened_seq: 0,
        joined_seq: None,
        head_seq: 0,
        head_at: None,
    };
    let payload = json!({
        "name": new.name,
        "visibility": new.visibility,
        "change_set": new.change_set.map(|cs| ChangeSetId::from_uuid(cs).to_string()),
    });
    let event = emit_on(cx, &row, EventType::BranchOpened, None, None, payload).await?;
    row.opened_seq = event.seq;
    row.head_seq = event.seq;
    row.head_at = Some(event.at);
    state::insert_branch(cx.conn, &row).await.db()?;
    Ok(row)
}

/// Checks the name of a new branch: its form, and that no branch of the
/// space has it.
pub(crate) async fn check_new_name(cx: &mut WriteCx<'_>, name: &str) -> Result<()> {
    if !is_branch_name(name) || name == "main" {
        return Err(Problem::validation(
            "/name",
            "a branch name matches ^[a-z0-9][a-z0-9._/-]{0,63}$ and is not main",
        ));
    }
    let taken: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM branch WHERE space = $1 AND name = $2")
            .bind(cx.space.id)
            .bind(name)
            .fetch_optional(&mut *cx.conn)
            .await
            .db()?;
    if taken.is_some() {
        return Err(Problem::validation(
            "/name",
            "a branch of the space has this name",
        ));
    }
    Ok(())
}

/// Refuses a new branch of an agent at its limit of open branches.
pub(crate) async fn check_agent_limit(cx: &mut WriteCx<'_>) -> Result<()> {
    if !cx.actor.is_agent() {
        return Ok(());
    }
    let (open,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM branch WHERE author = $1 AND state IN ('open', 'review', 'approved')",
    )
    .bind(cx.actor.subject.uuid())
    .fetch_one(&mut *cx.conn)
    .await
    .db()?;
    let max = i64::from(cx.engine.config.agents.max_open_branches);
    if open >= max {
        return Err(Problem::validation(
            "/name",
            format!("an agent has at most {max} open branches"),
        ));
    }
    Ok(())
}

/// A row of `hold` with its pool and its integer span.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct HoldFull {
    pub id: Uuid,
    pub space: i16,
    pub space_name: String,
    pub pool: Uuid,
    pub pool_name: String,
    pub change_set: Option<Uuid>,
    pub branch: Option<Uuid>,
    pub expires_at: Option<Timestamp>,
    pub state: String,
    pub pool_text: Option<String>,
    pub pool_kind: Option<String>,
    pub lower: Option<i64>,
    pub upper: Option<i64>,
}

macro_rules! select_hold {
    ($tail:literal) => {
        concat!(
            "SELECT DISTINCT ON (h.id) h.id, h.space, s.name AS space_name, h.pool, h.pool_name, ",
            "h.change_set, h.branch, h.expires_at, h.state, t.id_text AS pool_text, ",
            "t.kind AS pool_kind, lower(ps.span) AS lower, upper(ps.span) AS upper ",
            "FROM hold h JOIN space s ON s.id = h.space LEFT JOIN thing t ON t.ulid = h.pool ",
            "LEFT JOIN pool_span ps ON ps.hold = h.id AND ps.on_main AND NOT ps.deleted ",
            $tail,
            " ORDER BY h.id"
        )
    };
}

impl HoldFull {
    /// The contract form. A span of an integer pool is `{from, to}`;
    /// spans of pack pools are `null` here.
    pub fn answer(&self) -> Result<Hold> {
        let pool = match &self.pool_text {
            Some(text) if self.pool_name.is_empty() => text.clone(),
            Some(text) => format!("{text}#{}", self.pool_name),
            None => self.pool.to_string(),
        };
        let span = match (self.lower, self.upper) {
            (Some(from), Some(upper)) => json!({"from": from, "to": upper - 1}),
            _ => Value::Null,
        };
        Ok(Hold {
            id: HoldId::from_uuid(self.id),
            space: self.space_name.parse().map_err(Problem::internal)?,
            pool,
            span,
            change_set: self.change_set.map(ChangeSetId::from_uuid),
            branch: self.branch.map(BranchId::from_uuid),
            expires_at: self.expires_at,
            state: self.state.parse().map_err(Problem::internal)?,
        })
    }
}

/// The active holds of a branch.
pub(crate) async fn holds_of_branch(conn: &mut Conn, branch: Uuid) -> Result<Vec<HoldFull>> {
    sqlx::query_as(select_hold!("WHERE h.branch = $1 AND h.state = 'active'"))
        .bind(branch)
        .fetch_all(conn)
        .await
        .db()
}

/// The holds of a change set; with `space`, only the active ones there.
pub(crate) async fn holds_of_change_set(
    conn: &mut Conn,
    cs: Uuid,
    space: Option<i16>,
) -> Result<Vec<HoldFull>> {
    match space {
        None => sqlx::query_as(select_hold!("WHERE h.change_set = $1"))
            .bind(cs)
            .fetch_all(conn)
            .await
            .db(),
        Some(space) => sqlx::query_as(select_hold!(
            "WHERE h.change_set = $1 AND h.space = $2 AND h.state = 'active'"
        ))
        .bind(cs)
        .bind(space)
        .fetch_all(conn)
        .await
        .db(),
    }
}

/// Ends holds of the space of `cx`: the packs end their rows, else the
/// span rows of the integer pool go. Each hold gets an event on main.
pub(crate) async fn end_holds(
    cx: &mut WriteCx<'_>,
    holds: &[HoldFull],
    end: HoldState,
) -> Result<()> {
    let etype = match end {
        HoldState::Converted => EventType::HoldConverted,
        HoldState::Expired => EventType::HoldExpired,
        HoldState::Released | HoldState::Active => EventType::HoldReleased,
    };
    for hold in holds.iter().filter(|h| h.space == cx.space.id) {
        let answer = hold.answer()?;
        let mut handled = false;
        if let (Some(text), Some(kind)) = (&hold.pool_text, &hold.pool_kind) {
            let pool: ThingId = text.parse().map_err(Problem::internal)?;
            let pool_kind: WordName = kind.parse().map_err(Problem::internal)?;
            let change = HoldChange {
                hold: &answer,
                pool: &pool,
                pool_kind: &pool_kind,
                ended: true,
            };
            let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
            for pack in packs {
                handled |= pack.project_hold(cx, &change).await?;
            }
        }
        if !handled {
            sqlx::query("DELETE FROM pool_span WHERE hold = $1")
                .bind(hold.id)
                .execute(&mut *cx.conn)
                .await
                .db()?;
        }
        sqlx::query("UPDATE hold SET state = $2 WHERE id = $1")
            .bind(hold.id)
            .bind(end.as_str())
            .execute(&mut *cx.conn)
            .await
            .db()?;
        let payload = json!({"hold": answer.id.to_string(), "pool": answer.pool, "state": end});
        cx.emit(etype, None, None, payload).await?;
    }
    Ok(())
}

/// Removes the pack rows and the primitive rows of a branch that ended.
pub(crate) async fn drop_branch_rows(cx: &mut WriteCx<'_>, branch: Uuid) -> Result<()> {
    let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
    for pack in packs {
        pack.drop_branch(cx.conn, cx.space.id, branch).await?;
    }
    for statement in [
        "DELETE FROM pool_span WHERE space = $1 AND branch = $2 AND NOT on_main",
        "DELETE FROM edge_end WHERE space = $1 AND branch = $2 AND NOT on_main",
    ] {
        sqlx::query(statement)
            .bind(cx.space.id)
            .bind(branch)
            .execute(&mut *cx.conn)
            .await
            .db()?;
    }
    Ok(())
}

/// Sets the state of a branch.
pub(crate) async fn set_state(conn: &mut Conn, branch: Uuid, state: BranchState) -> Result<()> {
    sqlx::query("UPDATE branch SET state = $2 WHERE id = $1")
        .bind(branch)
        .bind(state.as_str())
        .execute(conn)
        .await
        .db()
        .map(|_| ())
}

/// Closes a branch: its proposed things become `discarded`, its holds go,
/// its pack rows go. A closed branch keeps its events and its overlay.
pub(crate) async fn close_branch(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    reason: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE thing SET state = 'discarded', branch = NULL WHERE branch = $1 AND state = 'proposed'",
    )
    .bind(branch.id)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    let holds = holds_of_branch(cx.conn, branch.id).await?;
    end_holds(cx, &holds, HoldState::Released).await?;
    drop_branch_rows(cx, branch.id).await?;
    sqlx::query("DELETE FROM approval WHERE branch = $1")
        .bind(branch.id)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    set_state(cx.conn, branch.id, BranchState::Closed).await?;
    emit_on(
        cx,
        branch,
        EventType::BranchClosed,
        None,
        None,
        json!({"reason": reason}),
    )
    .await?;
    Ok(())
}

/// Reads a page token of the form `<prefix>:<text>`.
fn token_after<'a>(token: &'a Option<String>, prefix: &str) -> Option<&'a str> {
    token.as_deref()?.strip_prefix(prefix)?.strip_prefix(':')
}

impl Engine {
    /// Requires a permission in a space, with a connection of the pool.
    pub(crate) async fn require(
        &self,
        actor: &Actor,
        space: Option<&SpaceName>,
        permission: Permission,
    ) -> Result<()> {
        let mut conn = self.pool.acquire().await.db()?;
        self.access
            .require(&mut conn, actor, space, permission)
            .await
    }

    /// Loads a space and a branch that the actor sees, outside a write.
    pub(crate) async fn read_branch(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
    ) -> Result<(SpaceRow, BranchFull)> {
        let space_row = self.space(conn, space).await?;
        let row = self.branch(conn, &space_row, branch).await?;
        let full = load_branch(conn, row.id)
            .await?
            .ok_or_else(|| Problem::not_found(format!("no branch {branch}")))?;
        if !sees(actor, &full.row) {
            return Err(Problem::not_found(format!("no branch {branch}")));
        }
        Ok((space_row, full))
    }

    /// `branches.create`: opens a branch in a space.
    pub async fn branch_create(
        &self,
        actor: &Actor,
        space: &SpaceName,
        input: BranchCreate,
    ) -> Result<Branch> {
        self.require(actor, Some(space), Permission::BranchWrite)
            .await?;
        let row = self
            .write(actor, space, &BranchSel::Main, false, async |cx| {
                check_new_name(cx, &input.name).await?;
                check_agent_limit(cx).await?;
                let change_set = match input.change_set {
                    Some(cs) => {
                        crate::change_sets::check_joinable(cx, cs.uuid(), "/change_set").await?;
                        Some(cs.uuid())
                    }
                    None => None,
                };
                let new = NewBranch {
                    name: input.name.clone(),
                    visibility: input.visibility.unwrap_or(Visibility::Space),
                    change_set,
                };
                open_branch(cx, &new).await
            })
            .await?;
        let mut conn = self.pool.acquire().await.db()?;
        load_branch(&mut conn, row.id)
            .await?
            .ok_or_else(|| Problem::internal("the new branch is gone"))?
            .answer()
    }

    /// `branches.list`: the branches of a space that the actor sees, in id
    /// order.
    pub async fn branch_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: BranchesQuery,
    ) -> Result<Page<Branch>> {
        self.require(actor, Some(space), Permission::SpaceRead)
            .await?;
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()?;
        let after = match token_after(&query.page_token, "b") {
            Some(text) => Some(
                text.parse::<BranchId>()
                    .map_err(|_| Problem::invalid_request("bad page_token"))?
                    .uuid(),
            ),
            None if query.page_token.is_some() => {
                return Err(Problem::invalid_request("bad page_token"));
            }
            None => None,
        };
        let mut conn = self.pool.acquire().await.db()?;
        let space_row = self.space(&mut conn, space).await?;
        let author = query.author.map(|AuthorFilter::Me| actor.subject.uuid());
        let rows: Vec<BranchFull> = sqlx::query_as(select_branch!(
            "WHERE b.space = $1 AND ($2::uuid IS NULL OR b.id > $2) \
             AND ($3::text IS NULL OR b.state = $3) \
             AND ($4::uuid IS NULL OR b.author = $4) \
             AND (b.visibility = 'space' OR b.author = $5 OR b.acts_for = $5) \
             ORDER BY b.id LIMIT $6"
        ))
        .bind(space_row.id)
        .bind(after)
        .bind(query.state.map(|s| s.as_str()))
        .bind(author)
        .bind(actor.subject.uuid())
        .bind(i64::from(size))
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let next_page_token = (rows.len() == size as usize)
            .then(|| rows.last())
            .flatten()
            .map(|r| format!("b:{}", BranchId::from_uuid(r.row.id)));
        let items = rows.iter().map(BranchFull::answer).collect::<Result<_>>()?;
        Ok(Page {
            items,
            next_page_token,
            count: None,
        })
    }

    /// `branches.get`.
    pub async fn branch_get(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
    ) -> Result<Branch> {
        self.require(actor, Some(space), Permission::SpaceRead)
            .await?;
        let mut conn = self.pool.acquire().await.db()?;
        let (_, full) = self.read_branch(&mut conn, actor, space, branch).await?;
        full.answer()
    }

    /// `branches.diff`: the changed records, then the changed words, each
    /// with `base`, `ours` and `theirs`.
    pub async fn branch_diff(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        page: PageParams,
    ) -> Result<Page<DiffItem>> {
        self.require(actor, Some(space), Permission::SpaceRead)
            .await?;
        let size = page.size()? as usize;
        let mut conn = self.pool.acquire().await.db()?;
        let (space_row, full) = self.read_branch(&mut conn, actor, space, branch).await?;
        not_main(&full.row, "diff")?;
        let main = state::main_branch(&mut conn, space_row.id).await.db()?;
        let (record_after, word_after) = match &page.page_token {
            None => (None, None),
            Some(_) => match (
                token_after(&page.page_token, "r"),
                token_after(&page.page_token, "w"),
            ) {
                (Some(r), None) => (
                    Some(
                        r.parse::<Uuid>()
                            .map_err(|_| Problem::invalid_request("bad page_token"))?,
                    ),
                    None,
                ),
                (None, Some(w)) => (None, Some(w.to_owned())),
                _ => return Err(Problem::invalid_request("bad page_token")),
            },
        };
        let mut items = Vec::new();
        let mut last = None;
        if word_after.is_none() {
            let rows: Vec<RecordRow> = sqlx::query_as(
                "SELECT space, branch, thing, is_home, vals, estimates, sketch, lc_state, deleted, \
                 base, base_seq, seq FROM record WHERE space = $1 AND branch = $2 \
                 AND ($3::uuid IS NULL OR thing > $3) ORDER BY thing LIMIT $4",
            )
            .bind(space_row.id)
            .bind(full.row.id)
            .bind(record_after)
            .bind(size as i64)
            .fetch_all(&mut *conn)
            .await
            .db()?;
            for row in rows {
                let thing = state::thing(&mut conn, row.thing)
                    .await
                    .db()?
                    .ok_or_else(|| Problem::internal("a record without a thing"))?;
                let theirs = state::record(&mut conn, space_row.id, main.id, row.thing)
                    .await
                    .db()?;
                let values = |v: &Value| -> Result<Values> {
                    serde_json::from_value(v.clone()).map_err(Problem::internal)
                };
                items.push(DiffItem::Record(RecordDiff {
                    thing: thing.id_text.parse().map_err(Problem::internal)?,
                    kind: thing.kind.parse().map_err(Problem::internal)?,
                    base: row.base.as_ref().map(values).transpose()?,
                    ours: (!row.deleted).then(|| values(&row.vals)).transpose()?,
                    theirs: theirs
                        .filter(|t| !t.deleted)
                        .map(|t| values(&t.vals))
                        .transpose()?,
                }));
                last = Some(format!("r:{}", row.thing));
            }
        }
        if items.len() < size {
            let rows: Vec<WordRow> = sqlx::query_as(
                "SELECT space, branch, name, wtype, release, revision, state, published, body, \
                 base, base_seq, seq FROM word WHERE space = $1 AND branch = $2 \
                 AND ($3::text IS NULL OR name > $3) ORDER BY name LIMIT $4",
            )
            .bind(space_row.id)
            .bind(full.row.id)
            .bind(word_after.as_deref())
            .bind((size - items.len()) as i64)
            .fetch_all(&mut *conn)
            .await
            .db()?;
            for row in rows {
                let ours = word_of_row(&row)?;
                let main_rows: Vec<WordRow> = sqlx::query_as(
                    "SELECT space, branch, name, wtype, release, revision, state, published, body, \
                     base, base_seq, seq FROM word WHERE space = $1 AND branch = $2 AND name = $3",
                )
                .bind(space_row.id)
                .bind(main.id)
                .bind(&row.name)
                .fetch_all(&mut *conn)
                .await
                .db()?;
                let theirs = main_rows.first().map(word_of_row).transpose()?;
                let base = match &row.base {
                    Some(body) => {
                        Some(serde_json::from_value(body.clone()).map_err(Problem::internal)?)
                    }
                    None => crate::forecast::word_as_of(
                        &mut conn,
                        space_row.id,
                        main.id,
                        &row.name,
                        row.base_seq.unwrap_or(full.row.opened_seq),
                    )
                    .await?
                    .map(|w| w.declaration),
                };
                items.push(DiffItem::Word(WordDiff {
                    name: ours.name.clone(),
                    base,
                    ours: Some(ours.declaration),
                    theirs: theirs.map(|t| t.declaration),
                }));
                last = Some(format!("w:{}", row.name));
            }
        }
        let next_page_token = (items.len() == size).then_some(last).flatten();
        Ok(Page {
            items,
            next_page_token,
            count: None,
        })
    }

    /// `branches.close`: the author, the person it acts for, or a holder of
    /// `space.admin` closes an open branch.
    pub async fn branch_close(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: Reason,
    ) -> Result<Branch> {
        let row = self
            .write(actor, space, &BranchSel::Main, false, async |cx| {
                let row = branch_in(cx, branch).await?;
                not_main(&row, "close")?;
                let permission = if is_own(cx.actor, &row) {
                    Permission::JoinRequest
                } else {
                    Permission::SpaceAdmin
                };
                cx.engine
                    .access
                    .require(cx.conn, cx.actor, Some(&cx.space_name), permission)
                    .await?;
                agent_owns(cx.actor, &row, permission)?;
                match state_of(&row)? {
                    BranchState::Closed => return Ok(row),
                    BranchState::Joined => {
                        return Err(wrong_state(&row, "a joined branch stays joined"));
                    }
                    _ => {}
                }
                close_branch(cx, &row, input.reason.as_deref()).await?;
                Ok(row)
            })
            .await?;
        let mut conn = self.pool.acquire().await.db()?;
        load_branch(&mut conn, row.id)
            .await?
            .ok_or_else(|| Problem::internal("the branch is gone"))?
            .answer()
    }
}

/// Runs `conflict.resolve`: the branch takes a side of a listed conflict.
/// `index` is the place of the command in its batch. An empty `path` of a
/// record names the record as a whole.
pub async fn resolve_conflict(
    cx: &mut WriteCx<'_>,
    index: usize,
    command: &ConflictResolve,
) -> Result<()> {
    let fail = |member: &str, message: &str| {
        Problem::validation(format!("/commands/{index}/{member}"), message).at_command(index)
    };
    if cx.on_main() {
        return Err(fail("op", "conflict.resolve runs on a branch"));
    }
    if command.take == Take::Value && command.value.is_none() {
        return Err(fail("value", "take: value needs a value"));
    }
    match (&command.thing, &command.word) {
        (Some(ThingRef::Thing(id)), None) => resolve_record(cx, index, id, command).await,
        (Some(ThingRef::Batch(_)), None) => Err(fail("thing", "name a thing by its id")),
        (None, Some(name)) => resolve_word(cx, index, name, command).await,
        _ => Err(fail("thing", "give exactly one of thing and word")),
    }
}

/// The subject of the last event of main on a thing or a word.
async fn last_main_actor(
    cx: &mut WriteCx<'_>,
    thing: Option<Uuid>,
    word: Option<&str>,
) -> Result<Option<String>> {
    let row: Option<(Uuid, Option<String>)> = sqlx::query_as(
        "SELECT e.actor, s.kind FROM event e LEFT JOIN subject s ON s.id = e.actor \
         WHERE e.space = $1 AND e.branch = $2 \
         AND (($3::uuid IS NOT NULL AND e.thing = $3) OR ($4::text IS NOT NULL AND e.word = $4)) \
         ORDER BY e.seq DESC LIMIT 1",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(thing)
    .bind(word)
    .fetch_optional(&mut *cx.conn)
    .await
    .db()?;
    Ok(row.map(|(id, kind)| {
        let kind = kind.unwrap_or_else(|| SubjectKind::Person.to_string());
        format!("{kind}:{}", from_uuid(id))
    }))
}

async fn resolve_record(
    cx: &mut WriteCx<'_>,
    index: usize,
    id: &ThingId,
    command: &ConflictResolve,
) -> Result<()> {
    let fail = |member: &str, message: &str| {
        Problem::validation(format!("/commands/{index}/{member}"), message).at_command(index)
    };
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let row = state::record(cx.conn, space, branch, id.uuid())
        .await
        .db()?
        .ok_or_else(|| fail("thing", "the branch does not change the record"))?;
    let theirs_row = state::record(cx.conn, space, main, id.uuid())
        .await
        .db()?
        .filter(|r| !r.deleted);
    let thing = state::thing(cx.conn, id.uuid())
        .await
        .db()?
        .ok_or_else(|| Problem::not_found(format!("no thing {id}")))?;
    let kind_name: WordName = thing.kind.parse().map_err(Problem::internal)?;
    let kind = cx
        .words
        .get(&kind_name)
        .cloned()
        .unwrap_or_else(|| crate::forecast::stand_in_kind(&kind_name));
    let ours = (!row.deleted)
        .then(|| RecordState::of_row(&row))
        .transpose()?;
    let theirs = theirs_row.as_ref().map(RecordState::of_row).transpose()?;
    let base_values: Option<Values> = row
        .base
        .as_ref()
        .map(|b| serde_json::from_value(b.clone()).map_err(Problem::internal))
        .transpose()?;
    let notify = last_main_actor(cx, Some(id.uuid()), None).await?;
    let mut payload = json!({
        "thing": id.to_string(),
        "path": command.path,
        "take": command.take,
        "notify": notify,
    });

    if command.path.is_empty() {
        let changed_on_main = ours.is_none()
            && theirs
                .as_ref()
                .is_some_and(|t| Some(&t.values) != base_values.as_ref());
        let deleted_on_main = ours.is_some() && theirs.is_none() && base_values.is_some();
        if !changed_on_main && !deleted_on_main {
            return Err(fail("path", "the record has no conflict as a whole"));
        }
        match command.take {
            Take::Theirs => {
                let seq = cx
                    .emit(EventType::ConflictResolved, Some(id), None, payload)
                    .await?;
                let change = RecordChange {
                    id,
                    kind: &kind,
                    before: ours.as_ref(),
                    after: theirs.as_ref(),
                };
                project::remove_record(cx, &change, seq).await
            }
            Take::Ours if changed_on_main => {
                let seq = cx
                    .emit(EventType::ConflictResolved, Some(id), None, payload)
                    .await?;
                let theirs_row = theirs_row.ok_or_else(|| Problem::internal("no main row"))?;
                let new = RecordRow {
                    base: Some(theirs_row.vals.clone()),
                    base_seq: Some(theirs_row.seq),
                    seq,
                    ..row
                };
                let change = RecordChange {
                    id,
                    kind: &kind,
                    before: None,
                    after: None,
                };
                state::put_record(cx.conn, &new).await.db()?;
                cx.touched.insert(change.id.ulid);
                Ok(())
            }
            _ => Err(fail(
                "take",
                "main removed the record: take theirs, or name a field path",
            )),
        }
    } else {
        let path: FieldPath = command
            .path
            .parse()
            .map_err(|_| fail("path", "not a field path"))?;
        let ours = ours.ok_or_else(|| fail("path", "the branch removes the record"))?;
        let base = base_values.unwrap_or_default();
        let theirs_values = theirs.map(|t| t.values).unwrap_or_default();
        let (b, o, t) = (
            base.get(&path),
            ours.values.get(&path),
            theirs_values.get(&path),
        );
        if o == b || t == b || o == t {
            return Err(fail("path", "the field has no conflict"));
        }
        let mut new_base = base.clone();
        match t {
            Some(value) => new_base.insert(path.clone(), value.clone()),
            None => new_base.remove(&path),
        };
        let mut after = ours.clone();
        match command.take {
            Take::Ours => {}
            Take::Theirs => {
                match t {
                    Some(value) => after.values.insert(path.clone(), value.clone()),
                    None => after.values.remove(&path),
                };
            }
            Take::Value => {
                let value = command.value.clone().unwrap_or(Value::Null);
                let value = match WordLookup::field(&*cx.words, &path) {
                    Some(def) => check_value(def, &value, &*cx.words)
                        .map_err(|message| fail("value", &message))?,
                    None => return Err(fail("path", "the words have no such field")),
                };
                payload["value"] = value.clone();
                after.values.insert(path.clone(), value);
            }
        }
        after.estimates.retain(|p| after.values.contains_key(p));
        let seq = cx
            .emit(EventType::ConflictResolved, Some(id), None, payload)
            .await?;
        let new = RecordRow {
            vals: serde_json::to_value(&after.values).map_err(Problem::internal)?,
            estimates: after.estimates.iter().map(ToString::to_string).collect(),
            base: Some(serde_json::to_value(&new_base).map_err(Problem::internal)?),
            seq,
            ..row
        };
        let change = RecordChange {
            id,
            kind: &kind,
            before: Some(&ours),
            after: Some(&after),
        };
        project::put_record(cx, &change, &new).await
    }
}

async fn resolve_word(
    cx: &mut WriteCx<'_>,
    index: usize,
    name: &WordName,
    command: &ConflictResolve,
) -> Result<()> {
    let fail = |member: &str, message: &str| {
        Problem::validation(format!("/commands/{index}/{member}"), message).at_command(index)
    };
    if command.path.is_empty() {
        return Err(fail("path", "name a JSON pointer into the word"));
    }
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let one = |b: Uuid| {
        sqlx::query_as::<_, WordRow>(
            "SELECT space, branch, name, wtype, release, revision, state, published, body, base, \
             base_seq, seq FROM word WHERE space = $1 AND branch = $2 AND name = $3",
        )
        .bind(space)
        .bind(b)
        .bind(name.to_string())
    };
    let row = one(branch)
        .fetch_optional(&mut *cx.conn)
        .await
        .db()?
        .ok_or_else(|| fail("word", "the branch does not change the word"))?;
    let theirs = one(main).fetch_optional(&mut *cx.conn).await.db()?;
    let theirs_body = theirs
        .as_ref()
        .map(|t| t.body.clone())
        .unwrap_or(Value::Null);
    let opened: (i64,) = sqlx::query_as("SELECT opened_seq FROM branch WHERE id = $1")
        .bind(branch)
        .fetch_one(&mut *cx.conn)
        .await
        .db()?;
    let base_body = match &row.base {
        Some(body) => body.clone(),
        None => crate::forecast::word_as_of(
            cx.conn,
            space,
            main,
            &row.name,
            row.base_seq.unwrap_or(opened.0),
        )
        .await?
        .map(|w| serde_json::to_value(&w.declaration).unwrap_or(Value::Null))
        .unwrap_or(Value::Null),
    };
    let path = command.path.as_str();
    let (b, o, t) = (
        word_path_get(&base_body, path).cloned(),
        word_path_get(&row.body, path).cloned(),
        word_path_get(&theirs_body, path).cloned(),
    );
    if o == b || t == b || o == t {
        return Err(fail("path", "the word has no conflict at the path"));
    }
    let mut new_base = base_body.clone();
    if !word_path_set(&mut new_base, path, t.clone()) {
        new_base = theirs_body.clone();
    }
    let mut body = row.body.clone();
    let wanted = match command.take {
        Take::Ours => o,
        Take::Theirs => t,
        Take::Value => command.value.clone(),
    };
    if command.take != Take::Ours && !word_path_set(&mut body, path, wanted) {
        return Err(fail("path", "the path does not exist in the word"));
    }
    let declaration: Declaration = serde_json::from_value(body.clone())
        .map_err(|e| fail("value", &format!("the word is no valid declaration: {e}")))?;
    let notify = last_main_actor(cx, None, Some(&row.name)).await?;
    let payload = json!({
        "word": name.to_string(),
        "path": command.path,
        "take": command.take,
        "value": command.value,
        "notify": notify,
    });
    let seq = cx
        .emit(EventType::ConflictResolved, None, Some(name), payload)
        .await?;
    let new = WordRow {
        body,
        base: Some(new_base),
        seq,
        ..row
    };
    state::put_word(cx.conn, &new).await.db()?;
    let word: Word = Word {
        declaration,
        ..word_of_row(&new)?
    };
    cx.words_touched.insert(name.clone());
    cx.words.put(word);
    Ok(())
}
