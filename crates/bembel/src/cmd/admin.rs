//! `bembel admin bootstrap|check|restore-finish`. See `design/access#grants` and `design/operations#backup-and-restore`.
//!
//! These jobs use direct database access with the configuration of the
//! server. They do not use the API.

use std::time::Duration;

use bembel_core::dto::access::AuditTable;
use bembel_core::event::EventType;
use bembel_core::id::{CallId, SpaceName, is_team_handle, to_uuid};
use bembel_core::space::{SpaceKind, SpaceSettings};
use bembel_core::{Ulid, limits};
use bembel_server::audit;
use bembel_store::landscape::{self, NewSpace, TeamRow};
use bembel_store::sqlx::{self, Connection};
use bembel_store::state::{self, EventRow};
use bembel_store::{Conn, SeqLock, migrate};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ConfigFile, Failure};

/// The wait for a database that still starts.
const CONNECT_WAIT: Duration = Duration::from_secs(60);

/// The wait for the sequence lock of one space.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// The actor of the rows that these jobs write: the system, without a
/// subject row.
const SYSTEM: Uuid = Uuid::nil();

#[derive(Debug, Clone, clap::Args)]
pub struct AdminArgs {
    #[command(flatten)]
    pub file: ConfigFile,
    #[command(subcommand)]
    pub command: AdminCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum AdminCommand {
    /// Create the first team and its `landscape.admin` grant.
    Bootstrap {
        /// The handle of the team.
        #[arg(long)]
        team: String,
        /// The OIDC group of the team.
        #[arg(long)]
        oidc_group: String,
    },
    /// Check the consistency of the stored state.
    Check,
    /// End a restore: leave a sequence gap in each space.
    RestoreFinish,
}

pub async fn run(args: AdminArgs) -> Result<(), Failure> {
    let config = args.file.load()?;
    let options = bembel_store::pool::connect_options(&config.db).map_err(|e| e.to_string())?;
    let mut conn = migrate::connect_wait(&options, CONNECT_WAIT)
        .await
        .map_err(|e| format!("database: {e}"))?;
    match args.command {
        AdminCommand::Bootstrap { team, oidc_group } => {
            match bootstrap(&mut conn, &team, &oidc_group).await? {
                Bootstrap::Done => println!(
                    "the team {team} (group {oidc_group}) has the role admin and owns the space landscape"
                ),
                Bootstrap::Already => println!("bootstrap ran before with the team {team}"),
            }
            println!("log in at {}", config.public_url);
        }
        AdminCommand::Check => {
            let lines = check(&mut conn).await;
            for line in &lines {
                let mark = if line.ok { "ok  " } else { "FAIL" };
                println!("{mark} {}: {}", line.name, line.detail);
            }
            if lines.iter().any(|line| !line.ok) {
                return Err("the check found problems".to_owned().into());
            }
        }
        AdminCommand::RestoreFinish => {
            for (space, seq) in restore_finish(&mut conn).await? {
                println!("{space}: space.restored at seq {seq}");
            }
        }
    }
    Ok(())
}

fn db(error: sqlx::Error) -> Failure {
    Failure::from(format!("database: {error}"))
}

/// The result of [`bootstrap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bootstrap {
    Done,
    /// The same team owns the landscape already. Nothing changed.
    Already,
}

