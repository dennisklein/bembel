//! Change sets: one id, one branch for each space. See
//! `design/branch-and-join#change-sets`.
//!
//! A change of a change set that touches more than one space runs in one
//! transaction. It takes the sequence locks of the spaces in the order of
//! their ids, so that two such changes never wait for each other in a
//! circle.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use bembel_core::branch::{Branch, ChangeSet, ChangeSetState, HoldState, Visibility};
use bembel_core::dto::branches::{ChangeSetAddSpace, ChangeSetCreate, ChangeSetsQuery, Reason};
use bembel_core::event::EventType;
use bembel_core::id::{ChangeSetId, SpaceName, from_uuid, to_uuid};
use bembel_core::page::{Page, PageParams};
use bembel_core::{Actor, Permission, Problem, Result, Scope, SubjectId, SubjectKind, Timestamp};
use bembel_store::error::{Outcome, TxError, settle};
use bembel_store::state::{self, BranchRow};
use bembel_store::{Conn, ConnFuture, DbResultExt, SeqLock};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::branches::{
    BranchFull, NewBranch, agent_owns, branch_answer, branches_of_change_set, check_agent_limit,
    check_new_name, close_branch, emit_on, end_change_set_holds, holds_of_change_set,
    is_own as is_own_branch, open_branch, readable as reads_branch, state_of,
};
use crate::engine::Engine;
use crate::query::PageToken;
use crate::wordset::WordSet;
use crate::write::{WriteCx, WriteFuture, before_commit};

/// A row of `change_set` with the kind of its author.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct ChangeSetRow {
    pub id: Uuid,
    pub title: String,
    pub external_ref: Option<String>,
    pub author: Uuid,
    pub author_kind: Option<String>,
    pub acts_for: Option<Uuid>,
    pub stopped_at: Option<Timestamp>,
}

macro_rules! select_change_set {
    ($tail:literal) => {
        concat!(
            "SELECT c.id, c.title, c.external_ref, c.author, s.kind AS author_kind, c.acts_for, ",
            "c.stopped_at FROM change_set c LEFT JOIN subject s ON s.id = c.author ",
            $tail
        )
    };
}

async fn load_change_set(conn: &mut Conn, cs: Uuid) -> Result<Option<ChangeSetRow>> {
    sqlx::query_as(select_change_set!("WHERE c.id = $1"))
        .bind(cs)
        .fetch_optional(conn)
        .await
        .db()
}

fn not_found(cs: Uuid) -> Problem {
    Problem::not_found(format!("no change set {}", ChangeSetId::from_uuid(cs)))
}

/// True when the actor opened the change set or is the person it acts for.
fn is_own(actor: &Actor, row: &ChangeSetRow) -> bool {
    let me = actor.subject.uuid();
    row.author == me || row.acts_for == Some(me)
}

/// The stop of a change set by its author needs no grant, but the scopes
/// and the space list of a token still apply: the token allows
/// `join.request` and names each space of the set. See
/// `design/access#permissions`.
fn author_reaches(actor: &Actor, spaces: &[SpaceName]) -> Result<()> {
    if !Scope::any_allows(&actor.scopes, Permission::JoinRequest) {
        return Err(Problem::denied(Permission::JoinRequest)
            .detail("the scopes of the token do not allow the stop of a change set"));
    }
    if let Some(list) = &actor.spaces
        && let Some(space) = spaces.iter().find(|s| !list.contains(s))
    {
        return Err(Problem::denied(Permission::JoinRequest).detail(format!(
            "the token does not name the space {space} of the change set"
        )));
    }
    Ok(())
}

/// An agent changes state only on branches that it opened, and change set
/// holds are not open to agents. So an agent stops its change set only
/// while the set has no active hold and no open branch of another author.
/// The caller holds the locks of all spaces of the set. See
/// `design/access#agents-that-act-for-a-person`.
async fn agent_may_stop(conn: &mut Conn, actor: &Actor, id: Uuid) -> Result<()> {
    let (holds, others): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM hold WHERE change_set = $1 AND state = 'active'), \
         (SELECT count(*) FROM branch WHERE change_set = $1 \
            AND state IN ('open', 'review', 'approved') AND author IS DISTINCT FROM $2)",
    )
    .bind(id)
    .bind(actor.subject.uuid())
    .fetch_one(conn)
    .await
    .db()?;
    let refuse = |detail: &str| {
        Err(Problem::new(bembel_core::Code::PermissionDenied).detail(detail.to_owned()))
    };
    if holds > 0 {
        return refuse("an agent does not stop a change set with holds; the person does");
    }
    if others > 0 {
        return refuse(
            "an agent does not stop a change set with open branches of others; the person does",
        );
    }
    Ok(())
}

