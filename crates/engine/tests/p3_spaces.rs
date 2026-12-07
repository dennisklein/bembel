//! `spaces.create` with packs, `spaces.update`, `spaces.list`.

use std::sync::Arc;

use bembel_core::dto::words::{SpaceCreate, SpaceUpdate, WordsQuery};
use bembel_core::space::{JoinPolicy, SpaceKind};
use bembel_core::word::{Declaration, WordState};
use bembel_core::{Actor, Code, Config, Permission, SpaceName, SubjectKind};
use bembel_engine::access::Access;
use bembel_engine::{AllowAll, Engine, Pack, PackRegistry};
use bembel_rules::NoRules;
use bembel_store::state;
use bembel_store::{Conn, MIGRATOR, landscape};
use bembel_testkit::{FakeClock, SeededIds, db, fixtures};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

/// A pack with a kind and the list that it names, in that order.
struct Lab;

#[async_trait::async_trait]
impl Pack for Lab {
    fn name(&self) -> &'static str {
        "lab"
    }

    fn team(&self) -> &'static str {
        "lab"
    }

    fn words(&self) -> Vec<Declaration> {
        vec![
            fixtures::declaration(
                "
word: kind
name: lab/bench
description: A lab bench.
fields:
  colour: {type: enum, list: lab/colour}
  seats: {type: integer, min: 1}
",
            ),
            fixtures::declaration(
                "
word: list
name: lab/colour
description: Bench colours.
values: [red, blue]
",
            ),
        ]
    }
}

/// A pack with a word that names a word that no pack has.
struct Broken;

#[async_trait::async_trait]
impl Pack for Broken {
    fn name(&self) -> &'static str {
        "broken"
    }

    fn team(&self) -> &'static str {
        "lab"
    }

    fn words(&self) -> Vec<Declaration> {
        vec![fixtures::declaration(
            "
word: kind
name: lab/shelf
description: A shelf.
fields:
  colour: {type: enum, list: lab/none}
",
        )]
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

fn engine(pool: PgPool) -> Engine {
    let packs = PackRegistry::new(vec![Arc::new(Lab), Arc::new(Broken)]);
    Engine::new(pool, Config::default(), packs)
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(5)))
}

async fn actor(pool: &PgPool) -> Actor {
    let mut conn = pool.acquire().await.unwrap();
    db::team(&mut conn, "lab").await;
    db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await)
}

