//! The context of one write transaction: a command batch or a join.
//!
//! A [`CommitHook`] runs in each write transaction of a task, after the
//! body and before the commit. The dispatch uses it to store the answer
//! of a call with an idempotency key in the transaction of the call. See
//! `design/contract#idempotency`.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bembel_core::event::{Event, EventType};
use bembel_core::id::{ChangeSetId, CommandId, ThingId, Ulid, WordName};
use bembel_core::{Actor, BranchSel, Result, SpaceName, Timestamp, limits};
use bembel_store::error::{Outcome, TxError, is_retryable, is_retryable_problem, settle};
use bembel_store::landscape::SpaceRow;
use bembel_store::state::{self, BranchRow, EventRow};
use bembel_store::{Bounded, Conn, DbResultExt, SeqLock};
use futures::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;

use crate::engine::Engine;
use crate::wordset::WordSet;

/// A step in the write transactions of a task: it runs after the body and
/// before the commit, on the connection of the transaction. It does not
/// run in a dry run.
pub trait CommitHook: Send + Sync {
    /// `value` is the value that the engine operation returns. An error
    /// rolls the transaction back.
    fn before_commit<'a>(
        &'a self,
        conn: &'a mut Conn,
        value: &'a (dyn Any + Send + Sync),
    ) -> BoxFuture<'a, Result<()>>;
}

tokio::task_local! {
    static COMMIT_HOOK: Arc<dyn CommitHook>;
}

/// Runs `work` with `hook`: each write transaction of the engine in `work`
/// runs the hook before its commit.
pub async fn with_commit_hook<F: Future>(hook: Arc<dyn CommitHook>, work: F) -> F::Output {
    COMMIT_HOOK.scope(hook, work).await
}

/// Runs the commit hook of the task, if there is one. Each write
/// transaction calls it before its commit with the value that the
/// operation returns. A write outside the engine, for example a store of
/// an adapter, calls it too.
pub async fn before_commit<T: Any + Send + Sync>(conn: &mut Conn, value: &T) -> Result<()> {
    let Ok(hook) = COMMIT_HOOK.try_with(Arc::clone) else {
        return Ok(());
    };
    hook.before_commit(conn, value).await
}

/// The state of a join in its transaction on main.
#[derive(Debug, Clone, Default)]
pub struct JoinState {
    /// The branch that joins.
    pub branch: Uuid,
    /// The main spans of integer pools that the join took away from their
    /// holders before it writes the merged records: the size of each span
    /// by holder, pool and pool name.
    pub parked: BTreeMap<(Uuid, Uuid, String), i64>,
}

/// What the steps of one write transaction share. The transaction holds
/// the sequence lock of the space. The caller builds it as a literal with
/// empty `events`, `touched` and `words_touched`, and `join: None`.
pub struct WriteCx<'a> {
    pub engine: &'a Engine,
    /// The connection of the transaction.
    pub conn: &'a mut Conn,
    pub actor: &'a Actor,
    pub space: &'a SpaceRow,
    pub space_name: SpaceName,
    /// The branch that the transaction writes. Main for a join.
    pub branch: &'a BranchRow,
    /// The id of the main branch of the space.
    pub main: Uuid,
    pub lock: &'a mut SeqLock,
    /// The words as the branch sees them. Word commands change it.
    pub words: &'a mut WordSet,
    /// The id of the command in work. `None` in a join.
    pub command: Option<CommandId>,
    /// The events of the transaction, in order.
    pub events: Vec<Event>,
    /// The records that the transaction changed: the input of the rule run.
    pub touched: BTreeSet<Ulid>,
    /// The words that the transaction changed.
    pub words_touched: BTreeSet<WordName>,
    /// Set while the join steps write into main.
    pub join: Option<JoinState>,
}

impl<'a> WriteCx<'a> {
    pub fn on_main(&self) -> bool {
        self.branch.is_main
    }

    /// The time of the transaction: the `last_at` of the space.
    pub fn now(&self) -> Timestamp {
        self.lock.at()
    }

    /// Appends one event with the next sequence number and returns the
    /// number. The payload gets the format version `v`.
    pub async fn emit(
        &mut self,
        etype: EventType,
        thing: Option<&ThingId>,
        word: Option<&WordName>,
        mut payload: Value,
    ) -> Result<i64> {
        if let Value::Object(map) = &mut payload {
            map.entry("v").or_insert(limits::EVENT_FORMAT.into());
        }
        let seq = self.lock.next_seq();
        let row = EventRow {
            space: self.space.id,
            seq,
            branch: self.branch.id,
            command: self.command.map(|c| c.uuid()),
            etype: etype.to_string(),
            thing: thing.map(ThingId::uuid),
            word: word.map(WordName::to_string),
            payload: payload.clone(),
            actor: self.actor.subject.uuid(),
            acts_for: self.actor.acts_for.map(|s| s.uuid()),
            origin: self.actor.origin.to_string(),
            call_id: Some(self.actor.call_id.clone()),
            at: self.now(),
        };
        state::append_event(self.conn, &row).await.db()?;
        self.events.push(Event {
            space: self.space_name.clone(),
            seq,
            branch: if self.branch.is_main {
                "main".into()
            } else {
                bembel_core::BranchId::from_uuid(self.branch.id).to_string()
            },
            command: self.command,
            etype,
            thing: thing.cloned(),
            word: word.cloned(),
            payload,
            actor: self.actor.subject,
            acts_for: self.actor.acts_for,
            origin: self.actor.origin.clone(),
            change_set: self.branch.change_set.map(ChangeSetId::from_uuid),
            call_id: Some(self.actor.call_id.clone()),
            at: self.now(),
        });
        Ok(seq)
    }
}

