//! The values of an evaluation, and its input and errors.

use std::collections::BTreeMap;
use std::sync::Arc;

use bembel_core::record::{Record, finding_rule};
use bembel_core::time::Timestamp;
use chrono::TimeDelta;

use crate::snapshot::{RuleContext, Snapshot};

/// A value that an expression reads or returns.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Double(f64),
    String(String),
    Bytes(Vec<u8>),
    Timestamp(Timestamp),
    Duration(TimeDelta),
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
    /// A record of the snapshot, as `self` and as a relation result.
    Record(Arc<Record>),
}

impl Value {
    /// The value of a JSON value. A number without fraction is an `Int`.
    pub fn from_json(json: &serde_json::Value) -> Self {
        use serde_json::Value as J;
        match json {
            J::Null => Value::Null,
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => match (n.as_i64(), n.as_u64()) {
                (Some(i), _) => Value::Int(i),
                (None, Some(u)) => Value::UInt(u),
                _ => Value::Double(n.as_f64().unwrap_or(f64::NAN)),
            },
            J::String(s) => Value::String(s.clone()),
            J::Array(items) => Value::List(items.iter().map(Value::from_json).collect()),
            J::Object(map) => Value::Map(
                map.iter()
                    .map(|(k, v)| (k.clone(), Value::from_json(v)))
                    .collect(),
            ),
        }
    }

    /// The JSON form, for computed fields and columns. A record gives its id.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => json!(b),
            Value::Int(i) => json!(i),
            Value::UInt(u) => json!(u),
            Value::Double(d) => json!(d),
            Value::String(s) => json!(s),
            Value::Bytes(b) => json!(b),
            Value::Timestamp(t) => json!(t),
            Value::Duration(d) => json!(bembel_core::time::format_iso_duration(*d)),
            Value::List(items) => items.iter().map(Value::to_json).collect(),
            Value::Map(map) => map.iter().map(|(k, v)| (k.clone(), v.to_json())).collect(),
            Value::Record(record) => json!(record.id),
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// What one evaluation reads.
#[derive(Debug, Clone, Copy)]
pub struct EvalInput<'a> {
    /// The record under check: the variable `self`.
    pub this: &'a Arc<Record>,
    /// The start time of the run. Equal for all records of one run.
    pub now: Timestamp,
    pub ctx: &'a RuleContext,
    /// Screen and query parameters. Only in filters.
    pub params: Option<&'a BTreeMap<String, Value>>,
    /// Relation functions read it, never the database.
    pub snapshot: &'a Snapshot,
}

/// Why an evaluation gives no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    /// An evaluation error, or a lookup that misses the snapshot.
    Error(String),
    /// The runtime budget or the deadline ended the evaluation.
    CostExceeded,
}

impl EvalError {
    /// The name of the finding that the error gives, at level `warning`.
    pub fn finding_rule(&self) -> &'static str {
        match self {
            EvalError::Error(_) => finding_rule::RULE_ERROR,
            EvalError::CostExceeded => finding_rule::RULE_COST_EXCEEDED,
        }
    }
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EvalError::Error(message) => f.write_str(message),
            EvalError::CostExceeded => f.write_str("the evaluation exceeded its budget"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_round_trip() {
        let json = json!({"a": [1, 2.5, "x", true, null], "n": 18446744073709551615u64});
        let value = Value::from_json(&json);
        let Value::Map(map) = &value else {
            panic!("not a map")
        };
        assert_eq!(map["n"], Value::UInt(u64::MAX));
        assert_eq!(value.to_json(), json);
    }
}
