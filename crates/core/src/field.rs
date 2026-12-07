//! Field types and field definitions. See `design/words#field-definition`
//! and `design/words#field-types`.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::id::WordRef;
use crate::macros::text_enum;
use crate::record::Level;

text_enum! {
    /// The type of a field. `ip`, `cidr` and `mac` come from the Network
    /// pack; `units` comes from the Physical pack.
    FieldType, "field type" {
        String => "string",
        Text => "text",
        Integer => "integer",
        Decimal => "decimal",
        Boolean => "boolean",
        Date => "date",
        Timestamp => "timestamp",
        Duration => "duration",
        Quantity => "quantity",
        Enum => "enum",
        Set => "set",
        Ref => "ref",
        Url => "url",
        Json => "json",
        SecretRef => "secret-ref",
        Window => "window",
        Ip => "ip",
        Cidr => "cidr",
        Mac => "mac",
        Units => "units",
    }
}

impl FieldType {
    /// The pack that defines the type, or `None` for a type of the grammar.
    pub fn pack(self) -> Option<&'static str> {
        match self {
            FieldType::Ip | FieldType::Cidr | FieldType::Mac => Some("network"),
            FieldType::Units => Some("physical"),
            _ => None,
        }
    }
}

/// Text for forms and docs: one string, or a map of BCP 47 tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LocalText {
    Plain(String),
    ByLanguage(BTreeMap<String, String>),
}

impl LocalText {
    /// The text in the first language of `languages` that the map holds,
    /// else any text.
    pub fn pick(&self, languages: &[String]) -> Option<&str> {
        match self {
            LocalText::Plain(text) => Some(text),
            LocalText::ByLanguage(map) => languages
                .iter()
                .find_map(|l| map.get(l))
                .or_else(|| map.values().next())
                .map(String::as_str),
        }
    }
}

text_enum! {
    /// Who writes the values of a field.
    Mode, "mode" {
        Intended => "intended",
        Observed => "observed",
        Both => "both",
    }
}

text_enum! {
    /// The scope of a unique field.
    UniqueScope, "unique scope" {
        Space => "space",
    }
}

text_enum! {
    /// The end of an edge kind that a `ref` field is.
    End, "end" {
        A => "a",
        B => "b",
    }
}

/// An upper limit: a number, or `none`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Max {
    None,
    N(i64),
}

impl Serialize for Max {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Max::None => s.serialize_str("none"),
            Max::N(n) => s.serialize_i64(*n),
        }
    }
}

impl<'de> Deserialize<'de> for Max {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::String(s) if s == "none" => Ok(Max::None),
            Value::Number(n) if n.is_i64() => Ok(Max::N(n.as_i64().unwrap_or_default())),
            other => Err(serde::de::Error::custom(format!(
                "expected an integer or \"none\", got {other}"
            ))),
        }
    }
}

impl JsonSchema for Max {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Max".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({"oneOf": [{"type": "integer"}, {"const": "none"}]})
    }
}

/// The drift rule of a field with mode `both`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Drift {
    #[serde(default = "Drift::default_level")]
    pub level: Level,
    /// True: drift also opens a task for the owner team of the field.
    #[serde(default)]
    pub task: bool,
    /// ISO 8601 duration. Drift gives a finding after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

