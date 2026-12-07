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
use bembel_core::field::FieldType;
use bembel_core::id::{
    BranchId, ChangeSetId, FieldPath, SpaceName, ThingId, ThingRef, WordName, from_uuid,
    is_branch_name, to_uuid,
};
use bembel_core::page::{Page, PageParams};
use bembel_core::word::{Declaration, Word, WordState};
use bembel_core::{
    Actor, BranchSel, Code, Hold, Permission, Problem, Result, SubjectId, SubjectKind, Values,
};
use bembel_store::landscape::SpaceRow;
use bembel_store::state::{self, BranchRow, RecordRow, WordRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::declare::{self, Change};
use crate::engine::Engine;
use crate::merge::{merge_json, word_path_get, word_path_set};
use crate::pack::{RecordChange, RecordState};
use crate::query::PageToken;
use crate::read::redact_values;
use crate::wordset::{WordSet, word_of_row};
use crate::write::WriteCx;
use crate::{commands, findings, holds, patch, primitives, project, word_commands};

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
    ($($tail:expr),+) => {
        concat!(
            "SELECT b.id, b.space, b.name, b.is_main, b.author, b.acts_for, b.change_set, ",
            "b.visibility, b.state, b.opened_seq, b.joined_seq, b.head_seq, b.head_at, ",
            "s.name AS space_name, sa.kind AS author_kind, sf.kind AS acts_for_kind ",
            "FROM branch b JOIN space s ON s.id = b.space ",
            "LEFT JOIN subject sa ON sa.id = b.author ",
            "LEFT JOIN subject sf ON sf.id = b.acts_for ",
            $($tail),+
        )
    };
}

/// The SQL form of [`readable`] for the branch `b`. The parameter binds
/// [`readers`] of the actor.
macro_rules! readable_sql {
    ($ids:literal) => {
        concat!(
            "(b.is_main OR b.visibility = 'space' OR b.author = ANY(",
            $ids,
            "::uuid[]) OR b.acts_for = ANY(",
            $ids,
            "::uuid[]))"
        )
    };
}
pub(crate) use readable_sql;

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

