//! Job leases, the outbox reader, the partition keeper and the reaper.
//! See `design/operations#scaling-and-workers`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bembel_contract::Registry;
use bembel_core::{Code, Config, Problem, Result};
use bembel_engine::{Engine, PackRegistry};
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, FixedActor, NoAudit};
use bembel_server::workers::lease::{self, TTL};
use bembel_server::workers::outbox::{self, OutboxEvent, Sink};
use bembel_server::workers::{partitions, reaper};
use bembel_server::{AppState, NoUi, api, idempotency};
use bembel_store::sqlx::{self, PgPool};
use futures::future::join_all;
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// One replica: each state has its own holder name.
fn replica(pool: &PgPool) -> AppState {
    AppState {
        engine: Engine::new(pool.clone(), Config::default(), PackRegistry::default()),
        registry: Arc::new(Registry::standard()),
        auth: Arc::new(FixedActor(bembel_testkit::db::loose_session())),
        authz: Arc::new(AllowAll),
        audit: Arc::new(NoAudit),
        ui: Arc::new(NoUi),
        ready: Arc::new(Readiness::default()),
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn two_runners_never_hold_one_lease(pool: PgPool) {
    // Many holders take one lease at the same time: one gets it.
    let holders: Vec<String> = (0..16).map(|i| format!("runner-{i}")).collect();
    let taken = join_all(
        holders
            .iter()
            .map(|holder| lease::take(&pool, holder, "job", TTL)),
    )
    .await;
    let winners: Vec<_> = taken.into_iter().filter_map(|r| r.expect("take")).collect();
    assert_eq!(winners.len(), 1, "{winners:?}");
    let first = winners[0].clone();
    assert_eq!(first.generation, 1);

    // A renewal keeps the generation; the others still get nothing.
    let renewed = lease::take(&pool, &first.holder, "job", TTL)
        .await
        .expect("take");
    assert_eq!(renewed, Some(first.clone()));
    for holder in holders.iter().filter(|h| **h != first.holder) {
        assert_eq!(
            lease::take(&pool, holder, "job", TTL).await.expect("take"),
            None
        );
    }

    // After the holder gives it back, the next holder has a new generation.
    lease::give_back(&pool, &first.holder, "job")
        .await
        .expect("give back");
    assert_eq!(
        lease::current(&pool, &first.holder, "job")
            .await
            .expect("read"),
        None
    );
    let next = lease::take(&pool, "runner-next", "job", TTL)
        .await
        .expect("take")
        .expect("lease");
    assert_eq!(next.generation, 2);

    // Replicas of the worker runner: each pass has one holder.
    let replicas: Vec<AppState> = (0..6).map(|_| replica(&pool)).collect();
    let mut holder = None;
    for _ in 0..5 {
        let held = join_all(
            replicas
                .iter()
                .map(|state| lease::hold(state, "reaper", Duration::from_secs(60))),
        )
        .await;
        let held: Vec<usize> = held
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| r.expect("hold").map(|_| i))
            .collect();
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(
            *holder.get_or_insert(held[0]),
            held[0],
            "the holder keeps it"
        );
    }
    let holder = holder.expect("holder");
    lease::release(&replicas[holder], "reaper")
        .await
        .expect("release");
    let other = (holder + 1) % replicas.len();
    assert!(
        lease::hold(&replicas[other], "reaper", Duration::from_secs(60))
            .await
            .expect("hold")
            .is_some()
    );
    assert!(
        lease::hold(&replicas[holder], "reaper", Duration::from_secs(60))
            .await
            .expect("hold")
            .is_none()
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_lost_lease_fails_the_check(pool: PgPool) {
    let short = Duration::from_millis(300);
    let old = lease::take(&pool, "runner-a", "job", short)
        .await
        .expect("take")
        .expect("lease");
    let mut tx = pool.begin().await.expect("begin");
    old.check(&mut tx).await.expect("the holder has it");
    tx.rollback().await.expect("rollback");

    tokio::time::sleep(short + Duration::from_millis(200)).await;
    let new = lease::take(&pool, "runner-b", "job", TTL)
        .await
        .expect("take")
        .expect("lease");
    assert_eq!(new.generation, old.generation + 1);
    assert_eq!(
        lease::take(&pool, "runner-a", "job", TTL)
            .await
            .expect("take"),
        None
    );

    // The write of the old holder fails; the write of the new one passes.
    let mut tx = pool.begin().await.expect("begin");
    let problem = old.check(&mut tx).await.expect_err("the lease is lost");
    assert_eq!(problem.code, Code::ServerError);
    new.check(&mut tx).await.expect("the new holder has it");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_stale_lease_holder_cannot_write(pool: PgPool) {
    use bembel_core::dto::branches::BranchCreate;
    use bembel_core::{BranchSel, SpaceName, SubjectKind};
    use bembel_testkit::db;

    let mut conn = pool.acquire().await.expect("conn");
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let person = db::subject(&mut conn, SubjectKind::Person, "ada", None).await;
    let agent = db::subject(&mut conn, SubjectKind::Agent, "ada/helper", Some(person)).await;
    let helper = bembel_core::Actor {
        acts_for: Some(person),
        ..db::session(agent)
    };
    let mut state = replica(&pool);
    state.engine = state
        .engine
        .clone()
        .with_access(Arc::new(bembel_engine::AllowAll));
    let cfg: SpaceName = "cfg".parse().expect("space");
    let input: BranchCreate = serde_json::from_value(json!({"name": "agent/old"})).expect("input");
    state
        .engine
        .branch_create(&helper, &cfg, input)
        .await
        .expect("branch");
    sqlx::query("UPDATE branch SET head_at = head_at - interval '31 days' WHERE NOT is_main")
        .execute(&pool)
        .await
        .expect("age");

    // runner-a loses the lease to runner-b.
    let short = Duration::from_millis(300);
    let old = lease::take(&pool, "runner-a", "reaper", short)
        .await
        .expect("take")
        .expect("lease");
    tokio::time::sleep(short + Duration::from_millis(200)).await;
    let new = lease::take(&pool, "runner-b", "reaper", TTL)
        .await
        .expect("take")
        .expect("lease");
    let state_of = || async {
        sqlx::query_scalar::<_, String>("SELECT state FROM branch WHERE NOT is_main")
            .fetch_one(&pool)
            .await
            .expect("state")
    };

    // The writes of the stale holder roll back: engine writes and an
    // outbox batch.
    let problem = lease::fenced(old.clone(), state.engine.close_idle_agent_branches())
        .await
        .expect_err("the lease is lost");
    assert_eq!(problem.code, Code::ServerError);
    assert_eq!(state_of().await, "open");
    let actor = bembel_testkit::db::loose_session();
    let write = state
        .engine
        .write(&actor, &cfg, &BranchSel::Main, false, |_| {
            Box::pin(async { Ok(()) })
        });
    assert!(lease::fenced(old.clone(), write).await.is_err());
    sqlx::query("INSERT INTO outbox (space, seq, event) VALUES (1, 1, '{}')")
        .execute(&pool)
        .await
        .expect("outbox row");
    let sinks: Vec<Arc<dyn Sink>> = Vec::new();
    assert!(
        lease::fenced(old, outbox::read_batch(&state, &sinks))
            .await
            .is_err()
    );
    assert_eq!(open_rows(&pool).await, 1);

    // The new holder writes.
    let closed = lease::fenced(new.clone(), state.engine.close_idle_agent_branches())
        .await
        .expect("the holder writes");
    assert_eq!((closed, state_of().await.as_str()), (1, "closed"));
    let read = lease::fenced(new, outbox::read_batch(&state, &sinks))
        .await
        .expect("the holder reads");
    assert_eq!((read, open_rows(&pool).await), (1, 0));
}

/// A sink that keeps the ids it got. It fails once when `fail` is set.
#[derive(Default)]
struct Record {
    ids: Mutex<Vec<i64>>,
    fail: AtomicBool,
}

#[async_trait]
impl Sink for Record {
    fn name(&self) -> &'static str {
        "record"
    }

    async fn deliver(&self, _: &AppState, events: &[OutboxEvent]) -> Result<()> {
        self.ids
            .lock()
            .expect("lock")
            .extend(events.iter().map(|e| e.id));
        if self.fail.swap(false, Ordering::SeqCst) {
            return Err(Problem::new(Code::ServerUnavailable));
        }
        Ok(())
    }
}

async fn open_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM outbox WHERE done_at IS NULL")
        .fetch_one(pool)
        .await
        .expect("count")
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_outbox_reader_marks_rows_done_after_the_sinks(pool: PgPool) {
    let state = replica(&pool);
    for seq in 1..=3_i64 {
        sqlx::query("INSERT INTO outbox (space, seq, event) VALUES (1, $1, $2)")
            .bind(seq)
            .bind(json!({"specversion": "1.0", "id": format!("evt-{seq}")}))
            .execute(&pool)
            .await
            .expect("insert");
    }
    let sink = Arc::new(Record::default());
    sink.fail.store(true, Ordering::SeqCst);
    let sinks: Vec<Arc<dyn Sink>> = vec![sink.clone()];

    // A failed sink keeps the batch open.
    assert!(outbox::read_batch(&state, &sinks).await.is_err());
    assert_eq!(open_rows(&pool).await, 3);
    assert_eq!(outbox::read_batch(&state, &sinks).await.expect("read"), 3);
    assert_eq!(open_rows(&pool).await, 0);
    assert_eq!(outbox::read_batch(&state, &sinks).await.expect("read"), 0);
    let ids = sink.ids.lock().expect("lock").clone();
    assert_eq!(ids.len(), 6);
    assert_eq!(ids[..3], ids[3..], "the same batch again, in id order");
    assert!(ids[..3].is_sorted());

    // Done rows stay for the retention time.
    outbox::sweep(&state).await.expect("sweep");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(rows, 3);
    sqlx::query("UPDATE outbox SET done_at = now() - interval '400 days' WHERE seq < 3")
        .execute(&pool)
        .await
        .expect("age");
    outbox::sweep(&state).await.expect("sweep");
    let seqs: Vec<i64> = sqlx::query_scalar("SELECT seq FROM outbox")
        .fetch_all(&pool)
        .await
        .expect("rows");
    assert_eq!(seqs, [3]);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_keeper_adds_and_drops_partitions(pool: PgPool) {
    let state = replica(&pool);
    sqlx::query(concat!(
        "CREATE TABLE observation_20200101 PARTITION OF observation ",
        "FOR VALUES FROM ('2020-01-01 00:00Z') TO ('2020-01-02 00:00Z')"
    ))
    .execute(&pool)
    .await
    .expect("old partition");
    let dropped = partitions::keep(&state).await.expect("keep");
    assert!(dropped >= 1, "{dropped}");
    let parts: Vec<String> = sqlx::query_scalar(concat!(
        "SELECT c.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid ",
        "JOIN pg_class p ON p.oid = i.inhparent WHERE p.relname = 'observation'"
    ))
    .fetch_all(&pool)
    .await
    .expect("partitions");
    assert!(!parts.contains(&"observation_20200101".to_owned()));
    let today = bembel_core::Timestamp::now().format("observation_%Y%m%d");
    assert!(parts.contains(&today), "{parts:?}");
    // A second run finds nothing to do.
    assert_eq!(partitions::keep(&state).await.expect("keep"), 0);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_reaper_removes_old_keys_and_ends_lost_operations(pool: PgPool) {
    let state = replica(&pool);
    let subject = uuid::Uuid::from_u128(7);
    for (key, age) in [("key-old-0001", "25 hours"), ("key-new-0001", "1 hour")] {
        sqlx::query(concat!(
            "INSERT INTO idempotency_key (subject, key, fingerprint, created_at) ",
            "VALUES ($1, $2, '\\x00', now() - $3::interval)"
        ))
        .bind(subject)
        .bind(key)
        .bind(age)
        .execute(&pool)
        .await
        .expect("key");
    }
    idempotency::sweep(&state).await.expect("sweep");
    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM idempotency_key")
        .fetch_all(&pool)
        .await
        .expect("keys");
    assert_eq!(keys, ["key-new-0001"]);

    // A lost operation, a running one and an old ended one.
    for (n, state, age) in [
        (1_u128, "running", "2 hours"),
        (2, "running", "1 minute"),
        (3, "done", "8 days"),
    ] {
        sqlx::query(concat!(
            "INSERT INTO operation (id, owner, name, state, updated_at) ",
            "VALUES ($1, $2, 'imports.create', $3, now() - $4::interval)"
        ))
        .bind(uuid::Uuid::from_u128(n))
        .bind(subject)
        .bind(state)
        .bind(age)
        .execute(&pool)
        .await
        .expect("operation");
    }
    api::operations::reap(&state).await.expect("reap");
    let rows: Vec<(uuid::Uuid, String, Option<serde_json::Value>)> =
        sqlx::query_as("SELECT id, state, problem FROM operation ORDER BY id")
            .fetch_all(&pool)
            .await
            .expect("operations");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, "failed");
    assert_eq!(rows[0].2.as_ref().expect("problem")["code"], "server.error");
    assert_eq!((rows[1].1.as_str(), &rows[1].2), ("running", &None));

    // One run of the reaper runs all steps.
    let worker = reaper::workers().pop().expect("reaper");
    assert_eq!(worker.name(), "reaper");
    worker
        .tick(&state, &CancellationToken::new())
        .await
        .expect("reaper run");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_reaper_closes_idle_agent_branches(pool: PgPool) {
    use bembel_core::SubjectKind;
    use bembel_core::dto::branches::BranchCreate;
    use bembel_testkit::db;

    let mut conn = pool.acquire().await.expect("conn");
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let person = db::subject(&mut conn, SubjectKind::Person, "ada", None).await;
    let agent = db::subject(&mut conn, SubjectKind::Agent, "ada/helper", Some(person)).await;
    let ada = db::session(person);
    let helper = bembel_core::Actor {
        acts_for: Some(person),
        ..db::session(agent)
    };
    let mut state = replica(&pool);
    state.engine = state
        .engine
        .clone()
        .with_access(Arc::new(bembel_engine::AllowAll));
    let cfg: bembel_core::SpaceName = "cfg".parse().expect("space");
    let open = |actor: bembel_core::Actor, name: &'static str| {
        let (engine, cfg) = (state.engine.clone(), cfg.clone());
        async move {
            let input: BranchCreate = serde_json::from_value(json!({"name": name})).expect("input");
            engine
                .branch_create(&actor, &cfg, input)
                .await
                .expect("branch")
        }
    };
    open(helper.clone(), "agent/old").await;
    open(ada, "person/old").await;
    open(helper, "agent/new").await;
    // The last command of two branches lies 31 days back; the limit is 30.
    sqlx::query(
        "UPDATE branch SET head_at = head_at - interval '31 days' \
         WHERE name IN ('agent/old', 'person/old')",
    )
    .execute(&pool)
    .await
    .expect("age");

    let worker = reaper::workers().pop().expect("reaper");
    worker
        .tick(&state, &CancellationToken::new())
        .await
        .expect("reaper run");
    let states: Vec<(String, String)> =
        sqlx::query_as("SELECT name, state FROM branch WHERE NOT is_main ORDER BY name")
            .fetch_all(&pool)
            .await
            .expect("branches");
    let states: Vec<(&str, &str)> = states
        .iter()
        .map(|(n, s)| (n.as_str(), s.as_str()))
        .collect();
    assert_eq!(
        states,
        [
            ("agent/new", "open"),
            ("agent/old", "closed"),
            ("person/old", "open"),
        ]
    );
    // The branch keeps its events and gets a closing event with the reason.
    let events: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT e.type, e.payload FROM event e JOIN branch b ON b.id = e.branch \
         WHERE b.name = 'agent/old' ORDER BY e.seq",
    )
    .fetch_all(&pool)
    .await
    .expect("events");
    assert_eq!(events.first().expect("opened").0, "branch.opened");
    let (kind, payload) = events.last().expect("closed");
    assert_eq!(
        (kind.as_str(), &payload["reason"]),
        ("branch.closed", &json!("idle"))
    );
}
