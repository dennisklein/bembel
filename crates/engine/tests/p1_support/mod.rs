//! Seeds for the branch and join tests: words, records on main and on
//! branches, without the command layer.

#![allow(dead_code)]

use std::sync::Arc;

use bembel_core::branch::{Branch, Forecast, JoinResult};
use bembel_core::dto::branches::{ApproveRequest, BranchCreate, JoinRequest, ReviewRequest};
use bembel_core::event::EventType;
use bembel_core::id::{ThingId, WordName};
use bembel_core::word::{Word, WordState};
use bembel_core::{Actor, BranchSel, Config, SpaceName, SubjectKind, Values};
use bembel_engine::pack::{RecordChange, RecordState};
use bembel_engine::{AllowAll, Engine, PackRegistry, project, word_commands};
use bembel_rules::NoRules;
use bembel_store::landscape::SpaceRow;
use bembel_store::state::{self, RecordRow, ThingRow};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// A kind with keys, a unique field and a reference.
pub const NODE: &str = "
word: kind
name: test/node
description: A node.
keys: [node-name]
fields:
  name: {type: string, key: node-name}
  serial: {type: string, unique: space}
  peer: {type: ref, target: test/node}
";

/// An edge kind: one link at each end.
pub const LINK: &str = "
word: kind
name: test/link
description: A link between two nodes.
fields:
  a: {type: ref, target: test/node, end: a}
  b: {type: ref, target: test/node, end: b}
";

pub fn engine(pool: PgPool, seed: u64) -> Engine {
    Engine::new(pool, Config::default(), PackRegistry::default())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(seed)))
}

/// One space with a person and the engine.
pub struct Fx {
    pub pool: PgPool,
    pub engine: Engine,
    pub ada: Actor,
    pub space: SpaceRow,
    pub name: SpaceName,
    pub main: Uuid,
}

impl Fx {
    /// A new space `name` with the item kind of the generators.
    pub async fn new(pool: PgPool, name: &str) -> Self {
        let mut conn = pool.acquire().await.unwrap();
        let team = db::team(&mut conn, &format!("team-{name}")).await;
        let space = db::space(&mut conn, name, &team, &[]).await;
        let ada = person(&mut conn, &format!("ada-{name}")).await;
        let main = state::main_branch(&mut conn, space.id).await.unwrap().id;
        let fx = Self {
            engine: engine(pool.clone(), u64::from(space.id.unsigned_abs())),
            pool,
            ada,
            space,
            name: name.parse().unwrap(),
            main,
        };
        fx.word_main(bembel_testkit::generators::ITEM).await;
        fx
    }

