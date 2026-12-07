//! Holds and allocations on one pool at the same time.
//! See `design/branch-and-join#holds`.

use bembel_store::MIGRATOR;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::race;
use crate::support::{self, Lab, Reply, rounds};

/// A new change set with a branch in `lab`; gives its id.
async fn change_set(lab: &Lab, title: &str) -> String {
    let body = json!({"title": title, "spaces": ["lab"]});
    let reply = lab
        .call(0, "ada", "POST", "/v1/change-sets", Some(body))
        .await;
    reply.expect_ok()["id"].as_str().unwrap().to_owned()
}

/// The spans of a pool on main, as `[lower, upper)`.
async fn main_spans(lab: &Lab, rack: &str) -> Vec<(i64, i64)> {
    sqlx::query_as(
        "SELECT lower(s.span), upper(s.span) FROM pool_span s JOIN thing t ON t.ulid = s.pool \
         WHERE t.id_text = $1 AND s.on_main AND NOT s.deleted ORDER BY 1",
    )
    .bind(rack)
    .fetch_all(&lab.pool)
    .await
    .unwrap()
}

/// A device that takes `span` of the rack, as commands.
fn allocate(rack: &str, name: &str, span: Value) -> Value {
    json!([
        {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": name}},
        {"op": "pool.allocate", "pool": format!("{rack}#front"), "holder": "$0", "span": span}
    ])
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn overlapping_holds_and_allocations_have_one_winner(
    _: PgPoolOptions,
    options: PgConnectOptions,
) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            let rack = lab
                .create_main("lab", "lab/rack", json!({"lab/rack.height": 10}))
                .await;
            let sets = [
                change_set(&lab, &format!("r{round} one")).await,
                change_set(&lab, &format!("r{round} two")).await,
            ];
            let branches = [
                lab.branch("lab", &format!("r{round}/x"), None).await,
                lab.branch("lab", &format!("r{round}/y"), None).await,
            ];
            // Each span holds the unit 5.
            let spans = [
                json!({"from": 3, "to": 6}),
                json!({"from": 5, "to": 8}),
                json!({"from": 1, "to": 5}),
                json!({"from": 5, "to": 5}),
                json!({"from": 4, "to": 7}),
            ];
            let replies: Vec<Reply> = race(5, |i| {
                let (lab, rack, span) = (lab.clone(), rack.clone(), spans[i].clone());
                let (sets, branches) = (sets.clone(), branches.clone());
                async move {
                    match i {
                        0 | 1 => {
                            let body = json!({"pool": format!("{rack}#front"), "span": span,
                                              "change_set": sets[i]});
                            lab.call(i, "ada", "POST", "/v1/spaces/lab/holds", Some(body))
                                .await
                        }
                        2 | 3 => {
                            let commands = allocate(&rack, &format!("d{i}"), span);
                            lab.commands(i, "lab", &branches[i - 2], commands).await
                        }
                        _ => lab.on_main(i, "lab", allocate(&rack, "main", span)).await,
                    }
                }
            })
            .await;
            let winners: Vec<usize> = (0..5).filter(|i| replies[*i].ok()).collect();
            assert_eq!(winners.len(), 1, "{replies:#?}");
            for (i, reply) in replies.iter().enumerate() {
                if i != winners[0] {
                    reply.expect_problem(&["pool.exhausted", "pool.overlap"]);
                }
            }
            let spans = main_spans(&lab, &rack).await;
            assert_eq!(spans.len(), 1, "{spans:?}");
            assert!(spans[0].0 <= 5 && 5 < spans[0].1, "{spans:?}");
        }
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn allocations_by_size_never_share_a_unit(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            // Room for two spans of 3, not for three.
            let rack = lab
                .create_main("lab", "lab/rack", json!({"lab/rack.height": 7}))
                .await;
            let mut branches = Vec::new();
            for i in 0..3 {
                branches.push(lab.branch("lab", &format!("r{round}/s{i}"), None).await);
            }
            let replies = race(3, |i| {
                let (lab, rack, branch) = (lab.clone(), rack.clone(), branches[i].clone());
                async move {
                    let commands = json!([
                        {"op": "record.create", "kind": "lab/device",
                         "set": {"lab/device.name": format!("d{i}")}},
                        {"op": "pool.allocate", "pool": format!("{rack}#front"),
                         "holder": "$0", "size": 3}
                    ]);
                    lab.commands(i, "lab", &branch, commands).await
                }
            })
            .await;
            let won = replies.iter().filter(|r| r.ok()).count();
            assert_eq!(won, 2, "{replies:#?}");
            for reply in replies.iter().filter(|r| !r.ok()) {
                reply.expect_problem(&["pool.exhausted"]);
            }
            let spans = main_spans(&lab, &rack).await;
            assert_eq!(spans.len(), 2, "{spans:?}");
            assert!(spans[0].1 <= spans[1].0, "{spans:?}");
        }
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn two_reapers_end_each_hold_once(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            let rack = lab
                .create_main("lab", "lab/rack", json!({"lab/rack.height": 8}))
                .await;
            let title = format!("r{round}");
            let body = json!({"title": title, "spaces": ["lab"]});
            let reply = lab
                .call(0, "ada", "POST", "/v1/change-sets", Some(body))
                .await;
            let set = reply.expect_ok()["id"].as_str().unwrap().to_owned();
            for _ in 0..4 {
                let body = json!({"pool": format!("{rack}#front"), "size": 2, "change_set": set});
                lab.call(0, "ada", "POST", "/v1/spaces/lab/holds", Some(body))
                    .await
                    .expect_ok();
            }
            // The holds end; two reapers and an allocation race for the
            // units.
            sqlx::query(
                "UPDATE hold SET expires_at = now() - interval '1 minute' \
                 WHERE change_set = (SELECT id FROM change_set WHERE title = $1)",
            )
            .bind(&title)
            .execute(&lab.pool)
            .await
            .unwrap();
            let branch = lab.branch("lab", &format!("r{round}/late"), None).await;
            let replies = race(3, |i| {
                let (lab, rack, branch) = (lab.clone(), rack.clone(), branch.clone());
                async move {
                    if i < 2 {
                        let ended = lab.servers[i].engine.expire_holds().await.unwrap();
                        json!(ended)
                    } else {
                        let commands = allocate(&rack, "late", json!({"from": 1, "to": 8}));
                        lab.commands(0, "lab", &branch, commands).await.body
                    }
                }
            })
            .await;
            let ended = replies[0].as_u64().unwrap() + replies[1].as_u64().unwrap();
            assert_eq!(ended, 4, "{replies:?}");
            let (events, expired): (i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM event WHERE type = 'hold.expired' \
                         AND payload->>'change_set' = $2), \
                        (SELECT count(*) FROM hold WHERE state = 'expired' \
                         AND change_set = (SELECT id FROM change_set WHERE title = $1))",
            )
            .bind(&title)
            .bind(&set)
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!((events, expired), (4, 4));
            // The allocation took the whole pool or found it held.
            let spans = main_spans(&lab, &rack).await;
            if let Some(code) = replies[2]["code"].as_str() {
                assert!(["pool.exhausted", "pool.overlap"].contains(&code), "{code}");
                assert!(spans.is_empty(), "{spans:?}");
            } else {
                assert_eq!(spans, [(1, 9)]);
            }
        }
        lab.check_log("lab").await;
    })
    .await;
}
