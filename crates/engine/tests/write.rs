//! The write transaction and the write paths that commands and the join
//! share.

use std::sync::Arc;

use bembel_core::event::EventType;
use bembel_core::{BranchSel, Config, SpaceName};
use bembel_engine::pack::{RecordChange, RecordState};
use bembel_engine::{AllowAll, Engine, PackRegistry, project, rules_run, word_commands};
use bembel_rules::NoRules;
use bembel_store::state::{self, RecordRow};
use bembel_store::{MIGRATOR, landscape};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use serde_json::json;
use sqlx::PgPool;

fn engine(pool: PgPool) -> Engine {
    Engine::new(pool, Config::default(), PackRegistry::default())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(1)))
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_write_commits_events_words_and_records(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let space = db::space(&mut conn, "cfg", &team, &[]).await;
    let actor =
        db::session(db::subject(&mut conn, bembel_core::SubjectKind::Person, "ada", None).await);
    let engine = engine(pool.clone());
    let name: SpaceName = "cfg".parse().unwrap();

    let (thing, delta) = engine
        .write(&actor, &name, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let seq = cx
                    .emit(
                        EventType::WordChanged,
                        None,
                        None,
                        json!({"name": "config/host"}),
                    )
                    .await?;
                let host = fixtures::word(fixtures::HOST, seq);
                word_commands::put_word(cx, host.clone()).await?;

                let id = cx
                    .engine
                    .thing_id(&cx.space_name, &host.name, cx.engine.ids.ulid())?;
                let seq = cx
                    .emit(EventType::RecordCreated, Some(&id), None, json!({}))
                    .await?;
                let after = RecordState {
                    values: serde_json::from_value(
                        json!({"config/host.fqdn": "cn-017.example.org"}),
                    )
                    .unwrap(),
                    state: Some("planned".into()),
                    ..RecordState::default()
                };
                let row = RecordRow {
                    space: cx.space.id,
                    branch: cx.branch.id,
                    thing: id.uuid(),
                    is_home: true,
                    vals: serde_json::to_value(&after.values).unwrap(),
                    estimates: Vec::new(),
                    sketch: false,
                    lc_state: after.state.clone(),
                    deleted: false,
                    base: None,
                    base_seq: None,
                    seq,
                };
                state::insert_thing(
                    cx.conn,
                    &state::ThingRow {
                        ulid: id.uuid(),
                        id_text: id.to_string(),
                        home_space: cx.space.id,
                        kind: host.name.to_string(),
                        state: "active".into(),
                        branch: None,
                        merged_into: None,
                    },
                )
                .await
                .unwrap();
                let change = RecordChange {
                    id: &id,
                    kind: &host,
                    before: None,
                    after: Some(&after),
                };
                project::put_record(cx, &change, &row).await?;
                let delta = rules_run::run(cx, &rules_run::Impact::of(cx)).await?;
                assert_eq!(cx.events.len(), 2);
                Ok((id, delta))
            })
        })
        .await
        .unwrap();
    assert!(delta.added.is_empty());

    let after = landscape::space_by_id(&mut conn, space.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.last_seq, 2);
    let main = state::main_branch(&mut conn, space.id).await.unwrap();
    assert_eq!(main.head_seq, 2);
    let row = state::record(&mut conn, space.id, main.id, thing.uuid())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        RecordState::of_row(&row).unwrap().state.as_deref(),
        Some("planned")
    );
    let words = bembel_engine::WordSet::load(&mut conn, &name, space.id, main.id, main.id)
        .await
        .unwrap();
    assert!(words.get(&"config/host".parse().unwrap()).is_some());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_dry_run_and_a_problem_write_nothing(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let space = db::space(&mut conn, "cfg", &team, &[]).await;
    let actor = db::loose_session();
    let engine = engine(pool.clone());
    let name: SpaceName = "cfg".parse().unwrap();

    let seq = engine
        .write(&actor, &name, &BranchSel::Main, true, |cx| {
            Box::pin(async { cx.emit(EventType::WordChanged, None, None, json!({})).await })
        })
        .await
        .unwrap();
    assert_eq!(seq, 1);
    let failed: bembel_core::Result<()> = engine
        .write(&actor, &name, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                cx.emit(EventType::WordChanged, None, None, json!({}))
                    .await?;
                Err(bembel_core::Problem::not_found("no such thing"))
            })
        })
        .await;
    assert_eq!(failed.unwrap_err().status, 404);
    let after = landscape::space_by_id(&mut conn, space.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.last_seq, 0);

    let missing: SpaceName = "net".parse().unwrap();
    let no_space = engine
        .write(&actor, &missing, &BranchSel::Main, false, |_| {
            Box::pin(async { Ok(()) })
        })
        .await;
    assert_eq!(no_space.unwrap_err().status, 404);
}

