//! Rows of the export tables: targets, builds, deployment reports and
//! serials. See `design/integrations#dns-and-dhcp-exports`.

use std::collections::BTreeMap;

use bembel_core::Timestamp;
use bembel_store::Conn;
use bembel_store::sqlx::{self, FromRow};
use serde_json::Value;
use uuid::Uuid;

use crate::build::SerialState;

/// A row of `export_target`.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct TargetRow {
    pub space: i16,
    pub name: String,
    pub kind: String,
    pub body: Value,
    pub revision: i32,
    pub generation: i64,
    pub pinned_build: Option<Uuid>,
    pub pin_reason: Option<String>,
    /// The snapshot of the last build: space name to `seq`.
    pub built_seq: Value,
    pub last_pull_at: Option<Timestamp>,
}

macro_rules! target_columns {
    () => {
        "space, name, kind, body, revision, generation, pinned_build, pin_reason, built_seq, last_pull_at"
    };
}

pub async fn target(conn: &mut Conn, space: i16, name: &str) -> sqlx::Result<Option<TargetRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        target_columns!(),
        " FROM export_target WHERE space = $1 AND name = $2"
    ))
    .bind(space)
    .bind(name)
    .fetch_optional(conn)
    .await
}

/// The target row, locked until the end of the transaction.
pub async fn target_for_update(
    conn: &mut Conn,
    space: i16,
    name: &str,
) -> sqlx::Result<Option<TargetRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        target_columns!(),
        " FROM export_target WHERE space = $1 AND name = $2 FOR UPDATE"
    ))
    .bind(space)
    .bind(name)
    .fetch_optional(conn)
    .await
}

/// The targets of a space, or of all spaces, in name order.
pub async fn targets(conn: &mut Conn, space: Option<i16>) -> sqlx::Result<Vec<TargetRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        target_columns!(),
        " FROM export_target WHERE $1::smallint IS NULL OR space = $1 ORDER BY space, name"
    ))
    .bind(space)
    .fetch_all(conn)
    .await
}

