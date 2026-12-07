//! Partition DDL through the `SECURITY DEFINER` functions of the owner
//! role. See `design/operations#cloudnativepg-cluster`.

use std::time::Duration;

use crate::pool::Conn;

/// Creates the event partition of a space.
pub async fn event_partition(conn: &mut Conn, space: i16) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT bembel_event_partition($1)")
        .bind(space)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Creates the audit and observation partitions that the next writes need.
pub async fn ensure(conn: &mut Conn) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT bembel_ensure_partitions()")
        .execute(conn)
        .await
        .map(|_| ())
}

/// Drops the partitions that are older than the retention times. It returns
/// the count of dropped partitions.
pub async fn drop_old(
    conn: &mut Conn,
    audit: Duration,
    audit_access: Duration,
    observation: Duration,
) -> Result<i32, sqlx::Error> {
    let seconds = |d: Duration| d.as_secs_f64();
    sqlx::query_scalar(
        "SELECT bembel_drop_old_partitions(make_interval(secs => $1), \
         make_interval(secs => $2), make_interval(secs => $3))",
    )
    .bind(seconds(audit))
    .bind(seconds(audit_access))
    .bind(seconds(observation))
    .fetch_one(conn)
    .await
}