/// A server handler awaits a write: the future must be `Send`.
#[sqlx::test(migrator = "MIGRATOR")]
async fn the_future_of_a_write_is_send(pool: PgPool) {
    fn send<F: Future + Send>(future: F) -> F {
        future
    }
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let actor =
        db::session(db::subject(&mut conn, bembel_core::SubjectKind::Person, "ada", None).await);
    let engine = engine(pool.clone());
    let name: SpaceName = "cfg".parse().unwrap();
    let payload = json!({"name": "config/host"});

    let seq = send(async {
        engine
            .write(&actor, &name, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    cx.emit(EventType::WordChanged, None, None, payload.clone())
                        .await
                })
            })
            .await
    })
    .await
    .unwrap();
    assert_eq!(seq, 1);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn spans_of_an_integer_pool_do_not_overlap_on_main(pool: PgPool) {
    use bembel_engine::primitives::{Span, put_span, remove_spans, spans};
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let space = db::space(&mut conn, "phy", &team, &[]).await;
    let engine = engine(pool.clone());
    let name: SpaceName = "phy".parse().unwrap();
    let (rack, device, other) = (
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
    );
    let span = |lower, upper, holder| Span {
        pool: rack,
        name: "front".into(),
        lower,
        upper,
        holder: Some(holder),
        hold: None,
    };

    let actor = db::loose_session();
    let overlap = engine
        .write(&actor, &name, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put_span(cx, &span(10, 12, device)).await?;
                put_span(cx, &span(11, 13, other)).await
            })
        })
        .await;
    assert_eq!(overlap.unwrap_err().code.as_str(), "pool.overlap");

    engine
        .write(&actor, &name, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put_span(cx, &span(10, 12, device)).await?;
                put_span(cx, &span(12, 13, other)).await?;
                assert_eq!(remove_spans(cx, rack, "front", other).await?, 1);
                Ok(())
            })
        })
        .await
        .unwrap();
    let main = state::main_branch(&mut conn, space.id).await.unwrap();
    let taken = spans(&mut conn, space.id, main.id, rack, "front")
        .await
        .unwrap();
    assert_eq!(taken, [span(10, 12, device)]);
}

/// The new starts of a snapshot transaction during its lock wait do not
/// count against its runs. A serialisation failure after the wait still
/// gets a new run.
#[sqlx::test(migrator = "MIGRATOR")]
async fn restarts_in_the_lock_wait_do_not_use_up_the_runs(pool: PgPool) {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &team, &[]).await;
    let actor =
        db::session(db::subject(&mut conn, bembel_core::SubjectKind::Person, "ada", None).await);
    let lock_wait = Duration::from_millis(300);
    let mut config = Config::default();
    config.limits.lock_wait = lock_wait;
    let engine = Engine::new(pool.clone(), config, PackRegistry::default())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(1)));
    let name: SpaceName = "cfg".parse().unwrap();
    let busy = || bembel_core::Problem::new(bembel_core::Code::SpaceBusy).with("sqlstate", "40001");
    let runs = AtomicU32::new(0);
    let mode = bembel_engine::TxMode {
        dry_run: true,
        snapshot: true,
    };
    let value = engine
        .write_with(&actor, &name, &BranchSel::Main, mode, |_cx| {
            let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                match run {
                    // Two commits of others end the wait.
                    1 | 2 => Err(busy()),
                    // A long run, then a failure after the wait.
                    3 => {
                        tokio::time::sleep(lock_wait + Duration::from_millis(100)).await;
                        Err(busy())
                    }
                    _ => Ok(run),
                }
            })
        })
        .await
        .unwrap();
    assert_eq!(value, 4);
    assert_eq!(runs.load(Ordering::SeqCst), 4);
}
