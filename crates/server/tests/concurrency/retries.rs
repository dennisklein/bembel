//! Serialisation failures, deadlocks and lock waits. A write runs again
//! after a serialisation failure or a deadlock; when the runs are used up,
//! or the sequence lock stays taken, the caller gets `409 space.busy` with
//! `Retry-After`. See `design/branch-and-join#idempotency-and-ordering`.

use std::time::Duration;

use bembel_store::MIGRATOR;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::race;
use crate::support::{self, Lab, Reply, rounds};

/// Asserts `409 space.busy` with `Retry-After`.
#[track_caller]
fn busy(reply: &Reply) {
    reply.expect_problem(&["space.busy"]);
    assert_eq!(reply.status, 409);
    assert!(
        reply.headers.contains_key(http::header::RETRY_AFTER),
        "{reply:?}"
    );
}

/// Makes each write of a record fail with `sqlstate` until the counter
/// passes `failures`. The counter is a sequence: a rollback keeps it.
async fn inject(lab: &Lab, sqlstate: &str, failures: i64) {
    sqlx::raw_sql(
        "CREATE SEQUENCE IF NOT EXISTS test_runs; \
         CREATE TABLE IF NOT EXISTS test_failure (sqlstate text NOT NULL, failures bigint NOT NULL); \
         CREATE OR REPLACE FUNCTION test_fail() RETURNS trigger AS $$ \
         DECLARE f test_failure; \
         BEGIN \
           SELECT * INTO f FROM test_failure; \
           IF f.failures IS NOT NULL AND nextval('test_runs') <= f.failures THEN \
             RAISE EXCEPTION 'injected' USING ERRCODE = f.sqlstate; \
           END IF; \
           RETURN NULL; \
         END $$ LANGUAGE plpgsql; \
         CREATE OR REPLACE TRIGGER test_fail AFTER INSERT ON record \
           FOR EACH ROW EXECUTE FUNCTION test_fail(); \
         DELETE FROM test_failure; \
         ALTER SEQUENCE test_runs RESTART WITH 1;",
    )
    .execute(&lab.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO test_failure VALUES ($1, $2)")
        .bind(sqlstate)
        .bind(failures)
        .execute(&lab.pool)
        .await
        .unwrap();
}

/// The runs of the write since [`inject`].
async fn runs(lab: &Lab) -> i64 {
    sqlx::query_scalar("SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM test_runs")
        .fetch_one(&lab.pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_write_runs_again_then_the_space_is_busy(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        let cases = [
            ("40001", 1, true),
            ("40P01", 1, true),
            ("40001", 2, true),
            ("40P01", 3, false),
            ("40001", 3, false),
        ];
        for (i, (sqlstate, failures, passes)) in cases.into_iter().enumerate() {
            inject(&lab, sqlstate, failures).await;
            let serial = format!("retry-{i}");
            let commands = json!([{"op": "record.create", "kind": "lab/item",
                                   "set": {"lab/item.serial": serial}}]);
            let reply = lab.on_main(i, "lab", commands).await;
            let made: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM record WHERE vals->>'lab/item.serial' = $1",
            )
            .bind(&serial)
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            if passes {
                reply.expect_ok();
                assert_eq!(runs(&lab).await, failures + 1, "{sqlstate} {failures}");
                assert_eq!(made, 1);
            } else {
                busy(&reply);
                assert_eq!(runs(&lab).await, 3, "{sqlstate} {failures}");
                assert_eq!(made, 0);
            }
        }
        inject(&lab, "40001", 0).await;
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_taken_sequence_lock_gives_space_busy(_: PgPoolOptions, options: PgConnectOptions) {
    let mut config = support::config();
    config.limits.lock_wait = Duration::from_millis(300);
    support::run(options, config, |lab| async move {
        let thing = lab
            .create_main("lab", "lab/item", json!({"lab/item.a": "base"}))
            .await;
        let branch = lab.branch("lab", "busy", None).await;
        lab.update("lab", &branch, &thing, json!({"lab/item.a": "branch"}))
            .await;
        let hash = Lab::clean_hash(&lab.forecast(0, "lab", &branch).await);
        // Another session holds the sequence lock of the space.
        let mut holder = lab.pool.begin().await.unwrap();
        sqlx::query("UPDATE space SET last_at = last_at WHERE name = 'lab'")
            .execute(&mut *holder)
            .await
            .unwrap();
        let replies = race(4, |i| {
            let (lab, branch, hash, thing) =
                (lab.clone(), branch.clone(), hash.clone(), thing.clone());
            async move {
                match i {
                    0 => lab.join(0, "lab", &branch, &hash).await,
                    1 => {
                        let set = json!({"lab/item.b": "x"});
                        let commands = json!([{"op": "record.update", "thing": thing, "set": set}]);
                        lab.commands(1, "lab", &branch, commands).await
                    }
                    2 => lab.forecast(0, "lab", &branch).await,
                    _ => {
                        let commands = json!([{"op": "record.create", "kind": "lab/item",
                                               "set": {"lab/item.a": "main"}}]);
                        lab.on_main(1, "lab", commands).await
                    }
                }
            }
        })
        .await;
        for reply in &replies {
            busy(reply);
        }
        holder.rollback().await.unwrap();
        // The lock is free again: the join passes.
        lab.join(0, "lab", &branch, &hash).await.expect_ok();
        lab.check_log("lab").await;
    })
    .await;
}

/// A forecast reads in one snapshot and takes the sequence lock. Its
/// snapshot is older than its wait for the lock, so the wait ends in a
/// serialisation failure; the forecast then starts again while the lock
/// wait lasts. A short burst of writes never makes it busy.
#[sqlx::test(migrator = "MIGRATOR")]
async fn forecasts_beside_writes_wait_for_the_lock(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        let thing = lab
            .create_main("lab", "lab/item", json!({"lab/item.a": "base"}))
            .await;
        let branch = lab.branch("lab", "snapshot", None).await;
        lab.update("lab", &branch, &thing, json!({"lab/item.a": "branch"}))
            .await;
        for round in 0..rounds() * 2 {
            let replies = race(8, |i| {
                let (lab, branch, thing) = (lab.clone(), branch.clone(), thing.clone());
                async move {
                    if i % 2 == 0 {
                        lab.forecast(i, "lab", &branch).await
                    } else {
                        let set = json!({"lab/item.b": format!("{round}-{i}")});
                        let commands = json!([{"op": "record.update", "thing": thing, "set": set}]);
                        lab.on_main(i, "lab", commands).await
                    }
                }
            })
            .await;
            for reply in &replies {
                reply.expect_ok();
            }
        }
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn joins_of_two_spaces_with_one_key_give_one_winner(
    _: PgPoolOptions,
    options: PgConnectOptions,
) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            // Each space proposes the two keys, in the other order.
            let keys = [format!("k{round}-x"), format!("k{round}-y")];
            let mut branches = Vec::new();
            for (s, space) in ["lab", "net"].into_iter().enumerate() {
                let branch = lab.branch(space, &format!("r{round}"), None).await;
                let mut commands = Vec::new();
                for k in 0..2 {
                    let serial = &keys[(k + s) % 2];
                    commands.push(json!({"op": "record.create", "kind": "lab/item",
                                         "set": {"lab/item.serial": serial}}));
                }
                lab.commands(0, space, &branch, json!(commands))
                    .await
                    .expect_ok();
                let hash = Lab::clean_hash(&lab.forecast(s, space, &branch).await);
                branches.push((space, branch, hash));
            }
            let replies = race(2, |i| {
                let (lab, (space, branch, hash)) = (lab.clone(), branches[i].clone());
                async move { lab.join(i, space, &branch, &hash).await }
            })
            .await;
            let won = replies.iter().filter(|r| r.ok()).count();
            assert_eq!(won, 1, "{replies:#?}");
            for reply in replies.iter().filter(|r| !r.ok()) {
                reply.expect_problem(&["key.taken", "join.stale", "space.busy"]);
            }
            let active: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM thing_key WHERE active AND value = ANY($1)",
            )
            .bind(&keys[..])
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(active, 2);
        }
        for space in ["lab", "net"] {
            lab.check_log(space).await;
        }
    })
    .await;
}
