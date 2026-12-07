//! `change-sets.stop` closes a branch that joins the set while the stop
//! waits for its locks.

mod p2_support;

use std::time::Duration;

use bembel_core::ChangeSetId;
use bembel_core::dto::branches::{ChangeSetAddSpace, ChangeSetCreate, Reason};
use p2_support::{lab, net, world};
use sqlx::PgPool;

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn stop_closes_a_branch_that_came_late(pool: PgPool) {
    let w = world(pool).await;
    let set = w
        .engine
        .change_set_create(
            &w.person,
            ChangeSetCreate {
                title: "Late space".into(),
                external_ref: None,
                spaces: vec![lab()],
                branches: Vec::new(),
            },
        )
        .await
        .unwrap();
    let id: ChangeSetId = set.id;

    // Another transaction holds the sequence lock of `lab`.
    let mut blocker = w.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM space WHERE id = $1 FOR UPDATE")
        .bind(w.lab.id)
        .execute(&mut *blocker)
        .await
        .unwrap();

    let stop = w.engine.change_set_stop(&w.person, &id, Reason::default());
    let world = &w;
    let late = async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let branch = world
            .engine
            .change_set_add_space(&world.person, &id, ChangeSetAddSpace { space: net() })
            .await;
        blocker.commit().await.unwrap();
        branch
    };
    let (stopped, branch) = tokio::join!(stop, late);
    let stopped = stopped.unwrap();
    let branch = branch.unwrap();
    assert!(stopped.stopped_at.is_some());
    let state: String = sqlx::query_scalar("SELECT state FROM branch WHERE id = $1")
        .bind(branch.id.uuid())
        .fetch_one(&w.pool)
        .await
        .unwrap();
    assert_eq!(state, "closed");
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM branch WHERE change_set = $1 AND state NOT IN ('closed', 'joined')",
    )
    .bind(id.uuid())
    .fetch_one(&w.pool)
    .await
    .unwrap();
    assert_eq!(open, 0);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_stopped_set_takes_no_branch(pool: PgPool) {
    let w = world(pool).await;
    let set = w
        .engine
        .change_set_create(
            &w.person,
            ChangeSetCreate {
                title: "Stopped".into(),
                external_ref: None,
                spaces: vec![lab()],
                branches: Vec::new(),
            },
        )
        .await
        .unwrap();
    w.engine
        .change_set_stop(&w.person, &set.id, Reason::default())
        .await
        .unwrap();
    let refused = w
        .engine
        .change_set_add_space(&w.person, &set.id, ChangeSetAddSpace { space: net() })
        .await
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "validation.failed");
}
