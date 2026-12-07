//! The join properties of `design/testing#join-properties`. The pure
//! properties compare the merge with the reference model; the database
//! properties run generated histories as a state machine.

mod p1_support;

use std::collections::BTreeSet;

use bembel_core::branch::{ChangeKind, ConflictType, ForecastResult, MergedRecord};
use bembel_core::id::{FieldPath, ThingId, Ulid};
use bembel_core::{BranchSel, Values};
use bembel_engine::WordSet;
use bembel_engine::forecast::hash_of;
use bembel_engine::merge::{RecordInput, merge_record};
use bembel_engine::pack::RecordState;
use bembel_store::state;
use bembel_store::{MIGRATOR, landscape};
use bembel_testkit::fixtures;
use bembel_testkit::generators::{
    ITEM, Step, apply, disjoint_edits, paths, set_paths, steps, triple, values,
};
use bembel_testkit::model::{SpaceModel, merge_values};
use p1_support::{Fx, NODE};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, TestRunner};
use serde_json::json;
use sqlx::PgPool;

fn words() -> WordSet {
    WordSet::new("cfg".parse().unwrap(), [fixtures::word(ITEM, 1)])
}

fn thing(n: u64) -> ThingId {
    format!("lab/cfg:item/{}", Ulid::from_parts(1, n.into()))
        .parse()
        .unwrap()
}

fn state(values: &Values) -> RecordState {
    RecordState {
        values: values.clone(),
        ..RecordState::default()
    }
}

/// The values of main after the data step, or the fields in conflict.
fn data_step(
    words: &WordSet,
    base: &Values,
    ours: &Values,
    theirs: &Values,
) -> Result<Values, BTreeSet<FieldPath>> {
    let input = RecordInput {
        thing: thing(1),
        kind: "test/item".parse().unwrap(),
        is_home: true,
        base: Some(state(base)),
        ours: Some(state(ours)),
        theirs: Some(state(theirs)),
    };
    let merge = merge_record(&input, words);
    if !merge.conflicts.is_empty() {
        return Err(merge
            .conflicts
            .iter()
            .map(|c| c.path.as_deref().unwrap().parse().unwrap())
            .collect());
    }
    match merge.change {
        Some(_) => Ok(merge.merged.unwrap().values),
        None => Ok(theirs.clone()),
    }
}

/// The number of database cases: `PROPTEST_CASES` or 32.
fn db_cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(32, |n| n.min(1000))
}

// The pure cases: `PROPTEST_CASES` or 256. `with_cases` would ignore the
// variable, so the default config holds the count.
proptest! {
    #![proptest_config(ProptestConfig::default())]

    /// Property 1: a field that the branch did not write equals main after
    /// the join; a field that main did not change equals the branch.
    #[test]
    fn unwritten_fields_follow_the_other_side((base, ours, theirs) in triple()) {
        let words = words();
        let merged = data_step(&words, &base, &ours, &theirs);
        prop_assert_eq!(&merged, &merge_values(&base, &ours, &theirs, &set_paths()));
        if let Ok(merged) = merged {
            for path in paths() {
                if ours.get(&path) == base.get(&path) {
                    prop_assert_eq!(merged.get(&path), theirs.get(&path));
                }
                if theirs.get(&path) == base.get(&path) {
                    prop_assert_eq!(merged.get(&path), ours.get(&path));
                }
            }
        }
    }

    /// Property 2: equal inputs give an equal forecast hash.
    #[test]
    fn equal_inputs_give_an_equal_hash((base, ours, theirs) in triple()) {
        let words = words();
        let result = match data_step(&words, &base, &ours, &theirs) {
            Ok(values) => ForecastResult {
                records: vec![MergedRecord {
                    thing: thing(1),
                    change: ChangeKind::Changed,
                    values,
                    estimates: Vec::new(),
                    sketch: false,
                    state: None,
                }],
                ..ForecastResult::default()
            },
            Err(_) => ForecastResult::default(),
        };
        let again: ForecastResult =
            serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
        prop_assert_eq!(hash_of(&result).unwrap(), hash_of(&again).unwrap());
    }

    /// Property 4: two branches with disjoint fields give the same main in
    /// either join order.
    #[test]
    fn disjoint_branches_join_in_either_order((base, first, second) in disjoint_edits()) {
        let words = words();
        let (a, b) = (apply(&base, &first), apply(&base, &second));
        let ab = data_step(&words, &base, &a, &base)
            .and_then(|main| data_step(&words, &base, &b, &main));
        let ba = data_step(&words, &base, &b, &base)
            .and_then(|main| data_step(&words, &base, &a, &main));
        prop_assert!(ab.is_ok());
        prop_assert_eq!(ab, ba);
    }
}

