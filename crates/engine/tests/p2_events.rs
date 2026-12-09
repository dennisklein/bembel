//! The sequence of events under parallel writers, the sequence lock, and
//! `events.list`.

mod p2_support;

use std::time::Duration;

use bembel_core::dto::branches::Reason;
use bembel_core::dto::commands::EventsQuery;
use bembel_core::dto::read::HistoryQuery;
use bembel_core::{BranchSel, Config};
use p2_support::{code, lab, things, world, world_with};
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn eight_parallel_writers_keep_the_seq_gap_free(pool: PgPool) {
    let w = world(pool).await;
    let start = w.last_seq(&w.lab).await;
    let mut branches = Vec::new();
    for _ in 0..8 {
        branches.push(w.branch(&w.lab, &w.person).await);
    }
    let space = lab();
    let writers = branches.iter().map(|branch| {
        let space = space.clone();
        let w = &w;
        async move {
            let mut heads = Vec::new();
            for n in 0..5 {
                let result = w
                    .submit(
                        &w.person,
                        &space,
                        branch,
                        json!([
                            {"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": format!("s{n}")}},
                            {"op": "record.update", "thing": "$0", "set": {"lab/site.name": "t"}}
                        ]),
                    )
                    .await
                    .unwrap();
                heads.push(result.head);
            }
            heads
        }
    });
    let heads: Vec<Vec<i64>> = futures::future::join_all(writers).await;
    let seqs: Vec<i64> = sqlx::query_scalar("SELECT seq FROM event WHERE space = $1 ORDER BY seq")
        .bind(w.lab.id)
        .fetch_all(&w.pool)
        .await
        .unwrap();
    let total = 8 * 5 * 2;
    assert_eq!(seqs.len() as i64, start + total);
    assert!(seqs.iter().enumerate().all(|(i, s)| *s == i as i64 + 1));
    assert_eq!(w.last_seq(&w.lab).await, start + total);
    // Each batch has two neighbouring numbers; the heads of a writer grow.
    for list in &heads {
        assert!(list.windows(2).all(|p| p[0] < p[1]));
    }
    let mut all: Vec<i64> = heads.concat();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 40);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_held_sequence_lock_gives_space_busy(pool: PgPool) {
    let mut config = Config::default();
    config.limits.lock_wait = Duration::from_millis(200);
    let w = world_with(pool, config).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let mut tx = w.pool.begin().await.unwrap();
    sqlx::query("UPDATE space SET last_at = last_at WHERE id = $1")
        .bind(w.lab.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let busy = w
        .submit(
            &w.person,
            &lab(),
            &branch,
            json!([{"op": "record.create", "kind": "lab/site"}]),
        )
        .await
        .unwrap_err();
    assert_eq!(busy.code.as_str(), "space.busy");
    assert_eq!(busy.status, 409);
    tx.rollback().await.unwrap();
    w.lab_ok(
        &branch,
        json!([{"op": "record.create", "kind": "lab/site"}]),
    )
    .await;
}

fn query(value: serde_json::Value) -> EventsQuery {
    serde_json::from_value(value).unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_event_list_follows_a_cursor(pool: PgPool) {
    let w = world(pool).await;
    let words = w.last_seq(&w.lab).await;
    let branch = w.branch(&w.lab, &w.person).await;
    let made = w
        .lab_ok(
            &branch,
            json!([
                {"op": "record.create", "kind": "lab/device", "set": {"lab/device.name": "a", "lab/device.token": "vault://kv/a"}},
                {"op": "record.set-state", "thing": "$0", "state": "active"}
            ]),
        )
        .await;
    let private = w.branch_with(&w.lab, &w.person, None, "private").await;
    w.lab_ok(
        &private,
        json!([{"op": "record.create", "kind": "lab/site"}]),
    )
    .await;

    let all = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({})))
        .await
        .unwrap();
    assert_eq!(all.items.len() as i64, words + 3);
    assert_eq!(all.next_after, words + 3);
    assert_eq!(all.items[0].etype, "bembel.word.changed");

    let after = w
        .engine
        .events_list(
            &w.person,
            &lab(),
            &query(json!({"after": words, "page_size": 1})),
        )
        .await
        .unwrap();
    assert_eq!(after.items.len(), 1);
    assert_eq!(
        after.items[0].subject.as_deref(),
        Some(made[0].to_string().as_str())
    );
    assert_eq!(
        after.items[0].data["set"]["lab/device.token"],
        "vault://kv/a"
    );
    assert_eq!(after.next_after, words + 1);

    let typed = w
        .engine
        .events_list(
            &w.person,
            &lab(),
            &query(json!({"types": "record.state-changed,branch.*"})),
        )
        .await
        .unwrap();
    assert_eq!(typed.items.len(), 1);
    let group = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({"types": "record.*"})))
        .await
        .unwrap();
    assert_eq!(group.items.len(), 3);
    let bad = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({"types": "record.lost"})))
        .await;
    assert_eq!(code(bad), "validation.failed");

    let BranchSel::Id(id) = &branch else {
        panic!("a branch")
    };
    let one = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({"branch": id.to_string()})))
        .await
        .unwrap();
    assert_eq!(one.items.len(), 2);
    assert!(one.items.iter().all(|e| e.bembelbranch == id.to_string()));
    let main = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({"branch": "main"})))
        .await
        .unwrap();
    assert_eq!(main.items.len() as i64, words);

    // A private branch shows its events only to its author.
    let other = w
        .engine
        .events_list(&w.other, &lab(), &query(json!({})))
        .await
        .unwrap();
    assert_eq!(other.items.len() as i64, words + 2);
    // A close without a review request keeps them private.
    w.engine
        .branch_close(&w.person, &lab(), &private, Reason::default())
        .await
        .unwrap();
    let closed = w
        .engine
        .events_list(&w.other, &lab(), &query(json!({})))
        .await
        .unwrap();
    assert_eq!(closed.items.len() as i64, words + 2);

    // An agent gets redacted values.
    let agent = w.agent(&w.person).await;
    let redacted = w
        .engine
        .events_list(
            &agent,
            &lab(),
            &query(json!({"after": words, "page_size": 1})),
        )
        .await
        .unwrap();
    assert_eq!(
        redacted.items[0].data["set"]["lab/device.token"],
        "[redacted]"
    );

    // A webhook delivery leaves the instance: it gets redacted values,
    // also for a person.
    let delivered = w
        .engine
        .events_for_delivery(
            &w.person,
            &lab(),
            &query(json!({"after": words, "page_size": 1})),
        )
        .await
        .unwrap();
    assert_eq!(
        delivered.items[0].data["set"]["lab/device.token"],
        "[redacted]"
    );
    assert_eq!(delivered.items[0].data["set"]["lab/device.name"], "a");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_cursor_in_a_restore_gap_is_gone(pool: PgPool) {
    let w = world(pool).await;
    let words = w.last_seq(&w.lab).await;
    sqlx::query("UPDATE space SET last_seq = last_seq + 1000 WHERE id = $1")
        .bind(w.lab.id)
        .execute(&w.pool)
        .await
        .unwrap();
    let service = w.service("importer", &["lab/site"]).await;
    let result = w
        .submit(
            &service,
            &lab(),
            &BranchSel::Main,
            json!([{"op": "record.create", "kind": "lab/site"}]),
        )
        .await
        .unwrap();
    assert_eq!(result.head, words + 1001);
    assert_eq!(things(&result).len(), 1);
    let gone = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({"after": words + 5})))
        .await
        .unwrap_err();
    assert_eq!(gone.status, 410);
    let ok = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({"after": words})))
        .await
        .unwrap();
    assert_eq!(ok.items.len(), 1);
    assert_eq!(ok.next_after, words + 1001);
    let ahead = w
        .engine
        .events_list(&w.person, &lab(), &query(json!({"after": words + 5000})))
        .await
        .unwrap();
    assert!(ahead.items.is_empty());
}

