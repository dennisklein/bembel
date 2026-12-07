//! Generators for property tests: words, records, edits and branch
//! histories. See `design/testing#join-properties`.
//!
//! The values come from small domains, so that generated edits of main
//! and of a branch often meet on one field.

use std::collections::BTreeSet;

use bembel_core::Values;
use bembel_core::id::FieldPath;
use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use serde_json::Value;

/// The kind of the generated records. `tags` is a set field; the other
/// fields are strings.
pub const ITEM: &str = "
word: kind
name: test/item
description: A record for property tests.
fields:
  a: {type: string}
  b: {type: string}
  c: {type: string}
  d: {type: string}
  tags: {type: set}
life_cycle:
  states: [new, used, gone]
  initial: new
  transitions: {new: [used, gone], used: [gone]}
";

/// The scalar fields of [`ITEM`].
pub const SCALARS: &[&str] = &["test/item.a", "test/item.b", "test/item.c", "test/item.d"];

/// The set field of [`ITEM`].
pub const TAGS: &str = "test/item.tags";

/// All field paths of [`ITEM`].
pub fn paths() -> Vec<FieldPath> {
    SCALARS
        .iter()
        .chain([TAGS].iter())
        .map(|p| p.parse().expect("field path"))
        .collect()
}

/// The set fields of [`ITEM`].
pub fn set_paths() -> BTreeSet<FieldPath> {
    BTreeSet::from([TAGS.parse().expect("field path")])
}

/// A field path of [`ITEM`].
pub fn path() -> impl Strategy<Value = FieldPath> {
    proptest::sample::select(paths())
}

/// A string value from a small domain.
pub fn scalar() -> impl Strategy<Value = Value> {
    proptest::sample::select(vec!["x", "y", "z"]).prop_map(|s| Value::String(s.into()))
}

/// A set value: a sorted subset of a small domain.
pub fn set_value() -> impl Strategy<Value = Value> {
    btree_set(proptest::sample::select(vec!["p", "q", "r", "s"]), 0..4)
        .prop_map(|items| Value::Array(items.into_iter().map(|s| s.into()).collect()))
}

/// A value for the field at `path`.
pub fn value_for(path: &FieldPath) -> BoxedStrategy<Value> {
    if path.to_string() == TAGS {
        set_value().boxed()
    } else {
        scalar().boxed()
    }
}

/// The values of one record.
pub fn values() -> impl Strategy<Value = Values> {
    let fields: Vec<BoxedStrategy<Option<(FieldPath, Value)>>> = paths()
        .into_iter()
        .map(|p| proptest::option::of(value_for(&p).prop_map(move |v| (p.clone(), v))).boxed())
        .collect();
    fields.prop_map(|fields| fields.into_iter().flatten().collect())
}

/// One change of a field: a new value, or `None` to remove it.
pub type FieldEdit = (FieldPath, Option<Value>);

/// A change of one field.
pub fn field_edit() -> impl Strategy<Value = FieldEdit> {
    path().prop_flat_map(|p| {
        let value = proptest::option::weighted(0.8, value_for(&p));
        (Just(p), value)
    })
}

/// Changes of a few fields.
pub fn edit() -> impl Strategy<Value = Vec<FieldEdit>> {
    vec(field_edit(), 0..4)
}

/// Applies changes to values.
pub fn apply(values: &Values, edit: &[FieldEdit]) -> Values {
    let mut out = values.clone();
    for (path, value) in edit {
        match value {
            Some(value) => {
                out.insert(path.clone(), value.clone());
            }
            None => {
                out.remove(path);
            }
        }
    }
    out
}

/// `base`, `ours` and `theirs` of one record: both sides are edits of the
/// base.
pub fn triple() -> impl Strategy<Value = (Values, Values, Values)> {
    (values(), edit(), edit()).prop_map(|(base, ours, theirs)| {
        let (o, t) = (apply(&base, &ours), apply(&base, &theirs));
        (base, o, t)
    })
}

/// Two edits of a base on disjoint fields.
pub fn disjoint_edits() -> impl Strategy<Value = (Values, Vec<FieldEdit>, Vec<FieldEdit>)> {
    (values(), edit(), edit()).prop_map(|(base, first, second)| {
        let taken: BTreeSet<FieldPath> = first.iter().map(|(p, _)| p.clone()).collect();
        let second = second
            .into_iter()
            .filter(|(p, _)| !taken.contains(p))
            .collect();
        (base, first, second)
    })
}

/// One step of a branch history: an edit of a record on main or on the
/// branch, or the join of the branch.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Main { thing: usize, edit: FieldEdit },
    Branch { thing: usize, edit: FieldEdit },
    Join,
}

/// A history of steps over `things` records that main holds at the start.
pub fn steps(things: usize, len: usize) -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        4 => (0..things, field_edit()).prop_map(|(thing, edit)| Step::Main { thing, edit }),
        4 => (0..things, field_edit()).prop_map(|(thing, edit)| Step::Branch { thing, edit }),
        1 => Just(Step::Join),
    ];
    vec(step, 1..len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    #[test]
    fn the_item_kind_parses_and_values_fit_it() {
        let declaration = crate::fixtures::declaration(ITEM);
        assert_eq!(declaration.fields().expect("fields").len(), 5);
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let (base, ours, theirs) = triple().new_tree(&mut runner).expect("tree").current();
            for v in [base, ours, theirs] {
                assert!(v.keys().all(|p| paths().contains(p)));
            }
        }
    }
}
