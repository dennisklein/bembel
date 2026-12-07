//! Conversions between record values, [`Value`] and CEL values.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bembel_core::field::FieldType;
use bembel_core::id::{ThingId, Ulid, WordName};
use bembel_core::record::Record;
use bembel_core::time::{SignedDuration, Timestamp, parse_iso_duration};
use cel::Value as Cel;
use cel::objects::{Key, Map};
use serde_json::{Value as Json, json};

use crate::program::{MEMBERS, Program};
use crate::snapshot::Snapshot;
use crate::value::Value;

pub(crate) fn string(text: impl Into<String>) -> Cel {
    Cel::String(Arc::new(text.into()))
}

pub(crate) fn map(entries: impl IntoIterator<Item = (String, Cel)>) -> Cel {
    let map: HashMap<Key, Cel> = entries
        .into_iter()
        .map(|(key, value)| (Key::String(Arc::new(key)), value))
        .collect();
    Cel::Map(Map { map: Arc::new(map) })
}

pub(crate) fn list(items: Vec<Cel>) -> Cel {
    Cel::List(Arc::new(items))
}

/// The CEL value of a point in time. CEL times and durations are values
/// of the `chrono` crate; this module reads and writes them through their
/// serde form, so that only CEL holds that crate.
pub(crate) fn timestamp(time: Timestamp) -> Cel {
    match serde_json::from_value(Json::String(time.to_string())) {
        Ok(time) => Cel::Timestamp(time),
        // The text of a timestamp is always an RFC 3339 time.
        Err(_) => Cel::Null,
    }
}

/// The CEL value of a duration.
pub(crate) fn duration(duration: SignedDuration) -> Cel {
    let parts = json!([duration.as_secs(), duration.subsec_nanos()]);
    match serde_json::from_value(parts) {
        Ok(duration) => Cel::Duration(duration),
        // The parts of a duration of this crate are inside the CEL range.
        Err(_) => Cel::Null,
    }
}

/// A member of a CEL map with string keys.
pub(crate) fn member<'a>(value: &'a Cel, name: &str) -> Option<&'a Cel> {
    match value {
        Cel::Map(map) => map.map.get(&Key::String(Arc::new(name.to_owned()))),
        _ => None,
    }
}

/// The CEL value of a JSON value.
pub(crate) fn from_json(json: &Json) -> Cel {
    match json {
        Json::Null => Cel::Null,
        Json::Bool(b) => Cel::Bool(*b),
        Json::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => Cel::Int(i),
            (None, Some(u)) => Cel::UInt(u),
            _ => Cel::Float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(s) => string(s.clone()),
        Json::Array(items) => list(items.iter().map(from_json).collect()),
        Json::Object(object) => map(object.iter().map(|(k, v)| (k.clone(), from_json(v)))),
    }
}

