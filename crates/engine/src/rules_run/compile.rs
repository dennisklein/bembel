//! The rules and profiles of a space, checked and ready to run.

use std::collections::BTreeSet;

use bembel_core::field::{FieldDef, FieldType};
use bembel_core::id::{FieldPath, SpaceName, WordName, WordRef};
use bembel_core::record::{Level, Record};
use bembel_core::value::REDACTED;
use bembel_core::word::{Declaration, ProfileDecl, RuleDecl, Word, WordState};
use bembel_rules::{CheckEnv, Checked, Relation, RelationCall, RuleEngine, Usage, WordLookup};

use crate::wordset::WordSet;

/// One rule, checked.
#[derive(Debug, Clone)]
pub(crate) struct Rule {
    pub name: WordName,
    /// `team/name@release`: the rule of its findings.
    pub key: String,
    pub decl: RuleDecl,
    pub when: Option<Checked>,
    pub check: Checked,
    /// The level at which the rule acts here.
    pub level: Level,
    /// The kinds whose records the rule runs for.
    pub kinds: BTreeSet<WordName>,
    /// True when a kind that the rule reads has fields with `from`: their
    /// values come from the record that a `ref` field names, one more hop.
    pub derives: bool,
}

impl Rule {
    /// The relation calls of `when` and `check`.
    pub fn calls(&self) -> impl Iterator<Item = &RelationCall> {
        self.when
            .iter()
            .flat_map(|w| w.relations.iter())
            .chain(self.check.relations.iter())
    }

    pub fn impacts_all(&self) -> bool {
        self.check.impacts_all || self.when.as_ref().is_some_and(|w| w.impacts_all)
    }

    /// The hops that the impact set must follow back from a changed record.
    /// A field with `from` adds one hop: a change of its source record
    /// changes the value.
    pub fn hops(&self) -> u8 {
        self.calls()
            .map(|call| {
                let extra = u8::from(matches!(
                    call.relation,
                    Relation::Members | Relation::Groups
                ));
                call.depth.saturating_add(extra)
            })
            .max()
            .unwrap_or(0)
            .saturating_add(u8::from(self.derives))
            .min(3)
    }

    pub fn applies_to(&self, record: &Record) -> bool {
        self.kinds.contains(&record.kind)
    }
}

/// A stored rule that does not pass its check when a run starts, for
/// example after an upgrade of the engine. It does not run; each record
/// that it runs for gets a finding under its key. See
/// `design/rules#levels`.
#[derive(Debug, Clone)]
pub(crate) struct Broken {
    /// `team/name@release`: the rule of its findings.
    pub key: String,
    /// The kinds whose records the rule runs for.
    pub kinds: BTreeSet<WordName>,
    /// `stop` for a rule at level `stop` that acts at `stop` here; it
    /// fails closed. Else `warning`.
    pub level: Level,
    /// Why the check refuses the rule.
    pub reason: String,
}

impl Broken {
    pub fn applies_to(&self, record: &Record) -> bool {
        self.kinds.contains(&record.kind)
    }

    /// The text of its findings.
    pub fn message(&self) -> String {
        format!(
            "the rule does not pass its check, so it does not run: {}",
            self.reason
        )
    }
}

/// The rules of a space for a run.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    /// The rules that pass their check and run.
    pub run: Vec<Rule>,
    /// The rules that do not pass their check.
    pub broken: Vec<Broken>,
}

/// One profile, checked.
#[derive(Debug, Clone)]
pub(crate) struct Profile {
    pub reference: WordRef,
    pub decl: ProfileDecl,
    pub when: Option<Checked>,
    pub rules: Vec<Rule>,
}

/// The kinds that a word of `on` or `applies_to` names: the kind itself, or
/// the kinds of an aspect.
pub(crate) fn kinds_of(words: &WordSet, on: &WordRef) -> BTreeSet<WordName> {
    match words.resolve(on).map(|w| &w.declaration) {
        Some(Declaration::Kind(_)) => BTreeSet::from([on.name.clone()]),
        Some(Declaration::Aspect(aspect)) => {
            aspect.applies_to.iter().map(|k| k.name.clone()).collect()
        }
        _ => BTreeSet::new(),
    }
}

fn check(
    rules: &dyn RuleEngine,
    words: &WordSet,
    on: &WordRef,
    uses: &std::collections::BTreeMap<String, WordRef>,
    usage: Usage,
    source: &str,
) -> Result<Checked, String> {
    let params = std::collections::BTreeMap::new();
    let env = CheckEnv {
        words,
        on,
        usage,
        uses,
        params: &params,
        agent: false,
    };
    rules.check(source, &env).map_err(|e| e.reason.to_string())
}

/// True when a reference names a word of another space.
fn other_space(word: &WordRef, space: &SpaceName) -> bool {
    word.space.as_ref().is_some_and(|s| s != space)
}

