//! Join properties 6 and 9 of `design/testing#join-properties` as a state
//! machine over real commands: generated histories of records with a
//! reference, life-cycle steps and retires, on main and on branches, with
//! rules that read other records.
//!
//! - Property 9: after each join, the findings of main equal a full rule
//!   run on main.
//! - Property 6: `spaces.rebuild` gives equal state tables after the
//!   history.

use std::collections::BTreeSet;
use std::sync::Arc;

use bembel_core::branch::Branch;
use bembel_core::dto::branches::{ApproveRequest, BranchCreate, JoinRequest, ReviewRequest};
use bembel_core::dto::words::RebuildReport;
use bembel_core::{Actor, BranchSel, CommandBatch, Config, SpaceName, SubjectKind, ThingId};
use bembel_engine::{AllowAll, Engine, PackRegistry};
use bembel_store::MIGRATOR;
use bembel_testkit::{FakeClock, SeededIds, db};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config as RunnerConfig, TestRunner};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const GROUP: &str = "
word: kind
name: lab/group
description: A group of hosts.
fields:
  name: {type: string}
";

const HOST: &str = "
word: kind
name: lab/host
description: A host in a group.
fields:
  name: {type: string}
  cores: {type: integer, min: 1}
  group: {type: ref, target: lab/group}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
";

const SMALL_HOST: &str = "
word: rule
name: lab/small-host
description: A host has less than 4 cores.
on: lab/host
check: '!has(self.host.cores) || self.host.cores < 4'
level: warning
message: 'Host {host.name} is big.'
";

const SMALL_GROUP: &str = "
word: rule
name: lab/small-group
description: The hosts of a group have less than 4 cores.
on: lab/group
check: backrefs(self, 'host.group').all(h, !has(h.host.cores) || h.host.cores < 4)
level: warning
message: 'Group {group.name} has a big host.'
";

const GROUPED: &str = "
word: rule
name: lab/grouped
description: An active host is in a group.
on: lab/host
check: self.state != 'active' || has(self.host.group)
level: info
message: 'Host {host.name} has no group.'
";

/// One step of a history. `main` runs the command on main as a service
/// with a direct-main policy, else on the open branch as a person.
#[derive(Debug, Clone)]
enum Step {
    NewHost {
        main: bool,
        group: Option<u8>,
        cores: Option<u8>,
    },
    NewGroup {
        main: bool,
    },
    Cores {
        main: bool,
        host: u8,
        cores: Option<u8>,
    },
    Group {
        main: bool,
        host: u8,
        group: u8,
    },
    Activate {
        main: bool,
        host: u8,
    },
    Retire {
        main: bool,
        host: u8,
    },
    Join,
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let main = any::<bool>();
    let n = 0u8..6;
    let step = prop_oneof![
        3 => (main, proptest::option::of(n.clone()), proptest::option::of(1u8..7))
            .prop_map(|(main, group, cores)| Step::NewHost { main, group, cores }),
        1 => main.prop_map(|main| Step::NewGroup { main }),
        3 => (main, n.clone(), proptest::option::of(1u8..7))
            .prop_map(|(main, host, cores)| Step::Cores { main, host, cores }),
        2 => (main, n.clone(), n.clone())
            .prop_map(|(main, host, group)| Step::Group { main, host, group }),
        1 => (main, n.clone()).prop_map(|(main, host)| Step::Activate { main, host }),
        1 => (main, n).prop_map(|(main, host)| Step::Retire { main, host }),
        2 => Just(Step::Join),
    ];
    vec(step, 4..24)
}

/// The number of database cases: `PROPTEST_CASES` or 16.
fn db_cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(16, |n| n.min(1000))
}

struct World {
    pool: PgPool,
    engine: Engine,
    person: Actor,
    service: Actor,
    space: SpaceName,
    space_id: i16,
    main: Uuid,
    hosts: Vec<ThingId>,
    groups: Vec<ThingId>,
    branch: Branch,
    opened: u32,
}

