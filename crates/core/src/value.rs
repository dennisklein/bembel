//! Record values, the patch rules and the value check of each field type.
//! See `design/words#field-types` and `design/branch-and-join#patch-rules`.

use std::collections::{BTreeMap, BTreeSet};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::field::{FieldDef, FieldType, Max};
use crate::id::{FieldPath, ThingId, WordRef};
use crate::limits;
use crate::problem::{FieldError, Problem};
use crate::time::{SignedDuration, Timestamp, parse_clock_time, parse_iso_duration};
use crate::units;

/// The values of one record, keyed by field path.
pub type Values = BTreeMap<FieldPath, Value>;

/// The value that replaces a `sensitive` or `secret-ref` value for an agent.
pub const REDACTED: &str = "[redacted]";

/// A change of record values. A field that is absent from `set` and `unset`
/// stays as it is. A JSON `null` in `set` is an error.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Patch<'a> {
    pub set: &'a Values,
    pub unset: &'a [FieldPath],
}

impl Patch<'_> {
    /// Checks the patch rules. `pointer` is the JSON pointer of the command.
    pub fn check(&self, pointer: &str) -> Result<(), Problem> {
        let mut errors = Vec::new();
        for (path, value) in self.set {
            if value.is_null() {
                errors.push(FieldError {
                    pointer: format!("{pointer}/set/{}", escape_pointer(&path.to_string())),
                    message: "null is not a value; use unset to remove a field".into(),
                });
            }
            if self.unset.contains(path) {
                errors.push(FieldError {
                    pointer: format!("{pointer}/unset"),
                    message: format!("{path} is in set and in unset"),
                });
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Problem::validation_errors(errors))
        }
    }

    /// Applies the patch to the values of a record.
    pub fn apply(&self, values: &mut Values) {
        for (path, value) in self.set {
            values.insert(path.clone(), value.clone());
        }
        for path in self.unset {
            values.remove(path);
        }
    }
}

/// Escapes one segment of a JSON pointer (RFC 6901).
pub fn escape_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

/// What the value check must know from outside the field definition.
pub trait ValueContext {
    /// True when the list holds the value. `None` when the list is unknown.
    fn list_has(&self, list: &WordRef, value: &str) -> Option<bool>;

    /// The allowed URI schemes of `secret-ref` fields.
    fn secret_ref_schemes(&self) -> &[String];

    /// Checks a value of a pack type and returns its canonical form.
    fn pack_value(&self, ty: FieldType, value: &Value) -> Result<Value, String>;
}

/// A context with no lists, the default schemes and no pack.
#[derive(Debug, Clone)]
pub struct BaseContext {
    pub schemes: Vec<String>,
}

impl Default for BaseContext {
    fn default() -> Self {
        Self {
            schemes: vec!["vault".into(), "k8s".into()],
        }
    }
}

impl ValueContext for BaseContext {
    fn list_has(&self, _: &WordRef, _: &str) -> Option<bool> {
        None
    }

    fn secret_ref_schemes(&self) -> &[String] {
        &self.schemes
    }

    fn pack_value(&self, ty: FieldType, _: &Value) -> Result<Value, String> {
        Err(format!("the type {ty} needs a pack"))
    }
}

fn string<'a>(value: &'a Value, what: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("expected {what} as a string"))
}

fn check_decimal(text: &str) -> Result<(), String> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(whole) || !all_digits(fraction) {
        return Err(format!("{text:?} is not a decimal"));
    }
    let count = whole.len()
        + if digits.contains('.') {
            fraction.len()
        } else {
            0
        };
    if count > 38 {
        return Err("a decimal has at most 38 digits".into());
    }
    Ok(())
}

fn check_object<'a>(
    value: &'a Value,
    what: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a Map<String, Value>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("expected {what} as an object"))?;
    for key in required {
        if !object.contains_key(*key) {
            return Err(format!("{what} needs the member {key:?}"));
        }
    }
    for key in object.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return Err(format!("{what} has no member {key:?}"));
        }
    }
    Ok(object)
}

