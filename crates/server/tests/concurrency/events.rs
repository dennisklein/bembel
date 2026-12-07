//! The event feed of a space under parallel writes. A reader pages with
//! the cursor `after`; it must never skip an event that it may read.
//! See `design/contract#events` and `design/data-model#storage`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use bembel_store::MIGRATOR;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::race;
use crate::support::{self, Lab, rounds};

/// Writers at the same time; each writes this many batches per round.
const WRITERS: usize = 4;
const BATCHES: usize = 6;

/// Reads the feed of `lab` from `after` to its end. Each page holds
/// events without a gap: an event with a lower `seq` that commits later
/// would make one.
async fn drain(lab: &Lab, server: usize, after: &mut i64, seen: &mut Vec<i64>) {
    loop {
        let path = format!("/v1/spaces/lab/events?after={after}&page_size=7");
        let reply = lab.call(server, "ada", "GET", &path, None).await;
        let page = reply.expect_ok();
        let seqs: Vec<i64> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["bembelseq"].as_i64().unwrap())
            .collect();
        for (i, seq) in seqs.iter().enumerate() {
            let before = if i == 0 { *after } else { seqs[i - 1] };
            assert_eq!(
                *seq,
                before + 1,
                "a gap in the feed: {seqs:?} after {after}"
            );
        }
        seen.extend(&seqs);
        *after = page["next_after"].as_i64().unwrap();
        if seqs.is_empty() {
            return;
        }
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_reader_with_a_cursor_sees_each_event(_: PgPoolOptions, options: PgConnectOptions) {
    support::run(options, support::config(), |lab| async move {
        let things = [
            lab.create_main("lab", "lab/item", json!({"lab/item.a": "0"}))
                .await,
            lab.create_main("lab", "lab/item", json!({"lab/item.a": "0"}))
                .await,
        ];
        let done = Arc::new(AtomicBool::new(false));
        let reader = {
            let (lab, done) = (lab.clone(), done.clone());
            tokio::spawn(async move {
                let (mut after, mut seen) = (0, Vec::new());
                let mut server = 0;
                while !done.load(Ordering::SeqCst) {
                    drain(&lab, server, &mut after, &mut seen).await;
                    server += 1;
                }
                drain(&lab, server, &mut after, &mut seen).await;
                seen
            })
        };
        for round in 0..rounds() {
            race(WRITERS, |w| {
                let (lab, things) = (lab.clone(), things.clone());
                async move {
                    // Writers 0 and 1 write main; writers 2 and 3 write a
                    // branch each and join it at the end.
                    let branch = match w {
                        0 | 1 => None,
                        _ => Some(lab.branch("lab", &format!("r{round}/w{w}"), None).await),
                    };
                    for b in 0..BATCHES {
                        let set = json!({"lab/item.b": format!("{round}-{w}-{b}")});
                        let commands = json!([
                            {"op": "record.create", "kind": "lab/item", "set": set},
                            {"op": "record.update", "thing": things[w % 2], "set": set}
                        ]);
                        let reply = match &branch {
                            None => lab.on_main(b, "lab", commands).await,
                            Some(branch) => lab.commands(b, "lab", branch, commands).await,
                        };
                        reply.expect_ok();
                    }
                    if let Some(branch) = branch {
                        // The branch changes `b`; main changes it too, so
                        // the join can conflict. Each join either writes
                        // or refuses; the feed stays whole either way.
                        let forecast = lab.forecast(w, "lab", &branch).await;
                        let hash = forecast.expect_ok()["hash"].as_str().unwrap().to_owned();
                        let reply = lab.join(w, "lab", &branch, &hash).await;
                        if !reply.ok() {
                            reply.expect_problem(&["join.conflicts", "join.stale"]);
                        }
                    }
                }
            })
            .await;
        }
        done.store(true, Ordering::SeqCst);
        let seen = reader.await.unwrap();
        let all: Vec<i64> = sqlx::query_scalar(
            "SELECT e.seq FROM event e JOIN space s ON s.id = e.space \
             WHERE s.name = 'lab' ORDER BY e.seq",
        )
        .fetch_all(&lab.pool)
        .await
        .unwrap();
        assert_eq!(seen, all, "the reader skipped or repeated events");
        lab.check_log("lab").await;
    })
    .await;
}

/// Reads the feed of `lab` as `who` from `after` to its end. The `seq`
/// grows; events of branches that `who` cannot read leave gaps.
async fn read(lab: &Lab, who: &str, after: &mut i64) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let path = format!("/v1/spaces/lab/events?after={after}&page_size=7");
        let reply = lab.call(0, who, "GET", &path, None).await;
        let items = reply.expect_ok()["items"].as_array().unwrap().clone();
        for item in &items {
            let seq = item["bembelseq"].as_i64().unwrap();
            assert!(seq > *after, "the feed went back: {seq} after {after}");
            *after = seq;
        }
        if items.is_empty() {
            return seen;
        }
        seen.extend(items);
    }
}

