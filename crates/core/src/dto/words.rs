//! Request and answer types of the word and space operations and of
//! `declarations.check`. See `reference/api#words` and
//! `reference/api#access-and-admin`.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::context::Context;
use crate::id::{SpaceName, WordName, WordRef};
use crate::problem::{Code, Problem, Result};
use crate::space::SpaceKind;
use crate::word::{WordState, WordType};

/// A present member: `null` is an error, absent stays `None`.
fn present<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// The path of `words.get` and `words.use`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WordPath {
    /// The name of the space.
    pub space: SpaceName,
    /// The team part of the word name.
    pub team: String,
    /// The name part of the word name.
    pub name: String,
}

impl WordPath {
    /// The full name. A bad name gives `404`: the path names no word.
    pub fn word(&self) -> Result<WordName> {
        WordName::new(&self.team, &self.name)
            .map_err(|_| Problem::not_found(format!("no word {}/{}", self.team, self.name)))
    }
}

/// The query of `words.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WordsQuery {
    /// Default `main`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// Only words of this type.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub wtype: Option<WordType>,
    /// Only words in this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<WordState>,
    /// `true`: only words of the front door. `false`: only the other words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<bool>,
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

/// The query of `words.get`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WordGetQuery {
    /// A joined release of main. Default: the release of the context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    /// Default `main`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
}

/// The query of `words.schema`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchemaQuery {
    /// Default `main`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
}

/// The answer of `words.schema` inside the engine: the document and its
/// `ETag`.
#[derive(Debug, Clone, PartialEq)]
pub struct SchemaDocument {
    /// JSON Schema 2020-12.
    pub schema: Value,
    /// The words version and the last word `seq` of the branch, quoted.
    pub etag: String,
}

/// The body of `words.search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WordSearch {
    /// Text to find in names, descriptions, fields, labels and list values.
    pub q: String,
    /// Only these spaces. Default: all spaces.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<SpaceName>,
    /// Only these word types. Default: all types.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<WordType>,
    /// The most hits. Default 50, at most 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One hit of `words.search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WordHit {
    pub space: SpaceName,
    pub name: WordName,
    #[serde(rename = "type")]
    pub wtype: WordType,
    pub release: u32,
    pub state: WordState,
    /// True when the word is in the front door of its space.
    pub published: bool,
    pub description: String,
    /// The pin that another space uses for the word.
    pub pin: WordRef,
    /// What matched: `name`, `description`, `field`, `label` or `value`.
    pub matched: Vec<String>,
}

/// The body of `declarations.check`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeclarationCheck {
    /// The space whose words the declaration sees.
    pub space: SpaceName,
    /// A word declaration.
    pub declaration: Value,
    /// Default `main`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
}

/// Line and column in a CEL expression, from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

/// One error of a declaration check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeclarationError {
    /// JSON pointer into the declaration.
    pub pointer: String,
    /// `validation.failed`, `word.unknown` or `cel.invalid`.
    pub code: Code,
    pub message: String,
    /// The place in a CEL expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
}

/// The answer of `declarations.check`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeclarationReport {
    /// True when the declaration has no error.
    pub ok: bool,
    pub errors: Vec<DeclarationError>,
    /// The sum of the static costs of the CEL expressions.
    pub cost: u64,
}

impl DeclarationReport {
    /// The problem of a failed check. `prefix` is the JSON pointer of the
    /// declaration in the call. The code is the code of the first error.
    pub fn problem(&self, prefix: &str) -> Problem {
        let Some(first) = self.errors.first() else {
            return Problem::internal("a failed check without errors");
        };
        let errors: Vec<Value> = self
            .errors
            .iter()
            .map(|e| {
                let mut entry = Map::new();
                entry.insert("pointer".into(), format!("{prefix}{}", e.pointer).into());
                entry.insert("message".into(), e.message.clone().into());
                entry.insert("code".into(), e.code.as_str().into());
                Value::Object(entry)
            })
            .collect();
        let mut problem = Problem::new(first.code)
            .detail(first.message.clone())
            .with("errors", errors);
        if first.code == Code::CelInvalid {
            problem = problem
                .with("reason", first.message.clone())
                .with("pointer", format!("{prefix}{}", first.pointer));
            if let Some(position) = first.position {
                problem = problem.with(
                    "position",
                    serde_json::json!({"line": position.line, "column": position.column}),
                );
            }
        }
        problem
    }
}