pub async fn insert_target(
    conn: &mut Conn,
    space: i16,
    name: &str,
    kind: &str,
    body: &Value,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO export_target (space, name, kind, body) VALUES ($1, $2, $3, $4)")
        .bind(space)
        .bind(name)
        .bind(kind)
        .bind(body)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Replaces the declaration and raises the revision. A new declaration
/// starts the next automatic build.
pub async fn update_target(
    conn: &mut Conn,
    space: i16,
    name: &str,
    kind: &str,
    body: &Value,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE export_target SET kind = $3, body = $4, revision = revision + 1, \
         built_seq = '{}' WHERE space = $1 AND name = $2",
    )
    .bind(space)
    .bind(name)
    .bind(kind)
    .bind(body)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Deletes a target with its builds, reports and serials. `false`: no
/// such target.
pub async fn delete_target(conn: &mut Conn, space: i16, name: &str) -> sqlx::Result<bool> {
    let done = sqlx::query("DELETE FROM export_target WHERE space = $1 AND name = $2")
        .bind(space)
        .bind(name)
        .execute(conn)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Sets or clears the pin. A cleared pin starts the next automatic build.
pub async fn set_pin(
    conn: &mut Conn,
    space: i16,
    name: &str,
    pin: Option<(Uuid, &str)>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE export_target SET pinned_build = $3, pin_reason = $4, \
         built_seq = CASE WHEN $3::uuid IS NULL THEN '{}'::jsonb ELSE built_seq END \
         WHERE space = $1 AND name = $2",
    )
    .bind(space)
    .bind(name)
    .bind(pin.map(|p| p.0))
    .bind(pin.map(|p| p.1))
    .execute(conn)
    .await
    .map(|_| ())
}

/// Stores the snapshot of a build, and the new generation when it made
/// one.
pub async fn set_built(
    conn: &mut Conn,
    space: i16,
    name: &str,
    built_seq: &Value,
    generation: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE export_target SET built_seq = $3, \
         generation = GREATEST(generation, COALESCE($4, generation)) \
         WHERE space = $1 AND name = $2",
    )
    .bind(space)
    .bind(name)
    .bind(built_seq)
    .bind(generation)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Notes a pull: the time, and the generation that the puller serves.
pub async fn record_pull(
    conn: &mut Conn,
    space: i16,
    name: &str,
    generation: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE export_target SET last_pull_at = now(), \
         generation = GREATEST(generation, COALESCE($3, generation)) \
         WHERE space = $1 AND name = $2",
    )
    .bind(space)
    .bind(name)
    .bind(generation)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A row of `export_build`. The list reads leave `bundle` empty.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct BuildRow {
    pub id: Uuid,
    pub space: i16,
    pub target: String,
    pub generation: i64,
    pub snapshot: Value,
    pub state: String,
    pub manifest: Option<Value>,
    pub signature: Option<Vec<u8>>,
    pub bundle: Option<Vec<u8>>,
    pub report: Value,
    pub paths: Value,
    pub created_at: Timestamp,
}

macro_rules! build_columns {
    () => {
        "id, space, target, generation, snapshot, state, manifest, signature, bundle, report, paths, created_at"
    };
}

pub async fn insert_build(conn: &mut Conn, row: &BuildRow) -> sqlx::Result<()> {
    sqlx::query(concat!(
        "INSERT INTO export_build (",
        build_columns!(),
        ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"
    ))
    .bind(row.id)
    .bind(row.space)
    .bind(&row.target)
    .bind(row.generation)
    .bind(&row.snapshot)
    .bind(&row.state)
    .bind(&row.manifest)
    .bind(&row.signature)
    .bind(&row.bundle)
    .bind(&row.report)
    .bind(&row.paths)
    .bind(row.created_at)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The build that the target serves: the built build with the highest
/// generation.
pub async fn current_build(
    conn: &mut Conn,
    space: i16,
    target: &str,
) -> sqlx::Result<Option<BuildRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        build_columns!(),
        " FROM export_build WHERE space = $1 AND target = $2 AND state = 'built' \
         ORDER BY generation DESC LIMIT 1"
    ))
    .bind(space)
    .bind(target)
    .fetch_optional(conn)
    .await
}

/// The id of the current build, without the bundle.
pub async fn current_build_id(
    conn: &mut Conn,
    space: i16,
    target: &str,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM export_build WHERE space = $1 AND target = $2 AND state = 'built' \
         ORDER BY generation DESC LIMIT 1",
    )
    .bind(space)
    .bind(target)
    .fetch_optional(conn)
    .await
}

pub async fn build(
    conn: &mut Conn,
    space: i16,
    target: &str,
    id: Uuid,
) -> sqlx::Result<Option<BuildRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        build_columns!(),
        " FROM export_build WHERE space = $1 AND target = $2 AND id = $3"
    ))
    .bind(space)
    .bind(target)
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// A page of builds, newest first, below a generation.
pub async fn builds(
    conn: &mut Conn,
    space: i16,
    target: &str,
    below: Option<i64>,
    limit: i64,
) -> sqlx::Result<Vec<BuildRow>> {
    sqlx::query_as(
        "SELECT id, space, target, generation, snapshot, state, manifest, NULL::bytea AS signature, \
         NULL::bytea AS bundle, report, paths, created_at FROM export_build \
         WHERE space = $1 AND target = $2 AND ($3::bigint IS NULL OR generation < $3) \
         ORDER BY generation DESC LIMIT $4",
    )
    .bind(space)
    .bind(target)
    .bind(below)
    .bind(limit)
    .fetch_all(conn)
    .await
}

/// A row of `export_report` with the kind of the puller subject.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ReportRow {
    pub build: Uuid,
    pub puller: Uuid,
    pub puller_kind: Option<String>,
    pub result: String,
    pub detail: Value,
    pub at: Timestamp,
}

