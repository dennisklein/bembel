//! The sequence lock, the state rows with history, and transactions.

use std::time::Duration;

use bembel_core::space::{SpaceKind, SpaceSettings};
use bembel_store::error::Outcome;
use bembel_store::landscape::{self, NewSpace, TeamRow};
use bembel_store::sqlx::{self, PgPool};
use bembel_store::state::{self, EventRow, RecordRow, ThingRow, WordRow};
use bembel_store::{DbResultExt, MIGRATOR, SeqLock, transact};
use serde_json::json;
use uuid::Uuid;

async fn seed_space(pool: &PgPool) -> (i16, Uuid) {
    let mut conn = pool.acquire().await.unwrap();
    let team = TeamRow {
        id: Uuid::new_v4(),
        handle: "infra".into(),
        oidc_group: "bembel-admins".into(),
        title: "Infrastructure".into(),
    };
    landscape::create_team(&mut conn, &team).await.unwrap();
    let main = Uuid::new_v4();
    let space = landscape::create_space(
        &mut conn,
        &NewSpace {
            name: &"phy".parse().unwrap(),
            title: "Physical",
            kind: SpaceKind::Native,
            owner_team: team.id,
            packs: &["physical".to_owned()],
            settings: &SpaceSettings::default(),
            main_branch: main,
        },
    )
    .await
    .unwrap();
    (space, main)
}

fn record(space: i16, branch: Uuid, thing: Uuid, name: &str, seq: i64) -> RecordRow {
    RecordRow {
        space,
        branch,
        thing,
        is_home: true,
        vals: json!({"physical/device.name": name}),
        estimates: vec![],
        sketch: false,
        lc_state: Some("planned".into()),
        deleted: false,
        base: None,
        base_seq: None,
        seq,
    }
}

