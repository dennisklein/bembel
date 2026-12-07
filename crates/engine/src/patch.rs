//! The patch rules of record commands: `set`, `unset`, `estimate`, `final`,
//! `sketch` and `expect_seq`. See `design/branch-and-join#patch-rules`.
//!
//! The functions of this module read no database. The command code checks
//! reference targets and the primitives after them.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::field::{FieldDef, FieldType};
use bembel_core::id::{FieldPath, WordName};
use bembel_core::problem::{Code, FieldError, Problem};
use bembel_core::value::{Patch, ValueContext, check_value, escape_pointer};
use bembel_core::word::WordState;
use bembel_core::{Result, Values, limits};
use serde_json::Value;

use crate::pack::RecordState;
use crate::wordset::WordSet;

/// The fields that a record of a kind can hold, by path: the fields of the
/// kind and of the aspects that apply to it.
pub type Fields = BTreeMap<FieldPath, FieldDef>;

/// The fields of a kind with the fields of its aspects.
pub fn fields_of(words: &WordSet, kind: &WordName) -> Fields {
    words
        .fields_of(kind)
        .into_iter()
        .map(|(path, def)| (path, def.clone()))
        .collect()
}

/// The JSON pointer of a value in `set`.
pub fn set_pointer(pointer: &str, path: &FieldPath) -> String {
    format!("{pointer}/set/{}", escape_pointer(&path.to_string()))
}

/// Checks the values of `set` and returns their canonical form. A path of a
/// word that the branch does not hold gives `422 word.unknown`; all other
/// errors give one `422 validation.failed` with a pointer for each value.
pub fn check_set(words: &WordSet, fields: &Fields, set: &Values, pointer: &str) -> Result<Values> {
    let mut out = Values::new();
    let mut errors = Vec::new();
    for (path, value) in set {
        let at = set_pointer(pointer, path);
        let Some(word) = words.get(&path.word) else {
            return Err(Problem::new(Code::WordUnknown)
                .detail(format!("the branch holds no word {}", path.word))
                .with("pointer", at));
        };
        let mut fail = |message: String| {
            errors.push(FieldError {
                pointer: at.clone(),
                message,
            })
        };
        let Some(def) = fields.get(path) else {
            fail(format!("{path} is not a field of the record"));
            continue;
        };
        if word.state == WordState::Retired {
            fail(format!(
                "the word {} is retired and takes no new values",
                path.word
            ));
            continue;
        }
        if !def.is_writable() {
            fail(format!("{path} is read only"));
            continue;
        }
        match check_one(def, value, words) {
            Ok(canonical) => {
                out.insert(path.clone(), canonical);
            }
            Err(message) => fail(message),
        }
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(Problem::validation_errors(errors))
    }
}

/// Checks one value with its field definition, with the JSON Schema of a
/// `json` field.
pub fn check_one(def: &FieldDef, value: &Value, cx: &dyn ValueContext) -> Result<Value, String> {
    let canonical = check_value(def, value, cx)?;
    if def.ty == FieldType::Json
        && let Some(schema) = &def.schema
    {
        let validator =
            jsonschema::validator_for(schema).map_err(|e| format!("bad field schema: {e}"))?;
        if let Some(error) = validator.iter_errors(&canonical).next() {
            return Err(format!("the value does not match the schema: {error}"));
        }
    }
    Ok(canonical)
}

/// The change of one record by one command.
#[derive(Debug, Clone, Copy)]
pub struct Edit<'a> {
    /// Canonical values from [`check_set`].
    pub set: &'a Values,
    pub unset: &'a [FieldPath],
    pub estimate: &'a [FieldPath],
    pub final_: &'a [FieldPath],
    pub sketch: Option<bool>,
}

impl Edit<'_> {
    /// An edit that only sets values.
    pub fn set(set: &Values) -> Edit<'_> {
        Edit {
            set,
            unset: &[],
            estimate: &[],
            final_: &[],
            sketch: None,
        }
    }
}

/// Applies an edit to the state of a record and checks the result.
/// `pointer` is the JSON pointer of the command.
pub fn apply(
    before: &RecordState,
    edit: &Edit<'_>,
    fields: &Fields,
    pointer: &str,
) -> Result<RecordState> {
    Patch {
        set: edit.set,
        unset: edit.unset,
    }
    .check(pointer)?;
    let mut errors = Vec::new();
    for path in edit.unset {
        if !fields.contains_key(path) && !before.values.contains_key(path) {
            errors.push(FieldError {
                pointer: format!("{pointer}/unset"),
                message: format!("{path} is not a field of the record"),
            });
        }
    }
    if !errors.is_empty() {
        return Err(Problem::validation_errors(errors));
    }
    let mut after = before.clone();
    Patch {
        set: edit.set,
        unset: edit.unset,
    }
    .apply(&mut after.values);

    let mut estimates: BTreeSet<FieldPath> = after.estimates.iter().cloned().collect();
    for path in edit.final_.iter().chain(edit.unset) {
        estimates.remove(path);
    }
    for path in edit.estimate {
        if edit.final_.contains(path) {
            return Err(Problem::validation(
                format!("{pointer}/final"),
                format!("{path} is in estimate and in final"),
            ));
        }
        estimates.insert(path.clone());
    }
    after.estimates = estimates.into_iter().collect();

    match edit.sketch {
        Some(true) if !before.sketch => {
            return Err(Problem::validation(
                format!("{pointer}/sketch"),
                "a record does not become a sketch again",
            ));
        }
        Some(sketch) => after.sketch = sketch,
        None => {}
    }
    finish(&after, fields, pointer)?;
    Ok(after)
}