pub async fn insert_report(
    conn: &mut Conn,
    space: i16,
    target: &str,
    build: Uuid,
    puller: Uuid,
    result: &str,
    detail: &Value,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO export_report (space, target, build, puller, result, detail) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(space)
    .bind(target)
    .bind(build)
    .bind(puller)
    .bind(result)
    .bind(detail)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The reports of some builds, in time order.
pub async fn reports(conn: &mut Conn, builds: &[Uuid]) -> sqlx::Result<Vec<ReportRow>> {
    sqlx::query_as(
        "SELECT r.build, r.puller, s.kind AS puller_kind, r.result, r.detail, r.at \
         FROM export_report r LEFT JOIN subject s ON s.id = r.puller \
         WHERE r.build = ANY($1) ORDER BY r.at, r.id",
    )
    .bind(builds)
    .fetch_all(conn)
    .await
}

/// The serial state of each zone of a target, by `<view>/<zone>`.
pub async fn serials(
    conn: &mut Conn,
    space: i16,
    target: &str,
) -> sqlx::Result<BTreeMap<String, SerialState>> {
    let rows: Vec<(String, String, i64, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT view, zone, serial, body_hash FROM export_serial WHERE space = $1 AND target = $2",
    )
    .bind(space)
    .bind(target)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(view, zone, serial, hash)| {
            (
                crate::bind::zone_key(&view, &zone),
                SerialState {
                    serial: u32::try_from(serial).unwrap_or(u32::MAX),
                    body_hash: hash.map(hex::encode),
                },
            )
        })
        .collect())
}

/// Splits `<view>/<zone>`.
fn split_key(key: &str) -> Option<(&str, &str)> {
    key.split_once('/')
}

