//! The embedded migrations and their runner. See `design/operations#migrations`.

use std::time::{Duration, Instant};

use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection};

use crate::pool::Conn;

/// The migrations of `crates/store/migrations`. It ignores applied
/// migrations that it does not know, so an older image runs after a
/// rollback.
pub static MIGRATOR: Migrator = Migrator {
    ignore_missing: true,
    ..sqlx::migrate!("./migrations")
};

/// The default name of the runtime role.
pub const RUNTIME_ROLE: &str = "bembel_rt";

/// The key of the advisory lock of `migrate up`. Other pods wait on it.
const LOCK_KEY: i64 = 0x0062_656d_6265_6c00;

/// Connects one connection. It tries again until `wait` ends, for a
/// database that still starts.
pub async fn connect_wait(options: &PgConnectOptions, wait: Duration) -> Result<Conn, sqlx::Error> {
    let end = Instant::now() + wait;
    loop {
        match options.connect().await {
            Ok(conn) => return Ok(conn),
            Err(error) if Instant::now() >= end => return Err(error),
            Err(error) => {
                tracing::info!(%error, "the database is not ready; try again");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

/// Applies the pending migrations under an advisory lock. Then it creates
/// the partitions that the next writes need and grants the rights of the
/// runtime role, when that role exists.
pub async fn up(conn: &mut Conn, runtime_role: &str) -> Result<(), MigrateError> {
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *conn)
        .await?;
    let result = up_locked(conn, runtime_role).await;
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *conn)
        .await?;
    result
}

async fn up_locked(conn: &mut Conn, runtime_role: &str) -> Result<(), MigrateError> {
    MIGRATOR.run(&mut *conn).await?;
    let mut tx = conn.begin().await?;
    crate::partitions::ensure(&mut tx).await?;
    let role_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)")
            .bind(runtime_role)
            .fetch_one(&mut *tx)
            .await?;
    if role_exists {
        sqlx::query("SELECT bembel_grant_runtime($1::name)")
            .bind(runtime_role)
            .execute(&mut *tx)
            .await?;
    } else {
        tracing::warn!(
            runtime_role,
            "the runtime role does not exist; no rights granted"
        );
    }
    tx.commit().await?;
    Ok(())
}

/// One migration and its state in the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatus {
    pub version: i64,
    pub description: String,
    pub applied: bool,
}

async fn applied_versions(conn: &mut Conn) -> Result<Vec<(i64, String)>, sqlx::Error> {
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await?;
    if !exists {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT version, description FROM _sqlx_migrations WHERE success ORDER BY version",
    )
    .fetch_all(&mut *conn)
    .await
}

/// The applied and the pending migrations, in version order. An applied
/// migration that this binary does not know is in the list too.
pub async fn status(conn: &mut Conn) -> Result<Vec<MigrationStatus>, sqlx::Error> {
    let applied = applied_versions(conn).await?;
    let mut list: Vec<MigrationStatus> = MIGRATOR
        .iter()
        .map(|m| MigrationStatus {
            version: m.version,
            description: m.description.to_string(),
            applied: applied.iter().any(|(v, _)| *v == m.version),
        })
        .collect();
    for (version, description) in applied {
        if !MIGRATOR.version_exists(version) {
            list.push(MigrationStatus {
                version,
                description,
                applied: true,
            });
        }
    }
    list.sort_by_key(|m| m.version);
    Ok(list)
}

fn version_triple(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// The schema check of `/readyz`: the schema is at least the version that
/// the binary needs, and the binary is at least `min_app_version`.
pub async fn check_schema(conn: &mut Conn, app_version: &str) -> Result<(), String> {
    let status = status(conn).await.map_err(|e| e.to_string())?;
    if let Some(pending) = status.iter().find(|m| !m.applied) {
        return Err(format!("migration {} is pending", pending.version));
    }
    let min: String = sqlx::query_scalar("SELECT min_app_version FROM schema_compat")
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| e.to_string())?;
    match (version_triple(app_version), version_triple(&min)) {
        (Some(app), Some(min_version)) if app >= min_version => Ok(()),
        (Some(_), Some(_)) => Err(format!(
            "the schema needs version {min} or later; this is {app_version}"
        )),
        _ => Err(format!("cannot compare {app_version:?} with {min:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(version_triple("0.10.0") > version_triple("0.9.3"));
        assert_eq!(version_triple("1.2.3-rc.1"), Some((1, 2, 3)));
        assert_eq!(version_triple("1.2"), None);
    }

    #[test]
    fn migrations_are_in_order_and_complete() {
        let versions: Vec<i64> = MIGRATOR.iter().map(|m| m.version).collect();
        assert_eq!(versions, (1..=versions.len() as i64).collect::<Vec<_>>());
        assert!(versions.len() >= 15);
    }
}