/// The derived state of a change set.
pub(crate) fn derive_state(row: &ChangeSetRow, branches: &[BranchFull]) -> Result<ChangeSetState> {
    let states = branches
        .iter()
        .map(|b| state_of(&b.row))
        .collect::<Result<Vec<_>>>()?;
    Ok(ChangeSetState::derive(row.stopped_at.is_some(), &states))
}

/// Checks that a branch of the space of `cx` may join the change set.
/// `pointer` names the member of the body that the problem is about.
pub(crate) async fn check_joinable(cx: &mut WriteCx<'_>, cs: Uuid, pointer: &str) -> Result<()> {
    // The share lock waits for a running `change-sets.stop`.
    let row: Option<ChangeSetRow> =
        sqlx::query_as(select_change_set!("WHERE c.id = $1 FOR SHARE OF c"))
            .bind(cs)
            .fetch_optional(&mut *cx.conn)
            .await
            .db()?;
    let row = row.ok_or_else(|| Problem::validation(pointer, "no such change set"))?;
    let branches = branches_of_change_set(cx.conn, cs).await?;
    match derive_state(&row, &branches)? {
        ChangeSetState::Open | ChangeSetState::Joining => {}
        state => {
            return Err(Problem::validation(
                pointer,
                format!("the change set is {state}"),
            ));
        }
    }
    if branches.iter().any(|b| b.row.space == cx.space.id) {
        return Err(Problem::validation(
            pointer,
            "the change set has a branch in this space",
        ));
    }
    Ok(())
}

