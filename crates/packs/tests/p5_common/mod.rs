//! Shared code of the database tests of the packs. The tests call the
//! pack methods directly in a write transaction; they do not need the
//! command code of the engine.

#![allow(dead_code)]

use std::sync::Arc;

use bembel_core::access::Actor;
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, CommandId, ThingId, WordName, from_uuid};
use bembel_core::word::{Word, WordState};
use bembel_core::{BranchSel, Config, Result, SpaceName, Values};
use bembel_engine::pack::{RecordChange, RecordState};
use bembel_engine::{AllowAll, Engine, Pack, WriteCx, WriteFuture};
use bembel_rules::NoRules;
use bembel_store::landscape::SpaceRow;
use bembel_store::state::{self, BranchRow, RecordRow, ThingRow, WordRow};
use bembel_store::{Conn, DbResultExt};
use bembel_testkit::{FakeClock, SeededIds, db};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

pub fn engine(pool: PgPool, clock: Arc<FakeClock>) -> Engine {
    Engine::new(pool, Config::default(), bembel_packs::registry())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(clock)
        .with_ids(Arc::new(SeededIds::new(5)))
}

/// A space with the words of one pack on main.
pub struct Fixture {
    pub engine: Engine,
    pub clock: Arc<FakeClock>,
    pub actor: Actor,
    pub name: SpaceName,
    pub space: SpaceRow,
    pub conn: sqlx::pool::PoolConnection<sqlx::Postgres>,
}

impl Fixture {
    pub async fn new(pool: PgPool, space: &str, pack: &dyn Pack) -> Self {
        let mut conn = pool.acquire().await.unwrap();
        let team = db::team(&mut conn, pack.team()).await;
        let row = db::space(&mut conn, space, &team, &[pack.name()]).await;
        let main = state::main_branch(&mut conn, row.id).await.unwrap();
        for declaration in pack.words() {
            let word = WordRow {
                space: row.id,
                branch: main.id,
                name: declaration.name().to_string(),
                wtype: declaration.word_type().to_string(),
                release: 1,
                revision: 1,
                state: WordState::Active.to_string(),
                published: true,
                body: serde_json::to_value(&declaration).unwrap(),
                base: None,
                base_seq: None,
                seq: 0,
            };
            state::put_word(&mut conn, &word).await.unwrap();
        }
        let clock = Arc::new(FakeClock::default());
        Self {
            engine: engine(pool, clock.clone()),
            clock,
            actor: db::loose_session(),
            name: space.parse().unwrap(),
            space: row,
            conn,
        }
    }

    /// Opens a branch of the space, with an optional change set.
    pub async fn branch(&mut self, name: &str, change_set: Option<Uuid>) -> BranchSel {
        if let Some(cs) = change_set {
            sqlx::query(
                "INSERT INTO change_set (id, title, author) VALUES ($1, 'test', $2) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(cs)
            .bind(self.actor.subject.uuid())
            .execute(&mut *self.conn)
            .await
            .unwrap();
        }
        let id = Uuid::new_v4();
        let row = BranchRow {
            id,
            space: self.space.id,
            name: name.into(),
            is_main: false,
            author: Some(self.actor.subject.uuid()),
            acts_for: None,
            change_set,
            visibility: "space".into(),
            state: "open".into(),
            opened_seq: 0,
            joined_seq: None,
            head_seq: 0,
            head_at: None,
        };
        state::insert_branch(&mut self.conn, &row).await.unwrap();
        BranchSel::Id(BranchId::from_uuid(id))
    }

    /// Runs a body as one command in a write transaction on a branch.
    pub async fn write<'env, T: std::any::Any + Send + Sync>(
        &self,
        branch: &BranchSel,
        mut body: impl for<'c, 'w> FnMut(&'c mut WriteCx<'w>) -> WriteFuture<'env, 'w, 'c, T> + Send,
    ) -> Result<T> {
        self.engine
            .write(&self.actor, &self.name, branch, false, move |cx| {
                cx.command = Some(CommandId::from_uuid(Uuid::nil()));
                body(cx)
            })
            .await
    }

