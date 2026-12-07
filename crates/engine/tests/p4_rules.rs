//! Rule runs, findings, profiles and tasks against the database.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bembel_core::dto::rules::{FindingsQuery, TaskClose, TasksQuery};
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, CommandId, ThingId, Ulid, WordName};
use bembel_core::record::{Finding, Level, TaskState};
use bembel_core::word::Word;
use bembel_core::{Actor, BranchSel, Code, Config, Context, SpaceName, SubjectKind};
use bembel_engine::pack::{Pack, RecordChange, RecordState};
use bembel_engine::rules_run::{self, Impact};
use bembel_engine::tasks::{self, NewTask};
use bembel_engine::{AllowAll, Engine, PackRegistry, WriteCx, project, word_commands};
use bembel_store::state::{self, BranchRow, RecordRow};
use bembel_store::{MIGRATOR, landscape::TeamRow};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const NEEDS_ROLE: &str = "
word: rule
name: config/needs-role
description: A host has a role.
on: config/host
check: has(self.host.role)
level: stop
message: 'Host {host.fqdn} has no role.'
";

const SMALL_HOSTS: &str = "
word: rule
name: config/small-hosts
description: The hosts of a group are small.
on: config/group
check: backrefs(self, 'host.group').all(h, !has(h.host.cores) || h.host.cores < 64)
level: warning
message: 'Group {group.name} has a big host.'
";

const READY: &str = "
word: profile
name: config/ready
description: A host that is ready.
applies_to: [config/host]
requires: [config/host.role, config/host.cores]
rules: [config/needs-role]
";

const READY_HOSTS: &str = "
word: rule
name: config/ready-hosts
description: The hosts of a group are ready.
on: config/group
check: backrefs(self, 'host.group').all(h, passes(h, 'config/ready'))
level: info
message: 'Group {group.name} has a host that is not ready.'
";

fn engine(pool: PgPool, config: Config, packs: PackRegistry) -> Engine {
    Engine::new(pool, config, packs)
        .with_access(Arc::new(AllowAll))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(7)))
}

struct Setup {
    engine: Engine,
    actor: Actor,
    space: SpaceName,
    space_id: i16,
    team: TeamRow,
}

async fn setup(pool: PgPool, config: Config, extra: &[&str]) -> Setup {
    setup_with(pool, config, extra, Vec::new()).await
}

async fn setup_with(
    pool: PgPool,
    config: Config,
    extra: &[&str],
    packs: Vec<Arc<dyn Pack>>,
) -> Setup {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "infra").await;
    let names: Vec<&str> = packs.iter().map(|p| p.name()).collect();
    let space = db::space(&mut conn, "cfg", &team, &names).await;
    let actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let engine = engine(pool.clone(), config, PackRegistry::new(packs));
    let name: SpaceName = "cfg".parse().unwrap();
    let mut words = fixtures::config_words();
    words.extend(extra.iter().map(|yaml| fixtures::word(yaml, 1)));
    engine
        .write(&actor, &name, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                for word in words.clone() {
                    word_commands::put_word(cx, word).await?;
                }
                Ok(())
            })
        })
        .await
        .unwrap();
    Setup {
        engine,
        actor,
        space: name,
        space_id: space.id,
        team,
    }
}

fn kind(cx: &WriteCx<'_>, name: &str) -> Word {
    cx.words
        .get(&name.parse::<WordName>().unwrap())
        .unwrap()
        .clone()
}