impl Engine {
    /// Runs `body` once for main of each space, in one transaction. The
    /// transaction takes the sequence locks in the order of the space ids.
    /// `first` runs after the locks: all writers take the sequence lock of
    /// a space before the row of a change set. `last` runs after the bodies
    /// and gives the value; the commit hook of the task gets it.
    async fn write_spaces<'env, R: Any + Send + Sync>(
        &self,
        actor: &Actor,
        spaces: &[SpaceName],
        mut first: impl for<'c> FnMut(&'c mut Conn) -> ConnFuture<'env, 'c, Result<()>> + Send,
        mut body: impl for<'c, 'w> FnMut(&'c mut WriteCx<'w>, usize) -> WriteFuture<'env, 'w, 'c, ()>
        + Send,
        mut last: impl for<'c> FnMut(&'c mut Conn) -> ConnFuture<'env, 'c, Result<R>> + Send,
    ) -> Result<R> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut tx = self.pool.begin().await.db()?;
            let result = self
                .write_spaces_once(&mut tx, actor, spaces, &mut first, &mut body, &mut last)
                .await;
            if let Some(value) = settle(tx, result, attempt).await? {
                return Ok(value);
            }
        }
    }

    /// One attempt of `write_spaces` on the connection of a transaction.
    async fn write_spaces_once<'env, R: Any + Send + Sync>(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        spaces: &[SpaceName],
        first: &mut (impl for<'c> FnMut(&'c mut Conn) -> ConnFuture<'env, 'c, Result<()>> + Send),
        body: &mut (
                 impl for<'c, 'w> FnMut(&'c mut WriteCx<'w>, usize) -> WriteFuture<'env, 'w, 'c, ()>
                 + Send
             ),
        last: &mut (impl for<'c> FnMut(&'c mut Conn) -> ConnFuture<'env, 'c, Result<R>> + Send),
    ) -> std::result::Result<Outcome<R>, TxError> {
        let mut rows = Vec::with_capacity(spaces.len());
        for space in spaces {
            rows.push(self.space(conn, space).await?);
        }
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|i| rows[*i].id);
        let mut locks: BTreeMap<usize, SeqLock> = BTreeMap::new();
        for i in order {
            let wait = self.config.limits.lock_wait;
            locks.insert(i, SeqLock::acquire(conn, rows[i].id, wait).await?);
        }
        first(conn).await?;
        let mut heads = Vec::new();
        for (i, space_row) in rows.iter().enumerate() {
            let main = state::main_branch(conn, space_row.id).await?;
            let mut words = WordSet::load(conn, &spaces[i], space_row.id, main.id, main.id)
                .await?
                .with_packs(self.packs.clone())
                .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
            let lock = locks
                .get_mut(&i)
                .ok_or_else(|| Problem::internal("no lock"))?;
            let mut cx = WriteCx {
                engine: self,
                conn: &mut *conn,
                actor,
                space: space_row,
                space_name: spaces[i].clone(),
                branch: &main,
                main: main.id,
                lock,
                words: &mut words,
                command: None,
                events: Vec::new(),
                touched: BTreeSet::new(),
                words_touched: BTreeSet::new(),
                join: None,
            };
            body(&mut cx, i).await?;
            if !cx.events.is_empty() {
                heads.push((main.id, i));
            }
        }
        let mut at = BTreeMap::new();
        for (i, lock) in locks {
            let time = lock.at();
            let head = lock.finish(conn).await?;
            at.insert(i, (head, time));
        }
        for (main, i) in heads {
            let (head, time) = at[&i];
            state::set_branch_head(conn, main, head, time).await?;
        }
        let value = last(conn).await?;
        before_commit(conn, &value).await?;
        Ok(Outcome::Commit(value))
    }

    /// The contract form of a change set: the branches and holds that the
    /// actor may read. The state derives from all branches.
    async fn change_set_answer(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        row: &ChangeSetRow,
    ) -> Result<ChangeSet> {
        let all = branches_of_change_set(conn, row.id).await?;
        let state = derive_state(row, &all)?;
        let mut readable: BTreeMap<String, bool> = BTreeMap::new();
        let mut branches = Vec::new();
        for branch in &all {
            if !self
                .can_read_cached(conn, actor, &branch.space_name, &mut readable)
                .await?
            {
                continue;
            }
            if reads_branch(actor, &branch.row) {
                branches.push(branch.answer()?);
            }
        }
        let mut holds = Vec::new();
        for hold in holds_of_change_set(conn, row.id).await? {
            if self
                .can_read_cached(conn, actor, hold.space.as_str(), &mut readable)
                .await?
            {
                holds.push(hold);
            }
        }
        let kind = match &row.author_kind {
            Some(kind) => kind.parse().map_err(Problem::internal)?,
            None => SubjectKind::Person,
        };
        Ok(ChangeSet {
            id: ChangeSetId::from_uuid(row.id),
            title: row.title.clone(),
            external_ref: row.external_ref.clone(),
            author: SubjectId::new(kind, from_uuid(row.author)),
            state,
            stopped_at: row.stopped_at,
            branches,
            holds,
        })
    }

    /// True when the actor may read the space; the answers are cached.
    async fn can_read_cached(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &str,
        cache: &mut BTreeMap<String, bool>,
    ) -> Result<bool> {
        if let Some(can) = cache.get(space) {
            return Ok(*can);
        }
        let name: SpaceName = space.parse().map_err(Problem::internal)?;
        let can = self
            .access
            .can(conn, actor, Some(&name), Permission::SpaceRead)
            .await?;
        cache.insert(space.to_owned(), can);
        Ok(can)
    }

    /// True when the actor sees the change set: it is their own, or they
    /// read a space of one of its branches.
    async fn sees_change_set(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        row: &ChangeSetRow,
        cache: &mut BTreeMap<String, bool>,
    ) -> Result<bool> {
        if is_own(actor, row) {
            return Ok(true);
        }
        for branch in branches_of_change_set(conn, row.id).await? {
            if self
                .can_read_cached(conn, actor, &branch.space_name, cache)
                .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn change_set_by_id(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        cs: Uuid,
    ) -> Result<ChangeSet> {
        let row = load_change_set(conn, cs)
            .await?
            .ok_or_else(|| not_found(cs))?;
        self.change_set_answer(conn, actor, &row).await
    }

    /// `change-sets.create`: a new change set with a new branch in each of
    /// `spaces` and the given open branches. A given branch is the actor's
    /// own, or the actor holds `space.admin` in its space.
    pub async fn change_set_create(
        &self,
        actor: &Actor,
        input: ChangeSetCreate,
    ) -> Result<ChangeSet> {
        let title = input.title.trim();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(Problem::validation(
                "/title",
                "a title has 1 to 200 characters",
            ));
        }
        // The spaces in body order: first the new branches, then the given.
        let mut spaces: Vec<SpaceName> = Vec::new();
        let mut given: Vec<Option<BranchRow>> = Vec::new();
        for (i, space) in input.spaces.iter().enumerate() {
            if spaces.contains(space) {
                return Err(Problem::validation(
                    format!("/spaces/{i}"),
                    "a space comes twice",
                ));
            }
            spaces.push(space.clone());
            given.push(None);
        }
        {
            let mut conn = self.pool.acquire().await.db()?;
            for (i, id) in input.branches.iter().enumerate() {
                let pointer = format!("/branches/{i}");
                let row = state::branch(&mut conn, id.uuid())
                    .await
                    .db()?
                    .filter(|r| reads_branch(actor, r) && !r.is_main)
                    .ok_or_else(|| Problem::validation(pointer.clone(), "no such branch"))?;
                let space_row = state_space(&mut conn, row.space).await?;
                let name: SpaceName = space_row.parse().map_err(Problem::internal)?;
                if spaces.contains(&name) {
                    return Err(Problem::validation(
                        pointer,
                        "at most one branch for each space",
                    ));
                }
                spaces.push(name);
                given.push(Some(row));
            }
        }
        for space in &spaces {
            self.require(actor, Some(space), Permission::BranchWrite)
                .await?;
        }
        let cs = to_uuid(self.ids.ulid());
        let name = format!("cs-{}", from_uuid(cs).to_string().to_lowercase());
        let at = self.clock.now();
        // The body takes the index by value, so it borrows the rest here.
        let (given, name, input) = (&given, &name, &input);
        self.write_spaces(
            actor,
            &spaces,
            |conn| Box::pin(async {
                sqlx::query(
                    "INSERT INTO change_set (id, title, external_ref, author, acts_for, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6)",
                )
                .bind(cs)
                .bind(title)
                .bind(&input.external_ref)
                .bind(actor.subject.uuid())
                .bind(actor.acts_for.map(|s| s.uuid()))
                .bind(at)
                .execute(conn)
                .await
                .db()
                .map(|_| ())
            }),
            |cx, i| Box::pin(async move {
                let row = match &given[i] {
                    None => {
                        check_new_name(cx, name).await?;
                        check_agent_limit(cx).await?;
                        let new = NewBranch {
                            name: name.clone(),
                            visibility: Visibility::Space,
                            change_set: Some(cs),
                        };
                        open_branch(cx, &new).await?
                    }
                    Some(row) => {
                        let pointer = format!("/branches/{}", i - input.spaces.len());
                        let row = state::branch(cx.conn, row.id)
                            .await
                            .db()?
                            .ok_or_else(|| Problem::validation(pointer.clone(), "no such branch"))?;
                        agent_owns(cx.actor, &row, Permission::BranchWrite)?;
                        // A stop of the set closes the branch: the rule of
                        // `branches.close` applies.
                        if !is_own_branch(cx.actor, &row)
                            && !cx
                                .engine
                                .access
                                .can(cx.conn, cx.actor, Some(&cx.space_name), Permission::SpaceAdmin)
                                .await?
                        {
                            return Err(Problem::denied(Permission::SpaceAdmin).detail(
                                "only its author or a space admin adds a branch to a change set",
                            ));
                        }
                        if !state_of(&row)?.takes_commands() {
                            return Err(Problem::validation(pointer, "the branch is not open"));
                        }
                        if row.change_set.is_some() {
                            return Err(Problem::validation(pointer, "the branch is in a change set"));
                        }
                        sqlx::query("UPDATE branch SET change_set = $2 WHERE id = $1")
                            .bind(row.id)
                            .bind(cs)
                            .execute(&mut *cx.conn)
                            .await
                            .db()?;
                        BranchRow {
                            change_set: Some(cs),
                            ..row
                        }
                    }
                };
                let payload = json!({
                    "change_set": ChangeSetId::from_uuid(cs).to_string(),
                    "title": title,
                    "external_ref": input.external_ref,
                });
                emit_on(cx, &row, EventType::ChangeSetOpened, None, None, payload).await?;
                Ok(())
            }),
            |conn| Box::pin(self.change_set_by_id(conn, actor, cs)),
        )
        .await
    }

    /// `change-sets.list`: the change sets that the actor sees, in id order.
    pub async fn change_set_list(
        &self,
        actor: &Actor,
        query: ChangeSetsQuery,
    ) -> Result<Page<ChangeSet>> {
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()? as usize;
        let filter = json!({"op": "change-sets.list", "state": query.state});
        let mut after = match PageToken::read_text(self, query.page_token.as_deref(), &filter)? {
            None => None,
            Some(token) => Some(
                token
                    .parse::<ChangeSetId>()
                    .map_err(|_| Problem::invalid_request("page_token is not valid"))?
                    .uuid(),
            ),
        };
        let mut conn = self.pool.acquire().await.db()?;
        let mut cache = BTreeMap::new();
        let mut items = Vec::new();
        let mut more = false;
        'pages: loop {
            let rows: Vec<ChangeSetRow> = sqlx::query_as(select_change_set!(
                "WHERE ($1::uuid IS NULL OR c.id > $1) ORDER BY c.id LIMIT $2"
            ))
            .bind(after)
            .bind(size as i64)
            .fetch_all(&mut *conn)
            .await
            .db()?;
            let last_page = rows.len() < size;
            for row in rows {
                after = Some(row.id);
                if !self
                    .sees_change_set(&mut conn, actor, &row, &mut cache)
                    .await?
                {
                    continue;
                }
                let answer = self.change_set_answer(&mut conn, actor, &row).await?;
                if query.state.is_some_and(|s| s != answer.state) {
                    continue;
                }
                items.push(answer);
                if items.len() == size {
                    more = true;
                    break 'pages;
                }
            }
            if last_page {
                break;
            }
        }
        let next_page_token = more
            .then(|| items.last())
            .flatten()
            .map(|c| PageToken::write(self, &filter, vec![json!(c.id.to_string())]));
        Ok(Page {
            items,
            next_page_token,
            count: None,
        })
    }

    /// `change-sets.get`.
    pub async fn change_set_get(&self, actor: &Actor, cs: &ChangeSetId) -> Result<ChangeSet> {
        let mut conn = self.pool.acquire().await.db()?;
        let row = load_change_set(&mut conn, cs.uuid())
            .await?
            .ok_or_else(|| not_found(cs.uuid()))?;
        if !self
            .sees_change_set(&mut conn, actor, &row, &mut BTreeMap::new())
            .await?
        {
            return Err(not_found(cs.uuid()));
        }
        self.change_set_answer(&mut conn, actor, &row).await
    }

    /// `change-sets.add-space`: a new branch of the change set in a space.
    pub async fn change_set_add_space(
        &self,
        actor: &Actor,
        cs: &ChangeSetId,
        input: ChangeSetAddSpace,
    ) -> Result<Branch> {
        self.require(actor, Some(&input.space), Permission::BranchWrite)
            .await?;
        let id = cs.uuid();
        let name = format!("cs-{}", from_uuid(cs.uuid()).to_string().to_lowercase());
        self.write(
            actor,
            &input.space,
            &bembel_core::BranchSel::Main,
            false,
            |cx| {
                Box::pin(async {
                    if load_change_set(cx.conn, id).await?.is_none() {
                        return Err(not_found(id));
                    }
                    check_joinable(cx, id, "/space").await?;
                    check_new_name(cx, &name).await?;
                    check_agent_limit(cx).await?;
                    let new = NewBranch {
                        name: name.clone(),
                        visibility: Visibility::Space,
                        change_set: Some(id),
                    };
                    let row = open_branch(cx, &new).await?;
                    let payload = json!({
                        "change_set": ChangeSetId::from_uuid(id).to_string(),
                    });
                    emit_on(cx, &row, EventType::ChangeSetOpened, None, None, payload).await?;
                    branch_answer(cx.conn, row.id).await
                })
            },
        )
        .await
    }

    /// `change-sets.stop`: closes the open branches of the set and releases
    /// its holds.
    pub async fn change_set_stop(
        &self,
        actor: &Actor,
        cs: &ChangeSetId,
        input: Reason,
    ) -> Result<ChangeSet> {
        let id = cs.uuid();
        let (row, mut spaces) = {
            let mut conn = self.pool.acquire().await.db()?;
            let row = load_change_set(&mut conn, id)
                .await?
                .ok_or_else(|| not_found(id))?;
            let own = is_own(actor, &row);
            if !own {
                self.access
                    .require(&mut conn, actor, None, Permission::LandscapeAdmin)
                    .await?;
            }
            let spaces = spaces_of_change_set(&mut conn, id).await?;
            if own {
                author_reaches(actor, &spaces)?;
            }
            (row, spaces)
        };
        if row.stopped_at.is_some() {
            let mut conn = self.pool.acquire().await.db()?;
            return self.change_set_by_id(&mut conn, actor, id).await;
        }
        let at = self.clock.now();
        let reason = input.reason.clone();
        // A branch or a hold in another space can come before the lock of
        // the change set row. Then the stop starts again with that space.
        loop {
            let more: Mutex<Vec<SpaceName>> = Mutex::new(Vec::new());
            let before = AtomicBool::new(false);
            let result = self
                .stop_once(actor, id, at, &reason, &spaces, &more, &before)
                .await;
            if before.load(Ordering::SeqCst) {
                // Another stop came first: its answer is the answer.
                let mut conn = self.pool.acquire().await.db()?;
                return self.change_set_by_id(&mut conn, actor, id).await;
            }
            let more = more
                .into_inner()
                .map_err(|_| Problem::internal("a poisoned lock"))?;
            if more.is_empty() {
                return result;
            }
            if is_own(actor, &row) {
                author_reaches(actor, &more)?;
            }
            spaces.extend(more);
            spaces.sort();
            spaces.dedup();
        }
    }

    /// One attempt of `change-sets.stop` with the locks of `spaces`. Puts
    /// the spaces of the set outside `spaces` into `more` and rolls back.
    /// Sets `before` and rolls back when another stop came first. The
    /// answer comes from the transaction of the stop.
    #[allow(clippy::too_many_arguments)]
    async fn stop_once(
        &self,
        actor: &Actor,
        id: Uuid,
        at: Timestamp,
        reason: &Option<String>,
        spaces: &[SpaceName],
        more: &Mutex<Vec<SpaceName>>,
        before: &AtomicBool,
    ) -> Result<ChangeSet> {
        self.write_spaces(
            actor,
            spaces,
            |conn| {
                Box::pin(async {
                    let stopped = sqlx::query(
                        "UPDATE change_set SET stopped_at = $2 WHERE id = $1 AND stopped_at IS NULL",
                    )
                    .bind(id)
                    .bind(at)
                    .execute(&mut *conn)
                    .await
                    .db()?;
                    if stopped.rows_affected() == 0 {
                        before.store(true, Ordering::SeqCst);
                        return Err(Problem::new(bembel_core::Code::BranchNotOpen)
                            .detail("the change set is stopped"));
                    }
                    let found = spaces_of_change_set(conn, id).await?;
                    let missing: Vec<SpaceName> =
                        found.into_iter().filter(|s| !spaces.contains(s)).collect();
                    if !missing.is_empty() {
                        *more.lock().map_err(|_| Problem::internal("a poisoned lock"))? = missing;
                        return Err(Problem::internal("the change set has more spaces"));
                    }
                    if actor.is_agent() {
                        agent_may_stop(conn, actor, id).await?;
                    }
                    Ok(())
                })
            },
            |cx, _| {
                Box::pin(async {
                    let branches = branches_of_change_set(cx.conn, id).await?;
                    for branch in branches.iter().filter(|b| b.row.space == cx.space.id) {
                        let payload = json!({
                            "change_set": ChangeSetId::from_uuid(id).to_string(),
                            "reason": reason,
                        });
                        if !state_of(&branch.row)?.is_final() {
                            close_branch(cx, &branch.row, reason.as_deref()).await?;
                        }
                        emit_on(
                            cx,
                            &branch.row,
                            EventType::ChangeSetStopped,
                            None,
                            None,
                            payload,
                        )
                        .await?;
                    }
                    end_change_set_holds(cx, id, HoldState::Released).await
                })
            },
            |conn| Box::pin(self.change_set_by_id(conn, actor, id)),
        )
        .await
    }
}

/// The spaces of the branches and the holds of a change set, sorted.
async fn spaces_of_change_set(conn: &mut Conn, id: Uuid) -> Result<Vec<SpaceName>> {
    let mut spaces: Vec<SpaceName> = Vec::new();
    for branch in branches_of_change_set(conn, id).await? {
        spaces.push(branch.space_name.parse().map_err(Problem::internal)?);
    }
    for hold in holds_of_change_set(conn, id).await? {
        spaces.push(hold.space);
    }
    spaces.sort();
    spaces.dedup();
    Ok(spaces)
}

/// The name of a space by id.
async fn state_space(conn: &mut Conn, id: i16) -> Result<String> {
    let (name,): (String,) = sqlx::query_as("SELECT name FROM space WHERE id = $1")
        .bind(id)
        .fetch_one(conn)
        .await
        .db()?;
    Ok(name)
}
