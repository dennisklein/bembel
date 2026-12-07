//! The reference model of the merge: a direct reading of the data step
//! table that the join properties compare with. See
//! `design/testing#join-properties`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::Values;
use bembel_core::id::FieldPath;
use serde_json::Value;

use crate::generators::{FieldEdit, apply};

/// The model merge of the values of one record. `sets` names the set
/// fields. `Err` holds the fields that both sides changed to other values.
pub fn merge_values(
    base: &Values,
    ours: &Values,
    theirs: &Values,
    sets: &BTreeSet<FieldPath>,
) -> Result<Values, BTreeSet<FieldPath>> {
    let mut merged = Values::new();
    let mut conflicts = BTreeSet::new();
    let fields: BTreeSet<&FieldPath> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .collect();
    for field in fields {
        let b = base.get(field);
        let o = ours.get(field);
        let t = theirs.get(field);
        let branch_wrote = o != b;
        let main_wrote = t != b;
        let value = match (branch_wrote, main_wrote) {
            // Row 1: ours = base, take theirs.
            (false, _) => t.cloned(),
            // Row 2: theirs = base, take ours.
            (true, false) => o.cloned(),
            // Row 3: ours = theirs.
            (true, true) if o == t => o.cloned(),
            // Row 4: a set field.
            (true, true) if sets.contains(field) => set_rule(b, o, t),
            // Row 5: else a conflict.
            (true, true) => {
                conflicts.insert(field.clone());
                None
            }
        };
        if let Some(value) = value {
            merged.insert(field.clone(), value);
        }
    }
    if conflicts.is_empty() {
        Ok(merged)
    } else {
        Err(conflicts)
    }
}

/// `base − removed(ours) − removed(theirs) + added(ours) + added(theirs)`.
fn set_rule(base: Option<&Value>, ours: Option<&Value>, theirs: Option<&Value>) -> Option<Value> {
    let set = |v: Option<&Value>| -> BTreeSet<String> {
        v.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|i| i.as_str().map(str::to_owned))
            .collect()
    };
    let (b, o, t) = (set(base), set(ours), set(theirs));
    let removed: BTreeSet<&String> = b.difference(&o).chain(b.difference(&t)).collect();
    let mut out: BTreeSet<&String> = b.iter().filter(|i| !removed.contains(i)).collect();
    out.extend(o.difference(&b));
    out.extend(t.difference(&b));
    if out.is_empty() && (ours.is_none() || theirs.is_none()) {
        return None;
    }
    Some(Value::Array(
        out.into_iter().map(|s| Value::String(s.clone())).collect(),
    ))
}

/// One record of a branch overlay in the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Touched {
    /// Main at the first touch.
    pub base: Values,
    /// The branch.
    pub ours: Values,
}

/// A space with records on main and one open branch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpaceModel {
    /// The records of main, by number.
    pub main: Vec<Values>,
    /// The records that the open branch touched.
    pub overlay: BTreeMap<usize, Touched>,
    pub sets: BTreeSet<FieldPath>,
}

impl SpaceModel {
    pub fn new(main: Vec<Values>, sets: BTreeSet<FieldPath>) -> Self {
        Self {
            main,
            overlay: BTreeMap::new(),
            sets,
        }
    }

    /// A change of a record on main.
    pub fn edit_main(&mut self, thing: usize, edit: &[FieldEdit]) {
        self.main[thing] = apply(&self.main[thing], edit);
    }

    /// A change of a record on the branch. The first touch copies main into
    /// the base.
    pub fn edit_branch(&mut self, thing: usize, edit: &[FieldEdit]) {
        let main = self.main[thing].clone();
        let touched = self.overlay.entry(thing).or_insert(Touched {
            base: main.clone(),
            ours: main,
        });
        touched.ours = apply(&touched.ours, edit);
    }

    /// The records of main after a join of the branch, or the records and
    /// fields in conflict.
    pub fn forecast(&self) -> Result<Vec<Values>, BTreeSet<(usize, FieldPath)>> {
        let mut merged = self.main.clone();
        let mut conflicts = BTreeSet::new();
        for (thing, touched) in &self.overlay {
            match merge_values(&touched.base, &touched.ours, &self.main[*thing], &self.sets) {
                Ok(values) => merged[*thing] = values,
                Err(fields) => conflicts.extend(fields.into_iter().map(|f| (*thing, f))),
            }
        }
        if conflicts.is_empty() {
            Ok(merged)
        } else {
            Err(conflicts)
        }
    }

    /// Joins the branch when the forecast is clean, and opens a new empty
    /// branch. Else nothing changes.
    pub fn join(&mut self) -> Result<(), BTreeSet<(usize, FieldPath)>> {
        self.main = self.forecast()?;
        self.overlay.clear();
        Ok(())
    }

    /// The records as the branch sees them.
    pub fn on_branch(&self) -> Vec<Values> {
        let mut out = self.main.clone();
        for (thing, touched) in &self.overlay {
            out[*thing] = touched.ours.clone();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn values(v: Value) -> Values {
        serde_json::from_value(v).expect("values")
    }

    #[test]
    fn the_table_rows() {
        let sets = BTreeSet::from(["test/item.tags".parse().expect("path")]);
        let base = values(json!({"test/item.a": "x", "test/item.tags": ["p", "q"]}));
        let ours = values(json!({"test/item.a": "y", "test/item.tags": ["p", "r"]}));
        let theirs = values(json!({"test/item.a": "x", "test/item.tags": ["q", "s"]}));
        let merged = merge_values(&base, &ours, &theirs, &sets).expect("clean");
        assert_eq!(
            merged,
            values(json!({"test/item.a": "y", "test/item.tags": ["r", "s"]}))
        );
        let theirs = values(json!({"test/item.a": "z"}));
        assert_eq!(
            merge_values(&base, &ours, &theirs, &sets)
                .expect_err("conflict")
                .len(),
            1
        );
    }

    #[test]
    fn a_space_joins_its_branch() {
        let a: FieldPath = "test/item.a".parse().expect("path");
        let mut space = SpaceModel::new(vec![Values::new()], BTreeSet::new());
        space.edit_branch(0, &[(a.clone(), Some(json!("x")))]);
        space.edit_main(0, &[(a.clone(), Some(json!("y")))]);
        assert!(space.join().is_err());
        space.edit_branch(0, &[(a.clone(), Some(json!("y")))]);
        space.join().expect("clean");
        assert_eq!(space.main[0][&a], "y");
        assert!(space.overlay.is_empty());
    }
}