/// The body of `spaces.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpaceCreate {
    /// The name of the space: `^[a-z][a-z0-9-]{0,15}$`.
    pub name: SpaceName,
    /// The display title of the space.
    pub title: String,
    /// `native` or `foreign`. Default `native`.
    #[serde(default = "SpaceCreate::default_kind")]
    pub kind: SpaceKind,
    /// The handle of the team that owns the space.
    pub owner_team: String,
    /// Packs whose words the space gets, for example `network`.
    #[serde(default)]
    pub packs: Vec<String>,
}

impl SpaceCreate {
    fn default_kind() -> SpaceKind {
        SpaceKind::Native
    }
}

/// The body of `spaces.update`. An absent member stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpaceUpdate {
    /// The new display title.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub title: Option<String>,
    /// Members of the settings to replace: `join_policy`, `direct_main`,
    /// `profile_gates`, `languages`. Other members stay.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Map<String, Value>")]
    pub settings: Option<Map<String, Value>>,
}

/// One difference that `spaces.rebuild` found. It names the table, the
/// key and the column, never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RebuildDifference {
    /// `record`, `word`, `word_release`, or `event` for an event that the
    /// replay could not apply.
    pub table: String,
    /// The thing id, the word name, `name@release`, or the `seq` of the
    /// event.
    pub key: String,
    /// The column that differs. Empty when the row is missing on one side.
    pub column: String,
    pub detail: String,
}

/// The result of `spaces.rebuild`: the state that the event log gives,
/// compared with the state tables of main.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RebuildReport {
    pub space: SpaceName,
    /// The last `seq` that the replay read.
    pub seq: i64,
    /// The events that the replay read, of main and of the branches.
    pub events: u64,
    /// The records of main that the replay gives.
    pub records: u64,
    /// The words of main that the replay gives.
    pub words: u64,
    /// True when the state tables equal the replay.
    pub equal: bool,
    pub difference_count: u64,
    /// The first 100 differences.
    pub differences: Vec<RebuildDifference>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn word_path_and_queries() {
        let path: WordPath =
            serde_json::from_value(json!({"space": "cfg", "team": "config", "name": "host"}))
                .unwrap();
        assert_eq!(path.word().unwrap().to_string(), "config/host");
        let bad = WordPath {
            name: "Host".into(),
            ..path
        };
        assert_eq!(bad.word().unwrap_err().status, 404);
        let query: WordsQuery =
            serde_json::from_value(json!({"type": "kind", "published": true})).unwrap();
        assert_eq!(query.wtype, Some(WordType::Kind));
        assert_eq!(query.published, Some(true));
        assert!(serde_json::from_value::<WordsQuery>(json!({"colour": "red"})).is_err());
    }

    #[test]
    fn an_update_tells_absent_from_null() {
        let empty: SpaceUpdate = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, SpaceUpdate::default());
        assert!(serde_json::from_value::<SpaceUpdate>(json!({"title": null})).is_err());
        assert!(serde_json::from_value::<SpaceUpdate>(json!({"settings": null})).is_err());
        let update: SpaceUpdate =
            serde_json::from_value(json!({"settings": {"join_policy": "four-eyes"}})).unwrap();
        assert_eq!(update.settings.unwrap()["join_policy"], "four-eyes");
    }

    #[test]
    fn a_failed_report_is_a_problem() {
        let report = DeclarationReport {
            ok: false,
            errors: vec![DeclarationError {
                pointer: "/check".into(),
                code: Code::CelInvalid,
                message: "unknown function now()".into(),
                position: Some(Position { line: 1, column: 7 }),
            }],
            cost: 0,
        };
        let problem = report.problem("/commands/2/declaration");
        assert_eq!(problem.code, Code::CelInvalid);
        assert_eq!(problem.extra["position"]["column"], 7);
        assert_eq!(problem.extra["pointer"], "/commands/2/declaration/check");
        assert_eq!(
            problem.extra["errors"][0]["pointer"],
            "/commands/2/declaration/check"
        );
    }

    #[test]
    fn space_create_defaults() {
        let create: SpaceCreate = serde_json::from_value(
            json!({"name": "net", "title": "Network", "owner_team": "network"}),
        )
        .unwrap();
        assert_eq!(create.kind, SpaceKind::Native);
        assert!(create.packs.is_empty());
    }
}
