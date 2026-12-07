//! Word declarations: kind, aspect, list, rule, profile and template.
//! See `design/words` and `design/rules#rule-declaration`.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::field::{FieldDef, LocalText};
use crate::id::{FieldPath, WordName, WordRef};
use crate::macros::text_enum;
use crate::record::Level;
use crate::value::Values;

text_enum! {
    /// The type of a word.
    WordType, "word type" {
        Kind => "kind",
        Aspect => "aspect",
        List => "list",
        Rule => "rule",
        Profile => "profile",
        Template => "template",
    }
}

text_enum! {
    /// The life-cycle state of a word.
    WordState, "word state" {
        Draft => "draft",
        Active => "active",
        Deprecated => "deprecated",
        Retired => "retired",
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The life cycle of a kind: states, the initial state, allowed transitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LifeCycle {
    pub states: Vec<String>,
    pub initial: String,
    /// From a state to the states that may follow it.
    pub transitions: BTreeMap<String, Vec<String>>,
}

impl LifeCycle {
    /// True when the life cycle allows the step.
    pub fn allows(&self, from: &str, to: &str) -> bool {
        self.transitions
            .get(from)
            .is_some_and(|next| next.iter().any(|s| s == to))
    }
}

/// A bound of a pool domain: a number, or an `integer` field of the pool
/// thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Bound {
    Value(i64),
    Field(String),
}

/// An integer pool that each thing of a kind has. A pack defines the pools
/// of its own kinds in code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PoolDecl {
    pub min: Bound,
    pub max: Bound,
}

/// A type of thing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KindDecl {
    pub name: WordName,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub published: bool,
    /// Landscape key names. A field with `key` gives each value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_cycle: Option<LifeCycle>,
    /// Named integer pools of each thing. The unnamed pool has the name `""`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pools: BTreeMap<String, PoolDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<WordRef>,
}

/// A group of fields and rules for one or more kinds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AspectDecl {
    pub name: WordName,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub published: bool,
    /// The kinds. A kind of another space is a pin of a published word.
    pub applies_to: Vec<WordRef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<WordRef>,
}

/// One allowed value of a list. Records store only `value`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ListValue {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<LocalText>,
}

impl<'de> Deserialize<'de> for ListValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Full {
            value: String,
            #[serde(default)]
            label: Option<LocalText>,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Form {
            Short(String),
            Full(Full),
        }
        Ok(match Form::deserialize(d)? {
            Form::Short(value) => ListValue { value, label: None },
            Form::Full(full) => ListValue {
                value: full.value,
                label: full.label,
            },
        })
    }
}

/// Ordered allowed values for `enum` and `set` fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListDecl {
    pub name: WordName,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub published: bool,
    pub values: Vec<ListValue>,
}

/// A CEL check with a level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleDecl {
    pub name: WordName,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub published: bool,
    /// The kind or aspect whose records the rule checks.
    pub on: WordRef,
    /// Aliases for words, where the derived aliases clash.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub uses: BTreeMap<String, WordRef>,
    /// Precondition. `false` skips the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Boolean CEL. `true` means the record passes.
    pub check: String,
    pub level: Level,
    /// Text with `{path}` placeholders.
    pub message: String,
}

/// A named set of rules and required fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileDecl {
    pub name: WordName,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub published: bool,
    pub applies_to: Vec<WordRef>,
    /// A record whose `when` is false passes the profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_sketch: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_estimates: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<FieldPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<WordRef>,
}

/// Child records that a template adds to a new record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TemplateChild {
    pub kind: WordRef,
    #[serde(default = "one")]
    pub count: u32,
    /// The name of each child. `{n}` is the index, from 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The `ref` field of the child that points to the new record.
    pub link: FieldPath,
    #[serde(default, skip_serializing_if = "Values::is_empty")]
    pub values: Values,
}

fn one() -> u32 {
    1
}

/// Default values and child records for a new record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TemplateDecl {
    pub name: WordName,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub published: bool,
    pub kind: WordRef,
    #[serde(default, skip_serializing_if = "Values::is_empty")]
    pub values: Values,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TemplateChild>,
}

/// The declaration of one word. The member `word` names its type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "word", rename_all = "lowercase")]
pub enum Declaration {
    Kind(KindDecl),
    Aspect(AspectDecl),
    List(ListDecl),
    Rule(RuleDecl),
    Profile(ProfileDecl),
    Template(TemplateDecl),
}

