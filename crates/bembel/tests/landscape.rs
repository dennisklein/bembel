//! The packs of the binary in one landscape.

use std::sync::Arc;

use bembel_core::dto::words::{SpaceCreate, WordsQuery};
use bembel_core::space::SpaceKind;
use bembel_core::{Config, SubjectKind};
use bembel_engine::{AllowAll, Engine};
use bembel_rules::NoRules;
use bembel_store::MIGRATOR;
use bembel_testkit::{FakeClock, SeededIds, db};
use sqlx::PgPool;

fn create(name: &str, pack: &str) -> SpaceCreate {
    SpaceCreate {
        name: name.parse().unwrap(),
        title: format!("The {name} space"),
        kind: SpaceKind::Native,
        owner_team: "infra".into(),
        packs: vec![pack.to_owned()],
    }
}

/// The Network words pin words of `phy` and `cfg`. The space `net` can
/// come first.
#[sqlx::test(migrator = "MIGRATOR")]
async fn the_pack_spaces_come_in_any_order(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    db::team(&mut conn, "infra").await;
    let actor = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
    let engine = Engine::new(pool.clone(), Config::default(), bembel_packs::registry())
        .with_access(Arc::new(AllowAll))
        .with_rules(Arc::new(NoRules))
        .with_clock(Arc::new(FakeClock::default()))
        .with_ids(Arc::new(SeededIds::new(3)));

    for (name, pack) in [("net", "network"), ("phy", "physical")] {
        let space = engine.space_create(&actor, &create(name, pack)).await;
        let space = space.unwrap_or_else(|problem| panic!("{name}: {problem:?}"));
        assert_eq!(space.words_version, 1);
        let words = engine
            .words_list(&actor, &space.name, &WordsQuery::default())
            .await
            .unwrap();
        assert!(!words.items.is_empty());
        assert!(words.items.iter().all(|word| word.published));
    }
}
