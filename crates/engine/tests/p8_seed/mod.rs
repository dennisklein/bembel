//! Seeds for the read tests: an engine with a fake clock, words, records,
//! branches and keys, written through `Engine::write`.

#![allow(dead_code)]

use std::sync::Arc;

use bembel_core::access::{Actor, SubjectId, SubjectKind};
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, ThingId, Ulid};
use bembel_core::{BranchSel, Config, SpaceName, Timestamp};
use bembel_engine::pack::{RecordChange, RecordState};
use bembel_engine::{Access, AllowAll, Engine, PackRegistry, project, word_commands};
use bembel_rules::{NoRules, RuleEngine};
use bembel_store::landscape::{SpaceRow, TeamRow};
use bembel_store::state::{self, BranchRow, RecordRow, ThingRow};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

/// The engine, its clock and one person of the team `infra`.
pub struct Seed {
    pub pool: PgPool,
    pub engine: Engine,
    pub clock: Arc<FakeClock>,
    pub team: TeamRow,
    pub person: SubjectId,
    pub actor: Actor,
}

/// A seed with all access, no rules and the default config.
pub async fn seed(pool: PgPool) -> Seed {
    seed_with(
        pool,
        Config::default(),
        Arc::new(NoRules),
        Arc::new(AllowAll),
    )
    .await
}

pub async fn seed_with(
    pool: PgPool,
    config: Config,
    rules: Arc<dyn RuleEngine>,
    access: Arc<dyn Access>,
) -> Seed {
    let mut conn = pool.acquire().await.unwrap();
    bembel_store::partitions::ensure(&mut conn).await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let person = db::subject(&mut conn, SubjectKind::Person, "ada", None).await;
    db::join_team(&mut conn, person, &team).await;
    let clock = Arc::new(FakeClock::default());
    let engine = Engine::new(pool.clone(), config, PackRegistry::default())
        .with_access(access)
        .with_rules(rules)
        .with_clock(clock.clone())
        .with_ids(Arc::new(SeededIds::new(8)));
    Seed {
        pool,
        engine,
        clock,
        team,
        actor: db::session(person),
        person,
    }
}

pub fn name(space: &str) -> SpaceName {
    space.parse().unwrap()
}

impl Seed {
    pub async fn space(&self, name: &str) -> SpaceRow {
        let mut conn = self.pool.acquire().await.unwrap();
        db::space(&mut conn, name, &self.team, &[]).await
    }