/// Creates or changes a record on the branch of the transaction.
async fn put(
    cx: &mut WriteCx<'_>,
    kind_name: &str,
    id: Option<&ThingId>,
    values: Value,
) -> ThingId {
    let kind = kind(cx, kind_name);
    let id = match id {
        Some(id) => id.clone(),
        None => cx
            .engine
            .thing_id(&cx.space_name, &kind.name, cx.engine.ids.ulid())
            .unwrap(),
    };
    let etype = if cx.touched.contains(&id.ulid) {
        EventType::RecordUpdated
    } else {
        EventType::RecordCreated
    };
    let seq = cx.emit(etype, Some(&id), None, json!({})).await.unwrap();
    if state::thing(cx.conn, id.uuid()).await.unwrap().is_none() {
        state::insert_thing(
            cx.conn,
            &state::ThingRow {
                ulid: id.uuid(),
                id_text: id.to_string(),
                home_space: cx.space.id,
                kind: kind.name.to_string(),
                state: "active".into(),
                branch: None,
                merged_into: None,
            },
        )
        .await
        .unwrap();
    }
    let after = RecordState {
        values: serde_json::from_value(values).unwrap(),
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
        lc_state: None,
        deleted: false,
        base: None,
        base_seq: None,
        seq,
    };
    let change = RecordChange {
        id: &id,
        kind: &kind,
        before: None,
        after: Some(&after),
    };
    project::put_record(cx, &change, &row).await.unwrap();
    id
}