/// Creates the team, grants it `admin` on the landscape, and makes it the
/// owner of the space `landscape`. A second run with the same team does
/// nothing; a run with another team fails.
pub async fn bootstrap(
    conn: &mut Conn,
    team: &str,
    oidc_group: &str,
) -> Result<Bootstrap, Failure> {
    if !is_team_handle(team) {
        return Err(Failure::usage("--team must match ^[a-z][a-z0-9-]{1,31}$"));
    }
    if oidc_group.trim().is_empty() || oidc_group.len() > 255 {
        return Err(Failure::usage("--oidc-group needs 1 to 255 characters"));
    }
    let mut tx = conn.begin().await.map_err(db)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('bembel.bootstrap'))")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    if let Some(space) = landscape::space_by_name(&mut tx, SpaceName::LANDSCAPE)
        .await
        .map_err(db)?
    {
        if space.owner_handle != team {
            return Err(format!(
                "bootstrap ran before: the team {} owns the space landscape",
                space.owner_handle
            )
            .into());
        }
        return Ok(Bootstrap::Already);
    }
    let row = match landscape::team_by_handle(&mut tx, team).await.map_err(db)? {
        Some(row) if row.oidc_group == oidc_group => row,
        Some(row) => {
            return Err(format!("the team {team} has the OIDC group {}", row.oidc_group).into());
        }
        None => {
            let taken: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM team WHERE oidc_group = $1) \
                     OR EXISTS (SELECT 1 FROM subject WHERE kind = 'team' AND handle = $2)",
            )
            .bind(oidc_group)
            .bind(team)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            if taken {
                return Err(format!("another team has the OIDC group {oidc_group}").into());
            }
            let row = TeamRow {
                id: to_uuid(Ulid::generate()),
                handle: team.to_owned(),
                oidc_group: oidc_group.to_owned(),
                title: team.to_owned(),
            };
            landscape::create_team(&mut tx, &row).await.map_err(db)?;
            row
        }
    };
    sqlx::query(
        "INSERT INTO grant_row (id, subject, role, space, created_by) \
         VALUES ($1, $2, 'admin', NULL, $3) ON CONFLICT DO NOTHING",
    )
    .bind(to_uuid(Ulid::generate()))
    .bind(row.id)
    .bind(SYSTEM)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    let name: SpaceName = SpaceName::LANDSCAPE.parse().map_err(|e| format!("{e}"))?;
    landscape::create_space(
        &mut tx,
        &NewSpace {
            name: &name,
            title: "Landscape",
            kind: SpaceKind::System,
            owner_team: row.id,
            packs: &[],
            settings: &SpaceSettings::default(),
            main_branch: to_uuid(Ulid::generate()),
        },
    )
    .await
    .map_err(db)?;
    let call_id = CallId::from(Ulid::generate()).to_string();
    audit::insert_tx(
        &mut tx,
        &audit::Row {
            table: AuditTable::Audit,
            actor: SYSTEM,
            acts_for: None,
            origin: "system",
            operation: "admin.bootstrap",
            space: None,
            target: Some(format!("team:{team}")),
            outcome: "ok",
            call_id: &call_id,
            detail: json!({"team": team, "oidc_group": oidc_group, "role": "admin"}),
        },
    )
    .await
    .map_err(db)?;
    sqlx::query("SELECT pg_notify($1, '*')")
        .bind(bembel_server::access::CHANNEL)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(Bootstrap::Done)
}

/// One line of [`check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLine {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

impl CheckLine {
    fn new(name: &'static str, result: Result<String, String>) -> Self {
        match result {
            Ok(detail) => Self {
                name,
                ok: true,
                detail,
            },
            Err(detail) => Self {
                name,
                ok: false,
                detail,
            },
        }
    }
}

/// Checks the schema version, the system space and its admin grant, the
/// main branch and the sequence of each space, and the audit partition of
/// this month.
pub async fn check(conn: &mut Conn) -> Vec<CheckLine> {
    let mut lines = Vec::new();
    let version = env!("CARGO_PKG_VERSION");
    lines.push(CheckLine::new(
        "schema",
        migrate::check_schema(conn, version)
            .await
            .map(|()| format!("all migrations applied; this is {version}")),
    ));
    if !lines[0].ok {
        return lines;
    }
    lines.push(CheckLine::new("landscape", check_landscape(conn).await));
    lines.push(CheckLine::new("spaces", check_spaces(conn).await));
    lines.push(CheckLine::new("audit", check_audit(conn).await));
    lines
}

