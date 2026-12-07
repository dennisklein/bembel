//! The impact set of a rule run: a change of a record that a `from`
//! field reads, and a change of the `on` of a rule.

use std::sync::Arc;

use bembel_core::SubjectKind;
use bembel_core::event::EventType;
use bembel_core::id::ThingId;
use bembel_core::word::Word;
use bembel_core::{Actor, BranchSel, CommandBatch, CommandResult, Config, Result, SpaceName};
use bembel_engine::rules_run::{self, Impact};
use bembel_engine::{AllowAll, Engine, PackRegistry, word_commands};
use bembel_store::MIGRATOR;
use bembel_testkit::fixtures::{self, GROUP, HOST, ROLE};
use bembel_testkit::{FakeClock, SeededIds, db};
use serde_json::{Value, json};
use sqlx::PgPool;

const VM_TYPE: &str = "
word: kind
name: config/vm-type
description: A size of virtual machines.
fields:
  name: {type: string}
  cores: {type: integer}
";

const VM: &str = "
word: kind
name: config/vm
description: A virtual machine. It takes its cores from its type.
fields:
  name: {type: string}
  type: {type: ref, target: config/vm-type}
  cores: {type: integer, from: type}
";

const SMALL_VM: &str = "
word: rule
name: config/small-vm
description: A virtual machine is small.
on: config/vm
check: self.vm.cores <= 8
level: warning
message: 'The machine {vm.name} has too many cores.'
";

/// The rule of the hosts, before and after a change of its `on`.
const NEEDS_ROLE: &str = "
word: rule
name: config/needs-role
description: A host has a role.
on: config/host
check: has(self.host.role)
level: warning
message: 'Host {host.fqdn} has no role.'
";

const NEEDS_ROLE_ON_GROUP: &str = "
word: rule
name: config/needs-role
description: A group has a name.
on: config/group
check: has(self.group.name)
level: warning
message: 'A group has no name.'
";

struct World {
    engine: Engine,
    actor: Actor,
    /// A service that writes on main.
    service: Actor,
    space: SpaceName,
    pool: PgPool,
}

/// A space `cfg` with the CEL rule engine, the words of a test and a
/// service that writes the kinds on main.
async fn world(pool: PgPool, words: &[&str], kinds: &[&str]) -> World {
    let mut conn = pool.acquire().await.unwrap();
    bembel_store::partitions::ensure(&mut conn).await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let space_row = db::space(&mut conn, "cfg", &team, &[]).await;
    let actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let service = db::session(db::subject(&mut conn, SubjectKind::Service, "feed", None).await);
    sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
        .bind(space_row.id)
        .bind(json!({"direct_main": [{"service": "feed", "kinds": kinds}]}))
        .execute(&mut *conn)
        .await
        .unwrap();
    let engine = Engine::new(pool.clone(), Config::default(), PackRegistry::default())
        .with_access(Arc::new(AllowAll))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(9)));
    let space: SpaceName = "cfg".parse().unwrap();
    let yamls: Vec<String> = words.iter().map(|y| (*y).to_owned()).collect();
    engine
        .write(&actor, &space, &BranchSel::Main, false, |cx| {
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
    World {
        engine,
        actor,
        service,
        space,
        pool,
    }
}

impl World {
    /// Runs commands on main.
    async fn submit(&self, commands: Value) -> Result<CommandResult> {
        let batch: CommandBatch = serde_json::from_value(json!({"commands": commands})).unwrap();
        self.engine
            .submit(&self.service, &self.space, &BranchSel::Main, batch)
            .await
    }

    /// The things that the events of a result name, in order.
    async fn created(&self, commands: Value) -> Vec<ThingId> {
        let result = self.submit(commands).await.unwrap();
        result
            .events
            .iter()
            .filter_map(|e| e.subject.as_deref().and_then(|s| s.parse().ok()))
            .collect()
    }

    async fn findings_of(&self, thing: &ThingId) -> Vec<String> {
        sqlx::query_scalar("SELECT rule FROM finding WHERE thing = $1 ORDER BY rule")
            .bind(thing.uuid())
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }
}

/// A word at revision 2, for a change of a declaration.
fn next(yaml: &str, seq: i64) -> Word {
    Word {
        revision: 2,
        ..fixtures::word(yaml, seq)
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_change_of_a_from_source_reruns_the_rules_of_the_records(pool: PgPool) {
    let w = world(
        pool,
        &[VM_TYPE, VM, SMALL_VM],
        &["config/vm-type", "config/vm"],
    )
    .await;
    let things = w
        .created(json!([
            {"op": "record.create", "kind": "config/vm-type",
             "set": {"config/vm-type.name": "small", "config/vm-type.cores": 4}},
            {"op": "record.create", "kind": "config/vm",
             "set": {"config/vm.name": "vm-1", "config/vm.type": "$0"}},
        ]))
        .await;
    let (vm_type, vm) = (things[0].clone(), things[1].clone());
    assert!(w.findings_of(&vm).await.is_empty());

    // The machine reads the cores of its type: the change of the type
    // gives the machine a finding.
    let result = w
        .submit(json!([
            {"op": "record.update", "thing": vm_type.to_string(),
             "set": {"config/vm-type.cores": 32}},
        ]))
        .await
        .unwrap();
    let added: Vec<(String, String)> = result
        .findings
        .added
        .iter()
        .map(|f| (f.thing.to_string(), f.rule.clone()))
        .collect();
    assert_eq!(
        added,
        [(vm.to_string(), "config/small-vm@1".to_owned())],
        "{:?}",
        result.findings
    );
    assert_eq!(w.findings_of(&vm).await, ["config/small-vm@1".to_owned()]);

    // The type is small again: the finding of the machine clears.
    let result = w
        .submit(json!([
            {"op": "record.update", "thing": vm_type.to_string(),
             "set": {"config/vm-type.cores": 2}},
        ]))
        .await
        .unwrap();
    assert_eq!(result.findings.cleared.len(), 1, "{:?}", result.findings);
    assert!(w.findings_of(&vm).await.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_change_of_the_on_of_a_rule_clears_its_findings(pool: PgPool) {
    let w = world(
        pool,
        &[HOST, GROUP, ROLE, NEEDS_ROLE],
        &["config/host", "config/group"],
    )
    .await;
    let things = w
        .created(json!([
            {"op": "record.create", "kind": "config/host",
             "set": {"config/host.fqdn": "a.example.org"}},
            {"op": "record.create", "kind": "config/group",
             "set": {"config/group.name": "gpu"}},
        ]))
        .await;
    let host = things[0].clone();
    assert_eq!(
        w.findings_of(&host).await,
        ["config/needs-role@1".to_owned()]
    );

    // The rule runs for another kind now: the findings of the hosts go.
    let delta = w
        .engine
        .write(&w.actor, &w.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let seq = cx
                    .emit(EventType::WordChanged, None, None, json!({}))
                    .await?;
                word_commands::put_word(cx, next(NEEDS_ROLE_ON_GROUP, seq)).await?;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert_eq!(delta.cleared.len(), 1, "{delta:?}");
    assert_eq!(delta.cleared[0].thing, host);
    assert_eq!(delta.cleared[0].rule, "config/needs-role@1");
    assert!(w.findings_of(&host).await.is_empty());
}
