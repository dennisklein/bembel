//! The migrations on a fresh database: schema, constraints, roles.

use bembel_core::space::{SpaceKind, SpaceSettings};
use bembel_store::landscape::{self, NewSpace, TeamRow};
use bembel_store::sqlx::{self, PgPool};
use bembel_store::{MIGRATOR, migrate, partitions};
use uuid::Uuid;

async fn seed_space(pool: &PgPool, name: &str) -> (i16, Uuid) {
    let mut conn = pool.acquire().await.unwrap();
    let team = TeamRow {
        id: Uuid::new_v4(),
        handle: format!("team-{name}"),
        oidc_group: format!("group-{name}"),
        title: "Team".into(),
    };
    landscape::create_team(&mut conn, &team).await.unwrap();
    let main = Uuid::new_v4();
    let id = landscape::create_space(
        &mut conn,
        &NewSpace {
            name: &name.parse().unwrap(),
            title: "Space",
            kind: SpaceKind::Native,
            owner_team: team.id,
            packs: &[],
            settings: &SpaceSettings::default(),
            main_branch: main,
        },
    )
    .await
    .unwrap();
    (id, main)
}

fn sqlstate(error: &sqlx::Error) -> String {
    error
        .as_database_error()
        .and_then(|e| e.code())
        .unwrap_or_default()
        .into_owned()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn fresh_database_has_the_full_schema(pool: PgPool) {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    for table in [
        "schema_compat",
        "team",
        "subject",
        "subject_team",
        "space",
        "grant_row",
        "service",
        "token",
        "session",
        "change_set",
        "branch",
        "thing",
        "thing_key",
        "event",
        "record",
        "record_history",
        "word",
        "word_history",
        "word_release",
        "record_unique",
        "pool_span",
        "edge_end",
        "net_prefix",
        "net_span",
        "net_address",
        "net_range",
        "hold",
        "gate",
        "forecast",
        "approval",
        "evidence",
        "finding",
        "task",
        "observation",
        "observed_value",
        "outbox",
        "audit",
        "audit_access",
        "idempotency_key",
        "job_lease",
        "operation",
        "screen",
        "saved_query",
        "request",
        "request_vote",
        "export_target",
        "export_build",
        "export_report",
        "export_serial",
    ] {
        assert!(tables.iter().any(|t| t == table), "missing table {table}");
    }
    let mut conn = pool.acquire().await.unwrap();
    let status = migrate::status(&mut conn).await.unwrap();
    assert!(status.iter().all(|m| m.applied));
    migrate::check_schema(&mut conn, env!("CARGO_PKG_VERSION"))
        .await
        .unwrap();
    assert!(migrate::check_schema(&mut conn, "0.0.1").await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn migrate_up_is_idempotent(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    migrate::up(&mut conn, "no_such_role").await.unwrap();
    migrate::up(&mut conn, "no_such_role").await.unwrap();
    let partitions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_inherits i JOIN pg_class p ON p.oid = i.inhparent \
         WHERE p.relname IN ('audit', 'audit_access', 'observation')",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(partitions, 2 + 2 + 3);
    sqlx::query(
        "INSERT INTO observation (space, thing, field, source, value, as_of) \
                 VALUES (1, $1, 'config/host.kernel', 'ansible', '\"6.1\"', now())",
    )
    .bind(Uuid::new_v4())
    .execute(&mut *conn)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn old_partitions_drop_after_the_retention(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    partitions::ensure(&mut conn).await.unwrap();
    sqlx::query(
        "CREATE TABLE observation_20200101 PARTITION OF observation \
         FOR VALUES FROM ('2020-01-01+00') TO ('2020-01-02+00')",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE audit_202001 PARTITION OF audit \
         FOR VALUES FROM ('2020-01-01+00') TO ('2020-02-01+00')",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let day = std::time::Duration::from_secs(86_400);
    let dropped = partitions::drop_old(&mut conn, 365 * day, 90 * day, 30 * day)
        .await
        .unwrap();
    assert_eq!(dropped, 2);
    let short = partitions::drop_old(&mut conn, day / 2, day, day).await;
    assert!(short.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_space_has_a_partition_and_one_main(pool: PgPool) {
    let (space, main) = seed_space(&pool, "phy").await;
    let mut conn = pool.acquire().await.unwrap();
    let row = landscape::space_by_name(&mut conn, "phy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.id, space);
    assert_eq!(row.to_space().unwrap().owner_team, "team-phy");
    let branch = bembel_store::state::main_branch(&mut conn, space)
        .await
        .unwrap();
    assert_eq!(branch.id, main);
    let second = sqlx::query(
        "INSERT INTO branch (id, space, name, is_main, state, opened_seq) \
         VALUES ($1, $2, 'other', true, 'open', 0)",
    )
    .bind(Uuid::new_v4())
    .bind(space)
    .execute(&mut *conn)
    .await
    .unwrap_err();
    assert_eq!(sqlstate(&second), "23505");
    let partition: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(format!("event_s{space}"))
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert!(partition);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_event_log_only_grows(pool: PgPool) {
    let (space, main) = seed_space(&pool, "net").await;
    sqlx::query(
        "INSERT INTO event (space, seq, branch, type, payload, actor, origin, at) \
         VALUES ($1, 1, $2, 'record.created', '{}', $3, 'cli', now())",
    )
    .bind(space)
    .bind(main)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .unwrap();
    for statement in ["UPDATE event SET origin = 'ui'", "DELETE FROM event"] {
        let error = sqlx::query(statement).execute(&pool).await.unwrap_err();
        assert_eq!(sqlstate(&error), "42501", "{statement}");
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn main_constraints_guard_pools_keys_and_edges(pool: PgPool) {
    let (space, main) = seed_space(&pool, "phy").await;
    let (rack, a, b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let insert = "INSERT INTO pool_span (space, branch, on_main, pool, pool_name, span, holder) \
                  VALUES ($1, $2, $3, $4, 'front', int8range($5, $6), $7)";
    let span = |on_main: bool, from: i64, to: i64, holder: Uuid| {
        sqlx::query(insert)
            .bind(space)
            .bind(main)
            .bind(on_main)
            .bind(rack)
            .bind(from)
            .bind(to)
            .bind(holder)
    };
    span(true, 12, 16, a).execute(&pool).await.unwrap();
    let overlap = span(true, 15, 17, b).execute(&pool).await.unwrap_err();
    assert_eq!(sqlstate(&overlap), "23P01");
    assert_eq!(
        bembel_store::problem_from_db(overlap).code.as_str(),
        "pool.overlap"
    );
    // A branch row is no main row: the constraint does not see it.
    let branch = Uuid::new_v4();
    sqlx::query(insert)
        .bind(space)
        .bind(branch)
        .bind(false)
        .bind(rack)
        .bind(15_i64)
        .bind(17_i64)
        .bind(b)
        .execute(&pool)
        .await
        .unwrap();

    for (ulid, n) in [(a, 1), (b, 2)] {
        sqlx::query(
            "INSERT INTO thing (ulid, id_text, home_space, kind, state) \
             VALUES ($1, $2, $3, 'physical/device', 'active')",
        )
        .bind(ulid)
        .bind(format!("dc1/phy:device/{n}"))
        .bind(space)
        .execute(&pool)
        .await
        .unwrap();
    }
    let key = "INSERT INTO thing_key (thing, name, value, active) VALUES ($1, 'serial', 'S1', $2)";
    sqlx::query(key)
        .bind(a)
        .bind(true)
        .execute(&pool)
        .await
        .unwrap();
    let taken = sqlx::query(key)
        .bind(b)
        .bind(true)
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        bembel_store::problem_from_db(taken).code.as_str(),
        "key.taken"
    );
    sqlx::query(key)
        .bind(b)
        .bind(false)
        .execute(&pool)
        .await
        .unwrap();

    let end = "INSERT INTO edge_end (space, branch, on_main, edge_kind, endpoint, edge) \
               VALUES ($1, $2, true, 'physical/cable', $3, $4)";
    let port = Uuid::new_v4();
    let cable = |edge: Uuid| {
        sqlx::query(end)
            .bind(space)
            .bind(main)
            .bind(port)
            .bind(edge)
    };
    cable(Uuid::new_v4()).execute(&pool).await.unwrap();
    let full = cable(Uuid::new_v4()).execute(&pool).await.unwrap_err();
    assert_eq!(
        bembel_store::problem_from_db(full).code.as_str(),
        "graph.end-full"
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn network_constraints_guard_main(pool: PgPool) {
    let (space, main) = seed_space(&pool, "net").await;
    let (vrf, subnet) = (Uuid::new_v4(), Uuid::new_v4());
    let prefix = "INSERT INTO net_prefix (space, branch, on_main, thing, vrf, cidr, role) \
                  VALUES ($1, $2, true, $3, $4, '192.0.2.0/24', 'subnet')";
    let add_prefix = |thing: Uuid| {
        sqlx::query(prefix)
            .bind(space)
            .bind(main)
            .bind(thing)
            .bind(vrf)
    };
    add_prefix(subnet).execute(&pool).await.unwrap();
    let twice = add_prefix(Uuid::new_v4()).execute(&pool).await.unwrap_err();
    assert_eq!(
        bembel_store::problem_from_db(twice).code.as_str(),
        "pool.overlap"
    );

    let span = "INSERT INTO net_span (space, branch, on_main, pool, span, holder) \
                VALUES ($1, $2, true, $3, inetrange($4::inet, $5::inet, '[]'), $6)";
    let add_span = |from: &'static str, to: &'static str| {
        sqlx::query(span)
            .bind(space)
            .bind(main)
            .bind(subnet)
            .bind(from)
            .bind(to)
            .bind(Uuid::new_v4())
    };
    add_span("192.0.2.16", "192.0.2.31")
        .execute(&pool)
        .await
        .unwrap();
    add_span("192.0.2.32", "192.0.2.32")
        .execute(&pool)
        .await
        .unwrap();
    let overlap = add_span("192.0.2.31", "192.0.2.40")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        bembel_store::problem_from_db(overlap).code.as_str(),
        "pool.overlap"
    );
    let mixed = add_span("192.0.2.50", "2001:db8::1")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&mixed), "23514");

    let kea: i64 = sqlx::query_scalar("SELECT nextval('net_kea_id')")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kea, 1);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_runtime_role_cannot_change_the_logs(pool: PgPool) {
    let (space, main) = seed_space(&pool, "cfg").await;
    // Roles belong to the cluster: parallel tests share this one.
    sqlx::query(
        "DO $$ BEGIN CREATE ROLE bembel_rt_test NOLOGIN; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    migrate::up(&mut conn, "bembel_rt_test").await.unwrap();
    sqlx::query("SET ROLE bembel_rt_test")
        .execute(&mut *conn)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO event (space, seq, branch, type, payload, actor, origin, at) \
         VALUES ($1, 1, $2, 'record.created', '{}', $3, 'cli', now())",
    )
    .bind(space)
    .bind(main)
    .bind(Uuid::new_v4())
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO audit (actor, origin, operation, outcome, call_id) \
                 VALUES ($1, 'cli', 'commands.submit', 'ok', 'call_1')",
    )
    .bind(Uuid::new_v4())
    .execute(&mut *conn)
    .await
    .unwrap();
    for statement in [
        "UPDATE event SET origin = 'ui'",
        "DELETE FROM audit",
        "DELETE FROM audit_access",
        "UPDATE schema_compat SET min_app_version = '9.0.0'",
        "CREATE TABLE extra (id int)",
        "DROP TABLE record",
    ] {
        let error = sqlx::query(statement)
            .execute(&mut *conn)
            .await
            .unwrap_err();
        assert_eq!(sqlstate(&error), "42501", "{statement}");
    }
    // State tables take DML, and partition DDL runs through the functions.
    sqlx::query("UPDATE space SET title = 'Config' WHERE id = $1")
        .bind(space)
        .execute(&mut *conn)
        .await
        .unwrap();
    partitions::ensure(&mut conn).await.unwrap();
    partitions::event_partition(&mut conn, space).await.unwrap();
    assert!(partitions::event_partition(&mut conn, 999).await.is_err());
    sqlx::query("RESET ROLE").execute(&mut *conn).await.unwrap();
}
