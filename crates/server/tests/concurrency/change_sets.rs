//! A change set stop that races a join of one of its branches, a new
//! branch, a new hold and a second stop.
//! See `design/branch-and-join#change-sets`.

use bembel_store::MIGRATOR;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::race;
use crate::support::{self, Lab, rounds};

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_stop_and_a_join_never_half_happen(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        let (mut joined, mut stopped) = (0, 0);
        for round in 0..rounds() * 2 {
            let rack = lab
                .create_main("lab", "lab/rack", json!({"lab/rack.height": 4}))
                .await;
            let thing = lab
                .create_main("lab", "lab/item", json!({"lab/item.a": "base"}))
                .await;
            let body = json!({"title": format!("r{round}"), "spaces": ["lab", "net"]});
            let reply = lab
                .call(0, "ada", "POST", "/v1/change-sets", Some(body))
                .await;
            let set = reply.expect_ok().clone();
            let id = set["id"].as_str().unwrap().to_owned();
            let branch_of = |space: &str| {
                set["branches"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|b| b["space"] == space)
                    .unwrap()["id"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            };
            let (here, there) = (branch_of("lab"), branch_of("net"));
            lab.update(
                "lab",
                &here,
                &thing,
                json!({"lab/item.a": format!("cs-{round}")}),
            )
            .await;
            // A hold of the set, and a branch hold of the joining branch.
            let body = json!({"pool": format!("{rack}#front"), "size": 1, "change_set": id});
            lab.call(0, "ada", "POST", "/v1/spaces/lab/holds", Some(body))
                .await
                .expect_ok();
            let commands = json!([
                {"op": "record.create", "kind": "lab/device",
                 "set": {"lab/device.name": format!("d{round}")}},
                {"op": "pool.allocate", "pool": format!("{rack}#front"), "holder": "$0", "size": 1}
            ]);
            lab.commands(0, "lab", &here, commands).await.expect_ok();
            let hash = Lab::clean_hash(&lab.forecast(0, "lab", &here).await);

            let replies = race(2, |i| {
                let (lab, id, here, hash) = (lab.clone(), id.clone(), here.clone(), hash.clone());
                async move {
                    if i == 0 {
                        lab.join(0, "lab", &here, &hash).await
                    } else {
                        let path = format!("/v1/change-sets/{id}/stop");
                        let body = json!({"reason": "race"});
                        lab.call(1, "ada", "POST", &path, Some(body)).await
                    }
                }
            })
            .await;
            assert_eq!(
                replies[1].expect_ok()["state"],
                "stopped",
                "{:?}",
                replies[1]
            );
            assert_eq!(lab.branch_state("net", &there).await, "closed");
            let values = lab.main_values(&thing).await;
            let state = lab.branch_state("lab", &here).await;
            if replies[0].ok() {
                joined += 1;
                assert_eq!(state, "joined");
                assert_eq!(values["lab/item.a"], format!("cs-{round}"), "{values}");
            } else {
                stopped += 1;
                replies[0].expect_problem(&["branch.not-open"]);
                assert_eq!(state, "closed");
                assert_eq!(values["lab/item.a"], "base", "{values}");
            }
            // No hold of the set or of its branches stays active.
            let active: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM hold h JOIN change_set c ON c.id = h.change_set \
                 WHERE c.title = $1 AND h.state = 'active'",
            )
            .bind(format!("r{round}"))
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(active, 0);
            let branch_holds: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM hold h JOIN branch b ON b.id = h.branch \
                 WHERE b.change_set = (SELECT id FROM change_set WHERE title = $1) \
                 AND h.state = 'active'",
            )
            .bind(format!("r{round}"))
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(branch_holds, 0);
            let path = format!("/v1/change-sets/{id}");
            let got = lab.call(0, "ada", "GET", &path, None).await;
            assert_eq!(got.expect_ok()["state"], "stopped");
        }
        eprintln!("joins first: {joined}, stops first: {stopped}");
        for space in ["lab", "net"] {
            lab.check_log(space).await;
        }
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_stop_beside_new_parts_leaves_nothing_open(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() * 2 {
            let rack = lab
                .create_main("net", "lab/rack", json!({"lab/rack.height": 4}))
                .await;
            let body = json!({"title": format!("s{round}"), "spaces": ["lab"]});
            let reply = lab
                .call(0, "ada", "POST", "/v1/change-sets", Some(body))
                .await;
            let id = reply.expect_ok()["id"].as_str().unwrap().to_owned();
            // Two stops, a new branch in `net` and a hold in `net`.
            let replies = race(4, |i| {
                let (lab, id, rack) = (lab.clone(), id.clone(), rack.clone());
                async move {
                    match i {
                        0 | 1 => {
                            let path = format!("/v1/change-sets/{id}/stop");
                            let body = json!({"reason": format!("stop {i}")});
                            lab.call(i, "ada", "POST", &path, Some(body)).await
                        }
                        2 => {
                            let path = format!("/v1/change-sets/{id}/branches");
                            let body = json!({"space": "net"});
                            lab.call(0, "ada", "POST", &path, Some(body)).await
                        }
                        _ => {
                            let body = json!({"pool": format!("{rack}#front"), "size": 1,
                                              "change_set": id});
                            lab.call(1, "ada", "POST", "/v1/spaces/net/holds", Some(body))
                                .await
                        }
                    }
                }
            })
            .await;
            // Each stop gives the stopped set, whichever ran first.
            for reply in &replies[..2] {
                assert_eq!(reply.expect_ok()["state"], "stopped", "{reply:?}");
            }
            for reply in replies[2..].iter().filter(|r| !r.ok()) {
                reply.expect_problem(&["validation.failed"]);
            }
            let open: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM branch b JOIN change_set c ON c.id = b.change_set \
                 WHERE c.title = $1 AND b.state NOT IN ('closed', 'joined')",
            )
            .bind(format!("s{round}"))
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(open, 0, "{replies:#?}");
            let active: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM hold h JOIN change_set c ON c.id = h.change_set \
                 WHERE c.title = $1 AND h.state = 'active'",
            )
            .bind(format!("s{round}"))
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(active, 0, "{replies:#?}");
            // One stop event for each branch of the set.
            let (events, branches): (i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM event e JOIN branch b ON b.id = e.branch \
                         WHERE b.change_set = c.id AND e.type = 'change-set.stopped'), \
                        (SELECT count(*) FROM branch b WHERE b.change_set = c.id) \
                 FROM change_set c WHERE c.title = $1",
            )
            .bind(format!("s{round}"))
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(events, branches, "{replies:#?}");
        }
        for space in ["lab", "net"] {
            lab.check_log(space).await;
        }
    })
    .await;
}