    /// Puts words from YAML declarations on main.
    pub async fn words(&self, space: &str, yamls: &[&str]) {
        let yamls: Vec<String> = yamls.iter().map(|y| (*y).to_owned()).collect();
        self.engine
            .write(&self.actor, &name(space), &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    for yaml in &yamls {
                        let seq = cx
                            .emit(EventType::WordChanged, None, None, json!({}))
                            .await?;
                        word_commands::put_word(cx, fixtures::word(yaml, seq)).await?;
                    }
                    Ok(())
                })
            })
            .await
            .unwrap();
    }

    /// Creates a record on main with the next ULID.
    pub async fn create(&self, space: &str, kind: &str, values: Value) -> ThingId {
        self.create_as(space, kind, None, values, None).await
    }

    /// Creates a record on main. `ulid` picks the id; `state` is the life
    /// cycle state.
    pub async fn create_as(
        &self,
        space: &str,
        kind: &str,
        ulid: Option<Ulid>,
        values: Value,
        state: Option<&str>,
    ) -> ThingId {
        let kind_name: bembel_core::id::WordName = kind.parse().unwrap();
        let state = state.map(str::to_owned);
        self.engine
            .write(&self.actor, &name(space), &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    let word = cx.words.get(&kind_name).cloned().expect("kind word");
                    let ulid = ulid.unwrap_or_else(|| cx.engine.ids.ulid());
                    let id = cx.engine.thing_id(&cx.space_name, &kind_name, ulid)?;
                    let seq = cx
                        .emit(EventType::RecordCreated, Some(&id), None, json!({}))
                        .await?;
                    state::insert_thing(
                        cx.conn,
                        &ThingRow {
                            ulid: id.uuid(),
                            id_text: id.to_string(),
                            home_space: cx.space.id,
                            kind: kind_name.to_string(),
                            state: "active".into(),
                            branch: None,
                            merged_into: None,
                        },
                    )
                    .await
                    .unwrap();
                    let after = RecordState {
                        values: serde_json::from_value(values.clone()).unwrap(),
                        state: state.clone(),
                        ..RecordState::default()
                    };
                    let row = RecordRow {
                        space: cx.space.id,
                        branch: cx.branch.id,
                        thing: id.uuid(),
                        is_home: true,
                        vals: serde_json::to_value(&after.values).unwrap(),
                        estimates: Vec::new(),
                        sketch: false,
                        lc_state: after.state.clone(),
                        deleted: false,
                        base: None,
                        base_seq: None,
                        seq,
                    };
                    let change = RecordChange {
                        id: &id,
                        kind: &word,
                        before: None,
                        after: Some(&after),
                    };
                    project::put_record(cx, &change, &row).await?;
                    Ok(id)
                })
            })
            .await
            .unwrap()
    }

    /// Writes new values of a record on a branch. It returns the `seq`.
    pub async fn update(
        &self,
        space: &str,
        branch: &BranchSel,
        id: &ThingId,
        values: Value,
        state: Option<&str>,
    ) -> i64 {
        let state = state.map(str::to_owned);
        self.engine
            .write(&self.actor, &name(space), branch, false, |cx| {
                Box::pin(async {
                    let thing = state::thing(cx.conn, id.uuid()).await.unwrap().unwrap();
                    let kind_name: bembel_core::id::WordName = thing.kind.parse().unwrap();
                    let word = cx.words.get(&kind_name).cloned().expect("kind word");
                    let seq = cx
                        .emit(EventType::RecordUpdated, Some(id), None, json!({}))
                        .await?;
                    let after = RecordState {
                        values: serde_json::from_value(values.clone()).unwrap(),
                        state: state.clone(),
                        ..RecordState::default()
                    };
                    let row = RecordRow {
                        space: cx.space.id,
                        branch: cx.branch.id,
                        thing: id.uuid(),
                        is_home: thing.home_space == cx.space.id,
                        vals: serde_json::to_value(&after.values).unwrap(),
                        estimates: Vec::new(),
                        sketch: false,
                        lc_state: after.state.clone(),
                        deleted: false,
                        base: None,
                        base_seq: None,
                        seq,
                    };
                    let change = RecordChange {
                        id,
                        kind: &word,
                        before: None,
                        after: Some(&after),
                    };
                    project::put_record(cx, &change, &row).await?;
                    Ok(seq)
                })
            })
            .await
            .unwrap()
    }

    /// An active landscape key of a thing.
    pub async fn key(&self, id: &ThingId, name: &str, value: &str) {
        sqlx::query(
            "INSERT INTO thing_key (thing, name, value, active) VALUES ($1, $2, $3, true) \
             ON CONFLICT (thing, name) DO UPDATE SET value = EXCLUDED.value, active = true",
        )
        .bind(id.uuid())
        .bind(name)
        .bind(value)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// An open branch of the person in a space.
    pub async fn branch(
        &self,
        space: &str,
        change_set: Option<Uuid>,
        visibility: &str,
    ) -> BranchId {
        let mut conn = self.pool.acquire().await.unwrap();
        let row = bembel_store::landscape::space_by_name(&mut conn, space)
            .await
            .unwrap()
            .unwrap();
        let id = Uuid::new_v4();
        state::insert_branch(
            &mut conn,
            &BranchRow {
                id,
                space: row.id,
                name: format!("b-{}", &id.simple().to_string()[..8]),
                is_main: false,
                author: Some(self.person.uuid()),
                acts_for: None,
                change_set,
                visibility: visibility.into(),
                state: "open".into(),
                opened_seq: row.last_seq,
                joined_seq: None,
                head_seq: row.last_seq,
                head_at: None,
            },
        )
        .await
        .unwrap();
        BranchId::from_uuid(id)
    }

    /// A change set of the person.
    pub async fn change_set(&self) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO change_set (id, title, author) VALUES ($1, 'cs', $2)")
            .bind(id)
            .bind(self.person.uuid())
            .execute(&self.pool)
            .await
            .unwrap();
        id
    }

    /// The time of an event.
    pub async fn event_at(&self, space: &str, seq: i64) -> Timestamp {
        sqlx::query_scalar(
            "SELECT e.at FROM event e JOIN space s ON s.id = e.space WHERE s.name = $1 AND e.seq = $2",
        )
        .bind(space)
        .bind(seq)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Another subject with a session, for example a second person.
    pub async fn subject(
        &self,
        kind: SubjectKind,
        handle: &str,
        acts_for: Option<SubjectId>,
    ) -> Actor {
        let mut conn = self.pool.acquire().await.unwrap();
        let id = db::subject(&mut conn, kind, handle, acts_for).await;
        Actor {
            subject: id,
            acts_for,
            ..db::session(id)
        }
    }
}