/// Stores the serials of a build. A serial never goes down.
pub async fn put_serials(
    conn: &mut Conn,
    space: i16,
    target: &str,
    serials: &BTreeMap<String, SerialState>,
) -> sqlx::Result<()> {
    for (key, state) in serials {
        let Some((view, zone)) = split_key(key) else {
            continue;
        };
        let hash = state.body_hash.as_deref().and_then(|h| hex::decode(h).ok());
        sqlx::query(
            "INSERT INTO export_serial (space, target, view, zone, serial, body_hash) \
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (space, target, view, zone) DO UPDATE \
             SET serial = GREATEST(export_serial.serial, EXCLUDED.serial), \
             body_hash = EXCLUDED.body_hash",
        )
        .bind(space)
        .bind(target)
        .bind(view)
        .bind(zone)
        .bind(i64::from(state.serial))
        .bind(hash)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Stores the serials that a puller serves. A higher serial than the
/// stored one makes the body hash unknown, so the next build raises the
/// serial above it.
pub async fn see_serials(
    conn: &mut Conn,
    space: i16,
    target: &str,
    seen: &BTreeMap<String, u32>,
) -> sqlx::Result<()> {
    for (key, serial) in seen {
        let Some((view, zone)) = split_key(key) else {
            continue;
        };
        sqlx::query(
            "INSERT INTO export_serial (space, target, view, zone, serial, body_hash) \
             VALUES ($1, $2, $3, $4, $5, NULL) ON CONFLICT (space, target, view, zone) DO UPDATE \
             SET body_hash = CASE WHEN EXCLUDED.serial > export_serial.serial THEN NULL \
             ELSE export_serial.body_hash END, \
             serial = GREATEST(export_serial.serial, EXCLUDED.serial)",
        )
        .bind(space)
        .bind(target)
        .bind(view)
        .bind(zone)
        .bind(i64::from(*serial))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// The `seq` of the last main event of a space that is not an export
/// event: the snapshot of a build. Export events change no record.
pub async fn data_seq(conn: &mut Conn, space: i16, main: Uuid) -> sqlx::Result<i64> {
    let seq: Option<i64> = sqlx::query_scalar(
        "SELECT seq FROM event WHERE space = $1 AND branch = $2 AND type NOT LIKE 'export.%' \
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(space)
    .bind(main)
    .fetch_optional(conn)
    .await?;
    Ok(seq.unwrap_or(0))
}

/// The change sets whose branches joined a space after `after` and up to
/// `upto`.
pub async fn joined_change_sets(
    conn: &mut Conn,
    space: i16,
    after: i64,
    upto: i64,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT DISTINCT change_set FROM branch WHERE space = $1 AND change_set IS NOT NULL \
         AND joined_seq > $2 AND joined_seq <= $3 ORDER BY change_set",
    )
    .bind(space)
    .bind(after)
    .bind(upto)
    .fetch_all(conn)
    .await
}

/// The targets that a puller grant names in a space. `None`: the subject
/// has no puller grant there.
pub async fn puller_targets(
    conn: &mut Conn,
    subject: Uuid,
    space: i16,
) -> sqlx::Result<Option<Vec<String>>> {
    let rows: Vec<Option<Vec<String>>> = sqlx::query_scalar(
        "SELECT targets FROM grant_row WHERE subject = $1 AND space = $2 AND role = 'puller' \
         AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(subject)
    .bind(space)
    .fetch_all(conn)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(rows.into_iter().flatten().flatten().collect()))
}

/// The push state of a target: the last build that the pusher worked on.
#[derive(Debug, Clone, FromRow)]
pub struct PushRow {
    pub space: i16,
    pub target: String,
    pub build: Uuid,
    pub state: String,
    pub attempts: i32,
    pub next_at: Timestamp,
    pub error: Option<String>,
    pub detail: Value,
    pub updated_at: Timestamp,
}

impl PushRow {
    /// The answer form.
    pub fn status(&self) -> bembel_core::Result<bembel_core::dto::exports::PushStatus> {
        let text = |key: &str| {
            self.detail
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Ok(bembel_core::dto::exports::PushStatus {
            build: bembel_core::id::BuildId::from_uuid(self.build),
            state: self.state.parse().map_err(bembel_core::Problem::internal)?,
            attempts: self.attempts,
            error: self.error.clone(),
            merge_request: text("url"),
            merge_commit: text("merge_commit"),
            updated_at: self.updated_at,
        })
    }
}

macro_rules! push_columns {
    () => {
        "space, target, build, state, attempts, next_at, error, detail, updated_at"
    };
}

pub async fn push_row(conn: &mut Conn, space: i16, target: &str) -> sqlx::Result<Option<PushRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        push_columns!(),
        " FROM export_push WHERE space = $1 AND target = $2"
    ))
    .bind(space)
    .bind(target)
    .fetch_optional(conn)
    .await
}

/// The push row of a target, locked for the pusher. `None` when another
/// replica holds it or no row exists.
pub async fn push_row_for_update(
    conn: &mut Conn,
    space: i16,
    target: &str,
) -> sqlx::Result<Option<PushRow>> {
    sqlx::query_as(concat!(
        "SELECT ",
        push_columns!(),
        " FROM export_push WHERE space = $1 AND target = $2 FOR UPDATE SKIP LOCKED"
    ))
    .bind(space)
    .bind(target)
    .fetch_optional(conn)
    .await
}

/// Writes the push state of a target.
pub async fn put_push(conn: &mut Conn, row: &PushRow) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO export_push (space, target, build, state, attempts, next_at, error, detail, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (space, target) DO UPDATE SET \
         build = $3, state = $4, attempts = $5, next_at = $6, error = $7, detail = $8, updated_at = $9",
    )
    .bind(row.space)
    .bind(&row.target)
    .bind(row.build)
    .bind(&row.state)
    .bind(row.attempts)
    .bind(row.next_at)
    .bind(&row.error)
    .bind(&row.detail)
    .bind(row.updated_at)
    .execute(conn)
    .await
    .map(|_| ())
}