/// Property 2 across processes: the hash of a fixed result is fixed.
#[test]
fn the_hash_of_a_fixed_result_is_fixed() {
    assert_eq!(
        hash_of(&ForecastResult::default()).unwrap(),
        "8c1527c2c781cb90c555c6ffa82037145074e36307ee16ceb43349b7e78136f1"
    );
}

async fn last_seq(fx: &Fx) -> i64 {
    let mut conn = fx.conn().await;
    landscape::space_by_id(&mut conn, fx.space.id)
        .await
        .unwrap()
        .unwrap()
        .last_seq
}

/// Runs one generated history on a new space and compares each join with
/// the model.
async fn run_history(pool: &PgPool, case: u32, start: Vec<Values>, steps: Vec<Step>) {
    let fx = Fx::new(pool.clone(), &format!("h{case}")).await;
    let mut things = Vec::new();
    for values in &start {
        things.push(
            fx.create_main("test/item", serde_json::to_value(values).unwrap())
                .await,
        );
    }
    let mut model = SpaceModel::new(start, set_paths());
    let mut opened = 0;
    let mut branch = fx.branch(&format!("b{opened}")).await;
    let mut snapshots = vec![(last_seq(&fx).await, model.main.clone())];
    for step in steps {
        match step {
            Step::Main { thing, edit } => {
                model.edit_main(thing, &[edit]);
                fx.edit(
                    &BranchSel::Main,
                    &things[thing],
                    Some(model.main[thing].clone()),
                )
                .await;
                snapshots.push((last_seq(&fx).await, model.main.clone()));
            }
            Step::Branch { thing, edit } => {
                model.edit_branch(thing, &[edit]);
                let ours = model.on_branch()[thing].clone();
                fx.edit(&BranchSel::Id(branch.id), &things[thing], Some(ours))
                    .await;
            }
            Step::Join => {
                let forecast = fx.forecast(&branch).await;
                let index = |t: &Option<ThingId>| {
                    things.iter().position(|x| Some(x) == t.as_ref()).unwrap()
                };
                match model.forecast() {
                    Ok(_) => {
                        assert!(
                            forecast.result.conflicts.is_empty(),
                            "{:?}",
                            forecast.result.conflicts
                        );
                        let result = fx.review_and_join(&branch).await;
                        // Property 3: main equals the merged result.
                        for record in &forecast.result.records {
                            let got = fx.main_values(&record.thing).await.unwrap();
                            assert_eq!(got, record.values);
                        }
                        model.join().unwrap();
                        for (i, thing) in things.iter().enumerate() {
                            assert_eq!(fx.main_values(thing).await.unwrap(), model.main[i]);
                        }
                        snapshots.push((result.last_seq, model.main.clone()));
                        opened += 1;
                        branch = fx.branch(&format!("b{opened}")).await;
                    }
                    Err(conflicts) => {
                        let found: BTreeSet<(usize, FieldPath)> = forecast
                            .result
                            .conflicts
                            .iter()
                            .map(|c| {
                                assert_eq!(c.ctype, ConflictType::FieldBothChanged);
                                (index(&c.thing), c.path.as_deref().unwrap().parse().unwrap())
                            })
                            .collect();
                        assert_eq!(found, conflicts);
                    }
                }
            }
        }
    }
    // Property 7: a read as of a `seq` equals main after the last commit
    // at or before it.
    let mut conn = fx.conn().await;
    for (seq, main) in snapshots {
        for (i, thing) in things.iter().enumerate() {
            let row = state::record_as_of(&mut conn, fx.space.id, fx.main, thing.uuid(), seq)
                .await
                .unwrap()
                .unwrap();
            let got: Values = serde_json::from_value(row.vals).unwrap();
            assert_eq!(got, main[i], "as of {seq}");
        }
    }
}

/// Properties 3 and 7 as a state machine against the model.
#[sqlx::test(migrator = "MIGRATOR")]
async fn joins_follow_the_model(pool: PgPool) {
    let mut runner = TestRunner::new(Config::default());
    let strategy = (vec(values(), 3), steps(3, 12));
    for case in 0..db_cases() {
        let (start, steps) = strategy.new_tree(&mut runner).unwrap().current();
        let shown = format!("{start:?} {steps:?}");
        let run = run_history(&pool, case, start, steps);
        if let Err(panic) =
            futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(run)).await
        {
            eprintln!("failing history: {shown}");
            std::panic::resume_unwind(panic);
        }
    }
}

/// One step of a history with landscape keys.
#[derive(Debug, Clone)]
enum KeyStep {
    Main(u8),
    OnA(u8),
    OnB(u8),
    /// The branch swaps the names of the first two nodes of main.
    SwapA,
    SwapB,
    JoinA,
    JoinB,
}