/// Checks the state of a new or changed record: each estimate has a value,
/// a record that is not a sketch has all required fields, and the size and
/// aspect limits hold.
pub fn finish(state: &RecordState, fields: &Fields, pointer: &str) -> Result<()> {
    let mut errors = Vec::new();
    for path in &state.estimates {
        if !state.values.contains_key(path) {
            errors.push(FieldError {
                pointer: format!("{pointer}/estimate"),
                message: format!("{path} has no value to estimate"),
            });
        }
    }
    if !state.sketch {
        for path in missing(fields, &state.values) {
            errors.push(FieldError {
                pointer: set_pointer(pointer, &path),
                message: format!("{path} is required; a sketch may miss it"),
            });
        }
    }
    let bytes = serde_json::to_vec(&state.values).map_or(usize::MAX, |b| b.len());
    if bytes > limits::RECORD_BYTES {
        errors.push(FieldError {
            pointer: format!("{pointer}/set"),
            message: "the values of a record have at most 256 KiB".into(),
        });
    }
    let words: BTreeSet<&WordName> = state.values.keys().map(|p| &p.word).collect();
    if words.len() > limits::ASPECTS_PER_RECORD + 1 {
        errors.push(FieldError {
            pointer: format!("{pointer}/set"),
            message: "a record has at most 64 aspects".into(),
        });
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Problem::validation_errors(errors))
    }
}

/// The required fields without a value. A field with `from` counts as set
/// when its `ref` field has a value.
pub fn missing(fields: &Fields, values: &Values) -> Vec<FieldPath> {
    fields
        .iter()
        .filter(|(_, def)| def.required && def.is_writable())
        .filter(|(path, _)| !values.contains_key(*path))
        .filter(|(path, def)| {
            let source = def.from.as_deref().and_then(|from| {
                let field = from.split('.').next().unwrap_or(from);
                FieldPath::new(path.word.clone(), field).ok()
            });
            !source.is_some_and(|source| values.contains_key(&source))
        })
        .map(|(path, _)| path.clone())
        .collect()
}

/// The default values of the fields of a kind.
pub fn defaults(fields: &Fields) -> Values {
    fields
        .iter()
        .filter(|(_, def)| def.is_writable())
        .filter_map(|(path, def)| Some((path.clone(), def.default.clone()?)))
        .collect()
}