fn create(name: &str, packs: &[&str]) -> SpaceCreate {
    SpaceCreate {
        name: name.parse().unwrap(),
        title: format!("The {name} space"),
        kind: SpaceKind::Native,
        owner_team: "lab".into(),
        packs: packs.iter().map(|p| (*p).to_owned()).collect(),
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn spaces_create_loads_the_pack_words_as_published(pool: PgPool) {
    let actor = actor(&pool).await;
    let engine = engine(pool.clone());
    let space = engine
        .space_create(&actor, &create("bench", &["lab"]))
        .await
        .unwrap();
    assert_eq!(space.name.as_str(), "bench");
    assert_eq!(space.owner_team, "lab");
    assert_eq!(space.packs, ["lab"]);
    assert_eq!((space.words_version, space.last_seq), (1, 2));

    let words = engine
        .words_list(&actor, &space.name, &WordsQuery::default())
        .await
        .unwrap();
    let names: Vec<String> = words.items.iter().map(|w| w.name.to_string()).collect();
    assert_eq!(names, ["lab/bench", "lab/colour"]);
    for word in &words.items {
        assert!(word.published, "{}", word.name);
        assert_eq!(word.state, WordState::Active);
        assert_eq!((word.release, word.revision), (1, 1));
        assert!(word.seq > 0);
    }

    let mut conn = pool.acquire().await.unwrap();
    let row = landscape::space_by_name(&mut conn, "bench")
        .await
        .unwrap()
        .unwrap();
    let main = state::main_branch(&mut conn, row.id).await.unwrap();
    assert_eq!(main.head_seq, 2);
    let events: Vec<(String, Option<String>, Value)> =
        sqlx::query_as("SELECT type, word, payload FROM event WHERE space = $1 ORDER BY seq")
            .bind(row.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|(t, ..)| t == "word.changed"));
    assert_eq!(events[0].2["published"], true);
    let (role, created_by): (String, uuid::Uuid) = sqlx::query_as(
        "SELECT g.role, g.created_by FROM grant_row g JOIN team t ON t.id = g.subject \
         WHERE g.space = $1 AND t.handle = 'lab'",
    )
    .bind(row.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((role.as_str(), created_by), ("owner", actor.subject.uuid()));
    let (releases,): (i64,) = sqlx::query_as("SELECT count(*) FROM word_release WHERE space = $1")
        .bind(row.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(releases, 2);

    // A space without packs has no words.
    let bare = engine
        .space_create(&actor, &create("bare", &[]))
        .await
        .unwrap();
    assert_eq!((bare.words_version, bare.last_seq), (0, 0));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn spaces_create_refuses_bad_input(pool: PgPool) {
    let actor = actor(&pool).await;
    let engine = engine(pool.clone());
    engine
        .space_create(&actor, &create("bench", &[]))
        .await
        .unwrap();

    let taken = engine
        .space_create(&actor, &create("bench", &[]))
        .await
        .unwrap_err();
    assert_eq!(taken.code, Code::KeyTaken);

    let unknown = engine
        .space_create(&actor, &create("other", &["lab", "nope"]))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, Code::ValidationFailed);
    assert_eq!(unknown.extra["errors"][0]["pointer"], "/packs/1");

    let twice = engine
        .space_create(&actor, &create("other", &["lab", "lab"]))
        .await
        .unwrap_err();
    assert_eq!(twice.code, Code::ValidationFailed);

    let broken = engine
        .space_create(&actor, &create("other", &["broken"]))
        .await
        .unwrap_err();
    assert_eq!(broken.code, Code::WordUnknown);
    assert_eq!(
        broken.extra["errors"][0]["pointer"],
        "/packs/0/fields/colour/list"
    );

    let no_team = SpaceCreate {
        owner_team: "nobody".into(),
        ..create("other", &[])
    };
    let problem = engine.space_create(&actor, &no_team).await.unwrap_err();
    assert_eq!(problem.extra["errors"][0]["pointer"], "/owner_team");

    let system = SpaceCreate {
        kind: SpaceKind::System,
        ..create("other", &[])
    };
    assert_eq!(
        engine
            .space_create(&actor, &system)
            .await
            .unwrap_err()
            .status,
        422
    );
    let untitled = SpaceCreate {
        title: " ".into(),
        ..create("other", &[])
    };
    assert_eq!(
        engine
            .space_create(&actor, &untitled)
            .await
            .unwrap_err()
            .status,
        422
    );

    // Nothing of the failed calls stays.
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        landscape::space_by_name(&mut conn, "other")
            .await
            .unwrap()
            .is_none()
    );
}

fn settings(value: Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn spaces_update_merges_the_settings(pool: PgPool) {
    let actor = actor(&pool).await;
    let engine = engine(pool.clone());
    let space = engine
        .space_create(&actor, &create("bench", &["lab"]))
        .await
        .unwrap();
    let name = space.name.clone();

    let update = SpaceUpdate {
        title: Some("Benches".into()),
        settings: settings(json!({"languages": ["de", "en"]})),
    };
    let after = engine.space_update(&name, &update).await.unwrap();
    assert_eq!(after.title, "Benches");
    assert_eq!(after.settings.languages, ["de", "en"]);

    let policy = SpaceUpdate {
        title: None,
        settings: settings(json!({"join_policy": "four-eyes",
            "direct_main": [{"service": "dcim-sync", "kinds": ["lab/bench"]}]})),
    };
    let after = engine.space_update(&name, &policy).await.unwrap();
    assert_eq!(after.title, "Benches");
    assert_eq!(after.settings.join_policy, JoinPolicy::FourEyes);
    assert_eq!(after.settings.languages, ["de", "en"]);
    assert_eq!(after.settings.direct_main.len(), 1);
    assert_eq!(engine.space_get(&name).await.unwrap(), after);

    let fails = async |value: Value| {
        let update = SpaceUpdate {
            title: None,
            settings: settings(value),
        };
        engine.space_update(&name, &update).await.unwrap_err()
    };
    let problem =
        fails(json!({"profile_gates": [{"profile": "lab/ready", "kinds": ["lab/bench"]}]})).await;
    assert_eq!(problem.code, Code::WordUnknown);
    assert_eq!(
        problem.extra["pointer"],
        "/settings/profile_gates/0/profile"
    );
    let problem =
        fails(json!({"direct_main": [{"service": "dcim-sync", "kinds": ["lab/colour"]}]})).await;
    assert_eq!(problem.code, Code::ValidationFailed);
    let problem = fails(json!({"languages": ["english"]})).await;
    assert_eq!(
        problem.extra["errors"][0]["pointer"],
        "/settings/languages/0"
    );
    let problem = fails(json!({"colour": "red"})).await;
    assert_eq!(problem.code, Code::ValidationFailed);
    // The failed updates changed nothing.
    assert_eq!(engine.space_get(&name).await.unwrap(), after);

    let missing = engine
        .space_update(&"nope".parse().unwrap(), &SpaceUpdate::default())
        .await
        .unwrap_err();
    assert_eq!(missing.status, 404);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn spaces_list_shows_readable_spaces(pool: PgPool) {
    let actor = actor(&pool).await;
    let engine = engine(pool.clone());
    for name in ["bench", "attic", "cellar"] {
        engine
            .space_create(&actor, &create(name, &[]))
            .await
            .unwrap();
    }
    let all = engine.space_list(&actor).await.unwrap();
    let names: Vec<&str> = all.items.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["attic", "bench", "cellar"]);
    let some = engine
        .clone()
        .with_access(Arc::new(Only(&["bench"])))
        .space_list(&actor)
        .await
        .unwrap();
    assert_eq!(some.items.len(), 1);
    assert_eq!(some.items[0].name.as_str(), "bench");
    assert_eq!(
        engine
            .space_get(&"nope".parse().unwrap())
            .await
            .unwrap_err()
            .status,
        404
    );
}
