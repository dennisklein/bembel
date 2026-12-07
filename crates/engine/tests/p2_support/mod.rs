//! A test world for the command tests: a space `lab` with kinds for each
//! primitive, a space `net` with an aspect of a `lab` kind, and helpers.

#![allow(dead_code)]

use std::sync::Arc;

use async_trait::async_trait;
use bembel_core::event::EventType;
use bembel_core::{
    Actor, BranchId, BranchSel, CommandBatch, CommandResult, Config, Permission, Problem, Result,
    SpaceName, SubjectId, SubjectKind, ThingId,
};
use bembel_engine::access::Access;
use bembel_engine::{AllowAll, Engine, PackRegistry, word_commands};
use bembel_rules::NoRules;
use bembel_store::landscape::SpaceRow;
use bembel_store::state::{self, BranchRow};
use bembel_store::{Conn, landscape};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

pub const RACK: &str = "
word: kind
name: lab/rack
description: A rack with a front of height units.
fields:
  name: {type: string, required: true}
  height: {type: integer, min: 1}
pools:
  front: {min: 1, max: height}
";

pub const DEVICE: &str = "
word: kind
name: lab/device
description: A device in a rack.
keys: [serial]
fields:
  name: {type: string, required: true}
  serial: {type: string, key: serial}
  rack: {type: ref, target: lab/rack}
  position: {type: integer, pool: 'rack#front'}
  token: {type: secret-ref}
  os: {type: string, mode: both, sources: [ansible]}
  cores: {type: integer, min: 1}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active], active: [retired]}
";

pub const PORT: &str = "
word: kind
name: lab/port
description: A port of a device.
fields:
  device: {type: ref, target: lab/device, required: true}
  name: {type: string}
";

pub const CABLE: &str = "
word: kind
name: lab/cable
description: A cable between two ports.
fields:
  a: {type: ref, target: lab/port, end: a}
  b: {type: ref, target: lab/port, end: b}
  length: {type: integer}
";

pub const GROUP: &str = "
word: kind
name: lab/group
description: A group of devices.
fields:
  name: {type: string, required: true, unique: space}
";

pub const MEMBER: &str = "
word: kind
name: lab/member
description: A device in a group.
fields:
  member: {type: ref, target: lab/device, end: a, max: none}
  group: {type: ref, target: lab/group, end: b, max: none}
  role: {type: string}
";

pub const SITE: &str = "
word: kind
name: lab/site
description: A site in a tree of sites.
fields:
  name: {type: string}
  parent: {type: ref, target: lab/site, parent: true}
";

pub const DOMAIN: &str = "
word: kind
name: lab/domain
description: A VLAN domain.
fields:
  name: {type: string}
pools:
  '': {min: 1, max: 4094}
";

pub const VLAN: &str = "
word: kind
name: lab/vlan
description: A VLAN of a domain.
fields:
  domain: {type: ref, target: lab/domain}
  vid: {type: integer, pool: domain}
";

pub const SERVER: &str = "
word: template
name: lab/server
description: A server with two ports.
kind: lab/device
values: {lab/device.cores: 8}
children:
  - {kind: lab/port, count: 2, name: 'eth{n}', link: lab/port.device}
";

pub const MGMT: &str = "
word: aspect
name: net/mgmt
description: Management data of a lab device.
applies_to: ['lab:lab/device@1']
fields:
  vlan: {type: integer}
  secret: {type: string, sensitive: true}
";

/// The test world.
pub struct World {
    pub pool: PgPool,
    pub engine: Engine,
    pub clock: Arc<FakeClock>,
    pub lab: SpaceRow,
    pub net: SpaceRow,
    pub person: Actor,
    pub other: Actor,
}

/// An access check that grants the listed permissions.
pub struct Grants(pub Vec<Permission>);

#[async_trait]
impl Access for Grants {
    async fn can(
        &self,
        _: &mut Conn,
        _: &Actor,
        _: Option<&SpaceName>,
        permission: Permission,
    ) -> Result<bool> {
        Ok(self.0.contains(&permission))
    }
}

pub fn lab() -> SpaceName {
    "lab".parse().unwrap()
}

pub fn net() -> SpaceName {
    "net".parse().unwrap()
}

pub fn engine(pool: PgPool, clock: Arc<FakeClock>, config: Config) -> Engine {
    Engine::new(pool, config, PackRegistry::default())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(clock)
        .with_ids(Arc::new(SeededIds::new(7)))
}

pub async fn world(pool: PgPool) -> World {
    world_with(pool, Config::default()).await
}

pub async fn world_with(pool: PgPool, config: Config) -> World {
    let mut conn = pool.acquire().await.unwrap();
    let lab_team = db::team(&mut conn, "lab").await;
    let net_team = db::team(&mut conn, "net").await;
    let lab_row = db::space(&mut conn, "lab", &lab_team, &[]).await;
    let net_row = db::space(&mut conn, "net", &net_team, &[]).await;
    let ada = db::subject(&mut conn, SubjectKind::Person, "ada", None).await;
    let bob = db::subject(&mut conn, SubjectKind::Person, "bob", None).await;
    let clock = Arc::new(FakeClock::default());
    let engine = engine(pool.clone(), clock.clone(), config);
    let world = World {
        pool,
        engine,
        clock,
        lab: lab_row,
        net: net_row,
        person: db::session(ada),
        other: db::session(bob),
    };
    world
        .seed_words(
            &lab(),
            &[
                RACK, DEVICE, PORT, CABLE, GROUP, MEMBER, SITE, DOMAIN, VLAN, SERVER,
            ],
        )
        .await;
    world.seed_words(&net(), &[MGMT]).await;
    world
}

