//! Maps database errors to problems, and repeats a transaction after a
//! serialisation failure. See `design/primitives#constraints-the-engine-enforces`.

use std::pin::Pin;

use bembel_core::problem::{Code, Problem};

use crate::pool::{Conn, Pool, Tx};

/// The problem code of a unique or exclusion violation, by constraint name.
fn constraint_code(constraint: &str) -> Option<Code> {
    Some(match constraint {
        "thing_key_unique" | "record_unique_value" => Code::KeyTaken,
        "edge_end_single" => Code::GraphEndFull,
        c if c.starts_with("pool_span")
            || c.starts_with("net_span")
            || c.starts_with("net_prefix")
            || c.starts_with("net_address")
            || c.starts_with("net_range") =>
        {
            Code::PoolOverlap
        }
        _ => return None,
    })
}

/// The SQLSTATE of a serialisation failure and of a deadlock.
const RETRYABLE: [&str; 2] = ["40001", "40P01"];

/// True for a serialisation failure or a deadlock: the transaction can run
/// again.
pub fn is_retryable(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|e| e.code())
        .is_some_and(|code| RETRYABLE.contains(&code.as_ref()))
}

/// True for the problem of a serialisation failure or a deadlock. A
/// transaction body gives it through `.db()`; the transaction can run
/// again.
pub fn is_retryable_problem(problem: &Problem) -> bool {
    problem.code == Code::SpaceBusy
        && problem
            .extra
            .get("sqlstate")
            .and_then(|v| v.as_str())
            .is_some_and(|code| RETRYABLE.contains(&code))
}

/// The problem of a database error. The detail of a fault goes to the log.
pub fn problem_from_db(error: sqlx::Error) -> Problem {
    if let Some(db) = error.as_database_error() {
        let code = db.code().unwrap_or_default().into_owned();
        match code.as_str() {
            // unique_violation, exclusion_violation
            "23505" | "23P01" => {
                if let Some(code) = db.constraint().and_then(constraint_code) {
                    return Problem::new(code).with("constraint", db.constraint());
                }
            }
            // lock_not_available: a lock, for example the sequence lock,
            // stays taken past `lock_timeout`.
            "55P03" => {
                return Problem::new(Code::SpaceBusy)
                    .detail("a lock stayed taken past its time limit")
                    .with("retry_after", 1);
            }
            // query_canceled: a statement reached `statement_timeout`.
            "57014" => {
                return Problem::new(Code::ServerUnavailable)
                    .detail("a database statement reached its time limit")
                    .with("retry_after", 1);
            }
            // serialization_failure, deadlock_detected: the transaction
            // runs again; after the last attempt the caller tries later.
            "40001" | "40P01" => {
                return Problem::new(Code::SpaceBusy)
                    .detail("a concurrent transaction changed the same rows")
                    .with("retry_after", 1)
                    .with("sqlstate", code);
            }
            // cannot_connect_now, too_many_connections, admin_shutdown
            "57P03" | "53300" | "57P01" => {
                return Problem::new(Code::ServerUnavailable).with("retry_after", 5);
            }
            _ => {}
        }
        return Problem::internal(format!("database error {code}: {}", db.message()));
    }
    match error {
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::Io(_) => {
            Problem::new(Code::ServerUnavailable).with("retry_after", 5)
        }
        other => Problem::internal(other),
    }
}

/// `.db()?` turns a database result into a contract result.
pub trait DbResultExt<T> {
    fn db(self) -> Result<T, Problem>;
}

impl<T> DbResultExt<T> for Result<T, sqlx::Error> {
    fn db(self) -> Result<T, Problem> {
        self.map_err(problem_from_db)
    }
}

/// The error of a transaction body: a problem, or a database error.
#[derive(Debug)]
pub enum TxError {
    Problem(Problem),
    Db(sqlx::Error),
}

impl From<Problem> for TxError {
    fn from(problem: Problem) -> Self {
        TxError::Problem(problem)
    }
}

impl From<sqlx::Error> for TxError {
    fn from(error: sqlx::Error) -> Self {
        TxError::Db(error)
    }
}

impl From<TxError> for Problem {
    fn from(error: TxError) -> Self {
        match error {
            TxError::Problem(problem) => problem,
            TxError::Db(error) => problem_from_db(error),
        }
    }
}

/// What a transaction body decides.
pub enum Outcome<T> {
    Commit(T),
    /// Roll back and return the value: a dry run.
    Rollback(T),
}

/// A future with the outlives bounds that the type `Bound` implies. A
/// closure that returns it can borrow from its environment.
pub trait Bounded<Bound>: Future {}

impl<F: Future, Bound> Bounded<Bound> for F {}

/// A boxed future that borrows a connection for `'c` and the variables of
/// the caller for `'env`.
pub type ConnFuture<'env, 'c, T> = Pin<Box<dyn Bounded<&'c &'env (), Output = T> + Send + 'c>>;

/// The boxed future of a transaction body.
pub type TxFuture<'env, 'c, T> = ConnFuture<'env, 'c, Result<Outcome<T>, TxError>>;

/// Runs `body` on the connection of one transaction. It runs the
/// transaction again after a serialisation failure, at most 3 times in
/// all. The body is `|conn| Box::pin(async { .. })`.
pub async fn transact<'env, T>(
    pool: &Pool,
    mut body: impl for<'c> FnMut(&'c mut Conn) -> TxFuture<'env, 'c, T> + Send,
) -> Result<T, Problem> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let mut tx = pool.begin().await.db()?;
        let result = body(&mut tx).await;
        if let Some(value) = settle(tx, result, attempt).await? {
            return Ok(value);
        }
    }
}

/// Ends one attempt of a transaction: it commits or rolls back. `None`
/// tells the caller to run the body again after a serialisation failure.
pub async fn settle<T>(
    tx: Tx<'_>,
    result: Result<Outcome<T>, TxError>,
    attempt: u32,
) -> Result<Option<T>, Problem> {
    let result = match result {
        Ok(Outcome::Commit(value)) => tx.commit().await.map(|()| value).map_err(TxError::Db),
        Ok(Outcome::Rollback(value)) => tx.rollback().await.map(|()| value).map_err(TxError::Db),
        Err(error) => {
            // The drop of `tx` also rolls back; this waits for it.
            let _ = tx.rollback().await;
            Err(error)
        }
    };
    let retry = match &result {
        Err(TxError::Db(error)) => is_retryable(error),
        Err(TxError::Problem(problem)) => is_retryable_problem(problem),
        Ok(_) => false,
    };
    match result {
        Ok(value) => Ok(Some(value)),
        Err(_) if retry && attempt < 3 => {
            tracing::debug!(
                attempt,
                "repeat the transaction after a serialisation failure"
            );
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}
