//! References and facets across spaces beside a join that retires their
//! thing. A write that adds a reference or a facet reads the thing with a
//! share lock: the retire in the other space waits for the write, or the
//! write sees the retire. See `design/branch-and-join#join-transaction`.

use std::time::Duration;

use bembel_store::MIGRATOR;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::race;
use crate::support::{self, Lab, SPACES, rounds};

/// The words of `space` that refer to `other`: a published kind that
/// `other` refers to, a kind with a reference to the kind of `other`, and
/// an aspect for facets of the things of `other`.
fn words(space: &str, other: &str) -> [String; 3] {
    [
        format!(
            "
word: kind
name: {space}/part
description: A part that the other space refers to.
published: true
fields:
  name: {{type: string}}
"
        ),
        format!(
            "
word: kind
name: {space}/link
description: A link to a part of the other space.
fields:
  to: {{type: ref, target: '{other}:{other}/part@1'}}
"
        ),
        format!(
            "
word: aspect
name: {space}/tag
description: A tag on a part of the other space.
applies_to: ['{other}:{other}/part@1']
fields:
  note: {{type: string}}
"
        ),
    ]
}

/// Puts the words of both spaces. The service `importer` writes parts,
/// links and facets on main.
async fn seed(lab: &Lab) {
    let pairs = [("lab", "net"), ("net", "lab")];
    // The parts first: the links and the tags pin them.
    for first in [true, false] {
        for (space, other) in pairs {
            let words = words(space, other);
            let yamls: Vec<&str> = if first {
                vec![words[0].as_str()]
            } else {
                vec![words[1].as_str(), words[2].as_str()]
            };
            lab.put_words(space, &yamls).await;
        }
    }
    for (space, other) in pairs {
        let kinds = [
            format!("{space}/part"),
            format!("{space}/link"),
            format!("{other}/part"),
        ];
        let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
        lab.allow_main(space, &kinds).await;
    }
}

/// A row in `test_delay` turns the delays of the triggers on.
async fn delay(lab: &Lab, on: bool) {
    let sql = if on {
        "INSERT INTO test_delay DEFAULT VALUES"
    } else {
        "DELETE FROM test_delay"
    };
    sqlx::query(sql).execute(&lab.pool).await.unwrap();
}

/// Logs the last statement of each write: the update of `last_seq`, with
/// the transaction id and a snapshot. In `lab` the snapshot comes after a
/// delay, so a write in `net` that does not wait for the write in `lab`
/// commits before it.
async fn log_writes(lab: &Lab) {
    sqlx::raw_sql(
        "CREATE TABLE test_delay (); \
         CREATE TABLE test_write (space text NOT NULL, last_seq bigint NOT NULL, \
           xid xid8 NOT NULL, snap pg_snapshot NOT NULL); \
         CREATE FUNCTION test_write() RETURNS trigger AS $$ \
         BEGIN \
           IF NEW.name = 'lab' AND EXISTS (SELECT FROM test_delay) THEN \
             PERFORM pg_sleep(0.2); \
           END IF; \
           INSERT INTO test_write \
             VALUES (NEW.name, NEW.last_seq, pg_current_xact_id(), pg_current_snapshot()); \
           RETURN NULL; \
         END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER test_write AFTER UPDATE OF last_seq ON space FOR EACH ROW \
           WHEN (OLD.last_seq IS DISTINCT FROM NEW.last_seq) EXECUTE FUNCTION test_write();",
    )
    .execute(&lab.pool)
    .await
    .unwrap();
}

/// True when the last statement of the write in `lab` that ends at
/// `lab_seq` saw the commit of the write in `net` that ends at `net_seq`.
async fn saw(lab: &Lab, lab_seq: i64, net_seq: i64) -> bool {
    sqlx::query_scalar(
        "SELECT pg_visible_in_snapshot(n.xid, l.snap) FROM test_write l, test_write n \
         WHERE l.space = 'lab' AND l.last_seq = $1 AND n.space = 'net' AND n.last_seq = $2",
    )
    .bind(lab_seq)
    .bind(net_seq)
    .fetch_one(&lab.pool)
    .await
    .unwrap()
}