/// A rule engine for tests with three forms:
///
/// - `eq <path> <json>`: true when the value of the path equals the JSON.
/// - `col <path>`: the value of the path.
/// - `cross <space:team/kind>`: reads a kind of another space; true.
pub struct FakeRules;

impl RuleEngine for FakeRules {
    fn check(
        &self,
        source: &str,
        env: &bembel_rules::CheckEnv<'_>,
    ) -> Result<bembel_rules::Checked, bembel_rules::CelError> {
        let reads = match source.strip_prefix("cross ") {
            Some(word) => vec![word.parse().map_err(|_| bembel_rules::CelError {
                position: None,
                reason: format!("bad word {word}"),
            })?],
            None => Vec::new(),
        };
        if source.starts_with("bad") {
            return Err(bembel_rules::CelError {
                position: Some((1, 1)),
                reason: "a bad expression".into(),
            });
        }
        Ok(bembel_rules::Checked {
            source: source.to_owned(),
            usage: env.usage,
            static_cost: 1,
            relations: Vec::new(),
            reads,
            impacts_all: false,
            fields: Vec::new(),
            program: Arc::new(()),
        })
    }

    fn eval(
        &self,
        expr: &bembel_rules::Checked,
        input: &bembel_rules::EvalInput<'_>,
    ) -> Result<bembel_rules::Value, bembel_rules::EvalError> {
        let value_of = |path: &str| {
            path.parse::<bembel_core::id::FieldPath>()
                .ok()
                .and_then(|p| input.this.values.get(&p).cloned())
                .unwrap_or(Value::Null)
        };
        let mut parts = expr.source.splitn(3, ' ');
        Ok(match (parts.next(), parts.next(), parts.next()) {
            (Some("eq"), Some(path), Some(json)) => {
                let want: Value = serde_json::from_str(json).unwrap_or(Value::Null);
                bembel_rules::Value::Bool(value_of(path) == want)
            }
            (Some("col"), Some(path), None) => bembel_rules::Value::from_json(&value_of(path)),
            _ => bembel_rules::Value::Bool(true),
        })
    }
}

/// All access but `space.read` of some spaces.
pub struct HideSpaces(pub Vec<&'static str>);

#[async_trait::async_trait]
impl Access for HideSpaces {
    async fn can(
        &self,
        _: &mut bembel_store::Conn,
        _: &Actor,
        space: Option<&SpaceName>,
        _: bembel_core::Permission,
    ) -> bembel_core::Result<bool> {
        Ok(space.is_none_or(|s| !self.0.contains(&s.as_str())))
    }
}