/// A box with a pin. `sensitive` marks the pin.
fn pinbox(sensitive: bool) -> serde_json::Value {
    json!({"word": "kind", "name": "lab/pinbox", "description": "A box with a pin.",
           "fields": {"name": {"type": "string"},
                      "pin": {"type": "string", "sensitive": sensitive}}})
}

/// The values that the `record.created` events of a list set, in order.
fn created(items: &[bembel_core::event::CloudEvent], path: &str) -> Vec<serde_json::Value> {
    items
        .iter()
        .filter(|e| e.etype == "bembel.record.created")
        .map(|e| e.data["set"][path].clone())
        .collect()
}

/// An agent reads the events of a branch with the stricter words of main
/// and the branch: a field that one of them marks `sensitive` or
/// `secret-ref` gives `[redacted]`, in `events.list` and in
/// `records.history`.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_read_branch_events_with_the_stricter_words(pool: PgPool) {
    let w = world(pool).await;
    let yaml = "word: kind\nname: lab/pinbox\ndescription: A box with a pin.\nfields:\n  \
                name: {type: string}\n  pin: {type: string, sensitive: false}\n";
    w.seed_words(&lab(), &[yaml]).await;
    let agent = w.agent(&w.person).await;
    let pin = |name: &str, pin: &str| {
        json!([{"op": "record.create", "kind": "lab/pinbox",
                "set": {"lab/pinbox.name": name, "lab/pinbox.pin": pin}}])
    };
    // Only the branch `marked` makes the pin sensitive. Main hides the
    // token of a device.
    let marked = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &marked,
        json!([{"op": "word.put", "declaration": pinbox(true)}]),
    )
    .await;
    let things = w.lab_ok(&marked, pin("a", "4711")).await;
    w.lab_ok(
        &marked,
        json!([{"op": "record.create", "kind": "lab/device",
                "set": {"lab/device.name": "d", "lab/device.token": "vault://kv/d"}}]),
    )
    .await;
    let plain = w.branch(&w.lab, &w.person).await;
    w.lab_ok(&plain, pin("b", "1234")).await;

    let feed = |actor, branch: &BranchSel| {
        let BranchSel::Id(id) = branch else {
            panic!("a branch")
        };
        let query = query(json!({"branch": id.to_string()}));
        let engine = w.engine.clone();
        async move {
            engine
                .events_list(actor, &lab(), &query)
                .await
                .unwrap()
                .items
        }
    };
    let shown = feed(&agent, &marked).await;
    assert_eq!(created(&shown, "lab/pinbox.pin")[0], "[redacted]");
    assert_eq!(created(&shown, "lab/pinbox.name")[0], "a");
    assert_eq!(created(&shown, "lab/device.token")[1], "[redacted]");
    let real = feed(&w.person, &marked).await;
    assert_eq!(created(&real, "lab/pinbox.pin")[0], "4711");
    assert_eq!(created(&real, "lab/device.token")[1], "vault://kv/d");
    // The history of a record takes the same words.
    let thing = things[0].ulid;
    let history = |actor| {
        let engine = w.engine.clone();
        let query: HistoryQuery = serde_json::from_value(json!({})).unwrap();
        async move {
            engine
                .record_history(actor, &lab(), thing, &query)
                .await
                .unwrap()
                .items
        }
    };
    let shown = history(&agent).await;
    assert_eq!(created(&shown, "lab/pinbox.pin"), ["[redacted]"]);
    let real = history(&w.person).await;
    assert_eq!(created(&real, "lab/pinbox.pin"), ["4711"]);
    // The other branch keeps the words of main.
    let other = feed(&agent, &plain).await;
    assert_eq!(created(&other, "lab/pinbox.pin")[0], "1234");
    // The feed of all branches applies the words of each branch.
    let all = w
        .engine
        .events_list(&agent, &lab(), &query(json!({})))
        .await
        .unwrap()
        .items;
    assert_eq!(
        created(&all, "lab/pinbox.pin")
            .into_iter()
            .filter(|p| p.is_string())
            .collect::<Vec<_>>(),
        ["[redacted]", "1234"]
    );
}
