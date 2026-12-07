//! Joins that race each other and joins that race a write on main.
//! See `design/branch-and-join#join-transaction`.

use bembel_store::MIGRATOR;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::race;
use crate::support::{self, Lab, rounds};

/// The two branches of a round: both change one record of main.
async fn two_branches(lab: &Lab, round: usize, fields: [&str; 2]) -> (String, [String; 2]) {
    let thing = lab
        .create_main(
            "lab",
            "lab/item",
            json!({"lab/item.a": "base", "lab/item.b": "base"}),
        )
        .await;
    let mut branches = Vec::new();
    for (i, field) in fields.iter().enumerate() {
        let branch = lab.branch("lab", &format!("r{round}/b{i}"), None).await;
        let set = json!({ format!("lab/item.{field}"): format!("b{i}") });
        lab.update("lab", &branch, &thing, set).await;
        branches.push(branch);
    }
    (thing, branches.try_into().unwrap())
}

/// Joins both branches at the same time, each through its own server.
/// Gives the index of the branch that joined first.
async fn join_both(lab: &Lab, branches: &[String; 2]) -> usize {
    let mut hashes = Vec::new();
    for (i, branch) in branches.iter().enumerate() {
        hashes.push(Lab::clean_hash(&lab.forecast(i, "lab", branch).await));
    }
    let replies = race(2, |i| {
        let (lab, branch, hash) = (lab.clone(), branches[i].clone(), hashes[i].clone());
        async move { lab.join(i, "lab", &branch, &hash).await }
    })
    .await;
    let winners: Vec<usize> = (0..2).filter(|i| replies[*i].ok()).collect();
    assert_eq!(winners.len(), 1, "{replies:?}");
    let (winner, loser) = (winners[0], 1 - winners[0]);
    // The approved merge is no longer the merge on main.
    replies[loser].expect_problem(&["join.stale"]);
    assert_eq!(lab.branch_state("lab", &branches[winner]).await, "joined");
    assert_ne!(lab.branch_state("lab", &branches[loser]).await, "joined");
    winner
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn two_joins_of_one_field_give_a_conflict(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            let (thing, branches) = two_branches(&lab, round, ["a", "a"]).await;
            let winner = join_both(&lab, &branches).await;
            let loser = &branches[1 - winner];
            let values = lab.main_values(&thing).await;
            assert_eq!(values["lab/item.a"], format!("b{winner}"), "{values}");
            assert_eq!(values["lab/item.b"], "base", "{values}");

            // The next forecast of the loser shows the conflict; its join
            // writes nothing.
            let forecast = lab.forecast(0, "lab", loser).await;
            let conflicts = &forecast.expect_ok()["result"]["conflicts"];
            let text = conflicts.to_string();
            assert!(text.contains("field.both-changed"), "{conflicts}");
            assert!(text.contains("lab/item.a"), "{conflicts}");
            let hash = forecast.body["hash"].as_str().unwrap();
            let reply = lab.join(1, "lab", loser, hash).await;
            reply.expect_problem(&["join.conflicts"]);
            assert_eq!(lab.main_values(&thing).await, values);
        }
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn two_joins_of_two_fields_lose_no_update(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            let (thing, branches) = two_branches(&lab, round, ["a", "b"]).await;
            let winner = join_both(&lab, &branches).await;
            let loser = &branches[1 - winner];
            // The loser joins after a new forecast; main keeps both.
            let hash = Lab::clean_hash(&lab.forecast(1, "lab", loser).await);
            lab.join(0, "lab", loser, &hash).await.expect_ok();
            let values = lab.main_values(&thing).await;
            assert_eq!(values["lab/item.a"], "b0", "{values}");
            assert_eq!(values["lab/item.b"], "b1", "{values}");
        }
        lab.check_log("lab").await;
    })
    .await;
}