async fn finding_rows(pool: &PgPool, thing: &ThingId) -> Vec<(String, String)> {
    sqlx::query_as("SELECT rule, level FROM finding WHERE thing = $1 ORDER BY rule")
        .bind(thing.uuid())
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_failing_stop_rule_gives_a_finding_in_the_delta(pool: PgPool) {
    let s = setup(pool.clone(), Config::default(), &[NEEDS_ROLE]).await;
    let (host, delta) = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let host = put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org"}),
                )
                .await;
                let good = put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "b.example.org", "config/host.role": "compute"}),
                )
                .await;
                let delta = rules_run::run(cx, &Impact::of(cx)).await?;
                assert!(delta.added.iter().all(|f| f.thing != good));
                Ok((host, delta))
            })
        })
        .await
        .unwrap();
    assert_eq!(delta.added.len(), 1, "{delta:?}");
    let finding = &delta.added[0];
    assert_eq!(finding.thing, host);
    assert_eq!(finding.rule, "config/needs-role@1");
    assert_eq!(finding.level, Level::Stop);
    assert_eq!(finding.message, "Host a.example.org has no role.");
    assert!(finding.first_seq > 0);
    let problem = rules_run::stop_problem(&delta).unwrap();
    assert!(problem.is(Code::RuleStop));
    assert_eq!(
        finding_rows(&pool, &host).await,
        [("config/needs-role@1".to_owned(), "stop".to_owned())]
    );

    // An unchanged finding is not in the next delta.
    let again = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put(
                    cx,
                    "config/host",
                    Some(&host),
                    json!({"config/host.fqdn": "c.example.org"}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert!(
        again.added.is_empty() && again.cleared.is_empty(),
        "{again:?}"
    );
    let page = s
        .engine
        .findings_list(&s.actor, &s.space, &FindingsQuery::default())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].message, "Host c.example.org has no role.");
    assert_eq!(page.items[0].first_seq, finding.first_seq);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_impact_set_holds_the_records_that_read_a_change(pool: PgPool) {
    let s = setup(pool.clone(), Config::default(), &[SMALL_HOSTS]).await;
    let (group, host) = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let group = put(
                    cx,
                    "config/group",
                    None,
                    json!({"config/group.name": "gpu"}),
                )
                .await;
                let host = put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org", "config/host.cores": 8,
                       "config/host.group": group.to_string()}),
                )
                .await;
                let delta = rules_run::run(cx, &Impact::of(cx)).await?;
                assert!(delta.added.is_empty(), "{delta:?}");
                Ok((group, host))
            })
        })
        .await
        .unwrap();

    // Only the host changes; the group reads it through backrefs().
    let delta = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put(
                    cx,
                    "config/host",
                    Some(&host),
                    json!({"config/host.fqdn": "a.example.org", "config/host.cores": 128,
                       "config/host.group": group.to_string()}),
                )
                .await;
                assert_eq!(cx.touched.len(), 1);
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert_eq!(delta.added.len(), 1, "{delta:?}");
    assert_eq!(delta.added[0].thing, group);
    assert_eq!(delta.added[0].rule, "config/small-hosts@1");
    assert_eq!(delta.added[0].level, Level::Warning);
    assert_eq!(delta.added[0].message, "Group gpu has a big host.");

    // The host leaves the group: the state before the change still names
    // the group, so the finding clears and leaves the table.
    let other = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let other = put(
                    cx,
                    "config/group",
                    None,
                    json!({"config/group.name": "cpu"}),
                )
                .await;
                Ok(other)
            })
        })
        .await
        .unwrap();
    let delta = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put(
                    cx,
                    "config/host",
                    Some(&host),
                    json!({"config/host.fqdn": "a.example.org", "config/host.cores": 4,
                       "config/host.group": other.to_string()}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert!(delta.added.is_empty(), "{delta:?}");
    assert_eq!(delta.cleared.len(), 1);
    assert_eq!(delta.cleared[0].thing, group);
    assert!(finding_rows(&pool, &group).await.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_cleared_finding_leaves_the_table(pool: PgPool) {
    let s = setup(pool.clone(), Config::default(), &[NEEDS_ROLE]).await;
    let host = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let host = put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org"}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await?;
                Ok(host)
            })
        })
        .await
        .unwrap();
    assert_eq!(finding_rows(&pool, &host).await.len(), 1);
    let delta = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put(
                    cx,
                    "config/host",
                    Some(&host),
                    json!({"config/host.fqdn": "a.example.org", "config/host.role": "login"}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert!(delta.added.is_empty());
    assert_eq!(delta.cleared.len(), 1);
    assert_eq!(delta.cleared[0].rule, "config/needs-role@1");
    assert!(finding_rows(&pool, &host).await.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_profile_gap_of_a_fixture_record(pool: PgPool) {
    let s = setup(
        pool.clone(),
        Config::default(),
        &[NEEDS_ROLE, READY, READY_HOSTS],
    )
    .await;
    let (bare, ready, group) = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| Box::pin(async {
            let group = put(cx, "config/group", None, json!({"config/group.name": "gpu"})).await;
            let bare = put(
                cx,
                "config/host",
                None,
                json!({"config/host.fqdn": "a.example.org", "config/host.group": group.to_string()}),
            )
            .await;
            let ready = put(
                cx,
                "config/host",
                None,
                json!({"config/host.fqdn": "b.example.org", "config/host.role": "compute",
                       "config/host.cores": 16}),
            )
            .await;
            let delta = rules_run::run(cx, &Impact::of(cx)).await?;
            // passes() reads the profile of the bare host.
            assert!(
                delta
                    .added
                    .iter()
                    .any(|f| f.thing == group && f.rule == "config/ready-hosts@1"),
                "{delta:?}"
            );
            let gap = bembel_engine::profiles::gap(cx, &ready, &"config/ready".parse().unwrap()).await?;
            assert!(gap.passes);
            Ok((bare, ready, group))
        }))
        .await
        .unwrap();
    let profile = "config/ready".parse().unwrap();
    let gap = s
        .engine
        .profile_gap(&s.actor, &s.space, &bare, &profile, Context::Main)
        .await
        .unwrap();
    assert!(!gap.passes);
    let missing: Vec<String> = gap.missing.iter().map(ToString::to_string).collect();
    assert_eq!(missing, ["config/host.role", "config/host.cores"]);
    assert_eq!(gap.failing.len(), 1);
    assert_eq!(gap.failing[0].rule.to_string(), "config/needs-role");
    assert_eq!(gap.failing[0].message, "Host a.example.org has no role.");
    let gap = s
        .engine
        .profile_gap(&s.actor, &s.space, &ready, &profile, Context::Main)
        .await
        .unwrap();
    assert!(gap.passes, "{gap:?}");
    let unknown = s
        .engine
        .profile_gap(
            &s.actor,
            &s.space,
            &ready,
            &"config/nothing".parse().unwrap(),
            Context::Main,
        )
        .await
        .unwrap_err();
    assert!(unknown.is(Code::WordUnknown));
    let missing_thing = s
        .engine
        .profile_gap(&s.actor, &s.space, &group, &profile, Context::Main)
        .await
        .unwrap();
    // The profile applies to hosts; a group has no required host fields.
    assert!(!missing_thing.passes);
}

async fn branch(pool: &PgPool, space: i16) -> BranchId {
    let id = Uuid::new_v4();
    state::insert_branch(
        &mut pool.acquire().await.unwrap(),
        &BranchRow {
            id,
            space,
            name: "work".into(),
            is_main: false,
            author: None,
            acts_for: None,
            change_set: None,
            visibility: "space".into(),
            state: "open".into(),
            opened_seq: 0,
            joined_seq: None,
            head_seq: 0,
            head_at: None,
        },
    )
    .await
    .unwrap();
    BranchId::from_uuid(id)
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_branch_sees_its_own_findings_and_a_new_rule_acts_at_warning(pool: PgPool) {
    let s = setup(pool.clone(), Config::default(), &[]).await;
    let host = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                Ok(put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org"}),
                )
                .await)
            })
        })
        .await
        .unwrap();
    let work = branch(&pool, s.space_id).await;
    let on_branch = BranchSel::Id(work);
    let delta = s
        .engine
        .write(&s.actor, &s.space, &on_branch, false, |cx| {
            Box::pin(async {
                word_commands::put_word(cx, fixtures::word(NEEDS_ROLE, cx.lock.head() + 1)).await?;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert_eq!(delta.added.len(), 1, "{delta:?}");
    assert_eq!(delta.added[0].thing, host);
    // The rule is new on the branch: it acts at warning there.
    assert_eq!(delta.added[0].level, Level::Warning);

    let query = |branch: BranchSel| FindingsQuery {
        branch: Some(branch),
        ..FindingsQuery::default()
    };
    let seen = s
        .engine
        .findings_list(&s.actor, &s.space, &query(on_branch))
        .await
        .unwrap();
    assert_eq!(seen.items.len(), 1);
    let main = s
        .engine
        .findings_list(&s.actor, &s.space, &query(BranchSel::Main))
        .await
        .unwrap();
    assert!(main.items.is_empty());

    // A level filter and pages.
    let stops = s
        .engine
        .findings_list(
            &s.actor,
            &s.space,
            &FindingsQuery {
                branch: Some(on_branch),
                level: Some(Level::Stop),
                ..FindingsQuery::default()
            },
        )
        .await
        .unwrap();
    assert!(stops.items.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn findings_list_pages(pool: PgPool) {
    let s = setup(pool.clone(), Config::default(), &[NEEDS_ROLE]).await;
    s.engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                for n in 0..3 {
                    put(
                        cx,
                        "config/host",
                        None,
                        json!({"config/host.fqdn": format!("h{n}.example.org")}),
                    )
                    .await;
                }
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    let mut query = FindingsQuery {
        page_size: Some(2),
        ..FindingsQuery::default()
    };
    let first = s
        .engine
        .findings_list(&s.actor, &s.space, &query)
        .await
        .unwrap();
    assert_eq!(first.items.len(), 2);
    query.page_token = first.next_page_token.clone();
    let second = s
        .engine
        .findings_list(&s.actor, &s.space, &query)
        .await
        .unwrap();
    assert_eq!(second.items.len(), 1);
    assert!(second.next_page_token.is_none());
    assert!(!first.items.contains(&second.items[0]));
    query.level = Some(Level::Stop);
    assert_eq!(
        s.engine
            .findings_list(&s.actor, &s.space, &query)
            .await
            .unwrap_err()
            .status,
        400
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn time_limits_of_commands_and_joins(pool: PgPool) {
    let mut config = Config::default();
    config.rules.command_timeout = Duration::ZERO;
    config.join.rules_timeout = Duration::ZERO;
    let s = setup(pool.clone(), config, &[NEEDS_ROLE]).await;
    // A command: the records that the run did not check get
    // rule.cost-exceeded.
    let delta = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                cx.command = Some(CommandId(Ulid::from_parts(1, 2)));
                put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org"}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert_eq!(delta.added.len(), 1);
    assert_eq!(delta.added[0].rule, "rule.cost-exceeded");
    assert_eq!(delta.added[0].level, Level::Warning);
    // A join fails and names the records.
    let failed = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "b.example.org"}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap_err();
    assert!(failed.is(Code::JoinRulesTimeout));
    assert_eq!(failed.extra["things"].as_array().unwrap().len(), 1);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_evaluation_error_gives_rule_error(pool: PgPool) {
    const BAD: &str = "
word: rule
name: config/bad
description: Reads a field that is absent.
on: config/host
check: self.host.cores > 1
level: stop
message: 'Bad.'
";
    let s = setup(pool.clone(), Config::default(), &[BAD]).await;
    let delta = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org"}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await
            })
        })
        .await
        .unwrap();
    assert_eq!(delta.added.len(), 1);
    assert_eq!(delta.added[0].rule, "rule.error");
    assert_eq!(delta.added[0].level, Level::Warning);
    assert!(delta.added[0].message.starts_with("config/bad@1: "));
    assert!(rules_run::stop_problem(&delta).is_none());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_full_run_checks_all_records(pool: PgPool) {
    let s = setup(pool.clone(), Config::default(), &[]).await;
    s.engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org"}),
                )
                .await;
                put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "b.example.org"}),
                )
                .await;
                Ok(())
            })
        })
        .await
        .unwrap();
    // The rule comes later, with no run.
    s.engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async { word_commands::put_word(cx, fixtures::word(NEEDS_ROLE, 1)).await })
        })
        .await
        .unwrap();
    assert_eq!(
        s.engine.rules_due().await.unwrap(),
        std::slice::from_ref(&s.space)
    );
    let system = Actor::system(Ulid::nil(), "rules.full_run");
    let delta = s.engine.rules_full_run(&system, &s.space).await.unwrap();
    assert_eq!(delta.added.len(), 2);
    assert!(s.engine.rules_due().await.unwrap().is_empty());
}