impl Declaration {
    pub fn word_type(&self) -> WordType {
        match self {
            Declaration::Kind(_) => WordType::Kind,
            Declaration::Aspect(_) => WordType::Aspect,
            Declaration::List(_) => WordType::List,
            Declaration::Rule(_) => WordType::Rule,
            Declaration::Profile(_) => WordType::Profile,
            Declaration::Template(_) => WordType::Template,
        }
    }

    pub fn name(&self) -> &WordName {
        match self {
            Declaration::Kind(d) => &d.name,
            Declaration::Aspect(d) => &d.name,
            Declaration::List(d) => &d.name,
            Declaration::Rule(d) => &d.name,
            Declaration::Profile(d) => &d.name,
            Declaration::Template(d) => &d.name,
        }
    }

    pub fn description(&self) -> &str {
        match self {
            Declaration::Kind(d) => &d.description,
            Declaration::Aspect(d) => &d.description,
            Declaration::List(d) => &d.description,
            Declaration::Rule(d) => &d.description,
            Declaration::Profile(d) => &d.description,
            Declaration::Template(d) => &d.description,
        }
    }

    /// The release that the declaration names. The default is 1.
    pub fn release(&self) -> u32 {
        match self {
            Declaration::Kind(d) => d.release,
            Declaration::Aspect(d) => d.release,
            Declaration::List(d) => d.release,
            Declaration::Rule(d) => d.release,
            Declaration::Profile(d) => d.release,
            Declaration::Template(d) => d.release,
        }
        .unwrap_or(1)
    }

    pub fn published(&self) -> bool {
        match self {
            Declaration::Kind(d) => d.published,
            Declaration::Aspect(d) => d.published,
            Declaration::List(d) => d.published,
            Declaration::Rule(d) => d.published,
            Declaration::Profile(d) => d.published,
            Declaration::Template(d) => d.published,
        }
    }

    /// The fields of a kind or an aspect.
    pub fn fields(&self) -> Option<&BTreeMap<String, FieldDef>> {
        match self {
            Declaration::Kind(d) => Some(&d.fields),
            Declaration::Aspect(d) => Some(&d.fields),
            _ => None,
        }
    }

    /// The CEL expressions of the declaration with their JSON pointers.
    pub fn expressions(&self) -> Vec<(String, &str)> {
        let mut out = Vec::new();
        match self {
            Declaration::Rule(d) => {
                if let Some(when) = &d.when {
                    out.push(("/when".to_owned(), when.as_str()));
                }
                out.push(("/check".to_owned(), d.check.as_str()));
            }
            Declaration::Profile(d) => {
                if let Some(when) = &d.when {
                    out.push(("/when".to_owned(), when.as_str()));
                }
            }
            _ => {}
        }
        for (name, field) in self.fields().into_iter().flatten() {
            if let Some(compute) = &field.compute {
                out.push((format!("/fields/{name}/compute"), compute.as_str()));
            }
        }
        out
    }
}

/// A word as a space holds it: the declaration with its release, revision
/// and state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Word {
    pub name: WordName,
    #[serde(rename = "type")]
    pub wtype: WordType,
    /// Goes up only with a breaking change.
    pub release: u32,
    /// Goes up with each additive change in a release.
    pub revision: u32,
    pub state: WordState,
    /// True when the word is in the front door of the space.
    pub published: bool,
    /// The sequence number of the last change.
    pub seq: i64,
    pub declaration: Declaration,
}

