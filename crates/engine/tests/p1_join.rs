//! Branches, forecast, review and join against the database.

mod p1_support;

use std::collections::BTreeSet;

use async_trait::async_trait;
use bembel_core::branch::{BranchState, ConflictType};
use bembel_core::command::{ConflictResolve, Take};
use bembel_core::dto::branches::{ApproveRequest, JoinRequest, Reason, ReviewRequest};
use bembel_core::id::ThingRef;
use bembel_core::record::{Finding, FindingsDelta, Level};
use bembel_core::space::{JoinPolicy, SpaceSettings};
use bembel_core::word::Word;
use bembel_core::{BranchSel, Code, SubjectKind};
use bembel_engine::branches::resolve_conflict;
use bembel_engine::forecast::RulesStep;
use bembel_engine::rules_run::Impact;
use bembel_engine::write::WriteCx;
use bembel_store::MIGRATOR;
use bembel_store::landscape;
use bembel_testkit::{db, fixtures};
use p1_support::{Fx, LINK, NODE, person, values};
use serde_json::{Value, json};
use sqlx::PgPool;

fn approve(hash: &str) -> ApproveRequest {
    ApproveRequest {
        forecast_hash: hash.into(),
        accept: Vec::new(),
        note: None,
    }
}

fn join(hash: &str) -> JoinRequest {
    JoinRequest {
        forecast_hash: hash.into(),
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn each_conflict_type_appears_in_a_forecast(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    fx.word_main(NODE).await;
    fx.word_main(LINK).await;
    let extra = "
word: kind
name: test/extra
description: More fields.
fields:
  x: {type: string}
";
    fx.word_main(extra).await;
    fx.word_main("word: kind\nname: test/old\ndescription: Old.\nfields:\n  x: {type: string}\n")
        .await;
    let tree = "
word: kind
name: test/tree
description: A tree.
fields:
  parent: {type: ref, target: test/tree, parent: true}
";
    fx.word_main(tree).await;
    let mut conn = fx.conn().await;

    // Main before the branch opens.
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let y = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let z = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let w = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    fx.edit_state(
        &BranchSel::Main,
        &w,
        Some(values(json!({"test/item.a": "x"}))),
        Some("new"),
    )
    .await;
    let m = fx
        .create_main("test/node", json!({"test/node.name": "n1"}))
        .await;
    sqlx::query(
        "INSERT INTO thing_key (thing, name, value, active) VALUES ($1, 'node-name', 'n1', true)",
    )
    .bind(m.uuid())
    .execute(&mut *conn)
    .await
    .unwrap();
    let e1 = fx
        .create_main("test/link", json!({"test/link.a": m.to_string()}))
        .await;
    sqlx::query(
        "INSERT INTO edge_end (space, branch, on_main, edge_kind, endpoint, edge) \
         VALUES ($1, $2, true, 'test/link', $3, $4)",
    )
    .bind(fx.space.id)
    .bind(fx.main)
    .bind(m.uuid())
    .bind(e1.uuid())
    .execute(&mut *conn)
    .await
    .unwrap();
    let r = fx
        .create_main("test/node", json!({"test/node.name": "r"}))
        .await;
    let t1 = fx.create_main("test/tree", json!({})).await;
    let t2 = fx.create_main("test/tree", json!({})).await;

    let branch = fx.branch("dns/fix-1").await;
    let other = fx.branch("dns/fix-2").await;
    let on = BranchSel::Id(branch.id);
    let p = fx
        .create_on(&other, "test/node", json!({"test/node.name": "p"}))
        .await;

    // The branch.
    fx.edit(&on, &x, Some(values(json!({"test/item.a": "z"}))))
        .await;
    fx.edit(
        &on,
        &y,
        Some(values(json!({"test/item.a": "x", "test/item.b": "y"}))),
    )
    .await;
    fx.edit(&on, &z, None).await;
    fx.edit_state(
        &on,
        &w,
        Some(values(json!({"test/item.a": "x"}))),
        Some("used"),
    )
    .await;
    fx.create_on(&branch, "test/node", json!({"test/node.name": "n1"}))
        .await;
    fx.create_on(&branch, "test/link", json!({"test/link.a": m.to_string()}))
        .await;
    fx.create_on(
        &branch,
        "test/node",
        json!({"test/node.peer": r.to_string()}),
    )
    .await;
    fx.create_on(
        &branch,
        "test/node",
        json!({"test/node.peer": p.to_string()}),
    )
    .await;
    fx.create_on(&branch, "test/old", json!({"test/old.x": "a"}))
        .await;
    // A reference to a thing of another kind.
    fx.create_on(
        &branch,
        "test/node",
        json!({"test/node.peer": e1.to_string()}),
    )
    .await;
    fx.edit(
        &on,
        &t1,
        Some(values(json!({"test/tree.parent": t2.to_string()}))),
    )
    .await;
    let ours: Word = fixtures::word(&format!("{extra}  e: {{type: string}}\n"), 0);
    fx.put_word(&on, ours).await;

    // Main after the branch opened.
    fx.edit(
        &BranchSel::Main,
        &x,
        Some(values(json!({"test/item.a": "y"}))),
    )
    .await;
    fx.retire_main(&y).await;
    fx.edit(
        &BranchSel::Main,
        &z,
        Some(values(json!({"test/item.a": "y"}))),
    )
    .await;
    fx.edit_state(
        &BranchSel::Main,
        &w,
        Some(values(json!({"test/item.a": "x"}))),
        Some("gone"),
    )
    .await;
    fx.retire_main(&r).await;
    fx.edit(
        &BranchSel::Main,
        &t2,
        Some(values(json!({"test/tree.parent": t1.to_string()}))),
    )
    .await;
    let theirs: Word = fixtures::word(&format!("{extra}  e: {{type: integer}}\n"), 0);
    fx.put_word(&BranchSel::Main, theirs).await;
    fx.retire_word_main("test/old").await;

    let forecast = fx.forecast(&branch).await;
    let found: BTreeSet<String> = forecast
        .result
        .conflicts
        .iter()
        .map(|c| c.ctype.to_string())
        .collect();
    let all: BTreeSet<String> = ConflictType::ALL.iter().map(|c| c.to_string()).collect();
    assert_eq!(found, all, "{:#?}", forecast.result.conflicts);
    assert!(!forecast.is_clean());
    assert_eq!(forecast.hash.len(), 64);

    // The forecast changed nothing on main.
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "y"}))
    );
    let again = fx.forecast(&branch).await;
    assert_eq!(again.hash, forecast.hash);

    // A join with conflicts fails.
    let sel = BranchSel::Id(branch.id);
    let refused = fx
        .engine
        .join(&fx.ada, &fx.name, &sel, join(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::JoinConflicts);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_join_writes_main_with_gap_free_events(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x", "test/item.b": "x"}))
        .await;
    let branch = fx.branch("dns/fix-1").await;
    let on = BranchSel::Id(branch.id);
    fx.edit(
        &on,
        &x,
        Some(values(json!({"test/item.a": "y", "test/item.b": "x"}))),
    )
    .await;
    let new = fx
        .create_on(&branch, "test/item", json!({"test/item.c": "z"}))
        .await;
    fx.put_word(
        &on,
        fixtures::word("word: kind\nname: test/new\ndescription: New.\n", 0),
    )
    .await;
    fx.edit(
        &BranchSel::Main,
        &x,
        Some(values(json!({"test/item.a": "x", "test/item.b": "z"}))),
    )
    .await;
    let mut conn = fx.conn().await;
    let before = landscape::space_by_id(&mut conn, fx.space.id)
        .await
        .unwrap()
        .unwrap();

    // The payload of branch.joined names the hosts that the join changed.
    for (thing, fqdn) in [(&x, "b.example.org"), (&new, "a.example.org")] {
        sqlx::query(
            "INSERT INTO thing_key (thing, name, value, active) VALUES ($1, 'fqdn', $2, true)",
        )
        .bind(thing.uuid())
        .bind(fqdn)
        .execute(&mut *conn)
        .await
        .unwrap();
    }

    let result = fx.review_and_join(&branch).await;
    let (payload,): (Value,) =
        sqlx::query_as("SELECT payload FROM event WHERE space = $1 AND type = 'branch.joined'")
            .bind(fx.space.id)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(payload["fqdns"], json!(["a.example.org", "b.example.org"]));
    assert_eq!(payload["fqdns_truncated"], false);
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "y", "test/item.b": "z"}))
    );
    assert_eq!(
        fx.main_values(&new).await.unwrap(),
        values(json!({"test/item.c": "z"}))
    );
    let (state,): (String,) = sqlx::query_as("SELECT state FROM thing WHERE ulid = $1")
        .bind(new.uuid())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(state, "active");

    let after = landscape::space_by_id(&mut conn, fx.space.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.words_version, before.words_version + 1);
    assert_eq!(result.words_version, after.words_version);
    assert_eq!(result.last_seq, after.last_seq);
    let seqs: Vec<(i64,)> = sqlx::query_as("SELECT seq FROM event WHERE space = $1 ORDER BY seq")
        .bind(fx.space.id)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    let seqs: Vec<i64> = seqs.into_iter().map(|(s,)| s).collect();
    assert_eq!(seqs, (1..=after.last_seq).collect::<Vec<_>>());
    let joined: Vec<(i64, String)> = sqlx::query_as(
        "SELECT seq, type FROM event WHERE space = $1 AND seq BETWEEN $2 AND $3 ORDER BY seq",
    )
    .bind(fx.space.id)
    .bind(result.first_seq)
    .bind(result.last_seq)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(joined.last().unwrap().1, "branch.joined");
    assert!(joined.iter().any(|(_, t)| t == "record.created"));
    assert!(joined.iter().any(|(_, t)| t == "word.changed"));
    let (outbox,): (i64,) = sqlx::query_as("SELECT count(*) FROM outbox WHERE space = $1")
        .bind(fx.space.id)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(outbox as usize, joined.len());

    let sel = BranchSel::Id(branch.id);
    let got = fx.engine.branch_get(&fx.ada, &fx.name, &sel).await.unwrap();
    assert_eq!(got.state, BranchState::Joined);
    assert_eq!(got.joined_seq, Some(result.last_seq));
    // A second join gives the stored result.
    let forecast_hash = {
        let (hash,): (Vec<u8>,) = sqlx::query_as("SELECT hash FROM approval WHERE branch = $1")
            .bind(branch.id.uuid())
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        hex::encode(hash)
    };
    let second = fx
        .engine
        .join(&fx.ada, &fx.name, &sel, join(&forecast_hash))
        .await
        .unwrap();
    assert_eq!(second, result);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_joined_fqdns_keep_to_things_of_the_space(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let own = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let foreign = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let branch = fx.branch("cfg/fqdns").await;
    let on = BranchSel::Id(branch.id);
    for thing in [&own, &foreign] {
        fx.edit(&on, thing, Some(values(json!({"test/item.a": "y"}))))
            .await;
    }
    let mut conn = fx.conn().await;
    for (thing, fqdn) in [(&own, "own.example.org"), (&foreign, "foreign.example.org")] {
        sqlx::query(
            "INSERT INTO thing_key (thing, name, value, active) VALUES ($1, 'fqdn', $2, true)",
        )
        .bind(thing.uuid())
        .bind(fqdn)
        .execute(&mut *conn)
        .await
        .unwrap();
    }
    // A reader of the event in `cfg` does not read a thing of `net`.
    let team = db::team(&mut conn, "net-team").await;
    let net = db::space(&mut conn, "net", &team, &[]).await;
    sqlx::query("UPDATE thing SET home_space = $1 WHERE ulid = $2")
        .bind(net.id)
        .bind(foreign.uuid())
        .execute(&mut *conn)
        .await
        .unwrap();

    fx.review_and_join(&branch).await;
    let (payload,): (Value,) =
        sqlx::query_as("SELECT payload FROM event WHERE space = $1 AND type = 'branch.joined'")
            .bind(fx.space.id)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(payload["fqdns"], json!(["own.example.org"]));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_stale_approval_gives_join_stale(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let branch = fx.branch("dns/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    fx.edit(&sel, &x, Some(values(json!({"test/item.a": "y"}))))
        .await;
    fx.engine
        .request_review(&fx.ada, &fx.name, &sel, ReviewRequest::default())
        .await
        .unwrap();
    let forecast = fx.forecast(&branch).await;
    fx.engine
        .approve(&fx.ada, &fx.name, &sel, approve(&forecast.hash))
        .await
        .unwrap();
    fx.edit(
        &BranchSel::Main,
        &x,
        Some(values(json!({"test/item.a": "x", "test/item.b": "q"}))),
    )
    .await;
    let stale = fx
        .engine
        .join(&fx.ada, &fx.name, &sel, join(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(stale.code, Code::JoinStale);
    assert_eq!(stale.code.status(), 409);
    let got = fx.engine.branch_get(&fx.ada, &fx.name, &sel).await.unwrap();
    assert_eq!(got.state, BranchState::Review);
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "x", "test/item.b": "q"}))
    );

    // A new forecast and approval join.
    let fresh = fx.forecast(&branch).await;
    assert_ne!(fresh.hash, forecast.hash);
    fx.engine
        .approve(&fx.ada, &fx.name, &sel, approve(&fresh.hash))
        .await
        .unwrap();
    fx.engine
        .join(&fx.ada, &fx.name, &sel, join(&fresh.hash))
        .await
        .unwrap();
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "y", "test/item.b": "q"}))
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_agent_approver_gets_403(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let mut conn = fx.conn().await;
    let agent_id = db::subject(&mut conn, SubjectKind::Agent, "bot", Some(fx.ada.subject)).await;
    let mut agent = db::session(agent_id);
    agent.acts_for = Some(fx.ada.subject);
    let branch = fx.branch_as(&agent, "bot/fix").await;
    let sel = BranchSel::Id(branch.id);
    fx.engine
        .request_review(&agent, &fx.name, &sel, ReviewRequest::default())
        .await
        .unwrap();
    let forecast = fx.forecast(&branch).await;
    let refused = fx
        .engine
        .approve(&agent, &fx.name, &sel, approve(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::JoinApproverKind);
    assert_eq!(refused.code.status(), 403);
    let refused = fx
        .engine
        .join(&agent, &fx.name, &sel, join(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::JoinApproverKind);
    // The person the agent acts for approves.
    fx.engine
        .approve(&fx.ada, &fx.name, &sel, approve(&forecast.hash))
        .await
        .unwrap();
    // The feed shows the forecast hash to the person, not to the agent: the
    // hash of the real result lets an agent test guesses of hidden values.
    let hash_of_feed = |actor| {
        let (engine, name) = (&fx.engine, &fx.name);
        async move {
            let query = serde_json::from_value(json!({"types": "branch.approved"})).unwrap();
            let list = engine.events_list(actor, name, &query).await.unwrap();
            list.items[0].data["forecast_hash"].clone()
        }
    };
    assert_eq!(hash_of_feed(&fx.ada).await, json!(forecast.hash));
    assert_eq!(hash_of_feed(&agent).await, json!("[redacted]"));
}

/// A rules step that finds a `stop` on each record with `a = "z"`.
struct StopOnZ;

#[async_trait]
impl RulesStep for StopOnZ {
    async fn run(
        &self,
        cx: &mut WriteCx<'_>,
        impact: &Impact,
    ) -> bembel_core::Result<FindingsDelta> {
        let mut added = Vec::new();
        for ulid in &impact.things {
            let row = bembel_store::state::record(
                cx.conn,
                cx.space.id,
                cx.main,
                bembel_core::id::to_uuid(*ulid),
            )
            .await
            .unwrap();
            let Some(row) = row else { continue };
            if row.vals.get("test/item.a") == Some(&json!("z")) {
                let thing = bembel_store::state::thing(cx.conn, row.thing)
                    .await
                    .unwrap()
                    .unwrap();
                added.push(Finding {
                    thing: thing.id_text.parse().unwrap(),
                    rule: "test/no-z@1".into(),
                    level: Level::Stop,
                    message: "a is z".into(),
                    first_seq: cx.lock.head(),
                });
            }
        }
        Ok(FindingsDelta {
            added,
            cleared: Vec::new(),
        })
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_new_stop_finding_blocks(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let branch = fx.branch("dns/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    fx.edit(&sel, &x, Some(values(json!({"test/item.a": "z"}))))
        .await;
    let forecast = fx
        .engine
        .forecast_with(&fx.ada, &fx.name, &sel, &StopOnZ)
        .await
        .unwrap();
    assert_eq!(forecast.result.findings.new.len(), 1);
    assert_eq!(forecast.result.findings.new[0].first_seq, 0);
    assert!(!forecast.is_clean());
    fx.engine
        .request_review(&fx.ada, &fx.name, &sel, ReviewRequest::default())
        .await
        .unwrap();
    let refused = fx
        .engine
        .approve(&fx.ada, &fx.name, &sel, approve(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::JoinStopFindings);
    let refused = fx
        .engine
        .join_with(&fx.ada, &fx.name, &sel, join(&forecast.hash), &StopOnZ)
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::JoinStopFindings);
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "x"}))
    );
}

/// A stored `stop` rule that does not pass its check, for example after an
/// upgrade of the engine, blocks the join of each change of its records.
#[sqlx::test(migrator = "MIGRATOR")]
async fn a_stop_rule_that_fails_its_check_blocks_the_join(pool: PgPool) {
    const BROKEN: &str = "
word: rule
name: test/broken
description: Calls a function that the engine does not know.
on: test/item
check: nosuch(self)
level: stop
message: 'Broken.'
";
    let fx = Fx::new(pool.clone(), "cfg").await;
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    // The test puts the word without its declaration check.
    fx.word_main(BROKEN).await;
    let rules = bembel_rules::CelRules::new(bembel_rules::RuleLimits::default(), Vec::new());
    let engine = fx.engine.clone().with_rules(std::sync::Arc::new(rules));
    let branch = fx.branch("cfg/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    fx.edit(&sel, &x, Some(values(json!({"test/item.a": "y"}))))
        .await;
    let forecast = engine.forecast(&fx.ada, &fx.name, &sel).await.unwrap();
    let new = &forecast.result.findings.new;
    assert!(
        new.iter()
            .any(|f| f.rule == "test/broken@1" && f.level == Level::Stop),
        "{new:?}"
    );
    assert!(!forecast.is_clean());
    engine
        .request_review(&fx.ada, &fx.name, &sel, ReviewRequest::default())
        .await
        .unwrap();
    let refused = engine
        .approve(&fx.ada, &fx.name, &sel, approve(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::JoinStopFindings);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn four_eyes_refuses_the_author(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let settings = SpaceSettings {
        join_policy: JoinPolicy::FourEyes,
        ..SpaceSettings::default()
    };
    sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
        .bind(fx.space.id)
        .bind(serde_json::to_value(&settings).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let branch = fx.branch("dns/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    fx.edit(&sel, &x, Some(values(json!({"test/item.a": "y"}))))
        .await;
    let forecast = fx.forecast(&branch).await;
    // No join without an approval under four-eyes.
    let refused = fx
        .engine
        .join(&fx.ada, &fx.name, &sel, join(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::BranchNotOpen);
    fx.engine
        .request_review(&fx.ada, &fx.name, &sel, ReviewRequest::default())
        .await
        .unwrap();
    let refused = fx
        .engine
        .approve(&fx.ada, &fx.name, &sel, approve(&forecast.hash))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::JoinSelfApproval);
    let mut conn = fx.conn().await;
    let bob = person(&mut conn, "bob").await;
    fx.engine
        .approve(&bob, &fx.name, &sel, approve(&forecast.hash))
        .await
        .unwrap();
    fx.engine
        .join(&bob, &fx.name, &sel, join(&forecast.hash))
        .await
        .unwrap();
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "y"}))
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_owner_approves_and_joins_in_one_call(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let branch = fx.branch("dns/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    fx.edit(&sel, &x, Some(values(json!({"test/item.a": "y"}))))
        .await;
    let forecast = fx.forecast(&branch).await;
    fx.engine
        .join(&fx.ada, &fx.name, &sel, join(&forecast.hash))
        .await
        .unwrap();
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "y"}))
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_resolved_conflict_leaves_the_forecast(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let x = fx
        .create_main("test/item", json!({"test/item.a": "x", "test/item.b": "x"}))
        .await;
    let branch = fx.branch("dns/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    fx.edit(
        &sel,
        &x,
        Some(values(json!({"test/item.a": "y", "test/item.b": "y"}))),
    )
    .await;
    fx.edit(
        &BranchSel::Main,
        &x,
        Some(values(json!({"test/item.a": "z", "test/item.b": "z"}))),
    )
    .await;
    let forecast = fx.forecast(&branch).await;
    assert_eq!(forecast.result.conflicts.len(), 2);

    let take = |path: &str, take: Take| ConflictResolve {
        thing: Some(ThingRef::Thing(x.clone())),
        word: None,
        path: path.into(),
        take,
        value: (take == Take::Value).then(|| json!("v")),
    };
    let commands = [
        take("test/item.a", Take::Ours),
        take("test/item.b", Take::Value),
    ];
    fx.engine
        .write(&fx.ada, &fx.name, &sel, false, |cx| {
            Box::pin(async {
                for (i, command) in commands.iter().enumerate() {
                    resolve_conflict(cx, i, command).await?;
                }
                Ok(())
            })
        })
        .await
        .unwrap();
    let forecast = fx.forecast(&branch).await;
    assert!(
        forecast.result.conflicts.is_empty(),
        "{:?}",
        forecast.result.conflicts
    );
    fx.review_and_join(&branch).await;
    assert_eq!(
        fx.main_values(&x).await.unwrap(),
        values(json!({"test/item.a": "y", "test/item.b": "v"}))
    );
    // No conflict left: a second resolve fails.
    let again = fx
        .engine
        .write(&fx.ada, &fx.name, &BranchSel::Main, false, |cx| {
            Box::pin(async { resolve_conflict(cx, 0, &take("test/item.a", Take::Theirs)).await })
        })
        .await
        .unwrap_err();
    assert_eq!(again.code, Code::ValidationFailed);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn reject_and_close_end_the_review(pool: PgPool) {
    let fx = Fx::new(pool.clone(), "cfg").await;
    let branch = fx.branch("dns/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    fx.create_on(&branch, "test/item", json!({"test/item.a": "x"}))
        .await;
    fx.engine
        .request_review(&fx.ada, &fx.name, &sel, ReviewRequest::default())
        .await
        .unwrap();
    let rejected = fx
        .engine
        .reject(&fx.ada, &fx.name, &sel, Reason::default())
        .await
        .unwrap();
    assert_eq!(rejected.state, BranchState::Open);
    let closed = fx
        .engine
        .branch_close(
            &fx.ada,
            &fx.name,
            &sel,
            Reason {
                reason: Some("done".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(closed.state, BranchState::Closed);
    let (discarded,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM thing WHERE state = 'discarded'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(discarded, 1);
    let refused = fx
        .engine
        .forecast(&fx.ada, &fx.name, &sel)
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::BranchNotOpen);
}