impl World {
    async fn new(pool: &PgPool, case: u32) -> Self {
        let name = format!("s{case}");
        let mut conn = pool.acquire().await.unwrap();
        let team = db::team(&mut conn, &format!("team{case}")).await;
        let row = db::space(&mut conn, &name, &team, &[]).await;
        let person = db::session(
            db::subject(&mut conn, SubjectKind::Person, &format!("ada{case}"), None).await,
        );
        let handle = format!("feed{case}");
        let service =
            db::session(db::subject(&mut conn, SubjectKind::Service, &handle, None).await);
        let settings =
            json!({"direct_main": [{"service": handle, "kinds": ["lab/host", "lab/group"]}]});
        sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
            .bind(row.id)
            .bind(settings)
            .execute(&mut *conn)
            .await
            .unwrap();
        let main = bembel_store::state::main_branch(&mut conn, row.id)
            .await
            .unwrap()
            .id;
        let engine = Engine::new(pool.clone(), Config::default(), PackRegistry::default())
            .with_access(Arc::new(AllowAll))
            .with_clock(Arc::new(FakeClock::default()))
            .with_ids(Arc::new(SeededIds::new(u64::from(case) + 11)));
        let space: SpaceName = name.parse().unwrap();
        let words: Vec<Value> = [GROUP, HOST, SMALL_HOST, SMALL_GROUP, GROUPED]
            .iter()
            .map(|yaml| json!({"op": "word.put", "declaration": yaml_value(yaml)}))
            .collect();
        // The words come to main through a branch and its join.
        let branch = create_branch(&engine, &person, &space, "words").await;
        let batch: CommandBatch = serde_json::from_value(json!({"commands": words})).unwrap();
        engine
            .submit(&person, &space, &BranchSel::Id(branch.id), batch)
            .await
            .unwrap();
        let mut world = Self {
            pool: pool.clone(),
            engine,
            person,
            service,
            space,
            space_id: row.id,
            main,
            hosts: Vec::new(),
            groups: Vec::new(),
            branch,
            opened: 0,
        };
        world.join().await;
        world
    }

    fn on(&self, main: bool) -> (&Actor, BranchSel) {
        if main {
            (&self.service, BranchSel::Main)
        } else {
            (&self.person, BranchSel::Id(self.branch.id))
        }
    }

    /// Runs one command. A refused command changes nothing, so the
    /// history goes on.
    async fn run(&self, main: bool, command: Value) -> Option<ThingId> {
        let (actor, on) = self.on(main);
        let batch: CommandBatch = serde_json::from_value(json!({"commands": [command]})).unwrap();
        let result = self
            .engine
            .submit(actor, &self.space, &on, batch)
            .await
            .ok()?;
        result
            .events
            .iter()
            .filter(|e| e.etype == "bembel.record.created")
            .find_map(|e| e.subject.as_ref()?.parse().ok())
    }

    fn pick(list: &[ThingId], n: u8) -> Option<ThingId> {
        (!list.is_empty()).then(|| list[usize::from(n) % list.len()].clone())
    }

    async fn step(&mut self, step: Step) {
        match step {
            Step::NewHost { main, group, cores } => {
                let mut set = json!({"lab/host.name": format!("h{}", self.hosts.len())});
                if let Some(cores) = cores {
                    set["lab/host.cores"] = json!(cores);
                }
                if let Some(group) = group.and_then(|g| Self::pick(&self.groups, g)) {
                    set["lab/host.group"] = json!(group.to_string());
                }
                let command = json!({"op": "record.create", "kind": "lab/host", "set": set});
                if let Some(id) = self.run(main, command).await {
                    self.hosts.push(id);
                }
            }
            Step::NewGroup { main } => {
                let set = json!({"lab/group.name": format!("g{}", self.groups.len())});
                let command = json!({"op": "record.create", "kind": "lab/group", "set": set});
                if let Some(id) = self.run(main, command).await {
                    self.groups.push(id);
                }
            }
            Step::Cores { main, host, cores } => {
                let Some(host) = Self::pick(&self.hosts, host) else {
                    return;
                };
                let command = match cores {
                    Some(cores) => json!({"op": "record.update", "thing": host.to_string(),
                                          "set": {"lab/host.cores": cores}}),
                    None => json!({"op": "record.update", "thing": host.to_string(),
                                   "unset": ["lab/host.cores"]}),
                };
                self.run(main, command).await;
            }
            Step::Group { main, host, group } => {
                let (Some(host), Some(group)) = (
                    Self::pick(&self.hosts, host),
                    Self::pick(&self.groups, group),
                ) else {
                    return;
                };
                let command = json!({"op": "record.update", "thing": host.to_string(),
                                     "set": {"lab/host.group": group.to_string()}});
                self.run(main, command).await;
            }
            Step::Activate { main, host } => {
                let Some(host) = Self::pick(&self.hosts, host) else {
                    return;
                };
                let command =
                    json!({"op": "record.set-state", "thing": host.to_string(), "state": "active"});
                self.run(main, command).await;
            }
            Step::Retire { main, host } => {
                let Some(host) = Self::pick(&self.hosts, host) else {
                    return;
                };
                let command = json!({"op": "record.retire", "thing": host.to_string()});
                self.run(main, command).await;
            }
            Step::Join => self.join().await,
        }
    }