/// A pack that gives one finding for a thing that it names.
#[derive(Default)]
struct Probe {
    target: Mutex<Option<ThingId>>,
}

#[async_trait::async_trait]
impl Pack for Probe {
    fn name(&self) -> &'static str {
        "probe"
    }

    fn team(&self) -> &'static str {
        "infra"
    }

    async fn findings(
        &self,
        _cx: &mut WriteCx<'_>,
        things: &[Ulid],
    ) -> bembel_core::Result<Vec<Finding>> {
        let target = self.target.lock().unwrap().clone();
        Ok(target
            .filter(|_| !things.is_empty())
            .map(|thing| Finding {
                thing,
                rule: "probe.full".into(),
                level: Level::Warning,
                message: "The group is full.".into(),
                first_seq: 0,
            })
            .into_iter()
            .collect())
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_pack_finding_of_an_unchecked_thing_stays_until_the_full_run(pool: PgPool) {
    let probe = Arc::new(Probe::default());
    let s = setup_with(pool.clone(), Config::default(), &[], vec![probe.clone()]).await;
    let (group, host) = s
        .engine
        .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let group = put(
                    cx,
                    "config/group",
                    None,
                    json!({"config/group.name": "gpu"}),
                )
                .await;
                let host = put(
                    cx,
                    "config/host",
                    None,
                    json!({"config/host.fqdn": "a.example.org"}),
                )
                .await;
                rules_run::run(cx, &Impact::of(cx)).await?;
                Ok((group, host))
            })
        })
        .await
        .unwrap();
    let change_host = async |engine: &Engine| {
        engine
            .write(&s.actor, &s.space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    put(
                        cx,
                        "config/host",
                        Some(&host),
                        json!({"config/host.fqdn": "b.example.org"}),
                    )
                    .await;
                    let impact = Impact::of(cx);
                    rules_run::run(cx, &impact).await
                })
            })
            .await
            .unwrap()
    };

    // Only the host is in the run; the pack names the group.
    *probe.target.lock().unwrap() = Some(group.clone());
    let delta = change_host(&s.engine).await;
    assert_eq!(delta.added.len(), 1, "{delta:?}");
    assert_eq!(delta.added[0].thing, group);
    assert_eq!(
        finding_rows(&pool, &group).await,
        [("probe.full".to_owned(), "warning".to_owned())]
    );

    // A run that does not check the group keeps its finding.
    *probe.target.lock().unwrap() = None;
    let delta = change_host(&s.engine).await;
    assert!(
        delta.added.is_empty() && delta.cleared.is_empty(),
        "{delta:?}"
    );
    assert_eq!(finding_rows(&pool, &group).await.len(), 1);

    // The full run checks the group and clears it.
    let system = Actor::system(Ulid::nil(), "rules.full_run");
    let delta = s.engine.rules_full_run(&system, &s.space).await.unwrap();
    assert_eq!(delta.cleared.len(), 1, "{delta:?}");
    assert!(finding_rows(&pool, &group).await.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn tasks_open_list_and_close(pool: PgPool) {
    let s = setup(pool.clone(), Config::default(), &[]).await;
    let mut conn = pool.acquire().await.unwrap();
    let task = NewTask {
        space: s.space_id,
        thing: None,
        cause: "drift",
        owner_team: s.team.id,
        title: "The kernel drifts.",
        dedupe: "drift:a",
        due: None,
    };
    let ids = SeededIds::new(3);
    let id = tasks::open(&mut conn, &ids, &task).await.unwrap().unwrap();
    assert_eq!(tasks::open(&mut conn, &ids, &task).await.unwrap(), None);
    let other = NewTask {
        dedupe: "drift:b",
        ..task
    };
    tasks::open(&mut conn, &ids, &other).await.unwrap().unwrap();

    let open = TasksQuery {
        state: Some(TaskState::Open),
        team: Some("infra".into()),
        page_size: Some(1),
        page_token: None,
    };
    let page = s
        .engine
        .tasks_list(&s.actor, &s.space, &open)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].owner_team, "infra");
    let next = TasksQuery {
        page_token: page.next_page_token.clone(),
        ..open.clone()
    };
    let page2 = s
        .engine
        .tasks_list(&s.actor, &s.space, &next)
        .await
        .unwrap();
    assert_eq!(page2.items.len(), 1);
    assert!(page2.next_page_token.is_none());

    let done = TaskClose {
        state: TaskState::Done,
        note: Some("patched".into()),
    };
    let closed = s
        .engine
        .task_close(&s.actor, &s.space, &id, &done)
        .await
        .unwrap();
    assert_eq!(closed.state, TaskState::Done);
    let events: Vec<String> =
        sqlx::query_scalar("SELECT type FROM event WHERE space = $1 ORDER BY seq DESC LIMIT 1")
            .bind(s.space_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events, ["task.closed"]);
    let again = s
        .engine
        .task_close(&s.actor, &s.space, &id, &done)
        .await
        .unwrap_err();
    assert_eq!(again.status, 410);
    // A closed task frees its dedupe value.
    assert!(tasks::open(&mut conn, &ids, &task).await.unwrap().is_some());
    let reopen = TaskClose {
        state: TaskState::Open,
        note: None,
    };
    assert_eq!(
        s.engine
            .task_close(&s.actor, &s.space, &id, &reopen)
            .await
            .unwrap_err()
            .status,
        422
    );
    let agent_id = db::subject(&mut conn, SubjectKind::Agent, "bot", Some(s.actor.subject)).await;
    let mut agent = db::session(agent_id);
    agent.acts_for = Some(s.actor.subject);
    assert_eq!(
        s.engine
            .task_close(&agent, &s.space, &id, &done)
            .await
            .unwrap_err()
            .status,
        403
    );
    let all = s
        .engine
        .tasks_list(&s.actor, &s.space, &TasksQuery::default())
        .await
        .unwrap();
    assert_eq!(all.items.len(), 3);
}