impl World {
    pub async fn conn(&self) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
        self.pool.acquire().await.unwrap()
    }

    /// Puts words on main of a space.
    pub async fn seed_words(&self, space: &SpaceName, yamls: &[&str]) {
        let yamls: Vec<String> = yamls.iter().map(|y| (*y).to_owned()).collect();
        self.engine
            .write(&self.person, space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    for yaml in &yamls {
                        let name = fixtures::declaration(yaml).name().clone();
                        let seq = cx
                            .emit(EventType::WordChanged, None, Some(&name), json!({}))
                            .await?;
                        word_commands::put_word(cx, fixtures::word(yaml, seq)).await?;
                    }
                    Ok(())
                })
            })
            .await
            .unwrap();
    }

    /// Opens a branch of a person in a space.
    pub async fn branch(&self, space: &SpaceRow, author: &Actor) -> BranchSel {
        self.branch_with(space, author, None, "space").await
    }

    pub async fn branch_with(
        &self,
        space: &SpaceRow,
        author: &Actor,
        change_set: Option<Uuid>,
        visibility: &str,
    ) -> BranchSel {
        let mut conn = self.conn().await;
        let row = landscape::space_by_id(&mut conn, space.id)
            .await
            .unwrap()
            .unwrap();
        let id = Uuid::new_v4();
        let branch = BranchRow {
            id,
            space: space.id,
            name: format!("b-{}", &id.simple().to_string()[..8]),
            is_main: false,
            author: Some(author.subject.uuid()),
            acts_for: author.acts_for.map(|s| s.uuid()),
            change_set,
            visibility: visibility.into(),
            state: "open".into(),
            opened_seq: row.last_seq,
            joined_seq: None,
            head_seq: row.last_seq,
            head_at: None,
        };
        state::insert_branch(&mut conn, &branch).await.unwrap();
        BranchSel::Id(BranchId::from_uuid(id))
    }

    /// A change set of an author.
    pub async fn change_set(&self, author: &Actor) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO change_set (id, title, author) VALUES ($1, 'test', $2)")
            .bind(id)
            .bind(author.subject.uuid())
            .execute(&self.pool)
            .await
            .unwrap();
        id
    }

    /// A service with a direct-main policy for the kinds in `lab`.
    pub async fn service(&self, handle: &str, kinds: &[&str]) -> Actor {
        let mut conn = self.conn().await;
        let id = db::subject(&mut conn, SubjectKind::Service, handle, None).await;
        let settings = json!({"direct_main": [{"service": handle, "kinds": kinds}]});
        sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
            .bind(self.lab.id)
            .bind(settings)
            .execute(&mut *conn)
            .await
            .unwrap();
        db::session(id)
    }

    pub async fn agent(&self, acts_for: &Actor) -> Actor {
        let mut conn = self.conn().await;
        let id = db::subject(
            &mut conn,
            SubjectKind::Agent,
            &format!("agent-{}", Uuid::new_v4().simple()),
            Some(acts_for.subject),
        )
        .await;
        let mut actor = db::session(id);
        actor.acts_for = Some(acts_for.subject);
        actor
    }

    pub async fn submit(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        commands: Value,
    ) -> Result<CommandResult> {
        let batch: CommandBatch = serde_json::from_value(json!({"commands": commands})).unwrap();
        self.engine.submit(actor, space, branch, batch).await
    }

    pub async fn dry_run(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        commands: Value,
    ) -> Result<CommandResult> {
        let batch: CommandBatch =
            serde_json::from_value(json!({"commands": commands, "dry_run": true})).unwrap();
        self.engine.submit(actor, space, branch, batch).await
    }

    /// Runs a batch on a branch of `lab` as the person and returns the
    /// things that its events name, in order.
    pub async fn lab_ok(&self, branch: &BranchSel, commands: Value) -> Vec<ThingId> {
        let result = self
            .submit(&self.person, &lab(), branch, commands)
            .await
            .unwrap();
        things(&result)
    }

    /// The values of a record as a branch sees it.
    pub async fn values(&self, space: &SpaceRow, branch: &BranchSel, thing: &ThingId) -> Value {
        let row = self.row(space, branch, thing).await.expect("a record");
        assert!(!row.deleted, "the record is a tombstone");
        row.vals
    }

    pub async fn row(
        &self,
        space: &SpaceRow,
        branch: &BranchSel,
        thing: &ThingId,
    ) -> Option<state::RecordRow> {
        let mut conn = self.conn().await;
        let main = state::main_branch(&mut conn, space.id).await.unwrap().id;
        let id = match branch {
            BranchSel::Main => main,
            BranchSel::Id(id) => id.uuid(),
        };
        state::record_on_branch(&mut conn, space.id, id, main, thing.uuid())
            .await
            .unwrap()
    }

    pub async fn thing_state(&self, thing: &ThingId) -> String {
        let mut conn = self.conn().await;
        state::thing(&mut conn, thing.uuid())
            .await
            .unwrap()
            .unwrap()
            .state
    }

    pub async fn last_seq(&self, space: &SpaceRow) -> i64 {
        let mut conn = self.conn().await;
        landscape::space_by_id(&mut conn, space.id)
            .await
            .unwrap()
            .unwrap()
            .last_seq
    }
}

/// The things of the `record.created` events of a result, in order.
pub fn things(result: &CommandResult) -> Vec<ThingId> {
    result
        .events
        .iter()
        .filter(|e| e.etype == "bembel.record.created")
        .filter_map(|e| e.subject.as_ref()?.parse().ok())
        .collect()
}

/// The code of a problem.
pub fn code(result: Result<impl std::fmt::Debug>) -> String {
    let problem: Problem = result.expect_err("a problem");
    problem.code.as_str().to_owned()
}

pub fn person_id(actor: &Actor) -> SubjectId {
    actor.subject
}