    /// Runs a body as a join: a write on main without a command.
    pub async fn join<'env, T: std::any::Any + Send + Sync>(
        &self,
        body: impl for<'c, 'w> FnMut(&'c mut WriteCx<'w>) -> WriteFuture<'env, 'w, 'c, T> + Send,
    ) -> Result<T> {
        self.engine
            .write(&self.actor, &self.name, &BranchSel::Main, false, body)
            .await
    }

    pub async fn main_id(&mut self) -> Uuid {
        state::main_branch(&mut self.conn, self.space.id)
            .await
            .unwrap()
            .id
    }

    /// The values of a record on a branch, as the branch sees it.
    pub async fn values(&mut self, branch: &BranchSel, thing: &ThingId) -> Option<Values> {
        let main = self.main_id().await;
        let branch = match branch {
            BranchSel::Main => main,
            BranchSel::Id(id) => id.uuid(),
        };
        let row =
            state::record_on_branch(&mut self.conn, self.space.id, branch, main, thing.uuid())
                .await
                .unwrap()?;
        (!row.deleted).then(|| serde_json::from_value(row.vals).unwrap())
    }
}

fn kind_word(cx: &WriteCx<'_>, kind: &str) -> Word {
    let name: WordName = kind.parse().unwrap();
    cx.words.get(&name).cloned().expect("kind word")
}

fn values_of(values: Value) -> Values {
    serde_json::from_value(values).unwrap()
}

/// Checks each value with the pack types, as the engine does.
fn canonical(cx: &WriteCx<'_>, kind: &Word, values: Values) -> Values {
    let fields = cx.words.fields_of(&kind.name);
    values
        .into_iter()
        .map(|(path, value)| {
            let def = fields
                .get(&path)
                .unwrap_or_else(|| panic!("no field {path}"));
            let value = match def.ty.pack() {
                Some(_) => cx
                    .engine
                    .packs
                    .check_value(def.ty, &value)
                    .unwrap_or_else(|e| panic!("{path}: {e}")),
                None => value,
            };
            (path, value)
        })
        .collect()
}

/// Creates a record on the branch of the transaction and projects it with
/// all packs of the space.
pub async fn create(cx: &mut WriteCx<'_>, kind: &str, values: Value) -> Result<ThingId> {
    let word = kind_word(cx, kind);
    let values = canonical(cx, &word, values_of(values));
    let id = cx
        .engine
        .thing_id(&cx.space_name, &word.name, cx.engine.ids.ulid())?;
    state::insert_thing(
        cx.conn,
        &ThingRow {
            ulid: id.uuid(),
            id_text: id.to_string(),
            home_space: cx.space.id,
            kind: word.name.to_string(),
            state: if cx.on_main() { "active" } else { "proposed" }.into(),
            branch: (!cx.on_main()).then_some(cx.branch.id),
            merged_into: None,
        },
    )
    .await
    .db()?;
    let seq = cx
        .emit(EventType::RecordCreated, Some(&id), None, json!({}))
        .await?;
    let initial = word_initial(&word);
    let after = RecordState {
        values,
        state: initial,
        ..RecordState::default()
    };
    write_row(cx, &id, &after, seq).await?;
    project(cx, &id, &word, None, Some(&after)).await?;
    Ok(id)
}

fn word_initial(word: &Word) -> Option<String> {
    match &word.declaration {
        bembel_core::word::Declaration::Kind(k) => k.life_cycle.as_ref().map(|l| l.initial.clone()),
        _ => None,
    }
}

async fn write_row(
    cx: &mut WriteCx<'_>,
    id: &ThingId,
    after: &RecordState,
    seq: i64,
) -> Result<()> {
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
    state::put_record(cx.conn, &row).await.db()
}