impl Drift {
    fn default_level() -> Level {
        Level::Warning
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_intended(mode: &Mode) -> bool {
    *mode == Mode::Intended
}

fn intended() -> Mode {
    Mode::Intended
}

/// The definition of one field of a kind or an aspect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<LocalText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<LocalText>,
    /// True: a record that is not a sketch must have a value.
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    /// For `enum` and `set`: the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<WordRef>,
    /// For `ref`: the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<WordRef>,
    /// For `quantity`: a unit of the unit table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// A value for new records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// A `ref` field of the record, with an optional `.field`. The value
    /// comes from the referenced record unless the record sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// A CEL expression. The field is read only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute: Option<String>,
    /// A landscape key name. The value becomes a registry key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique: Option<UniqueScope>,
    #[serde(default = "intended", skip_serializing_if = "is_intended")]
    pub mode: Mode,
    /// For `observed` and `both`: allowed sources in priority order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// ISO 8601 duration. Older observed values do not count. Default `P7D`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<Drift>,
    /// True: never sent to an agent, a log or an export.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sensitive: bool,
    /// For `string`: a regular expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// For `integer`: the lowest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    /// For `integer`: the highest value. For an edge end: the limit of
    /// edges, default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Max>,
    /// For `json`: a JSON Schema without external `$ref`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Value>,
    /// For `ref`: this field is the parent link of the kind (tree).
    #[serde(default, skip_serializing_if = "is_false")]
    pub parent: bool,
    /// For `ref`: this field is an end of the edge kind (graph).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<End>,
    /// For `integer`: the value is a span in a pool. Names the `ref` field
    /// that points to the pool thing, with an optional `#name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// For `text`: the value is the CEL filter of a computed group. Names
    /// the kind of the members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub members: Option<WordRef>,
}

impl FieldDef {
    /// A field with a type and no other property.
    pub fn of(ty: FieldType) -> Self {
        Self {
            ty,
            label: None,
            description: None,
            required: false,
            list: None,
            target: None,
            unit: None,
            default: None,
            from: None,
            compute: None,
            key: None,
            unique: None,
            mode: Mode::Intended,
            sources: Vec::new(),
            max_age: None,
            drift: None,
            sensitive: false,
            pattern: None,
            min: None,
            max: None,
            schema: None,
            parent: false,
            end: None,
            pool: None,
            members: None,
        }
    }

    /// True when commands can set an intended value.
    pub fn is_writable(&self) -> bool {
        self.compute.is_none() && self.mode != Mode::Observed
    }

    /// True when the value must never reach an agent.
    pub fn is_redacted_for_agents(&self) -> bool {
        self.sensitive || self.ty == FieldType::SecretRef
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_definition_from_yaml() {
        let def: FieldDef = serde_yaml_ng::from_str(
            "{type: enum, list: facility/airflow, from: type, label: {en: Airflow, de: Luftstrom}}",
        )
        .unwrap();
        assert_eq!(def.ty, FieldType::Enum);
        assert_eq!(def.list.unwrap().to_string(), "facility/airflow");
        let label = def.label.unwrap();
        assert_eq!(label.pick(&["de".into()]), Some("Luftstrom"));
        assert_eq!(label.pick(&["fr".into()]), Some("Luftstrom"));
        assert_eq!(def.mode, Mode::Intended);
    }

    #[test]
    fn observed_and_drift() {
        let def: FieldDef = serde_yaml_ng::from_str(
            "{type: string, mode: both, sources: [ansible, chef], drift: {level: warning, task: true}}",
        )
        .unwrap();
        assert_eq!(def.mode, Mode::Both);
        assert!(def.drift.as_ref().unwrap().task);
        assert!(def.is_writable());
        let observed: FieldDef =
            serde_yaml_ng::from_str("{type: string, mode: observed, sources: [ansible]}").unwrap();
        assert!(!observed.is_writable());
    }

    #[test]
    fn unknown_properties_are_refused() {
        assert!(serde_yaml_ng::from_str::<FieldDef>("{type: string, colour: red}").is_err());
        assert!(serde_yaml_ng::from_str::<FieldDef>("{type: money}").is_err());
    }

    #[test]
    fn max_is_a_number_or_none() {
        let end: FieldDef =
            serde_yaml_ng::from_str("{type: ref, target: config/host, end: a, max: none}").unwrap();
        assert_eq!(end.max, Some(Max::None));
        let int: FieldDef = serde_yaml_ng::from_str("{type: integer, min: 1, max: 4094}").unwrap();
        assert_eq!(int.max, Some(Max::N(4094)));
        assert_eq!(serde_json::to_value(Max::None).unwrap(), "none");
        assert!(serde_json::from_str::<Max>("\"all\"").is_err());
    }

    #[test]
    fn pack_types() {
        assert_eq!(FieldType::Cidr.pack(), Some("network"));
        assert_eq!(FieldType::Units.pack(), Some("physical"));
        assert_eq!(FieldType::SecretRef.as_str(), "secret-ref");
        assert_eq!(FieldType::ALL.len(), 20);
    }
}