    pub async fn conn(&self) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
        self.pool.acquire().await.unwrap()
    }

    /// Puts a word on main.
    pub async fn word_main(&self, yaml: &str) -> Word {
        self.put_word(&BranchSel::Main, fixtures::word(yaml, 0))
            .await
    }

    /// Puts a word on a branch or main.
    pub async fn put_word(&self, on: &BranchSel, word: Word) -> Word {
        self.engine
            .write(&self.ada, &self.name, on, false, |cx| {
                Box::pin(async {
                    let seq = cx
                        .emit(EventType::WordChanged, None, Some(&word.name), json!({}))
                        .await?;
                    let word = Word {
                        seq,
                        ..word.clone()
                    };
                    word_commands::put_word(cx, word.clone()).await?;
                    Ok(word)
                })
            })
            .await
            .unwrap()
    }

    /// Retires a word on main.
    pub async fn retire_word_main(&self, name: &str) {
        let name: WordName = name.parse().unwrap();
        let word = self
            .engine
            .write(&self.ada, &self.name, &BranchSel::Main, true, |cx| {
                Box::pin(async { Ok(cx.words.get(&name).cloned()) })
            })
            .await
            .unwrap()
            .unwrap();
        self.put_word(
            &BranchSel::Main,
            Word {
                state: WordState::Retired,
                ..word
            },
        )
        .await;
    }

    /// A new thing with a record on main.
    pub async fn create_main(&self, kind: &str, values: Value) -> ThingId {
        self.create(&BranchSel::Main, kind, values, None).await
    }

    /// A new thing that a branch proposes.
    pub async fn create_on(&self, branch: &Branch, kind: &str, values: Value) -> ThingId {
        self.create(&BranchSel::Id(branch.id), kind, values, Some("new"))
            .await
    }

    async fn create(&self, on: &BranchSel, kind: &str, values: Value, lc: Option<&str>) -> ThingId {
        let kind: WordName = kind.parse().unwrap();
        let values: Values = serde_json::from_value(values).unwrap();
        self.engine
            .write(&self.ada, &self.name, on, false, |cx| {
                Box::pin(async {
                    let id = cx
                        .engine
                        .thing_id(&cx.space_name, &kind, cx.engine.ids.ulid())?;
                    let proposed = !cx.on_main();
                    state::insert_thing(
                        cx.conn,
                        &ThingRow {
                            ulid: id.uuid(),
                            id_text: id.to_string(),
                            home_space: cx.space.id,
                            kind: kind.to_string(),
                            state: if proposed { "proposed" } else { "active" }.into(),
                            branch: proposed.then_some(cx.branch.id),
                            merged_into: None,
                        },
                    )
                    .await
                    .unwrap();
                    let seq = cx
                        .emit(EventType::RecordCreated, Some(&id), None, json!({}))
                        .await?;
                    let after = RecordState {
                        values: values.clone(),
                        state: lc.map(str::to_owned),
                        ..RecordState::default()
                    };
                    put_row(cx, &id, None, Some(&after), seq).await?;
                    Ok(id)
                })
            })
            .await
            .unwrap()
    }

    /// Sets the values of a record on a branch or main. `None` removes it.
    pub async fn edit(&self, on: &BranchSel, thing: &ThingId, values: Option<Values>) {
        self.edit_state(on, thing, values, None).await;
    }

    /// Sets the values and the life-cycle state of a record.
    pub async fn edit_state(
        &self,
        on: &BranchSel,
        thing: &ThingId,
        values: Option<Values>,
        lc: Option<&str>,
    ) {
        self.engine
            .write(&self.ada, &self.name, on, false, |cx| {
                Box::pin(async {
                    let row = state::record_on_branch(
                        cx.conn,
                        cx.space.id,
                        cx.branch.id,
                        cx.main,
                        thing.uuid(),
                    )
                    .await
                    .unwrap();
                    let before = row
                        .as_ref()
                        .filter(|r| !r.deleted)
                        .map(|r| RecordState::of_row(r).unwrap());
                    let etype = if values.is_some() {
                        EventType::RecordUpdated
                    } else {
                        EventType::RecordDeleted
                    };
                    let seq = cx.emit(etype, Some(thing), None, json!({})).await?;
                    let after = values.clone().map(|values| RecordState {
                        values,
                        state: lc
                            .map(str::to_owned)
                            .or_else(|| before.as_ref().and_then(|b| b.state.clone())),
                        ..RecordState::default()
                    });
                    put_row(cx, thing, row.as_ref(), after.as_ref(), seq).await
                })
            })
            .await
            .unwrap();
    }

    /// Retires a thing on main: its record goes, its state is `retired`.
    pub async fn retire_main(&self, thing: &ThingId) {
        self.engine
            .write(&self.ada, &self.name, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    let seq = cx
                        .emit(EventType::RecordRetired, Some(thing), None, json!({}))
                        .await?;
                    let kind = fixtures::word(bembel_testkit::generators::ITEM, 0);
                    let change = RecordChange {
                        id: thing,
                        kind: &kind,
                        before: None,
                        after: None,
                    };
                    project::remove_record(cx, &change, seq).await?;
                    state::set_thing_state(cx.conn, thing.uuid(), "retired")
                        .await
                        .unwrap();
                    Ok(())
                })
            })
            .await
            .unwrap();
    }

    /// The values of a record on main.
    pub async fn main_values(&self, thing: &ThingId) -> Option<Values> {
        let mut conn = self.conn().await;
        state::record(&mut conn, self.space.id, self.main, thing.uuid())
            .await
            .unwrap()
            .map(|r| serde_json::from_value(r.vals).unwrap())
    }

    pub async fn branch(&self, name: &str) -> Branch {
        self.branch_as(&self.ada, name).await
    }

    pub async fn branch_as(&self, actor: &Actor, name: &str) -> Branch {
        self.engine
            .branch_create(
                actor,
                &self.name,
                BranchCreate {
                    name: name.into(),
                    visibility: None,
                    change_set: None,
                },
            )
            .await
            .unwrap()
    }

    pub async fn forecast(&self, branch: &Branch) -> Forecast {
        self.engine
            .forecast(&self.ada, &self.name, &BranchSel::Id(branch.id))
            .await
            .unwrap()
    }

    /// Review, approval and join by the author.
    pub async fn review_and_join(&self, branch: &Branch) -> JoinResult {
        let sel = BranchSel::Id(branch.id);
        self.engine
            .request_review(&self.ada, &self.name, &sel, ReviewRequest::default())
            .await
            .unwrap();
        let forecast = self.forecast(branch).await;
        assert!(forecast.is_clean(), "{:?}", forecast.result.conflicts);
        self.engine
            .approve(
                &self.ada,
                &self.name,
                &sel,
                ApproveRequest {
                    forecast_hash: forecast.hash.clone(),
                    accept: Vec::new(),
                    note: None,
                },
            )
            .await
            .unwrap();
        self.engine
            .join(
                &self.ada,
                &self.name,
                &sel,
                JoinRequest {
                    forecast_hash: forecast.hash,
                },
            )
            .await
            .unwrap()
    }
}