/// Checks one value against its field definition and returns the canonical
/// form. The engine checks reference targets and JSON Schemas itself.
pub fn check_value(def: &FieldDef, value: &Value, cx: &dyn ValueContext) -> Result<Value, String> {
    if value.is_null() {
        return Err("null is not a value".into());
    }
    match def.ty {
        FieldType::String => {
            let text = string(value, "a string")?;
            if text.len() > limits::STRING_BYTES {
                return Err("a string has at most 1 KiB".into());
            }
            if let Some(pattern) = &def.pattern {
                let regex = Regex::new(pattern).map_err(|e| format!("bad pattern: {e}"))?;
                if !regex.is_match(text) {
                    return Err(format!("{text:?} does not match {pattern:?}"));
                }
            }
            Ok(value.clone())
        }
        FieldType::Text => {
            let text = string(value, "a text")?;
            if text.len() > limits::TEXT_BYTES {
                return Err("a text has at most 64 KiB".into());
            }
            Ok(value.clone())
        }
        FieldType::Integer => {
            let n = value
                .as_i64()
                .ok_or("expected a signed 64-bit integer".to_owned())?;
            if def.min.is_some_and(|min| n < min) {
                return Err(format!("{n} is below the minimum"));
            }
            if matches!(def.max, Some(Max::N(max)) if n > max) {
                return Err(format!("{n} is above the maximum"));
            }
            Ok(json!(n))
        }
        FieldType::Decimal => {
            check_decimal(string(value, "a decimal")?)?;
            Ok(value.clone())
        }
        FieldType::Boolean => value
            .is_boolean()
            .then(|| value.clone())
            .ok_or("expected a boolean".into()),
        FieldType::Date => {
            let text = string(value, "a date")?;
            // The parser of `jiff` also takes `20261207` and a date with a
            // time; the field stores its text, so only `YYYY-MM-DD` passes.
            let full_date = text.len() == 10
                && text.bytes().enumerate().all(|(i, b)| match i {
                    4 | 7 => b == b'-',
                    _ => b.is_ascii_digit(),
                });
            if !full_date || text.parse::<jiff::civil::Date>().is_err() {
                return Err(format!("{text:?} is not an RFC 3339 full date"));
            }
            Ok(value.clone())
        }
        FieldType::Timestamp => {
            let text = string(value, "a timestamp")?;
            let time: Timestamp = text
                .parse()
                .map_err(|_| format!("{text:?} is not an RFC 3339 time"))?;
            Ok(json!(time.to_string()))
        }
        FieldType::Duration => {
            let text = string(value, "a duration")?;
            parse_iso_duration(text).ok_or(format!("{text:?} is not an ISO 8601 duration"))?;
            Ok(value.clone())
        }
        FieldType::Quantity => {
            let object = check_object(value, "a quantity", &["value", "unit"], &[])?;
            check_decimal(string(&object["value"], "the value")?)?;
            let unit = string(&object["unit"], "the unit")?;
            match &def.unit {
                Some(field_unit) if units::same_dimension(unit, field_unit) => Ok(value.clone()),
                Some(field_unit) => Err(format!(
                    "the unit {unit:?} is not in the dimension of {field_unit:?}"
                )),
                None if units::dimension(unit).is_some() => Ok(value.clone()),
                None => Err(format!("unknown unit {unit:?}")),
            }
        }
        FieldType::Enum => {
            let text = string(value, "a list value")?;
            check_list_value(def, text, cx)?;
            Ok(value.clone())
        }
        FieldType::Set => {
            let items = value.as_array().ok_or("expected an array".to_owned())?;
            if items.len() > limits::LIST_ITEMS {
                return Err("a set has at most 1000 values".into());
            }
            let mut seen = BTreeSet::new();
            for item in items {
                let text = string(item, "a set value")?;
                if def.list.is_some() {
                    check_list_value(def, text, cx)?;
                }
                if !seen.insert(text) {
                    return Err(format!("{text:?} is in the set twice"));
                }
            }
            // A set has no order. The canonical form is sorted.
            Ok(json!(seen))
        }
        FieldType::Ref => {
            let text = string(value, "a thing id")?;
            let id: ThingId = text
                .parse()
                .map_err(|_| format!("{text:?} is no thing id"))?;
            Ok(json!(id.to_string()))
        }
        FieldType::Url => {
            let text = string(value, "a URL")?;
            let url = url::Url::parse(text).map_err(|e| format!("{text:?}: {e}"))?;
            if !matches!(url.scheme(), "https" | "http") {
                return Err("a URL uses https or http".into());
            }
            Ok(value.clone())
        }
        FieldType::Json => {
            if !value.is_object() {
                return Err("expected an object".into());
            }
            if value.to_string().len() > limits::JSON_BYTES {
                return Err("a json value has at most 16 KiB".into());
            }
            Ok(value.clone())
        }
        FieldType::SecretRef => {
            let text = string(value, "a secret reference")?;
            let scheme = text.split_once(':').map(|(scheme, _)| scheme);
            match scheme {
                Some(s) if cx.secret_ref_schemes().iter().any(|allowed| allowed == s) => {
                    Ok(value.clone())
                }
                _ => Err("the URI scheme of the secret reference is not allowed".into()),
            }
        }
        FieldType::Window => {
            let object = check_object(value, "a window", &["rrule", "start", "duration"], &["tz"])?;
            string(&object["rrule"], "the rrule")?;
            let start = string(&object["start"], "the start")?;
            parse_clock_time(start).ok_or(format!("{start:?} is not a time HH:MM"))?;
            let duration = string(&object["duration"], "the duration")?;
            let length = parse_iso_duration(duration)
                .ok_or(format!("{duration:?} is not an ISO 8601 duration"))?;
            if length <= SignedDuration::ZERO || length > limits::window_max() {
                return Err(format!(
                    "the duration {duration:?} of a window is not between 0 and {} days",
                    limits::WINDOW_DAYS
                ));
            }
            if let Some(tz) = object.get("tz") {
                string(tz, "the time zone")?;
            }
            Ok(value.clone())
        }
        FieldType::Ip | FieldType::Cidr | FieldType::Mac | FieldType::Units => {
            cx.pack_value(def.ty, value)
        }
    }
}