/// `expect_seq`: the command fails with `409 record.changed` when the record
/// changed after that `seq`.
pub fn check_expect_seq(seq: i64, expect: Option<i64>) -> Result<()> {
    match expect {
        Some(expect) if seq > expect => Err(Problem::new(Code::RecordChanged)
            .detail(format!(
                "the record changed at seq {seq}, after seq {expect}"
            ))
            .with("seq", seq)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static EMPTY: Values = Values::new();
    use bembel_core::word::{Declaration, Word};
    use serde_json::json;

    fn word(json: Value) -> Word {
        let declaration: Declaration = serde_json::from_value(json).unwrap();
        Word {
            name: declaration.name().clone(),
            wtype: declaration.word_type(),
            release: 1,
            revision: 1,
            state: WordState::Active,
            published: false,
            seq: 1,
            declaration,
        }
    }

    fn words() -> WordSet {
        let mut retired = word(json!({"word": "aspect", "name": "config/old",
            "description": "Old data.", "applies_to": ["config/host"],
            "fields": {"note": {"type": "string"}}}));
        retired.state = WordState::Retired;
        WordSet::new(
            "cfg".parse().unwrap(),
            [
                word(
                    json!({"word": "kind", "name": "config/host", "description": "A host.",
                    "fields": {
                        "fqdn": {"type": "string", "required": true},
                        "cores": {"type": "integer", "min": 1, "default": 1},
                        "kernel": {"type": "string", "mode": "observed", "sources": ["ansible"]},
                        "device": {"type": "ref"},
                        "type-height": {"type": "integer", "required": true, "from": "device.height"},
                        "meta": {"type": "json", "schema": {"type": "object", "required": ["a"]}}
                    }}),
                ),
                retired,
            ],
        )
    }

    fn path(text: &str) -> FieldPath {
        text.parse().unwrap()
    }

    fn values(json: Value) -> Values {
        serde_json::from_value(json).unwrap()
    }

    fn host() -> Fields {
        fields_of(&words(), &"config/host".parse().unwrap())
    }

    #[test]
    fn set_values_are_checked_and_canonical() {
        let words = words();
        let set = values(json!({"config/host.fqdn": "cn-1.example.org", "config/host.cores": 4}));
        let out = check_set(&words, &host(), &set, "/commands/0").unwrap();
        assert_eq!(out, set);

        let bad = values(json!({"config/host.cores": 0, "config/host.kernel": "6.1",
            "config/host.colour": "red", "config/old.note": "x"}));
        let problem = check_set(&words, &host(), &bad, "/commands/2").unwrap_err();
        assert_eq!(problem.code, Code::ValidationFailed);
        let errors = problem.extra["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 4);
        assert_eq!(errors[0]["pointer"], "/commands/2/set/config~1host.colour");

        let unknown = values(json!({"config/vm.name": "x"}));
        let problem = check_set(&words, &host(), &unknown, "/commands/0").unwrap_err();
        assert_eq!(problem.code, Code::WordUnknown);
    }

    #[test]
    fn json_fields_follow_their_schema() {
        let words = words();
        let good = values(json!({"config/host.meta": {"a": 1}}));
        assert!(check_set(&words, &host(), &good, "").is_ok());
        let bad = values(json!({"config/host.meta": {"b": 1}}));
        assert!(check_set(&words, &host(), &bad, "").is_err());
    }

    #[test]
    fn absent_fields_stay_and_null_is_refused() {
        let before = RecordState {
            values: values(
                json!({"config/host.fqdn": "a.example.org", "config/host.cores": 2,
                "config/host.type-height": 2}),
            ),
            ..RecordState::default()
        };
        let set = values(json!({"config/host.cores": 8}));
        let after = apply(&before, &Edit::set(&set), &host(), "/commands/0").unwrap();
        assert_eq!(after.values[&path("config/host.fqdn")], "a.example.org");
        assert_eq!(after.values[&path("config/host.cores")], 8);

        let null = values(json!({"config/host.cores": null}));
        let problem = apply(&before, &Edit::set(&null), &host(), "/commands/0").unwrap_err();
        assert_eq!(problem.code, Code::ValidationFailed);
        assert_eq!(
            problem.extra["errors"][0]["pointer"],
            "/commands/0/set/config~1host.cores"
        );

        let unset = [path("config/host.cores")];
        let edit = Edit {
            unset: &unset,
            ..Edit::set(&EMPTY)
        };
        let after = apply(&before, &edit, &host(), "").unwrap();
        assert!(!after.values.contains_key(&unset[0]));
    }

    #[test]
    fn required_fields_and_sketches() {
        let sketch = RecordState {
            values: values(json!({"config/host.cores": 2})),
            sketch: true,
            ..RecordState::default()
        };
        assert!(finish(&sketch, &host(), "").is_ok());
        let end = Edit {
            sketch: Some(false),
            ..Edit::set(&EMPTY)
        };
        let problem = apply(&sketch, &end, &host(), "/commands/1").unwrap_err();
        let errors = problem.extra["errors"].as_array().unwrap();
        // `type-height` comes from `device`, which is also missing.
        assert_eq!(errors.len(), 2);

        let set = values(json!({"config/host.fqdn": "a.example.org",
            "config/host.device": "dc1/phy:device/01JF3Z7T5K8M2Q9W4X6Y1B0C3D"}));
        let done = apply(&sketch, &Edit { set: &set, ..end }, &host(), "").unwrap();
        assert!(!done.sketch);

        let again = Edit {
            sketch: Some(true),
            ..Edit::set(&EMPTY)
        };
        assert!(apply(&done, &again, &host(), "").is_err());

        let unset = [path("config/host.fqdn")];
        let drop = Edit {
            unset: &unset,
            ..Edit::set(&EMPTY)
        };
        assert!(apply(&done, &drop, &host(), "").is_err());
    }

    #[test]
    fn estimates_need_values_and_final_removes_them() {
        let before = RecordState {
            values: values(json!({"config/host.cores": 2})),
            sketch: true,
            ..RecordState::default()
        };
        let cores = [path("config/host.cores")];
        let fqdn = [path("config/host.fqdn")];
        let mark = Edit {
            estimate: &cores,
            ..Edit::set(&EMPTY)
        };
        let marked = apply(&before, &mark, &host(), "").unwrap();
        assert_eq!(marked.estimates, cores);
        let no_value = Edit {
            estimate: &fqdn,
            ..Edit::set(&EMPTY)
        };
        assert!(apply(&before, &no_value, &host(), "").is_err());
        let done = Edit {
            final_: &cores,
            ..Edit::set(&EMPTY)
        };
        assert!(
            apply(&marked, &done, &host(), "")
                .unwrap()
                .estimates
                .is_empty()
        );
        let both = Edit {
            estimate: &cores,
            final_: &cores,
            ..Edit::set(&EMPTY)
        };
        assert!(apply(&marked, &both, &host(), "").is_err());
    }

    #[test]
    fn defaults_and_expect_seq() {
        assert_eq!(defaults(&host()), values(json!({"config/host.cores": 1})));
        assert!(check_expect_seq(7, Some(7)).is_ok());
        assert!(check_expect_seq(7, None).is_ok());
        let problem = check_expect_seq(8, Some(7)).unwrap_err();
        assert_eq!((problem.status, problem.code), (409, Code::RecordChanged));
    }
}
