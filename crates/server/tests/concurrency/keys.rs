//! One idempotency key, sent by several callers at the same time.
//! See `design/contract#idempotency`.

use bembel_store::MIGRATOR;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::race;
use crate::support::{self, Lab, Reply, rounds};

/// Callers of one key.
const CALLERS: usize = 6;

/// Asserts one answer for all callers: the first ran, the others replay.
#[track_caller]
fn one_answer(replies: &[Reply]) {
    for reply in replies {
        reply.expect_ok();
        assert_eq!(reply.status, replies[0].status);
        assert_eq!(reply.body, replies[0].body, "{reply:?}");
    }
    let replayed = replies
        .iter()
        .filter(|r| r.headers.get("idempotent-replayed").is_some())
        .count();
    assert_eq!(replayed, replies.len() - 1, "{replies:#?}");
}

async fn count(lab: &Lab, sql: &'static str, value: &str) -> i64 {
    sqlx::query_scalar(sql)
        .bind(value)
        .fetch_one(&lab.pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn one_key_gives_one_command_batch(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        let branch = lab.branch("lab", "keys", None).await;
        let path = format!("/v1/spaces/lab/branches/{branch}/commands");
        for round in 0..rounds() {
            let serial = format!("sn-{round}");
            let key = format!("key-commands-{round}");
            let body = json!({"commands": [
                {"op": "record.create", "kind": "lab/item", "set": {"lab/item.serial": serial}}
            ]});
            let replies = race(CALLERS, |i| {
                let (lab, path, key, body) = (lab.clone(), path.clone(), key.clone(), body.clone());
                async move {
                    lab.call_keyed(i, "ada", "POST", &path, Some(&key), Some(body))
                        .await
                }
            })
            .await;
            one_answer(&replies);
            let made = count(
                &lab,
                "SELECT count(*) FROM record WHERE vals->>'lab/item.serial' = $1",
                &serial,
            )
            .await;
            assert_eq!(made, 1, "{serial}");
        }
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn one_key_gives_one_join(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            let thing = lab
                .create_main("lab", "lab/item", json!({"lab/item.a": "base"}))
                .await;
            let branch = lab.branch("lab", &format!("r{round}"), None).await;
            lab.update("lab", &branch, &thing, json!({"lab/item.a": "joined"}))
                .await;
            let hash = Lab::clean_hash(&lab.forecast(0, "lab", &branch).await);
            let path = format!("/v1/spaces/lab/branches/{branch}/join");
            let key = format!("key-join-{round}");
            let replies = race(CALLERS, |i| {
                let (lab, path, key) = (lab.clone(), path.clone(), key.clone());
                let body = json!({ "forecast_hash": hash });
                async move {
                    lab.call_keyed(i, "ada", "POST", &path, Some(&key), Some(body))
                        .await
                }
            })
            .await;
            one_answer(&replies);
            let joins = count(
                &lab,
                "SELECT count(*) FROM event e JOIN branch b ON b.id = e.branch \
                 WHERE e.type = 'branch.joined' AND b.name = $1",
                &format!("r{round}"),
            )
            .await;
            assert_eq!(joins, 1);
            assert_eq!(lab.main_values(&thing).await["lab/item.a"], "joined");
        }
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn one_key_gives_one_hold(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            let rack = lab
                .create_main("lab", "lab/rack", json!({"lab/rack.height": 4}))
                .await;
            let body = json!({"title": format!("r{round}"), "spaces": ["lab"]});
            let reply = lab
                .call(0, "ada", "POST", "/v1/change-sets", Some(body))
                .await;
            let set = reply.expect_ok()["id"].as_str().unwrap().to_owned();
            let key = format!("key-hold-{round}");
            let replies = race(CALLERS, |i| {
                let (lab, key) = (lab.clone(), key.clone());
                let body = json!({"pool": format!("{rack}#front"), "size": 2, "change_set": set});
                async move {
                    lab.call_keyed(
                        i,
                        "ada",
                        "POST",
                        "/v1/spaces/lab/holds",
                        Some(&key),
                        Some(body),
                    )
                    .await
                }
            })
            .await;
            one_answer(&replies);
            let holds = count(
                &lab,
                "SELECT count(*) FROM hold h JOIN change_set c ON c.id = h.change_set \
                 WHERE c.title = $1",
                &format!("r{round}"),
            )
            .await;
            assert_eq!(holds, 1);
        }
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn one_key_with_two_bodies_runs_one(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        let branch = lab.branch("lab", "bodies", None).await;
        let path = format!("/v1/spaces/lab/branches/{branch}/commands");
        for round in 0..rounds() {
            let key = format!("key-bodies-{round}");
            let serials = [format!("x-{round}"), format!("y-{round}")];
            let replies = race(CALLERS, |i| {
                let (lab, path, key) = (lab.clone(), path.clone(), key.clone());
                let body = json!({"commands": [{"op": "record.create", "kind": "lab/item",
                                                "set": {"lab/item.serial": serials[i % 2]}}]});
                async move {
                    lab.call_keyed(i, "ada", "POST", &path, Some(&key), Some(body))
                        .await
                }
            })
            .await;
            let (ok, refused): (Vec<&Reply>, Vec<&Reply>) = replies.iter().partition(|r| r.ok());
            for reply in &refused {
                reply.expect_problem(&["idempotency.mismatch"]);
            }
            assert!(!ok.is_empty(), "{replies:#?}");
            for reply in &ok {
                assert_eq!(reply.body, ok[0].body, "{replies:#?}");
            }
            let made: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM record WHERE vals->>'lab/item.serial' = ANY($1)",
            )
            .bind(&serials[..])
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(made, 1, "{replies:#?}");
        }
    })
    .await;
}