fn check_list_value(def: &FieldDef, text: &str, cx: &dyn ValueContext) -> Result<(), String> {
    let list = def.list.as_ref().ok_or("the field names no list")?;
    match cx.list_has(list, text) {
        Some(true) => Ok(()),
        Some(false) => Err(format!("{text:?} is not a value of {list}")),
        None => Err(format!("the list {list} is unknown")),
    }
}

/// The canonical text of a key or a unique value, as `thing_key` and
/// `record_unique` store it.
pub fn canonical_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lists;

    impl ValueContext for Lists {
        fn list_has(&self, list: &WordRef, value: &str) -> Option<bool> {
            (list.to_string() == "facility/airflow")
                .then(|| ["front-to-back", "back-to-front"].contains(&value))
        }

        fn secret_ref_schemes(&self) -> &[String] {
            &[]
        }

        fn pack_value(&self, _: FieldType, value: &Value) -> Result<Value, String> {
            Ok(value.clone())
        }
    }

    fn def(yaml: &str) -> FieldDef {
        crate::yaml::from_str(yaml).unwrap()
    }

    fn check(yaml: &str, value: Value) -> Result<Value, String> {
        check_value(&def(yaml), &value, &BaseContext::default())
    }

    #[test]
    fn null_in_set_is_an_error() {
        let path: FieldPath = "physical/device.name".parse().unwrap();
        let set = Values::from([(path.clone(), Value::Null)]);
        let patch = Patch {
            set: &set,
            unset: &[],
        };
        let problem = patch.check("/commands/0").unwrap_err();
        assert_eq!(problem.status, 422);
        assert_eq!(
            problem.extra["errors"][0]["pointer"],
            "/commands/0/set/physical~1device.name"
        );
    }

    #[test]
    fn absent_stays_and_unset_removes() {
        let name: FieldPath = "physical/device.name".parse().unwrap();
        let role: FieldPath = "physical/device.role".parse().unwrap();
        let serial: FieldPath = "physical/device.serial".parse().unwrap();
        let mut values = Values::from([
            (name.clone(), json!("gpu-017")),
            (role.clone(), json!("gpu-node")),
            (serial.clone(), json!("S1")),
        ]);
        let set = Values::from([(name.clone(), json!("gpu-018"))]);
        let unset = [role.clone()];
        let patch = Patch {
            set: &set,
            unset: &unset,
        };
        patch.check("").unwrap();
        patch.apply(&mut values);
        assert_eq!(values[&name], "gpu-018");
        assert!(!values.contains_key(&role));
        assert_eq!(values[&serial], "S1");
    }

    #[test]
    fn set_and_unset_of_one_path_is_an_error() {
        let name: FieldPath = "physical/device.name".parse().unwrap();
        let set = Values::from([(name.clone(), json!("a"))]);
        let unset = [name];
        let patch = Patch {
            set: &set,
            unset: &unset,
        };
        assert!(patch.check("").is_err());
    }

    #[test]
    fn base_types() {
        assert!(
            check(
                "{type: string, pattern: '^[a-z0-9.-]+$'}",
                json!("cn-017.example.org")
            )
            .is_ok()
        );
        assert!(check("{type: string, pattern: '^[a-z0-9.-]+$'}", json!("CN")).is_err());
        assert!(check("{type: string}", json!("x".repeat(1025))).is_err());
        assert!(check("{type: integer, min: 1, max: 4094}", json!(4094)).is_ok());
        assert!(check("{type: integer, min: 1, max: 4094}", json!(0)).is_err());
        assert!(check("{type: integer}", json!(1.5)).is_err());
        assert!(check("{type: decimal}", json!("2.40")).is_ok());
        assert!(check("{type: decimal}", json!(2.4)).is_err());
        assert!(check("{type: decimal}", json!("1e3")).is_err());
        assert!(check("{type: boolean}", json!(true)).is_ok());
        assert!(check("{type: date}", json!("2026-02-30")).is_err());
        assert!(check("{type: date}", json!("2026-02-28")).is_ok());
        for other in [
            "20261207",
            "2026-12-07T10:00:00",
            "2026-12-07 10:00",
            "2026-12-07[Europe/Berlin]",
            "2026-1-7",
            "+2026-12-07",
            " 2026-12-07",
        ] {
            assert!(check("{type: date}", json!(other)).is_err(), "{other}");
        }
        assert!(check("{type: duration}", json!("PT10M")).is_ok());
        assert!(check("{type: url}", json!("https://example.org/a")).is_ok());
        assert!(check("{type: url}", json!("ftp://example.org/a")).is_err());
        assert!(check("{type: json}", json!({"a": 1})).is_ok());
        assert!(check("{type: json}", json!([1])).is_err());
        assert!(check("{type: string}", Value::Null).is_err());
    }

    #[test]
    fn timestamps_become_utc() {
        assert_eq!(
            check("{type: timestamp}", json!("2026-11-04T19:02:41+01:00")).unwrap(),
            "2026-11-04T18:02:41Z"
        );
        // The fraction keeps 3, 6 or 9 digits, as stored values have it.
        assert_eq!(
            check("{type: timestamp}", json!("2026-11-04T19:02:41.5+01:00")).unwrap(),
            "2026-11-04T18:02:41.500Z"
        );
    }

    #[test]
    fn quantities_stay_in_the_dimension() {
        let q = |unit: &str| json!({"value": "2.4", "unit": unit});
        assert!(check("{type: quantity, unit: W}", q("kW")).is_ok());
        assert!(check("{type: quantity, unit: W}", q("mm")).is_err());
        assert!(
            check(
                "{type: quantity, unit: W}",
                json!({"value": 2.4, "unit": "W"})
            )
            .is_err()
        );
        assert!(check("{type: quantity, unit: W}", json!({"value": "2.4"})).is_err());
    }

    #[test]
    fn lists_and_sets() {
        let airflow = def("{type: enum, list: facility/airflow}");
        assert!(check_value(&airflow, &json!("front-to-back"), &Lists).is_ok());
        assert!(check_value(&airflow, &json!("sideways"), &Lists).is_err());
        let tags = def("{type: set}");
        assert_eq!(
            check_value(&tags, &json!(["b", "a"]), &Lists).unwrap(),
            json!(["a", "b"])
        );
        assert!(check_value(&tags, &json!(["a", "a"]), &Lists).is_err());
    }

    #[test]
    fn refs_secret_refs_and_windows() {
        assert!(
            check(
                "{type: ref, target: physical/rack}",
                json!("dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W")
            )
            .is_ok()
        );
        assert!(check("{type: ref, target: physical/rack}", json!("rack-7")).is_err());
        assert!(check("{type: secret-ref}", json!("vault:kv/hpc/bmc#password")).is_ok());
        assert!(check("{type: secret-ref}", json!("file:/etc/passwd")).is_err());
        let window = json!({"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "Europe/Berlin"});
        assert!(check("{type: window}", window).is_ok());
        // A one-digit hour stays as it is.
        let early = json!({"rrule": "FREQ=DAILY", "start": "2:00", "duration": "PT1H"});
        assert_eq!(check("{type: window}", early.clone()).unwrap(), early);
        assert!(
            check(
                "{type: window}",
                json!({"rrule": "FREQ=WEEKLY", "start": "6 am", "duration": "PT2H"})
            )
            .is_err()
        );
        assert!(check("{type: ip}", json!("192.0.2.1")).is_err());
    }
}