/// How the write in `lab` adds a reference to a part of `net`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Add {
    /// A join of a new record with a reference.
    Ref,
    /// A join of a new facet.
    Facet,
    /// A command on main with a reference.
    Main,
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_new_reference_never_follows_a_retire(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        seed(&lab).await;
        log_writes(&lab).await;
        let (mut first, mut refused) = (0, 0);
        for round in 0..rounds().max(3) {
            let add = [Add::Ref, Add::Facet, Add::Main][round % 3];
            let part = lab
                .create_main(
                    "net",
                    "net/part",
                    json!({"net/part.name": format!("p{round}")}),
                )
                .await;
            let retire = lab.branch("net", &format!("r{round}/retire"), None).await;
            let commands = json!([{"op": "record.retire", "thing": part}]);
            lab.commands(0, "net", &retire, commands).await.expect_ok();
            let retire_hash = Lab::clean_hash(&lab.forecast(1, "net", &retire).await);
            let link = json!({"op": "record.create", "kind": "lab/link",
                              "set": {"lab/link.to": part}});
            let facet = json!({"op": "record.create", "thing": part,
                               "set": {"lab/tag.note": format!("n{round}")}});
            let joining = match add {
                Add::Main => None,
                _ => {
                    let command = if add == Add::Ref { &link } else { &facet };
                    let branch = lab.branch("lab", &format!("r{round}/add"), None).await;
                    lab.commands(0, "lab", &branch, json!([command]))
                        .await
                        .expect_ok();
                    let hash = Lab::clean_hash(&lab.forecast(0, "lab", &branch).await);
                    Some((branch, hash))
                }
            };
            delay(&lab, true).await;
            let replies = race(2, |i| {
                let (lab, joining, link) = (lab.clone(), joining.clone(), link.clone());
                let (retire, retire_hash) = (retire.clone(), retire_hash.clone());
                async move {
                    match (i, joining) {
                        (0, Some((branch, hash))) => lab.join(0, "lab", &branch, &hash).await,
                        (0, None) => lab.on_main(0, "lab", json!([link])).await,
                        _ => lab.join(1, "net", &retire, &retire_hash).await,
                    }
                }
            })
            .await;
            delay(&lab, false).await;

            // The retire always joins.
            let retired = replies[1].expect_ok()["last_seq"].as_i64().unwrap();
            assert_eq!(lab.thing_state(&part).await, "retired");
            let reply = &replies[0];
            if reply.ok() {
                // The write in lab committed first: its last statement
                // does not see the retire.
                first += 1;
                let at = if add == Add::Main { "head" } else { "last_seq" };
                let seq = reply.body[at].as_i64().unwrap();
                assert!(
                    !saw(&lab, seq, retired).await,
                    "{add:?}: lab refers to {part} after its retire: {reply:?}"
                );
                continue;
            }
            // The retire came first: the write in lab sees it.
            refused += 1;
            match &joining {
                Some((branch, _)) => {
                    reply.expect_problem(&["join.stale"]);
                    let forecast = lab.forecast(0, "lab", branch).await;
                    let conflicts = forecast.expect_ok()["result"]["conflicts"].to_string();
                    assert!(conflicts.contains("ref.retired"), "{conflicts}");
                }
                None => reply.expect_problem(&["ref.unknown"]),
            }
        }
        eprintln!("lab first: {first}, retire first: {refused}");
        for space in SPACES {
            lab.check_log(space).await;
        }
    })
    .await;
}

/// Makes each join that retires a thing wait before the retire, while a
/// row of `test_delay` is there. So two joins take their share locks
/// before either retires, and they deadlock.
async fn slow_retires(lab: &Lab) {
    sqlx::raw_sql(
        "CREATE TABLE test_delay (); \
         CREATE FUNCTION test_slow() RETURNS trigger AS $$ \
         BEGIN \
           IF EXISTS (SELECT FROM test_delay) THEN PERFORM pg_sleep(0.1); END IF; \
           RETURN NULL; \
         END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER test_slow AFTER INSERT ON event FOR EACH ROW \
           WHEN (NEW.type = 'record.retired' AND NEW.command IS NULL) \
           EXECUTE FUNCTION test_slow();",
    )
    .execute(&lab.pool)
    .await
    .unwrap();
}

/// The deadlocks of the database. A backend reports its count when it
/// ends, so the check waits for the counts of the closed pools.
async fn deadlocks(options: PgConnectOptions) -> i64 {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    let mut count = 0;
    for _ in 0..50 {
        count = sqlx::query_scalar(
            "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if count > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    pool.close().await;
    count
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn two_joins_that_refer_to_each_other_end_clearly(
    _: PgPoolOptions,
    options: PgConnectOptions,
) {
    // A short deadlock timeout: most rounds deadlock.
    let options = options.options([("deadlock_timeout", "100ms")]);
    support::run(options.clone(), support::config(), |lab| async move {
        seed(&lab).await;
        slow_retires(&lab).await;
        let mut won = [0; 2];
        for round in 0..rounds() {
            // Each space refers to the part of the other space and retires
            // its own part.
            let mut parts = Vec::new();
            for space in SPACES {
                let name = json!({ format!("{space}/part.name"): format!("p{round}") });
                parts.push(lab.create_main(space, &format!("{space}/part"), name).await);
            }
            let mut joins = Vec::new();
            for (s, space) in SPACES.into_iter().enumerate() {
                let branch = lab.branch(space, &format!("r{round}"), None).await;
                let commands = json!([
                    {"op": "record.create", "kind": format!("{space}/link"),
                     "set": { format!("{space}/link.to"): parts[1 - s] }},
                    {"op": "record.retire", "thing": parts[s]}
                ]);
                lab.commands(0, space, &branch, commands).await.expect_ok();
                let hash = Lab::clean_hash(&lab.forecast(s, space, &branch).await);
                joins.push((space, branch, hash));
            }
            delay(&lab, true).await;
            let replies = race(2, |i| {
                let (lab, (space, branch, hash)) = (lab.clone(), joins[i].clone());
                async move { lab.join(i, space, &branch, &hash).await }
            })
            .await;
            delay(&lab, false).await;

            // One join writes. The other runs again after a deadlock and
            // sees the retire, or it gives up: never a server error.
            let winners: Vec<usize> = (0..2).filter(|i| replies[*i].ok()).collect();
            assert_eq!(winners.len(), 1, "{replies:#?}");
            let (winner, loser) = (winners[0], 1 - winners[0]);
            won[winner] += 1;
            replies[loser].expect_problem(&["join.stale", "space.busy"]);
            assert_eq!(lab.thing_state(&parts[winner]).await, "retired");
            assert_eq!(lab.thing_state(&parts[loser]).await, "active");
            if replies[loser].code() == "join.stale" {
                let (space, branch, _) = &joins[loser];
                let forecast = lab.forecast(loser, space, branch).await;
                let conflicts = forecast.expect_ok()["result"]["conflicts"].to_string();
                assert!(conflicts.contains("ref.retired"), "{conflicts}");
            }
        }
        eprintln!("lab won: {}, net won: {}", won[0], won[1]);
        for space in SPACES {
            lab.check_log(space).await;
        }
    })
    .await;
    let count = deadlocks(options).await;
    eprintln!("deadlocks: {count}");
    assert!(count > 0, "no two joins deadlocked");
}