async fn check_landscape(conn: &mut Conn) -> Result<String, String> {
    let space = landscape::space_by_name(conn, SpaceName::LANDSCAPE)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the space landscape is missing: run `bembel admin bootstrap`")?;
    if space.kind != SpaceKind::System.as_str() {
        return Err(format!("the space landscape has the kind {}", space.kind));
    }
    let admins: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM grant_row g JOIN subject s ON s.id = g.subject \
         WHERE g.role = 'admin' AND g.space IS NULL AND NOT s.disabled \
           AND (g.expires_at IS NULL OR g.expires_at > now())",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| e.to_string())?;
    if admins == 0 {
        return Err("no subject has the role admin on the landscape".into());
    }
    Ok(format!(
        "owned by {}; {admins} landscape admin grant(s)",
        space.owner_handle
    ))
}

async fn check_spaces(conn: &mut Conn) -> Result<String, String> {
    // Each space: one main branch, and no event after `last_seq`.
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT s.name, \
                (SELECT count(*) FROM branch b WHERE b.space = s.id AND b.is_main), \
                s.last_seq, \
                coalesce((SELECT max(e.seq) FROM event e WHERE e.space = s.id), 0) \
         FROM space s ORDER BY s.name",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| e.to_string())?;
    let mut problems = Vec::new();
    for (name, mains, last_seq, max_seq) in &rows {
        if *mains != 1 {
            problems.push(format!("{name} has {mains} main branches"));
        }
        if max_seq > last_seq {
            problems.push(format!(
                "{name} has the event {max_seq} after last_seq {last_seq}"
            ));
        }
    }
    if problems.is_empty() {
        Ok(format!("{} space(s) are consistent", rows.len()))
    } else {
        Err(problems.join("; "))
    }
}

async fn check_audit(conn: &mut Conn) -> Result<String, String> {
    let (audit, access): (bool, bool) = sqlx::query_as(
        "SELECT to_regclass('audit_' || to_char(now() AT TIME ZONE 'UTC', 'YYYYMM')) IS NOT NULL, \
                to_regclass('audit_access_' || to_char(now() AT TIME ZONE 'UTC', 'YYYYMM')) IS NOT NULL",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| e.to_string())?;
    if audit && access {
        Ok("the partitions of this month exist".into())
    } else {
        Err("a partition of this month is missing: run `bembel migrate up`".into())
    }
}

