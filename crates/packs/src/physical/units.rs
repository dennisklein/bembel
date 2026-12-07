//! The field type `units` of the Physical pack and the rack unit pools.
//! See `design/words#field-types` and `design/primitives#physical-pack`.

use bembel_core::dto::packs::{Face, Units};
use serde_json::Value;

/// The highest rack unit that a value may name.
pub const MAX_UNIT: i64 = 100;

/// Checks a `units` value and returns its canonical form.
pub fn check(value: &Value) -> Result<Value, String> {
    let units = parse(value)?;
    Ok(to_value(&units))
}

/// Parses a `units` value: `{"from": 12, "to": 15, "face": "front"}`.
pub fn parse(value: &Value) -> Result<Units, String> {
    if !value.is_object() {
        return Err("expected units as an object {from, to, face}".into());
    }
    let units: Units =
        serde_json::from_value(value.clone()).map_err(|e| format!("bad units: {e}"))?;
    if units.from < 1 || units.to > MAX_UNIT {
        return Err(format!("units lie from 1 to {MAX_UNIT}"));
    }
    if units.to < units.from {
        return Err("units need from <= to".into());
    }
    Ok(units)
}

pub fn to_value(units: &Units) -> Value {
    serde_json::to_value(units).unwrap_or_else(|_| unreachable!("plain struct"))
}

/// The pool name of a face.
pub fn pool_name(face: Face) -> &'static str {
    face.as_str()
}

/// The face of a pool name, or `None` for a name that a rack has not.
pub fn face_of(name: &str) -> Option<Face> {
    match name {
        "front" => Some(Face::Front),
        "rear" => Some(Face::Rear),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn units_values() {
        assert_eq!(
            check(&json!({"to": 15, "from": 12, "face": "rear"})).unwrap(),
            json!({"from": 12, "to": 15, "face": "rear"})
        );
        assert_eq!(
            check(&json!({"from": 1, "to": 1})).unwrap(),
            json!({"from": 1, "to": 1})
        );
        for bad in [
            json!({"from": 0, "to": 1}),
            json!({"from": 5, "to": 4}),
            json!({"from": 1, "to": 101}),
            json!({"from": 1, "to": 2, "face": "top"}),
            json!({"from": 1}),
            json!({"from": 1.5, "to": 2}),
            json!("12-15"),
        ] {
            assert!(check(&bad).is_err(), "{bad}");
        }
        assert_eq!(face_of("rear"), Some(Face::Rear));
        assert_eq!(face_of(""), None);
    }
}
