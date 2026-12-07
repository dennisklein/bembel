//! The event feed of a space under parallel writes. A reader pages with
//! the cursor `after`; it must never skip an event.
//! See `design/contract#events` and `design/data-model#storage`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bembel_store::MIGRATOR;
use serde_json::json;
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
