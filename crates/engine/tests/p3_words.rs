//! The word commands through `Engine::write` and `word_commands::apply`,
//! and the word reads.

use std::sync::Arc;

use bembel_core::command::{WordPublish, WordPut, WordTarget};
use bembel_core::dto::words::{
    DeclarationCheck, SchemaQuery, WordGetQuery, WordSearch, WordsQuery,
};
use bembel_core::event::{Event, EventType};
use bembel_core::id::{BranchId, WordName};
use bembel_core::word::{WordState, WordType};
use bembel_core::{
    Actor, BranchSel, Code, Command, Config, Context, Permission, Problem, SpaceName, SubjectKind,
};
use bembel_engine::access::Access;
use bembel_engine::pack::{RecordChange, RecordState};
use bembel_engine::{AllowAll, Engine, PackRegistry, project, word_commands};
use bembel_rules::{CelError, CheckEnv, Checked, EvalError, EvalInput, NoRules, RuleEngine};
use bembel_store::state::{self, BranchRow, RecordRow, ThingRow};
use bembel_store::{Conn, MIGRATOR, landscape};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

fn engine(pool: PgPool) -> Engine {
    Engine::new(pool, Config::default(), PackRegistry::default())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(3)))
}

/// Fails each expression with `now()`; else the cost is the length.
struct LengthCost;

impl RuleEngine for LengthCost {
    fn check(&self, source: &str, env: &CheckEnv<'_>) -> Result<Checked, CelError> {
        if let Some(at) = source.find("now(") {
            return Err(CelError {
                position: Some((1, u32::try_from(at).unwrap() + 1)),
                reason: "unknown function now".into(),
            });
        }
        let mut checked = NoRules.check(source, env)?;
        checked.static_cost = source.len() as u64;
        Ok(checked)
    }

    fn eval(
        &self,
        expr: &Checked,
        input: &EvalInput<'_>,
    ) -> Result<bembel_rules::Value, EvalError> {
        NoRules.eval(expr, input)
    }
}

/// Reads only the named spaces.
struct Only(&'static [&'static str]);

#[async_trait::async_trait]
impl Access for Only {
    async fn can(
        &self,
        _: &mut Conn,
        _: &Actor,
        space: Option<&SpaceName>,
        _: Permission,
    ) -> bembel_core::Result<bool> {
        Ok(space.is_some_and(|s| self.0.contains(&s.as_str())))
    }
}

struct Fixture {
    engine: Engine,
    actor: Actor,
    space: i16,
}

async fn fixture(pool: &PgPool) -> Fixture {
    let mut conn = pool.acquire().await.unwrap();
    let team = db::team(&mut conn, "config").await;
    let space = db::space(&mut conn, "cfg", &team, &[]).await;
    db::space(&mut conn, "net", &team, &[]).await;
    let person = db::subject(&mut conn, SubjectKind::Person, "ada", None).await;
    Fixture {
        engine: engine(pool.clone()),
        actor: db::session(person),
        space: space.id,
    }
}

fn put(yaml: &str) -> Command {
    Command::WordPut(WordPut {
        declaration: fixtures::declaration(yaml),
    })
}

fn name(text: &str) -> WordName {
    text.parse().unwrap()
}

async fn run(
    f: &Fixture,
    space: &str,
    branch: &BranchSel,
    command: Command,
) -> Result<Vec<Event>, Problem> {
    let space: SpaceName = space.parse().unwrap();
    f.engine
        .write(&f.actor, &space, branch, false, |cx| {
            Box::pin(async {
                word_commands::apply(cx, 0, &command).await?;
                Ok(cx.events.clone())
            })
        })
        .await
}

async fn ok(f: &Fixture, space: &str, command: Command) -> Vec<Event> {
    run(f, space, &BranchSel::Main, command).await.unwrap()
}

async fn fails(f: &Fixture, space: &str, command: Command) -> Problem {
    run(f, space, &BranchSel::Main, command)
        .await
        .expect_err("the command fails")
}

async fn config_words(f: &Fixture) {
    for yaml in [
        fixtures::ROLE,
        fixtures::GROUP,
        fixtures::HOST,
        fixtures::PATCHING,
    ] {
        ok(f, "cfg", put(yaml)).await;
    }
}