    /// Joins the open branch when its forecast is clean, else closes it.
    /// Then a new branch opens.
    async fn join(&mut self) {
        let sel = BranchSel::Id(self.branch.id);
        let (engine, person, space) = (&self.engine, &self.person, &self.space);
        engine
            .request_review(person, space, &sel, ReviewRequest::default())
            .await
            .unwrap();
        let forecast = engine.forecast(person, space, &sel).await.unwrap();
        if forecast.is_clean() {
            let accept = forecast
                .result
                .findings
                .new
                .iter()
                .filter(|f| f.level == bembel_core::record::Level::Warning)
                .map(|f| f.key())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            engine
                .approve(
                    person,
                    space,
                    &sel,
                    ApproveRequest {
                        forecast_hash: forecast.hash.clone(),
                        accept,
                        note: None,
                    },
                )
                .await
                .unwrap();
            engine
                .join(
                    person,
                    space,
                    &sel,
                    JoinRequest {
                        forecast_hash: forecast.hash,
                    },
                )
                .await
                .unwrap();
            self.check_findings().await;
        } else {
            engine
                .branch_close(person, space, &sel, Default::default())
                .await
                .unwrap();
        }
        self.opened += 1;
        self.branch = create_branch(
            &self.engine,
            &self.person,
            &self.space,
            &format!("b{}", self.opened),
        )
        .await;
    }

    async fn findings_of_main(&self) -> Vec<(Uuid, String, String, String)> {
        sqlx::query_as(
            "SELECT thing, rule, level, message FROM finding \
             WHERE space = $1 AND branch = $2 ORDER BY thing, rule",
        )
        .bind(self.space_id)
        .bind(self.main)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// Property 9: the findings of main equal a full rule run on main.
    async fn check_findings(&self) {
        let before = self.findings_of_main().await;
        let delta = self
            .engine
            .rules_full_run(&self.person, &self.space)
            .await
            .unwrap();
        let after = self.findings_of_main().await;
        assert_eq!(before, after, "a full run changes the findings: {delta:?}");
    }

    async fn rebuild(&self) -> RebuildReport {
        self.engine.space_rebuild(&self.space).await.unwrap()
    }
}

fn yaml_value(yaml: &str) -> Value {
    bembel_core::yaml::from_str(yaml).unwrap()
}

async fn create_branch(engine: &Engine, person: &Actor, space: &SpaceName, name: &str) -> Branch {
    engine
        .branch_create(
            person,
            space,
            BranchCreate {
                name: name.into(),
                visibility: None,
                change_set: None,
            },
        )
        .await
        .unwrap()
}

async fn run_history(pool: &PgPool, case: u32, steps: Vec<Step>) {
    let mut world = World::new(pool, case).await;
    for step in steps {
        world.step(step).await;
    }
    world.join().await;
    // Property 6: the replay of the log equals the state tables.
    let report = world.rebuild().await;
    assert!(report.equal, "{report:#?}");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn joins_keep_findings_and_the_log_rebuilds_the_state(pool: PgPool) {
    let mut runner = TestRunner::new(RunnerConfig::default());
    let strategy = steps();
    for case in 0..db_cases() {
        let steps = strategy.new_tree(&mut runner).unwrap().current();
        let shown = format!("{steps:?}");
        let run = run_history(&pool, case, steps);
        if let Err(panic) =
            futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(run)).await
        {
            eprintln!("failing history: {shown}");
            std::panic::resume_unwind(panic);
        }
    }
}

/// A fixed history with each step type on main and on a branch.
#[sqlx::test(migrator = "MIGRATOR")]
async fn a_fixed_history_keeps_findings_and_rebuilds(pool: PgPool) {
    use Step::*;
    let steps = vec![
        NewGroup { main: true },
        NewHost {
            main: true,
            group: Some(0),
            cores: Some(2),
        },
        NewHost {
            main: false,
            group: Some(0),
            cores: Some(6),
        },
        Cores {
            main: true,
            host: 0,
            cores: Some(5),
        },
        Join,
        Activate {
            main: false,
            host: 1,
        },
        Cores {
            main: false,
            host: 0,
            cores: None,
        },
        NewGroup { main: false },
        Join,
        Group {
            main: false,
            host: 1,
            group: 1,
        },
        Retire {
            main: true,
            host: 0,
        },
        Join,
    ];
    let mut world = World::new(&pool, 900).await;
    for step in steps {
        world.step(step).await;
    }
    assert_eq!(world.hosts.len(), 2);
    assert!(!world.findings_of_main().await.is_empty());
    let report = world.rebuild().await;
    assert!(report.equal, "{report:#?}");
    assert_eq!(report.words, 5);
    // A changed state table is a difference.
    sqlx::query("UPDATE record SET sketch = NOT sketch WHERE space = $1 AND branch = $2")
        .bind(world.space_id)
        .bind(world.main)
        .execute(&pool)
        .await
        .unwrap();
    let report = world.rebuild().await;
    assert!(!report.equal);
    assert!(report.differences.iter().all(|d| d.column == "sketch"));
    assert_eq!(report.difference_count, report.records);
}