/// Checks one rule word. `on_branch`: the rule changed on a branch that
/// is not main, so it acts at most at `warning`.
pub(crate) fn rule(
    rules: &dyn RuleEngine,
    words: &WordSet,
    space: &SpaceName,
    word: &Word,
    on_branch: bool,
) -> Result<Rule, String> {
    let Declaration::Rule(decl) = &word.declaration else {
        return Err(format!("{} is not a rule", word.name));
    };
    let check_expr = check(
        rules,
        words,
        &decl.on,
        &decl.uses,
        Usage::RuleCheck,
        &decl.check,
    )?;
    let when = decl
        .when
        .as_deref()
        .map(|source| check(rules, words, &decl.on, &decl.uses, Usage::When, source))
        .transpose()?;
    let reads_other = |checked: &Checked| {
        checked.reads.iter().any(|k| other_space(k, space))
            || checked.relations.iter().any(|call| match &call.relation {
                Relation::Find { kind, .. } => other_space(kind, space),
                Relation::Children(kind) | Relation::Edges(kind) => other_space(kind, space),
                // A field of a word of another space: a pin.
                Relation::Backrefs(path) => words.get(&path.word).is_none(),
                _ => false,
            })
    };
    let cross_space = other_space(&decl.on, space)
        || reads_other(&check_expr)
        || when.as_ref().is_some_and(reads_other);
    let mut level = decl.level;
    if (cross_space || on_branch) && level == Level::Stop {
        level = Level::Warning;
    }
    let kinds = kinds_of(words, &decl.on);
    let read = check_expr
        .reads
        .iter()
        .chain(when.iter().flat_map(|w| w.reads.iter()))
        .map(|kind| &kind.name);
    let derives = kinds
        .iter()
        .chain(read)
        .any(|kind| words.fields_of(kind).values().any(|def| def.from.is_some()));
    Ok(Rule {
        name: word.name.clone(),
        key: format!("{}@{}", word.name, word.release),
        kinds,
        decl: decl.clone(),
        when,
        check: check_expr,
        level,
        derives,
    })
}

/// The rules of the space: all rule words but retired ones. `overlay`:
/// the words that the branch changed. The declaration check refused a
/// rule that fails its check; a stored rule can still fail it after an
/// upgrade of the engine. Such a rule goes to `broken`.
pub(crate) fn rules(
    rules: &dyn RuleEngine,
    words: &WordSet,
    space: &SpaceName,
    overlay: &BTreeSet<String>,
) -> Rules {
    let mut out = Rules::default();
    for w in words.iter() {
        let Declaration::Rule(decl) = &w.declaration else {
            continue;
        };
        if w.state == WordState::Retired {
            continue;
        }
        let on_branch = overlay.contains(&w.name.to_string());
        match rule(rules, words, space, w, on_branch) {
            Ok(rule) => out.run.push(rule),
            Err(reason) => {
                tracing::warn!(rule = %w.name, %reason, "the rule does not pass its check");
                // The level of a rule that reads another space is not
                // known here: a `stop` rule fails closed.
                let stop = decl.level == Level::Stop && !on_branch && !other_space(&decl.on, space);
                out.broken.push(Broken {
                    key: format!("{}@{}", w.name, w.release),
                    kinds: kinds_of(words, &decl.on),
                    level: if stop { Level::Stop } else { Level::Warning },
                    reason,
                });
            }
        }
    }
    out
}

/// Checks a profile and its rules.
pub(crate) fn profile(
    engine: &dyn RuleEngine,
    words: &WordSet,
    space: &SpaceName,
    reference: &WordRef,
) -> Result<Profile, String> {
    let word = words
        .resolve(reference)
        .ok_or_else(|| format!("the profile {reference} is unknown"))?;
    let Declaration::Profile(decl) = &word.declaration else {
        return Err(format!("{reference} is not a profile"));
    };
    let on = decl
        .applies_to
        .first()
        .cloned()
        .ok_or_else(|| format!("the profile {reference} applies to no kind"))?;
    let when = decl
        .when
        .as_deref()
        .map(|source| {
            check(
                engine,
                words,
                &on,
                &Default::default(),
                Usage::Profile,
                source,
            )
        })
        .transpose()?;
    let mut rules = Vec::new();
    for name in &decl.rules {
        let rule_word = words
            .resolve(name)
            .ok_or_else(|| format!("the rule {name} of the profile is unknown"))?;
        rules.push(rule(engine, words, space, rule_word, false)?);
    }
    Ok(Profile {
        reference: reference.clone(),
        decl: decl.clone(),
        when,
        rules,
    })
}

/// The message of a finding: each `{alias.field}` or `{team/name.field}`
/// placeholder becomes the value of the record. A `sensitive` value
/// becomes `[redacted]`.
pub(crate) fn message(rule: &Rule, words: &WordSet, record: &Record) -> String {
    let template = &rule.decl.message;
    let mut out = String::with_capacity(template.len());
    let mut rest = template.as_str();
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let placeholder = after[..end].trim();
        out.push_str(&placeholder_value(rule, words, record, placeholder));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn placeholder_value(rule: &Rule, words: &WordSet, record: &Record, text: &str) -> String {
    let Some(path) = placeholder_path(rule, words, record, text) else {
        return String::new();
    };
    if words
        .field(&path)
        .is_some_and(FieldDef::is_redacted_for_agents)
    {
        return REDACTED.to_owned();
    }
    match record.values.get(&path) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(value)
            if words
                .field(&path)
                .is_some_and(|d| d.ty == FieldType::Quantity) =>
        {
            match (value.get("value"), value.get("unit")) {
                (Some(serde_json::Value::String(v)), Some(serde_json::Value::String(u))) => {
                    format!("{v} {u}")
                }
                _ => value.to_string(),
            }
        }
        Some(value) => value.to_string(),
        None => String::new(),
    }
}

fn placeholder_path(
    rule: &Rule,
    words: &WordSet,
    record: &Record,
    text: &str,
) -> Option<FieldPath> {
    if text.contains('/') {
        return text.parse().ok();
    }
    let (alias, field) = text.split_once('.')?;
    if let Some(word) = rule.decl.uses.get(alias) {
        return FieldPath::new(word.name.clone(), field).ok();
    }
    let mut candidates = vec![record.kind.clone()];
    candidates.extend(
        words
            .aspects_of(&WordRef::local(record.kind.clone()))
            .into_iter()
            .map(|w| w.name.clone()),
    );
    candidates
        .into_iter()
        .find(|w| w.alias() == alias)
        .and_then(|w| FieldPath::new(w, field).ok())
}