async fn word_row(pool: &PgPool, space: i16, word: &str) -> (i32, i32, String, bool, Value) {
    sqlx::query_as(
        "SELECT w.release, w.revision, w.state, w.published, w.body FROM word w \
         JOIN branch b ON b.id = w.branch AND b.is_main WHERE w.space = $1 AND w.name = $2",
    )
    .bind(space)
    .bind(word)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn words_version(pool: &PgPool, space: i16) -> i64 {
    let row = landscape::space_by_id(&mut pool.acquire().await.unwrap(), space)
        .await
        .unwrap()
        .unwrap();
    row.words_version
}

const HOST_WITH_RACK: &str = "
word: kind
name: config/host
description: A host that a configuration team manages.
keys: [fqdn]
fields:
  fqdn: {type: string, required: true, key: fqdn, pattern: '^[a-z0-9.-]+$'}
  role: {type: enum, list: config/role}
  cores: {type: integer, min: 1}
  group: {type: ref, target: config/group}
  rack: {type: string}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
";

const HOST_WITHOUT_CORES: &str = "
word: kind
name: config/host
description: A host that a configuration team manages.
keys: [fqdn]
fields:
  fqdn: {type: string, required: true, key: fqdn, pattern: '^[a-z0-9.-]+$'}
  role: {type: enum, list: config/role}
  group: {type: ref, target: config/group}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
";

#[sqlx::test(migrator = "MIGRATOR")]
async fn word_put_adds_and_changes_words_on_main(pool: PgPool) {
    let f = fixture(&pool).await;
    let events = ok(&f, "cfg", put(fixtures::ROLE)).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].etype, EventType::WordChanged);
    assert_eq!(events[0].word, Some(name("config/role")));
    assert_eq!(events[0].payload["change"], "added");
    assert_eq!(events[0].payload["state"], "active");
    assert_eq!(words_version(&pool, f.space).await, 1);
    for yaml in [fixtures::GROUP, fixtures::HOST] {
        ok(&f, "cfg", put(yaml)).await;
    }
    assert_eq!(words_version(&pool, f.space).await, 3);
    let (release, revision, state, published, _) = word_row(&pool, f.space, "config/host").await;
    assert_eq!(
        (release, revision, state.as_str(), published),
        (1, 1, "active", false)
    );

    // An additive change: a new optional field gives a new revision.
    let events = ok(&f, "cfg", put(HOST_WITH_RACK)).await;
    assert_eq!(events[0].payload["change"], "changed");
    assert_eq!(events[0].payload["revision"], 2);
    let (_, revision, _, _, body) = word_row(&pool, f.space, "config/host").await;
    assert_eq!(revision, 2);
    assert!(body["fields"]["rack"].is_object());
    let (releases,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM word_release WHERE space = $1 AND name = $2")
            .bind(f.space)
            .bind("config/host")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(releases, 1);

    // The same declaration again changes nothing.
    assert!(ok(&f, "cfg", put(HOST_WITH_RACK)).await.is_empty());
    assert_eq!(words_version(&pool, f.space).await, 4);

    // A breaking change in the first release fails with the changes.
    let problem = fails(&f, "cfg", put(HOST_WITHOUT_CORES)).await;
    assert_eq!(problem.code, Code::WordBreaking);
    assert_eq!(
        problem.extra["changes"][0]["pointer"],
        "/commands/0/declaration/fields/cores"
    );

    // A higher release is a breaking change; a lower one is wrong.
    let release_two = format!("{HOST_WITH_RACK}release: 2\n");
    let problem = fails(&f, "cfg", put(&release_two)).await;
    assert_eq!(problem.code, Code::WordBreaking);
    let new_at_two = format!("{}release: 2\n", fixtures::PATCHING);
    let problem = fails(&f, "cfg", put(&new_at_two)).await;
    assert_eq!(problem.code, Code::ValidationFailed);
    assert_eq!(words_version(&pool, f.space).await, 4);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_bad_declaration_fails_with_its_pointer(pool: PgPool) {
    let f = fixture(&pool).await;
    // config/role is not there yet.
    let problem = fails(&f, "cfg", put(fixtures::HOST)).await;
    assert_eq!(problem.code, Code::WordUnknown);
    let errors = problem.extra["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|e| e["pointer"] == "/commands/0/declaration/fields/role/list"),
        "{errors:?}"
    );
    let empty = "
word: list
name: config/empty
description: ''
values: []
";
    let problem = fails(&f, "cfg", put(empty)).await;
    assert_eq!(problem.code, Code::ValidationFailed);
    assert_eq!(words_version(&pool, f.space).await, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn word_put_on_a_branch_keeps_the_base(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let mut conn = pool.acquire().await.unwrap();
    let main = state::main_branch(&mut conn, f.space).await.unwrap();
    let id = Uuid::new_v4();
    state::insert_branch(
        &mut conn,
        &BranchRow {
            id,
            space: f.space,
            name: "p3-rack".into(),
            is_main: false,
            author: Some(f.actor.subject.uuid()),
            acts_for: None,
            change_set: None,
            visibility: "space".into(),
            state: "open".into(),
            opened_seq: main.head_seq,
            joined_seq: None,
            head_seq: main.head_seq,
            head_at: None,
        },
    )
    .await
    .unwrap();
    let branch = BranchSel::Id(BranchId::from_uuid(id));
    let (main_seq,): (i64,) =
        sqlx::query_as("SELECT seq FROM word WHERE branch = $1 AND name = 'config/host'")
            .bind(main.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    run(&f, "cfg", &branch, put(HOST_WITH_RACK)).await.unwrap();
    let new_kind = "
word: kind
name: config/rack
description: A rack.
fields:
  label: {type: string}
";
    run(&f, "cfg", &branch, put(new_kind)).await.unwrap();
    type Row = (String, String, i32, Option<Value>, Option<i64>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT name, state, revision, base, base_seq FROM word WHERE branch = $1 ORDER BY name",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    let (_, state, revision, base, base_seq) = &rows[0];
    assert_eq!((state.as_str(), *revision), ("active", 2));
    assert!(base.as_ref().unwrap()["fields"]["rack"].is_null());
    assert_eq!(*base_seq, Some(main_seq));
    assert_eq!(rows[1].1, "draft");
    assert!(rows[1].3.is_none());

    // A second change keeps the first base.
    let host_with_room = HOST_WITH_RACK.replace("  rack:", "  room: {type: string}\n  rack:");
    run(&f, "cfg", &branch, put(&host_with_room)).await.unwrap();
    let (base_seq_after,): (Option<i64>,) =
        sqlx::query_as("SELECT base_seq FROM word WHERE branch = $1 AND name = 'config/host'")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(base_seq_after, Some(main_seq));
    // Main and its words version do not move.
    let (_, revision, ..) = word_row(&pool, f.space, "config/host").await;
    assert_eq!(revision, 1);
    assert_eq!(words_version(&pool, f.space).await, 4);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn deprecate_and_retire(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let target = |n: &str| WordTarget { name: name(n) };

    let events = ok(&f, "cfg", Command::WordDeprecate(target("config/role"))).await;
    assert_eq!(events[0].etype, EventType::WordDeprecated);
    assert_eq!(
        word_row(&pool, f.space, "config/role").await.2,
        "deprecated"
    );
    let again = fails(&f, "cfg", Command::WordDeprecate(target("config/role"))).await;
    assert_eq!(again.code, Code::ValidationFailed);

    // config/host uses config/role.
    let used = fails(&f, "cfg", Command::WordRetire(target("config/role"))).await;
    assert_eq!(used.code, Code::ValidationFailed);
    assert_eq!(used.extra["users"][0], "config/host");

    let events = ok(&f, "cfg", Command::WordRetire(target("config/patching"))).await;
    assert_eq!(events[0].etype, EventType::WordRetired);
    assert_eq!(
        word_row(&pool, f.space, "config/patching").await.2,
        "retired"
    );
    let again = fails(&f, "cfg", put(fixtures::PATCHING)).await;
    assert_eq!(again.code, Code::ValidationFailed);
    let unknown = fails(&f, "cfg", Command::WordRetire(target("config/none"))).await;
    assert_eq!(unknown.code, Code::WordUnknown);
}

const PORT: &str = "
word: kind
name: net/port
description: A switch port.
fields:
  role: {type: enum, list: 'cfg:config/role@1'}
";

#[sqlx::test(migrator = "MIGRATOR")]
async fn publish_and_pins(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let publish = |published| {
        Command::WordPublish(WordPublish {
            name: name("config/role"),
            published,
        })
    };

    // A pin of a word outside the front door is unknown.
    let problem = fails(&f, "net", put(PORT)).await;
    assert_eq!(problem.code, Code::WordUnknown);

    let events = ok(&f, "cfg", publish(true)).await;
    assert_eq!(events[0].etype, EventType::WordPublished);
    let (_, _, _, published, body) = word_row(&pool, f.space, "config/role").await;
    assert!(published);
    assert_eq!(body["published"], true);
    assert_eq!(
        fails(&f, "cfg", publish(true)).await.code,
        Code::ValidationFailed
    );

    ok(&f, "net", put(PORT)).await;
    let pinned = word_commands::pinned_by(
        &mut pool.acquire().await.unwrap(),
        &"cfg".parse().unwrap(),
        &name("config/role"),
    )
    .await
    .unwrap();
    assert_eq!(pinned, ["net:net/port"]);

    // A pinned word stays in the front door.
    let problem = fails(&f, "cfg", publish(false)).await;
    assert_eq!(problem.code, Code::ValidationFailed);
    assert!(problem.detail.as_deref().unwrap_or("").contains("net"));

    // A pin needs a release.
    let loose = PORT.replace("@1", "");
    let problem = fails(&f, "net", put(&loose)).await;
    assert_eq!(problem.code, Code::ValidationFailed);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn words_list_get_and_schema(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let cfg: SpaceName = "cfg".parse().unwrap();

    let all = f
        .engine
        .words_list(&f.actor, &cfg, &WordsQuery::default())
        .await
        .unwrap();
    let names: Vec<String> = all.items.iter().map(|w| w.name.to_string()).collect();
    assert_eq!(
        names,
        [
            "config/group",
            "config/host",
            "config/patching",
            "config/role"
        ]
    );
    let kinds = WordsQuery {
        wtype: Some(WordType::Kind),
        ..WordsQuery::default()
    };
    let page = f.engine.words_list(&f.actor, &cfg, &kinds).await.unwrap();
    assert_eq!(page.items.len(), 2);

    // Pages of one word.
    let mut query = WordsQuery {
        page_size: Some(1),
        ..WordsQuery::default()
    };
    let mut seen = Vec::new();
    loop {
        let page = f.engine.words_list(&f.actor, &cfg, &query).await.unwrap();
        seen.extend(page.items.iter().map(|w| w.name.to_string()));
        match page.next_page_token {
            Some(token) => query.page_token = Some(token),
            None => break,
        }
    }
    assert_eq!(seen, names);
    let other_filter = WordsQuery {
        page_token: query.page_token.clone(),
        wtype: Some(WordType::List),
        ..query.clone()
    };
    assert_eq!(
        f.engine
            .words_list(&f.actor, &cfg, &other_filter)
            .await
            .unwrap_err()
            .status,
        400
    );

    let host = f
        .engine
        .words_get(
            &f.actor,
            &cfg,
            &name("config/host"),
            &WordGetQuery::default(),
        )
        .await
        .unwrap();
    assert_eq!(host.state, WordState::Active);
    let missing = f
        .engine
        .words_get(
            &f.actor,
            &cfg,
            &name("config/none"),
            &WordGetQuery::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(missing.status, 404);
    let no_release = WordGetQuery {
        release: Some(2),
        context: None,
    };
    let missing = f
        .engine
        .words_get(&f.actor, &cfg, &name("config/host"), &no_release)
        .await
        .unwrap_err();
    assert_eq!(missing.status, 404);

    let schema = f
        .engine
        .words_schema(&f.actor, &cfg, &SchemaQuery::default())
        .await
        .unwrap();
    let head = landscape::space_by_id(&mut pool.acquire().await.unwrap(), f.space)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(schema.etag, format!("\"4-{}\"", head.last_seq));
    assert!(schema.schema["$defs"]["config/host"].is_object());
    ok(&f, "cfg", put(HOST_WITH_RACK)).await;
    let after = f
        .engine
        .words_schema(&f.actor, &cfg, &SchemaQuery::default())
        .await
        .unwrap();
    assert_ne!(after.etag, schema.etag);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_private_branch_of_another_author_is_not_found(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let mut conn = pool.acquire().await.unwrap();
    let other = db::subject(&mut conn, SubjectKind::Person, "bob", None).await;
    let id = Uuid::new_v4();
    state::insert_branch(
        &mut conn,
        &BranchRow {
            id,
            space: f.space,
            name: "p3-private".into(),
            is_main: false,
            author: Some(other.uuid()),
            acts_for: None,
            change_set: None,
            visibility: "private".into(),
            state: "open".into(),
            opened_seq: 0,
            joined_seq: None,
            head_seq: 0,
            head_at: None,
        },
    )
    .await
    .unwrap();
    let query = WordsQuery {
        context: Some(Context::Branch(BranchId::from_uuid(id))),
        ..WordsQuery::default()
    };
    let cfg: SpaceName = "cfg".parse().unwrap();
    let problem = f
        .engine
        .words_list(&f.actor, &cfg, &query)
        .await
        .unwrap_err();
    assert_eq!(problem.status, 404);
    let own = db::session(other);
    let page = f.engine.words_list(&own, &cfg, &query).await.unwrap();
    assert_eq!(page.items.len(), 4);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn words_use_counts_records_and_rules(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let cfg: SpaceName = "cfg".parse().unwrap();
    let rule = "
word: rule
name: config/fqdn-set
description: Each host has a fully qualified name.
'on': config/host
check: has(self.host.fqdn)
level: warning
message: The host has no name.
";
    ok(&f, "cfg", put(rule)).await;

    // Two hosts; one has a role.
    for (fqdn, role) in [
        ("cn-1.example.org", Some("compute")),
        ("cn-2.example.org", None),
    ] {
        let mut values = json!({"config/host.fqdn": fqdn});
        if let Some(role) = role {
            values["config/host.role"] = role.into();
        }
        f.engine
            .write(&f.actor, &cfg, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    let host = cx.words.get(&name("config/host")).unwrap().clone();
                    let id =
                        cx.engine
                            .thing_id(&cx.space_name, &host.name, cx.engine.ids.ulid())?;
                    let seq = cx
                        .emit(EventType::RecordCreated, Some(&id), None, json!({}))
                        .await?;
                    state::insert_thing(
                        cx.conn,
                        &ThingRow {
                            ulid: id.uuid(),
                            id_text: id.to_string(),
                            home_space: cx.space.id,
                            kind: host.name.to_string(),
                            state: "active".into(),
                            branch: None,
                            merged_into: None,
                        },
                    )
                    .await
                    .unwrap();
                    let after = RecordState {
                        values: serde_json::from_value(values.clone()).unwrap(),
                        state: Some("planned".into()),
                        ..RecordState::default()
                    };
                    let row = RecordRow {
                        space: cx.space.id,
                        branch: cx.branch.id,
                        thing: id.uuid(),
                        is_home: true,
                        vals: values.clone(),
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
                        kind: &host,
                        before: None,
                        after: Some(&after),
                    };
                    project::put_record(cx, &change, &row).await?;
                    Ok(())
                })
            })
            .await
            .unwrap();
    }

    let host = f
        .engine
        .words_use(&f.actor, &cfg, &name("config/host"))
        .await
        .unwrap();
    assert_eq!((host.applicable, host.records), (2, 2));
    assert_eq!(host.fill_rate, 1.0);
    assert_eq!(host.fields["fqdn"], 1.0);
    assert_eq!(host.fields["role"], 0.5);
    assert!(host.last_value_at.is_some());
    assert_eq!(host.rules, ["config/fqdn-set"]);

    let role = f
        .engine
        .words_use(&f.actor, &cfg, &name("config/role"))
        .await
        .unwrap();
    assert_eq!((role.applicable, role.records), (2, 1));
    assert_eq!(role.fill_rate, 0.5);

    let patching = f
        .engine
        .words_use(&f.actor, &cfg, &name("config/patching"))
        .await
        .unwrap();
    assert_eq!((patching.applicable, patching.records), (2, 0));
    assert_eq!(patching.screens, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn words_search_sees_front_doors(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let engine = f.engine.clone().with_access(Arc::new(Only(&["net"])));
    let search = |q: &str| WordSearch {
        q: q.into(),
        spaces: Vec::new(),
        types: Vec::new(),
        limit: None,
    };
    let all = f
        .engine
        .words_search(&f.actor, &search("host"))
        .await
        .unwrap();
    let names: Vec<String> = all.items.iter().map(|h| h.name.to_string()).collect();
    assert_eq!(names[0], "config/host");
    assert!(names.contains(&"config/patching".to_owned()));
    assert_eq!(all.items[0].matched, ["name", "description"]);
    assert_eq!(all.items[0].pin.to_string(), "cfg:config/host@1");

    // Without space.read in cfg only its front door shows.
    let hidden = engine
        .words_search(&f.actor, &search("storage"))
        .await
        .unwrap();
    assert!(hidden.items.is_empty());
    ok(
        &f,
        "cfg",
        Command::WordPublish(WordPublish {
            name: name("config/role"),
            published: true,
        }),
    )
    .await;
    let shown = engine
        .words_search(&f.actor, &search("storage"))
        .await
        .unwrap();
    assert_eq!(shown.items.len(), 1);
    assert_eq!(shown.items[0].matched, ["value"]);

    let lists = WordSearch {
        types: vec![WordType::Kind],
        ..search("config")
    };
    let kinds = f.engine.words_search(&f.actor, &lists).await.unwrap();
    assert!(kinds.items.iter().all(|h| h.wtype == WordType::Kind));
    let bad = f
        .engine
        .words_search(&f.actor, &search(" "))
        .await
        .unwrap_err();
    assert_eq!(bad.status, 422);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn declarations_check_reports_errors_and_cost(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let check = |declaration: Value| DeclarationCheck {
        space: "cfg".parse().unwrap(),
        declaration,
        context: None,
    };
    let good = serde_json::to_value(fixtures::declaration(HOST_WITH_RACK)).unwrap();
    let report = f
        .engine
        .check_declarations(&f.actor, &check(good))
        .await
        .unwrap();
    assert!(report.ok, "{report:?}");
    assert!(report.errors.is_empty());
    assert_eq!(report.cost, 0);

    let bad = json!({"word": "kind", "name": "config/switch", "description": "A switch.",
        "fields": {"role": {"type": "enum", "list": "config/none"},
                   "ports": {"type": "integer", "min": 10, "max": 2}}});
    let report = f
        .engine
        .check_declarations(&f.actor, &check(bad))
        .await
        .unwrap();
    assert!(!report.ok);
    let pointers: Vec<&str> = report.errors.iter().map(|e| e.pointer.as_str()).collect();
    assert!(pointers.contains(&"/fields/role/list"), "{pointers:?}");
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.code == Code::WordUnknown && e.pointer == "/fields/role/list")
    );
    assert!(pointers.iter().any(|p| p.starts_with("/fields/ports")));

    let shapeless = f
        .engine
        .check_declarations(&f.actor, &check(json!({"word": "kind", "name": 3})))
        .await
        .unwrap();
    assert!(!shapeless.ok);
    let screen = f
        .engine
        .check_declarations(&f.actor, &check(json!({"screen": "config/hosts"})))
        .await
        .unwrap();
    assert!(!screen.ok);

    let elsewhere = DeclarationCheck {
        space: "nope".parse().unwrap(),
        ..check(json!({"word": "list"}))
    };
    let missing = f
        .engine
        .check_declarations(&f.actor, &elsewhere)
        .await
        .unwrap_err();
    assert_eq!(missing.status, 404);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn declarations_check_sums_the_cel_cost(pool: PgPool) {
    let f = fixture(&pool).await;
    config_words(&f).await;
    let engine = f.engine.clone().with_rules(Arc::new(LengthCost));
    let rule = |check: &str| DeclarationCheck {
        space: "cfg".parse().unwrap(),
        declaration: json!({"word": "rule", "name": "config/many-cores",
            "description": "Big hosts are compute hosts.", "on": "config/host",
            "when": "self.host.cores > 64", "check": check, "level": "warning",
            "message": "The host {host.fqdn} is big."}),
        context: None,
    };
    let check = "self.host.role == 'compute'";
    let report = engine
        .check_declarations(&f.actor, &rule(check))
        .await
        .unwrap();
    assert!(report.ok, "{report:?}");
    assert_eq!(
        report.cost,
        ("self.host.cores > 64".len() + check.len()) as u64
    );

    let report = engine
        .check_declarations(&f.actor, &rule("self.at < now()"))
        .await
        .unwrap();
    assert!(!report.ok);
    let error = &report.errors[0];
    assert_eq!(
        (error.code, error.pointer.as_str()),
        (Code::CelInvalid, "/check")
    );
    let position = error.position.unwrap();
    assert_eq!((position.line, position.column), (1, 11));
}
