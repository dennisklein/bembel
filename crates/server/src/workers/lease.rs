//! Leases of workers in `job_lease`.
//! See `design/operations#scaling-and-workers`.
//!
//! A lease has a holder, a `generation` and an end time in database time.
//! Each take by a new holder raises `generation`; a renewal by the holder
//! keeps it. A write of the holder checks holder and generation in its own
//! transaction with [`Lease::check`].

use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use bembel_core::{Config, Problem, Result};
use bembel_store::{Conn, DbResultExt, Pool, sqlx};
use tokio_util::sync::CancellationToken;

use crate::state::AppState;

/// The life of a lease without renewal.
pub const TTL: Duration = Duration::from_secs(120);
/// The renewal period of [`KeepAlive`].
pub const RENEW: Duration = Duration::from_secs(30);

/// A lease that a holder took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub name: String,
    pub holder: String,
    pub generation: i64,
}

/// The holder name of a server state: the host name and an id that the
/// state gets on first use. Two states in one process (two test
/// replicas) have two names.
pub fn holder(state: &AppState) -> String {
    type Holders = Vec<(Weak<Config>, String)>;
    static HOLDERS: LazyLock<Mutex<Holders>> = LazyLock::new(Mutex::default);
    let mut holders = HOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    holders.retain(|(config, _)| config.strong_count() > 0);
    let config = &state.engine.config;
    if let Some((_, name)) = holders
        .iter()
        .find(|(c, _)| c.upgrade().is_some_and(|c| Arc::ptr_eq(&c, config)))
    {
        return name.clone();
    }
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "bembel".to_owned());
    let name = format!("{host}/{}", state.engine.ids.ulid());
    holders.push((Arc::downgrade(config), name.clone()));
    name
}

/// Takes or renews the lease `name` for `holder` until `ttl` from now.
/// `None`: another holder has it.
pub async fn take(pool: &Pool, holder: &str, name: &str, ttl: Duration) -> Result<Option<Lease>> {
    let generation: Option<i64> = sqlx::query_scalar(concat!(
        "INSERT INTO job_lease AS l (name, holder, generation, expires_at) ",
        "VALUES ($1, $2, 1, now() + make_interval(secs => $3)) ",
        "ON CONFLICT (name) DO UPDATE SET ",
        "generation = CASE WHEN l.holder = EXCLUDED.holder AND l.expires_at > now() ",
        "THEN l.generation ELSE l.generation + 1 END, ",
        "holder = EXCLUDED.holder, expires_at = EXCLUDED.expires_at ",
        "WHERE l.holder = EXCLUDED.holder OR l.expires_at <= now() ",
        "RETURNING generation"
    ))
    .bind(name)
    .bind(holder)
    .bind(ttl.as_secs_f64())
    .fetch_optional(pool)
    .await
    .db()?;
    Ok(generation.map(|generation| Lease {
        name: name.to_owned(),
        holder: holder.to_owned(),
        generation,
    }))
}

/// The lease `name` when `holder` has it now.
pub async fn current(pool: &Pool, holder: &str, name: &str) -> Result<Option<Lease>> {
    let generation: Option<i64> = sqlx::query_scalar(
        "SELECT generation FROM job_lease WHERE name = $1 AND holder = $2 AND expires_at > now()",
    )
    .bind(name)
    .bind(holder)
    .fetch_optional(pool)
    .await
    .db()?;
    Ok(generation.map(|generation| Lease {
        name: name.to_owned(),
        holder: holder.to_owned(),
        generation,
    }))
}

/// Ends the lease of `holder` at once. Another holder can take it.
pub async fn give_back(pool: &Pool, holder: &str, name: &str) -> Result<()> {
    sqlx::query("UPDATE job_lease SET expires_at = now() WHERE name = $1 AND holder = $2")
        .bind(name)
        .bind(holder)
        .execute(pool)
        .await
        .db()
        .map(|_| ())
}

impl Lease {
    /// Checks in the transaction of a write that the holder still has this
    /// generation of the lease. The row lock keeps a new take out until
    /// the transaction ends.
    pub async fn check(&self, conn: &mut Conn) -> Result<()> {
        let found: Option<i64> = sqlx::query_scalar(concat!(
            "SELECT generation FROM job_lease WHERE name = $1 AND holder = $2 ",
            "AND generation = $3 AND expires_at > now() FOR SHARE"
        ))
        .bind(&self.name)
        .bind(&self.holder)
        .bind(self.generation)
        .fetch_optional(conn)
        .await
        .db()?;
        match found {
            Some(_) => Ok(()),
            None => Err(Problem::internal(format!(
                "the lease {} is lost",
                self.name
            ))),
        }
    }
}

/// Renews a lease every [`RENEW`] until it is dropped. Long work keeps its
/// lease with it.
pub struct KeepAlive {
    stop: CancellationToken,
}

impl KeepAlive {
    pub fn start(pool: Pool, lease: &Lease) -> Self {
        let stop = CancellationToken::new();
        let token = stop.clone();
        let lease = lease.clone();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(RENEW);
            timer.tick().await;
            loop {
                tokio::select! {
                    _ = token.cancelled() => return,
                    _ = timer.tick() => {}
                }
                match take(&pool, &lease.holder, &lease.name, TTL).await {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        tracing::warn!(lease = lease.name, "the lease is lost");
                        return;
                    }
                    Err(problem) => {
                        tracing::warn!(lease = lease.name, %problem, "the lease renewal fails");
                    }
                }
            }
        });
        Self { stop }
    }
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Takes or renews the lease of a worker for this replica. `false`:
/// another replica holds it. The lease lives [`TTL`], or one period and
/// [`RENEW`] for a worker with a longer period, so that the holder keeps
/// it from one run to the next.
pub async fn hold(state: &AppState, name: &str, period: Duration) -> Result<bool> {
    let holder = holder(state);
    let ttl = TTL.max(period + RENEW);
    Ok(take(state.pool(), &holder, name, ttl).await?.is_some())
}

/// Gives the lease back at shutdown.
pub async fn release(state: &AppState, name: &str) -> Result<()> {
    give_back(state.pool(), &holder(state), name).await
}