/// The events of `seen` on a branch.
fn on_branch<'a>(seen: &'a [Value], branch: &str) -> Vec<&'a str> {
    seen.iter()
        .filter(|e| e["bembelbranch"] == branch)
        .map(|e| e["type"].as_str().unwrap())
        .collect()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_reader_gets_a_private_branch_through_its_diff(
    _: PgPoolOptions,
    options: PgConnectOptions,
) {
    support::run(options, support::config(), |lab| async move {
        let (mut after, mut seen) = (0, Vec::new());
        let (mut reviewed, mut closed) = (Vec::new(), BTreeSet::new());
        for round in 0..rounds() {
            let body = json!({"name": format!("r{round}"), "visibility": "private"});
            let reply = lab
                .call(0, "ada", "POST", "/v1/spaces/lab/branches", Some(body))
                .await;
            let branch = reply.expect_ok()["id"].as_str().unwrap().to_owned();
            // Ada writes on her private branch and the importer on main,
            // while bob follows the feed.
            let done = Arc::new(AtomicUsize::new(0));
            let pages = race(3, |i| {
                let (lab, branch, done) = (lab.clone(), branch.clone(), done.clone());
                let mut cursor = after;
                async move {
                    if i == 2 {
                        let mut pages = Vec::new();
                        while done.load(Ordering::SeqCst) < 2 {
                            pages.extend(read(&lab, "bob", &mut cursor).await);
                        }
                        pages.extend(read(&lab, "bob", &mut cursor).await);
                        return (pages, cursor);
                    }
                    for b in 0..BATCHES {
                        let set = json!({"lab/item.a": format!("{round}-{i}-{b}")});
                        let commands =
                            json!([{"op": "record.create", "kind": "lab/item", "set": set}]);
                        let reply = match i {
                            0 => lab.commands(b, "lab", &branch, commands).await,
                            _ => lab.on_main(b, "lab", commands).await,
                        };
                        reply.expect_ok();
                    }
                    done.fetch_add(1, Ordering::SeqCst);
                    (Vec::new(), cursor)
                }
            })
            .await;
            let (pages, cursor) = pages.into_iter().nth(2).unwrap();
            assert!(on_branch(&pages, &branch).is_empty(), "{pages:?}");
            seen.extend(pages);
            after = cursor;
            // A write on main after the events of the branch: the cursor
            // of bob passes them.
            let commands = json!([{"op": "record.create", "kind": "lab/item"}]);
            lab.on_main(0, "lab", commands).await.expect_ok();
            seen.extend(read(&lab, "bob", &mut after).await);

            // The review request makes the branch readable; a close keeps
            // it private.
            let action = if round % 2 == 0 {
                "request-review"
            } else {
                "close"
            };
            let path = format!("/v1/spaces/lab/branches/{branch}/{action}");
            lab.call(0, "ada", "POST", &path, Some(json!({})))
                .await
                .expect_ok();
            let next = read(&lab, "bob", &mut after).await;
            if round % 2 == 0 {
                // Bob gets the review request, never the passed events.
                assert_eq!(
                    on_branch(&next, &branch),
                    ["bembel.branch.review-requested"]
                );
                // The diff gives the changes of the branch.
                let path = format!("/v1/spaces/lab/branches/{branch}/diff");
                let diff = lab.call(0, "bob", "GET", &path, None).await;
                let items = diff.expect_ok()["items"].as_array().unwrap().len();
                assert_eq!(items, BATCHES, "{}", diff.body);
                reviewed.push(branch);
            } else {
                assert!(on_branch(&next, &branch).is_empty(), "{next:?}");
                let path = format!("/v1/spaces/lab/branches/{branch}/diff");
                let diff = lab.call(0, "bob", "GET", &path, None).await;
                diff.expect_problem(&["not-found"]);
                closed.insert(branch);
            }
            seen.extend(next);
        }
        // Bob saw each event of main once and in order.
        let main: Vec<i64> = sqlx::query_scalar(
            "SELECT e.seq FROM event e JOIN space s ON s.id = e.space \
             JOIN branch b ON b.id = e.branch WHERE s.name = 'lab' AND b.is_main ORDER BY e.seq",
        )
        .fetch_all(&lab.pool)
        .await
        .unwrap();
        let seen_main: Vec<i64> = seen
            .iter()
            .filter(|e| e["bembelbranch"] == "main")
            .map(|e| e["bembelseq"].as_i64().unwrap())
            .collect();
        assert_eq!(seen_main, main);
        // A reader from the start gets the reviewed branches, never the
        // closed ones.
        let all = read(&lab, "bob", &mut 0).await;
        for branch in &reviewed {
            assert_eq!(on_branch(&all, branch).len(), BATCHES + 2, "{branch}");
        }
        for event in &all {
            let branch = event["bembelbranch"].as_str().unwrap();
            assert!(!closed.contains(branch), "{event}");
        }
        lab.check_log("lab").await;
    })
    .await;
}