/// The `seq` of the last event of a command answer.
fn head(reply: &Value) -> i64 {
    reply["head"].as_i64().unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_join_never_writes_on_a_stale_read_set(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        let other = lab
            .create_main("lab", "lab/item", json!({"lab/item.a": "other"}))
            .await;
        let (mut stale, mut joined) = (0, 0);
        for round in 0..rounds() * 2 {
            let thing = lab
                .create_main(
                    "lab",
                    "lab/item",
                    json!({"lab/item.a": "base", "lab/item.b": "base"}),
                )
                .await;
            let branch = lab.branch("lab", &format!("r{round}"), None).await;
            lab.update("lab", &branch, &thing, json!({"lab/item.a": "branch"}))
                .await;
            let hash = Lab::clean_hash(&lab.forecast(0, "lab", &branch).await);
            // Even rounds write a field of the record of the branch; odd
            // rounds write another record.
            let target = if round % 2 == 0 { &thing } else { &other };
            let write = json!([{"op": "record.update", "thing": target,
                                "set": {"lab/item.b": format!("main-{round}")}}]);
            let replies = race(2, |i| {
                let (lab, branch, hash, write) =
                    (lab.clone(), branch.clone(), hash.clone(), write.clone());
                async move {
                    if i == 0 {
                        lab.join(0, "lab", &branch, &hash).await
                    } else {
                        lab.on_main(1, "lab", write).await
                    }
                }
            })
            .await;
            let main_head = head(replies[1].expect_ok());
            let values = lab.main_values(&thing).await;
            if round % 2 == 1 {
                // The hash does not read the other record.
                replies[0].expect_ok();
                assert_eq!(values["lab/item.a"], "branch", "{values}");
                continue;
            }
            assert_eq!(values["lab/item.b"], format!("main-{round}"), "{values}");
            if replies[0].ok() {
                // The join came first: the write on main came after it.
                joined += 1;
                let last = replies[0].body["last_seq"].as_i64().unwrap();
                assert!(main_head > last, "{} {}", main_head, replies[0].body);
                assert_eq!(values["lab/item.a"], "branch", "{values}");
            } else {
                // The write came first: the join refuses the old forecast
                // and writes nothing. A new forecast joins.
                stale += 1;
                replies[0].expect_problem(&["join.stale"]);
                assert_eq!(values["lab/item.a"], "base", "{values}");
                let hash = Lab::clean_hash(&lab.forecast(1, "lab", &branch).await);
                lab.join(1, "lab", &branch, &hash).await.expect_ok();
                let values = lab.main_values(&thing).await;
                assert_eq!(values["lab/item.a"], "branch", "{values}");
                assert_eq!(values["lab/item.b"], format!("main-{round}"), "{values}");
            }
        }
        eprintln!("joins first: {joined}, writes first: {stale}");
        lab.check_log("lab").await;
    })
    .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn parallel_joins_of_one_branch_join_once(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        for round in 0..rounds() {
            let thing = lab
                .create_main("lab", "lab/item", json!({"lab/item.a": "base"}))
                .await;
            let branch = lab.branch("lab", &format!("r{round}"), None).await;
            lab.update("lab", &branch, &thing, json!({"lab/item.a": "joined"}))
                .await;
            let hash = Lab::clean_hash(&lab.forecast(0, "lab", &branch).await);
            // Each call has its own key; a join of a joined branch gives
            // the stored result.
            let replies = race(4, |i| {
                let (lab, branch, hash) = (lab.clone(), branch.clone(), hash.clone());
                async move { lab.join(i, "lab", &branch, &hash).await }
            })
            .await;
            for reply in &replies {
                assert_eq!(reply.expect_ok(), &replies[0].body, "{replies:#?}");
            }
            let joins: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM event e JOIN branch b ON b.id = e.branch \
                 WHERE e.type = 'branch.joined' AND b.name = $1",
            )
            .bind(format!("r{round}"))
            .fetch_one(&lab.pool)
            .await
            .unwrap();
            assert_eq!(joins, 1);
        }
        lab.check_log("lab").await;
    })
    .await;
}