/// A person with a session.
pub async fn person(conn: &mut sqlx::PgConnection, handle: &str) -> Actor {
    db::session(db::subject(conn, SubjectKind::Person, handle, None).await)
}

/// Writes a record row on the branch of `cx`. On a branch the first touch
/// keeps main as `base`.
async fn put_row(
    cx: &mut bembel_engine::WriteCx<'_>,
    thing: &ThingId,
    current: Option<&RecordRow>,
    after: Option<&RecordState>,
    seq: i64,
) -> bembel_core::Result<()> {
    let kind = fixtures::word(bembel_testkit::generators::ITEM, 0);
    let before = current
        .filter(|r| !r.deleted)
        .map(|r| RecordState::of_row(r).unwrap());
    let (base, base_seq) = match current {
        Some(row) if row.branch == cx.branch.id => (row.base.clone(), row.base_seq),
        Some(row) if !cx.on_main() => (Some(row.vals.clone()), Some(row.seq)),
        _ => (None, None),
    };
    let change = RecordChange {
        id: thing,
        kind: &kind,
        before: before.as_ref(),
        after,
    };
    match after {
        None if cx.on_main() => project::remove_record(cx, &change, seq).await,
        _ => {
            let state = after.cloned().unwrap_or_default();
            let row = RecordRow {
                space: cx.space.id,
                branch: cx.branch.id,
                thing: thing.uuid(),
                is_home: true,
                vals: serde_json::to_value(&state.values).unwrap(),
                estimates: Vec::new(),
                sketch: false,
                lc_state: if after.is_some() {
                    state.state.clone()
                } else {
                    None
                },
                deleted: after.is_none(),
                base,
                base_seq,
                seq,
            };
            project::put_record(cx, &change, &row).await
        }
    }
}

/// Values from JSON.
pub fn values(value: Value) -> Values {
    serde_json::from_value(value).unwrap()
}