async fn project(
    cx: &mut WriteCx<'_>,
    id: &ThingId,
    word: &Word,
    before: Option<&RecordState>,
    after: Option<&RecordState>,
) -> Result<()> {
    let change = RecordChange {
        id,
        kind: word,
        before,
        after,
    };
    let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
    for pack in packs {
        pack.project(cx, &change).await?;
    }
    Ok(())
}

/// The state of a record as the branch of the transaction sees it.
pub async fn current(cx: &mut WriteCx<'_>, id: &ThingId) -> Option<RecordState> {
    let row = state::record_on_branch(cx.conn, cx.space.id, cx.branch.id, cx.main, id.uuid())
        .await
        .unwrap()?;
    (!row.deleted).then(|| RecordState::of_row(&row).unwrap())
}

/// Sets and removes values of a record and projects the change.
pub async fn update(cx: &mut WriteCx<'_>, id: &ThingId, set: Value, unset: &[&str]) -> Result<()> {
    let kind: WordName = id_kind(cx, id).await;
    let word = cx.words.get(&kind).cloned().unwrap();
    let before = current(cx, id).await.expect("record");
    let mut after = before.clone();
    for (path, value) in canonical(cx, &word, values_of(set)) {
        after.values.insert(path, value);
    }
    for path in unset {
        after.values.remove(&path.parse().unwrap());
    }
    let seq = cx
        .emit(EventType::RecordUpdated, Some(id), None, json!({}))
        .await?;
    write_row(cx, id, &after, seq).await?;
    project(cx, id, &word, Some(&before), Some(&after)).await
}

/// Removes a record from the branch of the transaction and projects it.
pub async fn remove(cx: &mut WriteCx<'_>, id: &ThingId) -> Result<()> {
    let kind: WordName = id_kind(cx, id).await;
    let word = cx.words.get(&kind).cloned().unwrap();
    let before = current(cx, id).await.expect("record");
    let seq = cx
        .emit(EventType::RecordDeleted, Some(id), None, json!({}))
        .await?;
    if cx.on_main() {
        state::remove_record(cx.conn, cx.space.id, cx.branch.id, id.uuid(), seq)
            .await
            .db()?;
    } else {
        let row = RecordRow {
            space: cx.space.id,
            branch: cx.branch.id,
            thing: id.uuid(),
            is_home: true,
            vals: json!({}),
            estimates: Vec::new(),
            sketch: false,
            lc_state: None,
            deleted: true,
            base: None,
            base_seq: None,
            seq,
        };
        state::put_record(cx.conn, &row).await.db()?;
    }
    project(cx, id, &word, Some(&before), None).await
}

async fn id_kind(cx: &mut WriteCx<'_>, id: &ThingId) -> WordName {
    state::thing(cx.conn, id.uuid())
        .await
        .unwrap()
        .unwrap()
        .kind
        .parse()
        .unwrap()
}

/// Inserts an active hold row of a branch or a change set.
pub async fn hold_row(
    conn: &mut Conn,
    space: i16,
    pool: &ThingId,
    name: &str,
    branch: Option<Uuid>,
    change_set: Option<Uuid>,
    author: Uuid,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO hold (id, space, pool, pool_name, change_set, branch, created_by, state) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'active')",
    )
    .bind(id)
    .bind(space)
    .bind(pool.uuid())
    .bind(name)
    .bind(change_set)
    .bind(branch)
    .bind(author)
    .execute(conn)
    .await
    .unwrap();
    id
}

/// The hold of a row, as the engine passes it to a pack.
pub fn hold(
    id: Uuid,
    space: &SpaceName,
    pool: &ThingId,
    name: &str,
    span: Value,
) -> bembel_core::Hold {
    bembel_core::Hold {
        id: bembel_core::HoldId::from_uuid(id),
        space: space.clone(),
        pool: if name.is_empty() {
            pool.to_string()
        } else {
            format!("{pool}#{name}")
        },
        span,
        change_set: None,
        branch: None,
        expires_at: None,
        state: bembel_core::branch::HoldState::Active,
    }
}

pub fn ulid_of(id: &ThingId) -> bembel_core::Ulid {
    from_uuid(id.uuid())
}