/// The contract form of a branch by id. A write body uses it, so that the
/// answer comes from the transaction of the write.
pub(crate) async fn branch_answer(conn: &mut Conn, id: Uuid) -> Result<Branch> {
    load_branch(conn, id)
        .await?
        .ok_or_else(|| Problem::internal("the branch is gone"))?
        .answer()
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

/// The subjects whose private branches the actor reads: the actor, and
/// the person of an agent.
pub(crate) fn readers(actor: &Actor) -> Vec<Uuid> {
    let mut ids = vec![actor.subject.uuid()];
    ids.extend(
        actor
            .person()
            .map(|p| p.uuid())
            .filter(|p| !ids.contains(p)),
    );
    ids
}

/// True when the actor reads the branch, in a space that it reads. Main
/// and a branch with `space` visibility are open to all readers of the
/// space. A private branch is open only to its author and the person it
/// acts for; an agent reads what its person reads. Each read of a branch,
/// and each SQL filter through [`readable_sql`], uses this rule. A branch
/// that it hides gives the answer of an unknown branch. See
/// `design/branch-and-join#branches`.
pub fn readable(actor: &Actor, row: &BranchRow) -> bool {
    if row.is_main || row.visibility == Visibility::Space.as_str() {
        return true;
    }
    let ids = readers(actor);
    [row.author, row.acts_for]
        .into_iter()
        .flatten()
        .any(|id| ids.contains(&id))
}

/// The branch of a path that the actor reads, under the lock of `cx`, or
/// `404`.
pub(crate) async fn branch_in(cx: &mut WriteCx<'_>, branch: &BranchSel) -> Result<BranchRow> {
    let row = cx.engine.branch(cx.conn, cx.space, branch).await?;
    if readable(cx.actor, &row) {
        Ok(row)
    } else {
        // The answer of an unknown branch.
        Err(Problem::not_found(format!(
            "no branch {branch} in {}",
            cx.space.name
        )))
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
        join: None,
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

/// The holds of a change set in the contract form.
pub(crate) async fn holds_of_change_set(conn: &mut Conn, cs: Uuid) -> Result<Vec<Hold>> {
    let ids: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT h.id, s.name FROM hold h JOIN space s ON s.id = h.space \
         WHERE h.change_set = $1 ORDER BY h.id",
    )
    .bind(cs)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let mut holds = Vec::with_capacity(ids.len());
    for (id, space) in ids {
        let space: SpaceName = space.parse().map_err(Problem::internal)?;
        if let Some(row) = holds::hold_read(conn, id).await? {
            holds.push(row.to_hold(&space)?);
        }
    }
    Ok(holds)
}

/// Gives each ended hold its event on main.
async fn emit_ended(cx: &mut WriteCx<'_>, ended: &[Hold], end: HoldState) -> Result<()> {
    let etype = match end {
        HoldState::Converted => EventType::HoldConverted,
        HoldState::Expired => EventType::HoldExpired,
        HoldState::Released | HoldState::Active => EventType::HoldReleased,
    };
    for hold in ended {
        let pool: Option<ThingId> = hold.pool.split('#').next().and_then(|t| t.parse().ok());
        let payload = json!({"hold": hold.id, "pool": hold.pool, "span": hold.span,
            "change_set": hold.change_set, "state": end});
        cx.emit(etype, pool.as_ref(), None, payload).await?;
    }
    Ok(())
}

/// Ends the active holds of a branch, each with an event on main.
pub(crate) async fn end_branch_holds(
    cx: &mut WriteCx<'_>,
    branch: Uuid,
    end: HoldState,
) -> Result<()> {
    let ended = holds::end_branch_holds(cx, branch, end).await?;
    emit_ended(cx, &ended, end).await
}

/// Ends the active holds of a change set in the space of `cx`, each with
/// an event on main.
pub(crate) async fn end_change_set_holds(
    cx: &mut WriteCx<'_>,
    cs: Uuid,
    end: HoldState,
) -> Result<()> {
    let ids: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM hold WHERE change_set = $1 AND space = $2 AND state = 'active' ORDER BY id",
    )
    .bind(cs)
    .bind(cx.space.id)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let mut ended = Vec::with_capacity(ids.len());
    for (id,) in ids {
        if let Some(row) = holds::hold_row(cx.conn, id).await? {
            ended.push(holds::end_hold(cx, &row, end).await?);
        }
    }
    emit_ended(cx, &ended, end).await
}

/// Removes the pack rows, the primitive rows and the findings of a branch
/// that ended.
pub(crate) async fn drop_branch_rows(cx: &mut WriteCx<'_>, branch: Uuid) -> Result<()> {
    let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
    for pack in packs {
        pack.drop_branch(cx.conn, cx.space.id, branch).await?;
    }
    primitives::drop_branch_spans(cx.conn, cx.space.id, branch).await?;
    findings::drop_branch(cx.conn, cx.space.id, branch).await?;
    sqlx::query("DELETE FROM edge_end WHERE space = $1 AND branch = $2 AND NOT on_main")
        .bind(cx.space.id)
        .bind(branch)
        .execute(&mut *cx.conn)
        .await
        .db()?;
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
    end_branch_holds(cx, branch.id, HoldState::Released).await?;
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

    /// Loads a space and a branch that the actor reads, outside a write.
    pub(crate) async fn read_branch(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
    ) -> Result<(SpaceRow, BranchFull)> {
        let space_row = self.space(conn, space).await?;
        let row = self.branch(conn, &space_row, branch).await?;
        // A hidden branch gives the answer of an unknown one.
        let gone = || Problem::not_found(format!("no branch {branch} in {space}"));
        let full = load_branch(conn, row.id).await?.ok_or_else(gone)?;
        if !readable(actor, &full.row) {
            return Err(gone());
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
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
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
                let row = open_branch(cx, &new).await?;
                branch_answer(cx.conn, row.id).await
            })
        })
        .await
    }

    /// `branches.list`: the branches of a space that the actor reads, in id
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
        let filter = json!({"op": "branches.list", "space": space, "state": query.state,
                            "author": query.author});
        let after = match PageToken::read_text(self, query.page_token.as_deref(), &filter)? {
            Some(text) => Some(
                text.parse::<BranchId>()
                    .map_err(|_| Problem::invalid_request("page_token is not valid"))?
                    .uuid(),
            ),
            None => None,
        };
        let mut conn = self.pool.acquire().await.db()?;
        let space_row = self.space(&mut conn, space).await?;
        let author = query.author.map(|AuthorFilter::Me| actor.subject.uuid());
        let rows: Vec<BranchFull> = sqlx::query_as(select_branch!(
            "WHERE b.space = $1 AND ($2::uuid IS NULL OR b.id > $2) \
             AND ($3::text IS NULL OR b.state = $3) \
             AND ($4::uuid IS NULL OR b.author = $4) AND ",
            readable_sql!("$5"),
            " ORDER BY b.id LIMIT $6"
        ))
        .bind(space_row.id)
        .bind(after)
        .bind(query.state.map(|s| s.as_str()))
        .bind(author)
        .bind(readers(actor))
        .bind(i64::from(size))
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let next_page_token = (rows.len() == size as usize)
            .then(|| rows.last())
            .flatten()
            .map(|r| {
                let key = BranchId::from_uuid(r.row.id).to_string();
                PageToken::write(self, &filter, vec![json!(key)])
            });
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

    /// `branches.get-by-id`: a branch by its id, in the space that holds
    /// it. A branch in a space that the actor cannot read and a private
    /// branch that it does not read give the `404` of an unknown id, with the
    /// detail of the object check of the server, so that the answer does
    /// not tell that it exists.
    pub async fn branch_get_by_id(&self, actor: &Actor, id: &BranchId) -> Result<Branch> {
        let gone = || Problem::not_found("no branch");
        let mut conn = self.pool.acquire().await.db()?;
        let space: Option<String> = sqlx::query_scalar(
            "SELECT s.name FROM branch b JOIN space s ON s.id = b.space WHERE b.id = $1",
        )
        .bind(id.uuid())
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        let space: SpaceName = space.ok_or_else(gone)?.parse().map_err(Problem::internal)?;
        if !self.can_read(&mut conn, actor, &space).await? {
            return Err(gone());
        }
        let (_, full) = self
            .read_branch(&mut conn, actor, &space, &BranchSel::Id(*id))
            .await
            .map_err(|p| if p.status == 404 { gone() } else { p })?;
        full.answer()
    }

    /// `branches.diff`: the changed records, then the changed words, each
    /// with `base`, `ours` and `theirs`. An agent gets `[redacted]` for
    /// `sensitive` and `secret-ref` values.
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
        let filter = json!({"op": "branches.diff", "space": space,
                            "branch": BranchId::from_uuid(full.row.id)});
        let bad = || Problem::invalid_request("page_token is not valid");
        // The key is `["r", thing]` in the records, `["w", name]` in the words.
        let (record_after, word_after) =
            match PageToken::read(self, page.page_token.as_deref(), &filter)?.as_deref() {
                None => (None, None),
                Some([Value::String(part), Value::String(key)]) if part == "r" => {
                    (Some(key.parse::<Uuid>().map_err(|_| bad())?), None)
                }
                Some([Value::String(part), Value::String(key)]) if part == "w" => {
                    (None, Some(key.clone()))
                }
                Some(_) => return Err(bad()),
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
                last = Some(vec![json!("r"), json!(row.thing)]);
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
                last = Some(vec![json!("w"), json!(row.name)]);
            }
        }
        if actor.is_agent() {
            let sets = [
                WordSet::load(&mut conn, space, space_row.id, full.row.id, main.id).await?,
                WordSet::load(&mut conn, space, space_row.id, main.id, main.id).await?,
            ];
            for item in &mut items {
                if let DiffItem::Record(diff) = item {
                    let sides = [&mut diff.base, &mut diff.ours, &mut diff.theirs];
                    for values in sides.into_iter().flatten() {
                        sets.iter().for_each(|w| redact_values(w, values));
                    }
                }
            }
        }
        let next_page_token = (items.len() == size)
            .then_some(last)
            .flatten()
            .map(|key| PageToken::write(self, &filter, key));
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
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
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
                    BranchState::Closed => return branch_answer(cx.conn, row.id).await,
                    BranchState::Joined => {
                        return Err(wrong_state(&row, "a joined branch stays joined"));
                    }
                    _ => {}
                }
                close_branch(cx, &row, input.reason.as_deref()).await?;
                branch_answer(cx.conn, row.id).await
            })
        })
        .await
    }
}