/// Use counts of a word. Computed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WordUse {
    /// Records with a value.
    pub records: u64,
    /// Records that the word applies to.
    pub applicable: u64,
    /// `records / applicable`, from 0 to 1.
    pub fill_rate: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_value_at: Option<crate::time::Timestamp>,
    /// Rules that use the word.
    pub rules: Vec<String>,
    /// Count of screens that use the word.
    pub screens: u64,
    /// Fill rate per field of a kind or an aspect.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, f64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{FieldType, Mode};

    fn parse(yaml: &str) -> Declaration {
        serde_yaml_ng::from_str(yaml).unwrap()
    }

    #[test]
    fn aspect() {
        let decl = parse(
            r#"
word: aspect
name: facility/cooling
description: How a device moves air.
applies_to: [physical/device, physical/device-type]
published: true
fields:
  airflow: {type: enum, list: facility/airflow, from: type, label: {en: Airflow, de: Luftstrom}}
  inlet-max: {type: quantity, unit: degC}
rules: [facility/mixed-airflow]
"#,
        );
        assert_eq!(decl.word_type(), WordType::Aspect);
        assert_eq!(decl.name().to_string(), "facility/cooling");
        assert!(decl.published());
        assert_eq!(decl.release(), 1);
        assert_eq!(decl.fields().unwrap().len(), 2);
    }

    #[test]
    fn kind_with_life_cycle() {
        let decl = parse(
            r#"
word: kind
name: config/host
description: A named logical system with interfaces.
keys: [fqdn]
fields:
  fqdn: {type: string, pattern: '^[a-z0-9.-]+$', key: fqdn}
  role: {type: enum, list: config/host-role}
  device: {type: ref, target: phy:physical/device@1}
  kernel: {type: string, mode: observed, sources: [ansible, chef]}
  os-image: {type: string, mode: both, sources: [ansible, chef], drift: {level: warning, task: true}}
  memory: {type: quantity, unit: MiB, mode: observed, sources: [ansible, chef]}
  bmc-password: {type: secret-ref}
life_cycle:
  states: [planned, provisioning, active, maintenance, retired]
  initial: planned
  transitions: {planned: [provisioning, retired], provisioning: [active, planned], active: [maintenance, retired], maintenance: [active, retired]}
"#,
        );
        let Declaration::Kind(kind) = &decl else {
            panic!("not a kind")
        };
        assert_eq!(kind.keys, ["fqdn"]);
        assert_eq!(kind.fields["kernel"].mode, Mode::Observed);
        assert_eq!(kind.fields["bmc-password"].ty, FieldType::SecretRef);
        assert!(kind.fields["device"].target.as_ref().unwrap().is_pin());
        let life_cycle = kind.life_cycle.as_ref().unwrap();
        assert!(life_cycle.allows("planned", "provisioning"));
        assert!(!life_cycle.allows("planned", "active"));
        assert!(!life_cycle.allows("retired", "active"));
    }

    #[test]
    fn rule_profile_template_and_list() {
        let rule = parse(
            r#"
word: rule
name: facility/mixed-airflow
release: 1
description: A rack does not mix front-to-back and back-to-front airflow.
on: physical/rack
when: self.state != 'retired'
check: "!children(self, 'physical/device').exists(d, d.cooling.airflow == 'back-to-front')"
level: warning
message: "Devices in rack {rack.name} move air in opposite directions."
"#,
        );
        assert_eq!(rule.expressions().len(), 2);
        let profile = parse(
            r#"
word: profile
name: config/ready-to-provision
description: A host has what a provisioning run needs.
applies_to: [config/host]
when: self.state in ['provisioning', 'active']
no_sketch: true
no_estimates: true
requires: [config/host.fqdn, config/host.role, config/host.device]
rules: [config/host-has-address]
"#,
        );
        let Declaration::Profile(profile) = profile else {
            panic!("not a profile")
        };
        assert!(profile.no_sketch && profile.no_estimates);
        assert_eq!(profile.requires.len(), 3);
        let template = parse(
            r#"
word: template
name: physical/gpu-node-4u
description: A 4U GPU server with 8 fabric ports.
kind: physical/device
values: {physical/device.role: gpu-node}
children:
  - {kind: physical/port, count: 8, name: "ib{n}", link: physical/port.device}
"#,
        );
        let Declaration::Template(template) = template else {
            panic!("not a template")
        };
        assert_eq!(template.children[0].count, 8);
        let list = parse(
            r#"
word: list
name: facility/airflow
description: Directions of air.
values:
  - {value: front-to-back, label: {en: Front to back, de: Vorn nach hinten}}
  - back-to-front
"#,
        );
        let Declaration::List(list) = list else {
            panic!("not a list")
        };
        assert_eq!(list.values[1].value, "back-to-front");
    }

    #[test]
    fn unknown_members_and_types_are_refused() {
        let bad = "{word: kind, name: config/host, description: x, colour: red}";
        assert!(serde_yaml_ng::from_str::<Declaration>(bad).is_err());
        let bad = "{word: view, name: config/host, description: x}";
        assert!(serde_yaml_ng::from_str::<Declaration>(bad).is_err());
        let bad = "{word: kind, name: host, description: x}";
        assert!(serde_yaml_ng::from_str::<Declaration>(bad).is_err());
    }

    #[test]
    fn declaration_json_round_trip() {
        let decl = parse(
            "{word: kind, name: network/vlan-domain, description: VLAN ids, pools: {'': {min: 1, max: 4094}}}",
        );
        let json = serde_json::to_value(&decl).unwrap();
        assert_eq!(json["word"], "kind");
        assert_eq!(serde_json::from_value::<Declaration>(json).unwrap(), decl);
    }
}