async fn add_thing(pool: &PgPool, space: i16) -> Uuid {
    let ulid = Uuid::new_v4();
    let mut conn = pool.acquire().await.unwrap();
    state::insert_thing(
        &mut conn,
        &ThingRow {
            ulid,
            id_text: format!("dc1/phy:device/{ulid}"),
            home_space: space,
            kind: "physical/device".into(),
            state: "active".into(),
            branch: None,
            merged_into: None,
        },
    )
    .await
    .unwrap();
    ulid
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn seq_is_gap_free_and_time_grows(pool: PgPool) {
    let (space, main) = seed_space(&pool).await;
    let mut last_at = None;
    for round in 0..3_i64 {
        let mut tx = pool.begin().await.unwrap();
        let mut lock = SeqLock::acquire(&mut tx, space, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(lock.head(), round * 2);
        for _ in 0..2 {
            let seq = lock.next_seq();
            let event = EventRow {
                space,
                seq,
                branch: main,
                command: None,
                etype: "record.created".into(),
                thing: None,
                word: None,
                payload: json!({"v": 1}),
                actor: Uuid::new_v4(),
                acts_for: None,
                origin: "cli".into(),
                call_id: None,
                at: lock.at(),
            };
            state::append_event(&mut tx, &event).await.unwrap();
        }
        assert!(last_at.is_none_or(|at| lock.at() > at));
        last_at = Some(lock.at());
        assert_eq!(lock.finish(&mut tx).await.unwrap(), (round + 1) * 2);
        tx.commit().await.unwrap();
    }
    let mut conn = pool.acquire().await.unwrap();
    let events = state::events_after(&mut conn, space, 2, 100).await.unwrap();
    assert_eq!(
        events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        [3, 4, 5, 6]
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_taken_lock_gives_space_busy(pool: PgPool) {
    let (space, _) = seed_space(&pool).await;
    let mut first = pool.begin().await.unwrap();
    let _held = SeqLock::acquire(&mut first, space, Duration::from_secs(5))
        .await
        .unwrap();
    let mut second = pool.begin().await.unwrap();
    let busy = SeqLock::acquire(&mut second, space, Duration::from_millis(100)).await;
    let problem = busy.db().unwrap_err();
    assert_eq!(problem.code.as_str(), "space.busy");
    assert_eq!(problem.status, 409);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn records_keep_their_history(pool: PgPool) {
    let (space, main) = seed_space(&pool).await;
    let thing = add_thing(&pool, space).await;
    let mut conn = pool.acquire().await.unwrap();
    state::put_record(&mut conn, &record(space, main, thing, "gpu-017", 3))
        .await
        .unwrap();
    state::put_record(&mut conn, &record(space, main, thing, "gpu-018", 7))
        .await
        .unwrap();
    // A second write at the same seq replaces the open history row.
    state::put_record(&mut conn, &record(space, main, thing, "gpu-019", 7))
        .await
        .unwrap();

    let now = state::record(&mut conn, space, main, thing)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(now.vals["physical/device.name"], "gpu-019");
    let name_at = async |conn: &mut bembel_store::Conn, seq: i64| {
        state::record_as_of(conn, space, main, thing, seq)
            .await
            .unwrap()
            .map(|r| r.vals["physical/device.name"].as_str().unwrap().to_owned())
    };
    assert_eq!(name_at(&mut conn, 2).await, None);
    assert_eq!(name_at(&mut conn, 3).await.as_deref(), Some("gpu-017"));
    assert_eq!(name_at(&mut conn, 6).await.as_deref(), Some("gpu-017"));
    assert_eq!(name_at(&mut conn, 7).await.as_deref(), Some("gpu-019"));

    state::remove_record(&mut conn, space, main, thing, 9)
        .await
        .unwrap();
    assert!(
        state::record(&mut conn, space, main, thing)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(name_at(&mut conn, 8).await.as_deref(), Some("gpu-019"));
    assert_eq!(name_at(&mut conn, 9).await, None);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_branch_reads_its_overlay_then_main(pool: PgPool) {
    let (space, main) = seed_space(&pool).await;
    let (changed, untouched) = (add_thing(&pool, space).await, add_thing(&pool, space).await);
    let mut conn = pool.acquire().await.unwrap();
    let branch = Uuid::new_v4();
    state::insert_branch(
        &mut conn,
        &state::BranchRow {
            id: branch,
            space,
            name: "fix/rack-7".into(),
            is_main: false,
            author: Some(Uuid::new_v4()),
            acts_for: None,
            change_set: None,
            visibility: "space".into(),
            state: "open".into(),
            opened_seq: 2,
            joined_seq: None,
            head_seq: 2,
            head_at: None,
        },
    )
    .await
    .unwrap();
    state::put_record(&mut conn, &record(space, main, changed, "a", 1))
        .await
        .unwrap();
    state::put_record(&mut conn, &record(space, main, untouched, "b", 2))
        .await
        .unwrap();
    let mut overlay = record(space, branch, changed, "a2", 3);
    overlay.base = Some(json!({"physical/device.name": "a"}));
    overlay.base_seq = Some(1);
    state::put_record(&mut conn, &overlay).await.unwrap();

    let read = async |conn: &mut bembel_store::Conn, thing: Uuid| {
        state::record_on_branch(conn, space, branch, main, thing)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        read(&mut conn, changed).await.vals["physical/device.name"],
        "a2"
    );
    assert_eq!(read(&mut conn, changed).await.base_seq, Some(1));
    // The branch follows main for a record that it did not change.
    state::put_record(&mut conn, &record(space, main, untouched, "b2", 4))
        .await
        .unwrap();
    assert_eq!(
        read(&mut conn, untouched).await.vals["physical/device.name"],
        "b2"
    );
    assert_eq!(
        state::records_of_branch(&mut conn, space, branch)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn words_overlay_main(pool: PgPool) {
    let (space, main) = seed_space(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let branch = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO branch (id, space, name, is_main, state, opened_seq) \
         VALUES ($1, $2, 'words', false, 'open', 0)",
    )
    .bind(branch)
    .bind(space)
    .execute(&mut *conn)
    .await
    .unwrap();
    let word = |branch: Uuid, name: &str, revision: i32, seq: i64| WordRow {
        space,
        branch,
        name: name.into(),
        wtype: "list".into(),
        release: 1,
        revision,
        state: "active".into(),
        published: false,
        body: json!({"word": "list", "name": name, "description": "x", "values": []}),
        base: None,
        base_seq: None,
        seq,
    };
    state::put_word(&mut conn, &word(main, "facility/airflow", 1, 1))
        .await
        .unwrap();
    state::put_word(&mut conn, &word(main, "facility/media", 1, 2))
        .await
        .unwrap();
    state::put_word(&mut conn, &word(branch, "facility/airflow", 2, 3))
        .await
        .unwrap();
    state::put_word(&mut conn, &word(branch, "facility/zone", 1, 4))
        .await
        .unwrap();

    let seen = state::words_on_branch(&mut conn, space, branch, main)
        .await
        .unwrap();
    let summary: Vec<(&str, i32)> = seen.iter().map(|w| (w.name.as_str(), w.revision)).collect();
    assert_eq!(
        summary,
        [
            ("facility/airflow", 2),
            ("facility/media", 1),
            ("facility/zone", 1)
        ]
    );
    assert_eq!(
        state::words_of_branch(&mut conn, space, main)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn transact_commits_rolls_back_and_maps_errors(pool: PgPool) {
    let (space, _) = seed_space(&pool).await;
    let title = async |pool: &PgPool| -> String {
        sqlx::query_scalar("SELECT title FROM space WHERE id = $1")
            .bind(space)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    async fn set_title(
        conn: &mut bembel_store::Conn,
        space: i16,
        title: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE space SET title = $2 WHERE id = $1")
            .bind(space)
            .bind(title.to_owned())
            .execute(conn)
            .await
            .map(|_| ())
    }

    // A server handler awaits a transaction: the future must be `Send`.
    fn send<F: Future + Send>(future: F) -> F {
        future
    }
    let dry = send(transact(&pool, |conn| {
        Box::pin(async {
            set_title(conn, space, "Dry run").await?;
            Ok(Outcome::Rollback(1))
        })
    }))
    .await
    .unwrap();
    assert_eq!(dry, 1);
    assert_eq!(title(&pool).await, "Physical");

    transact(&pool, |conn| {
        Box::pin(async {
            set_title(conn, space, "Committed").await?;
            Ok(Outcome::Commit(()))
        })
    })
    .await
    .unwrap();
    assert_eq!(title(&pool).await, "Committed");

    let failed: Result<(), _> = transact(&pool, |conn| {
        Box::pin(async {
            set_title(conn, space, "Lost").await?;
            Err(bembel_core::Problem::not_found("no such thing").into())
        })
    })
    .await;
    assert_eq!(failed.unwrap_err().status, 404);
    assert_eq!(title(&pool).await, "Committed");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn operations_run_end_and_get_reaped(pool: PgPool) {
    use bembel_store::operation;
    let mut conn = pool.acquire().await.unwrap();
    let (owner, done, lost) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    operation::insert(&mut conn, done, owner, "exports.build", None)
        .await
        .unwrap();
    operation::insert(&mut conn, lost, owner, "imports.create", None)
        .await
        .unwrap();
    let row = operation::get(&mut conn, done).await.unwrap().unwrap();
    assert_eq!((row.state.as_str(), row.owner), ("pending", owner));
    assert_eq!(row.progress, json!({}));

    operation::set_progress(&mut conn, done, &json!({"done": 1, "total": 2}))
        .await
        .unwrap();
    let row = operation::get(&mut conn, done).await.unwrap().unwrap();
    assert_eq!(row.state, "running");
    assert_eq!(row.progress["done"], 1);
    operation::finish(&mut conn, done, Ok(&json!({"build": null})))
        .await
        .unwrap();
    // The progress of an ended operation stays.
    operation::set_progress(&mut conn, done, &json!({"done": 9}))
        .await
        .unwrap();
    let row = operation::get(&mut conn, done).await.unwrap().unwrap();
    assert_eq!(row.state, "done");
    assert_eq!(row.result, Some(json!({"build": null})));
    assert_eq!(row.progress["done"], 1);
    assert!(
        operation::get(&mut conn, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );

    // The reaper fails lost operations and removes old ended ones.
    sqlx::query("UPDATE operation SET updated_at = now() - interval '2 hours' WHERE id = $1")
        .bind(lost)
        .execute(&mut *conn)
        .await
        .unwrap();
    let problem = json!({"code": "server.error"});
    let failed = operation::fail_lost(&mut conn, Duration::from_secs(3600), &problem)
        .await
        .unwrap();
    assert_eq!(failed, 1);
    let row = operation::get(&mut conn, lost).await.unwrap().unwrap();
    assert_eq!((row.state.as_str(), row.problem), ("failed", Some(problem)));
    assert_eq!(
        operation::remove_ended(&mut conn, Duration::from_secs(3600))
            .await
            .unwrap(),
        0
    );
    sqlx::query("UPDATE operation SET updated_at = now() - interval '2 hours'")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        operation::remove_ended(&mut conn, Duration::from_secs(3600))
            .await
            .unwrap(),
        2
    );
    assert!(operation::get(&mut conn, done).await.unwrap().is_none());
}
