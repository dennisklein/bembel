//! A write repeats after a serialisation failure, and the forecast reads
//! in one snapshot.

mod p2_support;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use bembel_core::record::FindingsDelta;
use bembel_core::{BranchSel, Result};
use bembel_engine::forecast::RulesStep;
use bembel_engine::rules_run::Impact;
use bembel_engine::write::WriteCx;
use bembel_store::DbResultExt;
use p2_support::{lab, world};
use serde_json::json;
use sqlx::PgPool;

/// Raises an error with the SQLSTATE in the transaction of `cx`.
async fn raise(cx: &mut WriteCx<'_>, sqlstate: &'static str) -> Result<()> {
    let sql = match sqlstate {
        "40001" => "DO $$ BEGIN RAISE EXCEPTION 'test' USING ERRCODE = '40001'; END $$",
        "40P01" => "DO $$ BEGIN RAISE EXCEPTION 'test' USING ERRCODE = '40P01'; END $$",
        _ => "DO $$ BEGIN RAISE EXCEPTION 'test' USING ERRCODE = '22012'; END $$",
    };
    sqlx::query(sql).execute(&mut *cx.conn).await.db()?;
    Ok(())
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_write_repeats_after_a_serialisation_failure(pool: PgPool) {
    let w = world(pool).await;
    for sqlstate in ["40001", "40P01"] {
        let attempts = AtomicU32::new(0);
        let value = w
            .engine
            .write(&w.person, &lab(), &BranchSel::Main, true, |cx| {
                Box::pin(async {
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        raise(cx, sqlstate).await?;
                    }
                    Ok(7)
                })
            })
            .await
            .unwrap();
        assert_eq!(value, 7);
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "{sqlstate}");
    }
    // After three failures the caller may try again later.
    let attempts = AtomicU32::new(0);
    let problem = w
        .engine
        .write(&w.person, &lab(), &BranchSel::Main, true, |cx| {
            Box::pin(async {
                attempts.fetch_add(1, Ordering::SeqCst);
                raise(cx, "40001").await?;
                Ok(())
            })
        })
        .await
        .unwrap_err();
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    assert_eq!(problem.code.as_str(), "space.busy");
    assert_eq!(problem.extra["retry_after"], json!(1));
    // Other errors do not repeat.
    let attempts = AtomicU32::new(0);
    let problem = w
        .engine
        .write(&w.person, &lab(), &BranchSel::Main, true, |cx| {
            Box::pin(async {
                attempts.fetch_add(1, Ordering::SeqCst);
                raise(cx, "22012").await?;
                Ok(())
            })
        })
        .await
        .unwrap_err();
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(problem.code.as_str(), "server.error");
}

/// A rules step that records the isolation level of the transaction.
#[derive(Default)]
struct Isolation(Mutex<Option<String>>);

#[async_trait]
impl RulesStep for Isolation {
    async fn run(&self, cx: &mut WriteCx<'_>, _: &Impact) -> Result<FindingsDelta> {
        let level: String = sqlx::query_scalar("SHOW transaction_isolation")
            .fetch_one(&mut *cx.conn)
            .await
            .db()?;
        *self.0.lock().unwrap() = Some(level);
        Ok(FindingsDelta::default())
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_forecast_reads_one_snapshot(pool: PgPool) {
    let w = world(pool).await;
    let branch = w.branch(&w.lab, &w.person).await;
    w.lab_ok(
        &branch,
        json!([{"op": "record.create", "kind": "lab/site", "set": {"lab/site.name": "s"}}]),
    )
    .await;
    let rules = Isolation::default();
    w.engine
        .forecast_with(&w.person, &lab(), &branch, &rules)
        .await
        .unwrap();
    assert_eq!(rules.0.lock().unwrap().as_deref(), Some("repeatable read"));
}