fn key_steps() -> impl Strategy<Value = Vec<KeyStep>> {
    let name = 0u8..3;
    let step = prop_oneof![
        name.clone().prop_map(KeyStep::Main),
        name.clone().prop_map(KeyStep::OnA),
        name.prop_map(KeyStep::OnB),
        Just(KeyStep::SwapA),
        Just(KeyStep::SwapB),
        Just(KeyStep::JoinA),
        Just(KeyStep::JoinB),
    ];
    vec(step, 1..10)
}

async fn put_key(fx: &Fx, thing: &ThingId, name: &str, active: bool) {
    sqlx::query(
        "INSERT INTO thing_key (thing, name, value, active) VALUES ($1, 'node-name', $2, $3)",
    )
    .bind(thing.uuid())
    .bind(name)
    .bind(active)
    .execute(&fx.pool)
    .await
    .unwrap();
}

async fn run_keys(pool: &PgPool, case: u32, steps: Vec<KeyStep>) {
    let fx = Fx::new(pool.clone(), &format!("k{case}")).await;
    fx.word_main(NODE).await;
    let mut opened = 0;
    let mut a = fx.branch("a0").await;
    let mut b = fx.branch("b0").await;
    let mut mains: Vec<ThingId> = Vec::new();
    for step in steps {
        match step {
            KeyStep::Main(n) => {
                let name = format!("n{n}");
                let (taken,): (bool,) = sqlx::query_as(
                    "SELECT EXISTS (SELECT 1 FROM thing_key WHERE value = $1 AND active)",
                )
                .bind(&name)
                .fetch_one(pool)
                .await
                .unwrap();
                if !taken {
                    let id = fx
                        .create_main("test/node", json!({"test/node.name": name}))
                        .await;
                    put_key(&fx, &id, &name, true).await;
                    mains.push(id);
                }
            }
            KeyStep::SwapA | KeyStep::SwapB => {
                let on = if matches!(step, KeyStep::SwapA) {
                    &a
                } else {
                    &b
                };
                let [x, y, ..] = mains.as_slice() else {
                    continue;
                };
                let name = |values: Option<Values>| {
                    values.and_then(|v| v.get(&"test/node.name".parse().unwrap()).cloned())
                };
                let (Some(nx), Some(ny)) =
                    (name(fx.main_values(x).await), name(fx.main_values(y).await))
                else {
                    continue;
                };
                let on = BranchSel::Id(on.id);
                let set = |n: &serde_json::Value| {
                    Some(serde_json::from_value(json!({"test/node.name": n})).unwrap())
                };
                fx.edit(&on, x, set(&ny)).await;
                fx.edit(&on, y, set(&nx)).await;
            }
            KeyStep::OnA(n) | KeyStep::OnB(n) => {
                let on = if matches!(step, KeyStep::OnA(_)) {
                    &a
                } else {
                    &b
                };
                let name = format!("n{n}");
                let id = fx
                    .create_on(on, "test/node", json!({"test/node.name": name}))
                    .await;
                put_key(&fx, &id, &name, false).await;
            }
            KeyStep::JoinA | KeyStep::JoinB => {
                let on = if matches!(step, KeyStep::JoinA) {
                    &mut a
                } else {
                    &mut b
                };
                let forecast = fx.forecast(on).await;
                if forecast.is_clean() {
                    // Property 5: a clean forecast joins without a violation.
                    fx.review_and_join(on).await;
                    opened += 1;
                    *on = fx.branch(&format!("j{opened}")).await;
                } else {
                    assert!(forecast.result.conflicts.iter().all(|c| matches!(
                        c.ctype,
                        ConflictType::KeyTaken | ConflictType::FieldBothChanged
                    )));
                }
            }
        }
    }
}

/// Property 5 with a branch that swaps the keys of two things of main.
#[sqlx::test(migrator = "MIGRATOR")]
async fn a_swap_of_keys_joins(pool: PgPool) {
    use KeyStep::{JoinA, JoinB, Main, SwapA, SwapB};
    run_keys(&pool, 0, vec![Main(0), Main(1), SwapA, SwapB, JoinA, JoinB]).await;
}

/// Property 5 with landscape keys on main and on two branches.
#[sqlx::test(migrator = "MIGRATOR")]
async fn a_clean_forecast_never_meets_a_violation(pool: PgPool) {
    let mut runner = TestRunner::new(Config::default());
    let strategy = key_steps();
    for case in 0..db_cases() {
        let steps = strategy.new_tree(&mut runner).unwrap().current();
        let shown = format!("{steps:?}");
        let run = run_keys(&pool, case, steps);
        if let Err(panic) =
            futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(run)).await
        {
            eprintln!("failing history: {shown}");
            std::panic::resume_unwind(panic);
        }
    }
}