/// The most agent branches that one reaper pass closes in one space.
const IDLE_BATCH: i64 = 500;

impl Engine {
    /// The reaper step of idle agent branches: it closes each open agent
    /// branch with no command for `agents.branch_idle`, as
    /// `branches.close` does. The branch keeps its events; its proposed
    /// things become `discarded`. It returns the count of closed branches.
    pub async fn close_idle_agent_branches(&self) -> Result<u64> {
        // `head_at` is in database time, so the cut is too.
        let idle = self.config.agents.branch_idle.as_secs_f64();
        let spaces: Vec<String> = {
            let mut conn = self.pool.acquire().await.db()?;
            sqlx::query_scalar(concat!(
                "SELECT DISTINCT s.name FROM branch b JOIN space s ON s.id = b.space ",
                "JOIN subject a ON a.id = b.author WHERE NOT b.is_main AND a.kind = 'agent' ",
                "AND b.state IN ('open', 'review', 'approved') ",
                "AND b.head_at <= now() - make_interval(secs => $1) ORDER BY s.name"
            ))
            .bind(idle)
            .fetch_all(&mut *conn)
            .await
            .db()?
        };
        let actor = holds::reaper();
        let mut count = 0;
        for name in spaces {
            let Ok(space) = name.parse::<SpaceName>() else {
                continue;
            };
            count += self
                .write(&actor, &space, &BranchSel::Main, false, |cx| {
                    Box::pin(async {
                        let rows: Vec<BranchFull> = sqlx::query_as(select_branch!(
                            "WHERE b.space = $1 AND NOT b.is_main AND sa.kind = 'agent' \
                             AND b.state IN ('open', 'review', 'approved') \
                             AND b.head_at <= now() - make_interval(secs => $2) \
                             ORDER BY b.id LIMIT $3 FOR UPDATE OF b SKIP LOCKED"
                        ))
                        .bind(cx.space.id)
                        .bind(idle)
                        .bind(IDLE_BATCH)
                        .fetch_all(&mut *cx.conn)
                        .await
                        .db()?;
                        for branch in &rows {
                            close_branch(cx, &branch.row, Some("idle")).await?;
                        }
                        Ok(rows.len() as u64)
                    })
                })
                .await?;
        }
        Ok(count)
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
                let value = resolved_value(cx, index, &kind, &thing, id, &path, &value).await?;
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

/// Checks the value of `take: value` like `record.update` checks a value:
/// a writable field of an active word, its type and schema, the target of
/// a reference and the tree rule. Returns the canonical value.
async fn resolved_value(
    cx: &mut WriteCx<'_>,
    index: usize,
    kind: &Word,
    thing: &state::ThingRow,
    id: &ThingId,
    path: &FieldPath,
    value: &Value,
) -> Result<Value> {
    let at = format!("/commands/{index}/value");
    let fail = |member: &str, message: &str| {
        Problem::validation(format!("/commands/{index}/{member}"), message).at_command(index)
    };
    let fields = patch::fields_of(cx.words, &kind.name);
    let Some(def) = fields.get(path) else {
        return Err(fail("path", "the record has no such field"));
    };
    if cx
        .words
        .get(&path.word)
        .is_none_or(|w| w.state == WordState::Retired)
    {
        return Err(fail("path", "the word of the field is retired"));
    }
    if !def.is_writable() {
        return Err(fail("path", "the field is read only"));
    }
    let value = patch::check_one(def, value, &*cx.words).map_err(|m| fail("value", &m))?;
    if def.ty == FieldType::Ref {
        commands::check_ref(cx, def, &value, &at)
            .await
            .map_err(|p| p.at_command(index))?;
    }
    let parent = match &kind.declaration {
        Declaration::Kind(decl) if thing.home_space == cx.space.id => {
            primitives::parent_field(decl)
        }
        _ => None,
    };
    if parent.as_ref() == Some(path)
        && let Some(target) = value.as_str().and_then(|t| t.parse::<ThingId>().ok())
    {
        primitives::check_tree(cx, id, &target)
            .await
            .map_err(|p| p.at_command(index))?;
    }
    Ok(value)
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
    // The join merges the word with main; main never takes a breaking change.
    if let Some(main_word) = &theirs {
        let mut found = Vec::new();
        let merged = merge_json(Some(&new_base), &body, &main_word.body, "", &mut found);
        let parse = |v: Value| serde_json::from_value::<Declaration>(v).ok();
        if let (true, Some(merged), Some(main_decl)) = (
            found.is_empty(),
            parse(merged),
            parse(main_word.body.clone()),
        ) && let Change::Breaking(items) = declare::classify(&main_decl, &merged)
        {
            return Err(word_commands::breaking("", name, &items).at_command(index));
        }
    }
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