fn decimal(json: &Json) -> Option<f64> {
    match json {
        Json::String(text) => text.parse().ok(),
        Json::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// The CEL value of a stored field value. The field type gives numbers,
/// times and quantities their CEL type.
pub(crate) fn field_value(json: &Json, ty: Option<FieldType>) -> Cel {
    let typed = match (ty, json) {
        (Some(FieldType::Decimal), json) => decimal(json).map(Cel::Float),
        (Some(FieldType::Timestamp), Json::String(text)) => {
            text.parse::<Timestamp>().ok().map(timestamp)
        }
        (Some(FieldType::Duration), Json::String(text)) => parse_iso_duration(text).map(duration),
        (Some(FieldType::Quantity), Json::Object(object)) => {
            let value = object.get("value").and_then(decimal);
            let unit = object.get("unit").and_then(Json::as_str);
            match (value, unit) {
                (Some(value), Some(unit)) => Some(map([
                    ("value".to_owned(), Cel::Float(value)),
                    ("unit".to_owned(), string(unit)),
                ])),
                _ => None,
            }
        }
        _ => None,
    };
    typed.unwrap_or_else(|| from_json(json))
}

/// The CEL value of a record: its members, and one map of fields for each
/// alias of the shape of its kind. The words of the check, else the
/// snapshot, give the values their type. An expression of an agent never
/// sees a redacted value.
pub(crate) fn record(
    record: &Record,
    program: &Program,
    is_self: bool,
    snapshot: &Snapshot,
) -> Cel {
    let mut entries: BTreeMap<String, BTreeMap<String, Cel>> = BTreeMap::new();
    let mut by_word: HashMap<&WordName, String> = HashMap::new();
    if let Some(shape) = program.shape_of(&record.kind, is_self) {
        for (alias, word) in &shape.aliases {
            if let Some(word) = word {
                entries.insert(alias.clone(), BTreeMap::new());
                by_word.entry(word).or_insert_with(|| alias.clone());
            }
        }
    }
    for (path, json) in &record.values {
        if program.hides(path, snapshot) {
            continue;
        }
        let alias = match by_word.get(&path.word) {
            Some(alias) => alias.clone(),
            None => {
                let alias = path.word.alias();
                let taken = MEMBERS.contains(&alias)
                    || by_word.iter().any(|(w, a)| a == alias && **w != path.word);
                if taken {
                    continue;
                }
                by_word.insert(&path.word, alias.to_owned());
                alias.to_owned()
            }
        };
        let ty = program.field_type(path, snapshot);
        entries
            .entry(alias)
            .or_default()
            .insert(path.field.clone(), field_value(json, ty));
    }
    let mut members = vec![
        ("id".to_owned(), string(record.id.to_string())),
        ("kind".to_owned(), string(record.kind.to_string())),
        ("space".to_owned(), string(record.space.to_string())),
        (
            "state".to_owned(),
            record.state.clone().map_or(Cel::Null, string),
        ),
        ("sketch".to_owned(), Cel::Bool(record.sketch)),
        (
            "estimates".to_owned(),
            list(
                record
                    .estimates
                    .iter()
                    .map(|p| string(p.to_string()))
                    .collect(),
            ),
        ),
    ];
    members.extend(
        entries
            .into_iter()
            .map(|(alias, fields)| (alias, map(fields))),
    );
    map(members)
}

/// The thing of a record value: the ULID of its `id` member.
pub(crate) fn thing_of(value: &Cel) -> Option<Ulid> {
    match (member(value, "id"), member(value, "kind")) {
        (Some(Cel::String(id)), Some(Cel::String(_))) => {
            id.parse::<ThingId>().ok().map(|id| id.ulid)
        }
        _ => None,
    }
}

/// The [`Value`] of a CEL value. A record value becomes a
/// [`Value::Record`] when the snapshot or `this` holds the record.
pub(crate) fn to_value(
    value: &Cel,
    snapshot: &Snapshot,
    this: &Arc<Record>,
) -> Result<Value, String> {
    Ok(match value {
        Cel::Null => Value::Null,
        Cel::Bool(b) => Value::Bool(*b),
        Cel::Int(i) => Value::Int(*i),
        Cel::UInt(u) => Value::UInt(*u),
        Cel::Float(d) => Value::Double(*d),
        Cel::String(s) => Value::String(s.to_string()),
        Cel::Bytes(b) => Value::Bytes(b.to_vec()),
        // The methods of the CEL time values need no name of their crate.
        Cel::Duration(d) => Value::Duration(SignedDuration::new(d.num_seconds(), d.subsec_nanos())),
        Cel::Timestamp(t) => {
            let nanos = SignedDuration::from_nanos(i64::from(t.timestamp_subsec_nanos()));
            match Timestamp::from_second(t.timestamp()) {
                Some(time) => Value::Timestamp(time + nanos),
                None => return Err("a timestamp is outside the Bembel range".to_owned()),
            }
        }
        Cel::List(items) => Value::List(
            items
                .iter()
                .map(|item| to_value(item, snapshot, this))
                .collect::<Result<_, _>>()?,
        ),
        Cel::Map(object) => {
            if let Some(thing) = thing_of(value) {
                if thing == this.id.ulid {
                    return Ok(Value::Record(this.clone()));
                }
                if let Some(record) = snapshot.record(thing) {
                    return Ok(Value::Record(record.clone()));
                }
            }
            let mut out = BTreeMap::new();
            for (key, item) in object.map.iter() {
                let key = match key {
                    Key::String(s) => s.to_string(),
                    Key::Int(i) => i.to_string(),
                    Key::Uint(u) => u.to_string(),
                    Key::Bool(b) => b.to_string(),
                };
                out.insert(key, to_value(item, snapshot, this)?);
            }
            Value::Map(out)
        }
        other => return Err(format!("the value {other:?} has no Bembel form")),
    })
}

/// The CEL value of a [`Value`].
pub(crate) fn to_cel(value: &Value, program: &Program, snapshot: &Snapshot) -> Cel {
    match value {
        Value::Null => Cel::Null,
        Value::Bool(b) => Cel::Bool(*b),
        Value::Int(i) => Cel::Int(*i),
        Value::UInt(u) => Cel::UInt(*u),
        Value::Double(d) => Cel::Float(*d),
        Value::String(s) => string(s.clone()),
        Value::Bytes(b) => Cel::Bytes(Arc::new(b.clone())),
        Value::Timestamp(t) => timestamp(*t),
        Value::Duration(d) => duration(*d),
        Value::List(items) => list(items.iter().map(|v| to_cel(v, program, snapshot)).collect()),
        Value::Map(entries) => map(entries
            .iter()
            .map(|(k, v)| (k.clone(), to_cel(v, program, snapshot)))),
        Value::Record(r) => record(r, program, false, snapshot),
    }
}

/// The count of records in a value, for the runtime budget.
pub(crate) fn record_count(value: &Value) -> u64 {
    match value {
        Value::Record(_) => 1,
        Value::List(items) => items.iter().map(record_count).sum(),
        _ => 0,
    }
}

/// The largest string or bytes value of a value, in bytes.
pub(crate) fn longest_string(value: &Value) -> usize {
    match value {
        Value::String(s) => s.len(),
        Value::Bytes(b) => b.len(),
        Value::List(items) => items.iter().map(longest_string).max().unwrap_or(0),
        Value::Map(entries) => entries
            .iter()
            .map(|(k, v)| k.len().max(longest_string(v)))
            .max()
            .unwrap_or(0),
        _ => 0,
    }
}