/// Opens a gap of [`limits::RESTORE_SEQ_GAP`] in the `seq` of each space
/// and appends one `space.restored` event on its main branch. Returns the
/// `seq` of each new event.
pub async fn restore_finish(conn: &mut Conn) -> Result<Vec<(String, i64)>, Failure> {
    let spaces = landscape::spaces(conn).await.map_err(db)?;
    let call_id = CallId::from(Ulid::generate()).to_string();
    let mut done = Vec::new();
    for space in spaces {
        let mut tx = conn.begin().await.map_err(db)?;
        let mut lock = SeqLock::acquire(&mut tx, space.id, LOCK_WAIT)
            .await
            .map_err(db)?;
        let main = state::main_branch(&mut tx, space.id).await.map_err(db)?;
        let before = lock.head();
        lock.skip(limits::RESTORE_SEQ_GAP);
        let seq = lock.next_seq();
        let at = lock.at();
        let payload: Value = json!({
            "v": limits::EVENT_FORMAT,
            "last_seq": before,
            "gap": limits::RESTORE_SEQ_GAP,
        });
        state::append_event(
            &mut tx,
            &EventRow {
                space: space.id,
                seq,
                branch: main.id,
                command: None,
                etype: EventType::SpaceRestored.to_string(),
                thing: None,
                word: None,
                payload,
                actor: SYSTEM,
                acts_for: None,
                origin: "system".into(),
                call_id: Some(call_id.clone()),
                at,
            },
        )
        .await
        .map_err(db)?;
        let head = lock.finish(&mut tx).await.map_err(db)?;
        state::set_branch_head(&mut tx, main.id, head, at)
            .await
            .map_err(db)?;
        audit::insert_tx(
            &mut tx,
            &audit::Row {
                table: AuditTable::Audit,
                actor: SYSTEM,
                acts_for: None,
                origin: "system",
                operation: "admin.restore-finish",
                space: Some(space.id),
                target: None,
                outcome: "ok",
                call_id: &call_id,
                detail: json!({"last_seq": before, "seq": seq}),
            },
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        done.push((space.name, seq));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_store::sqlx::PgPool;

    #[sqlx::test(migrator = "bembel_store::MIGRATOR")]
    async fn bootstrap_runs_once(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        // A person logged in before the bootstrap, with the group and without.
        for (handle, groups) in [("admin1", vec!["bembel-admins"]), ("viewer1", vec![])] {
            sqlx::query(
                "INSERT INTO subject (id, kind, handle, oidc_groups) VALUES ($1, 'person', $2, $3)",
            )
            .bind(to_uuid(Ulid::generate()))
            .bind(handle)
            .bind(groups)
            .execute(&mut *conn)
            .await
            .unwrap();
        }
        assert_eq!(
            bootstrap(&mut conn, "infra", "bembel-admins").await,
            Ok(Bootstrap::Done)
        );
        assert_eq!(
            bootstrap(&mut conn, "infra", "bembel-admins").await,
            Ok(Bootstrap::Already)
        );
        let other = bootstrap(&mut conn, "netops", "bembel-netops").await;
        assert!(other.unwrap_err().message.contains("bootstrap ran before"));
        assert_eq!(
            bootstrap(&mut conn, "Infra", "g").await.unwrap_err().code,
            2
        );

        let space = landscape::space_by_name(&mut conn, "landscape")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (space.kind.as_str(), space.owner_handle.as_str()),
            ("system", "infra")
        );
        let roles: Vec<(String, Option<i16>)> = sqlx::query_as(
            "SELECT g.role, g.space FROM grant_row g JOIN team t ON t.id = g.subject \
             WHERE t.handle = 'infra'",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        assert_eq!(roles, vec![("admin".to_owned(), None)]);
        // The person with the group is in the team at once.
        let members: Vec<String> = sqlx::query_scalar(
            "SELECT s.handle FROM subject_team st JOIN subject s ON s.id = st.subject \
             JOIN team t ON t.id = st.team WHERE t.handle = 'infra'",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        assert_eq!(members, ["admin1"]);
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM audit WHERE operation = 'admin.bootstrap'")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!(rows, 1);
    }

    #[sqlx::test(migrator = "bembel_store::MIGRATOR")]
    async fn check_and_restore_finish(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let lines = check(&mut conn).await;
        let failed: Vec<&str> = lines.iter().filter(|l| !l.ok).map(|l| l.name).collect();
        assert_eq!(failed, vec!["landscape", "audit"], "{lines:?}");

        bootstrap(&mut conn, "infra", "bembel-admins")
            .await
            .unwrap();
        let team = landscape::team_by_handle(&mut conn, "infra")
            .await
            .unwrap()
            .unwrap();
        bembel_testkit::db::space(&mut conn, "cfg", &team, &[]).await;
        let lines = check(&mut conn).await;
        assert!(lines.iter().all(|l| l.ok), "{lines:?}");

        let done = restore_finish(&mut conn).await.unwrap();
        let gap = limits::RESTORE_SEQ_GAP;
        assert_eq!(
            done,
            vec![
                ("cfg".to_owned(), gap + 1),
                ("landscape".to_owned(), gap + 1)
            ]
        );
        let events: Vec<(String, i64, String)> = sqlx::query_as(
            "SELECT s.name, e.seq, e.type FROM event e JOIN space s ON s.id = e.space \
             ORDER BY s.name",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        assert_eq!(events.len(), 2);
        assert!(
            events
                .iter()
                .all(|(_, seq, t)| *seq == gap + 1 && t == "space.restored")
        );
        let heads: Vec<i64> =
            sqlx::query_scalar("SELECT head_seq FROM branch WHERE is_main ORDER BY space")
                .fetch_all(&mut *conn)
                .await
                .unwrap();
        assert_eq!(heads, vec![gap + 1, gap + 1]);
        let lines = check(&mut conn).await;
        assert!(lines.iter().all(|l| l.ok), "{lines:?}");
    }
}