/// True when the attempt ended in a serialisation failure or a deadlock.
fn repeats<T>(result: &std::result::Result<Outcome<T>, TxError>) -> bool {
    match result {
        Err(TxError::Db(error)) => is_retryable(error),
        Err(TxError::Problem(problem)) => is_retryable_problem(problem),
        Ok(_) => false,
    }
}

/// The boxed future of a write body. It borrows the context for `'c` and
/// the variables of the caller for `'env`.
pub type WriteFuture<'env, 'w, 'c, T> =
    Pin<Box<dyn Bounded<(&'c &'env (), &'w &'env ()), Output = Result<T>> + Send + 'c>>;

/// How a write transaction ends and what it reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TxMode {
    /// Roll back and still return the value.
    pub dry_run: bool,
    /// Read all statements from one snapshot (`REPEATABLE READ`).
    pub snapshot: bool,
}

impl Engine {
    /// Runs `body` in one write transaction on a branch: it takes the
    /// sequence lock of the space, loads the words of the branch, runs the
    /// body, writes the new `last_seq` and the head of the branch, and
    /// commits. `dry_run` rolls back and still returns the value. A
    /// serialisation failure runs the body again. The body is
    /// `|cx| Box::pin(async { .. })`. The [`CommitHook`] of the task gets
    /// the value before the commit.
    pub async fn write<'env, T: Any + Send + Sync>(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        dry_run: bool,
        body: impl for<'c, 'w> FnMut(&'c mut WriteCx<'w>) -> WriteFuture<'env, 'w, 'c, T> + Send,
    ) -> Result<T> {
        let mode = TxMode {
            dry_run,
            snapshot: false,
        };
        self.write_with(actor, space, branch, mode, body).await
    }

    /// `write` with a mode.
    ///
    /// A snapshot transaction reads from a snapshot that is older than
    /// its wait for the sequence lock. So a wait ends in a serialisation
    /// failure when the holder commits. The transaction then starts again
    /// with a new snapshot, as long as the lock wait lasts. These starts do
    /// not count against the 3 runs of a transaction: a serialisation
    /// failure or a deadlock after the lock wait still gets its runs again.
    pub async fn write_with<'env, T: Any + Send + Sync>(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        mode: TxMode,
        mut body: impl for<'c, 'w> FnMut(&'c mut WriteCx<'w>) -> WriteFuture<'env, 'w, 'c, T> + Send,
    ) -> Result<T> {
        let lock_wait = self.config.limits.lock_wait;
        let deadline = Instant::now() + lock_wait;
        let (mut attempt, mut restarts) = (0, 0);
        loop {
            attempt += 1;
            let wait = if mode.snapshot {
                // A lock timeout of 0 waits for ever.
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1))
            } else {
                lock_wait
            };
            let mut tx = self.pool.begin().await.db()?;
            let result = self
                .write_once(&mut tx, actor, space, branch, mode, wait, &mut body)
                .await;
            if mode.snapshot && Instant::now() < deadline && repeats(&result) {
                let _ = tx.rollback().await;
                restarts += 1;
                continue;
            }
            if let Some(value) = settle(tx, result, attempt - restarts).await? {
                return Ok(value);
            }
        }
    }

    /// One attempt of `write` on the connection of a transaction. It waits
    /// at most `wait` for the sequence lock.
    #[allow(clippy::too_many_arguments)]
    async fn write_once<'env, T: Any + Send + Sync>(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        mode: TxMode,
        wait: Duration,
        body: &mut (impl for<'c, 'w> FnMut(&'c mut WriteCx<'w>) -> WriteFuture<'env, 'w, 'c, T> + Send),
    ) -> std::result::Result<Outcome<T>, TxError> {
        if mode.snapshot {
            // The first statement of the transaction.
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *conn)
                .await?;
        }
        let space_row = self.space(conn, space).await?;
        let mut lock = SeqLock::acquire(conn, space_row.id, wait).await?;
        let branch_row = self.branch(conn, &space_row, branch).await?;
        let main = if branch_row.is_main {
            branch_row.id
        } else {
            state::main_branch(conn, space_row.id).await?.id
        };
        let mut words = WordSet::load(conn, space, space_row.id, branch_row.id, main)
            .await?
            .with_packs(self.packs.clone())
            .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
        let mut cx = WriteCx {
            engine: self,
            conn: &mut *conn,
            actor,
            space: &space_row,
            space_name: space.clone(),
            branch: &branch_row,
            main,
            lock: &mut lock,
            words: &mut words,
            command: None,
            events: Vec::new(),
            touched: BTreeSet::new(),
            words_touched: BTreeSet::new(),
            join: None,
        };
        let value = body(&mut cx).await?;
        let wrote = !cx.events.is_empty();
        let at = lock.at();
        let head = lock.finish(conn).await?;
        if wrote {
            state::set_branch_head(conn, branch_row.id, head, at).await?;
        }
        if mode.dry_run {
            return Ok(Outcome::Rollback(value));
        }
        before_commit(conn, &value).await?;
        Ok(Outcome::Commit(value))
    }
}
