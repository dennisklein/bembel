//! The declaration check of words, and the comparison of two revisions of
//! a word. See `design/words#field-definition`, `design/words#breaking-changes`
//! and `design/rules#declaration-check`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::dto::words::{DeclarationError, DeclarationReport, Position};
use bembel_core::field::{FieldDef, FieldType, Max, Mode};
use bembel_core::id::{FieldPath, SpaceName, WordName, WordRef, is_short_name};
use bembel_core::limits;
use bembel_core::problem::Code;
use bembel_core::time::parse_iso_duration;
use bembel_core::units;
use bembel_core::value::{Values, check_value, escape_pointer};
use bembel_core::word::{
    AspectDecl, Bound, Declaration, KindDecl, ListDecl, ProfileDecl, RuleDecl, TemplateDecl, Word,
    WordState, WordType,
};
use bembel_rules::{CheckEnv, RuleEngine, Usage};
use regex::Regex;
use serde_json::Value;

use crate::wordset::WordSet;

/// What a reference must name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    Kind,
    KindOrAspect,
    List,
    Rule,
    Any,
}

impl Expect {
    fn allows(self, wtype: WordType) -> bool {
        match self {
            Expect::Kind => wtype == WordType::Kind,
            Expect::KindOrAspect => matches!(wtype, WordType::Kind | WordType::Aspect),
            Expect::List => wtype == WordType::List,
            Expect::Rule => wtype == WordType::Rule,
            Expect::Any => true,
        }
    }

    fn what(self) -> &'static str {
        match self {
            Expect::Kind => "a kind",
            Expect::KindOrAspect => "a kind or an aspect",
            Expect::List => "a list",
            Expect::Rule => "a rule",
            Expect::Any => "a word",
        }
    }
}

/// One reference of a declaration to another word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference<'a> {
    /// JSON pointer into the declaration.
    pub pointer: String,
    pub target: &'a WordRef,
    pub expect: Expect,
}

fn field_references<'a>(fields: &'a BTreeMap<String, FieldDef>, out: &mut Vec<Reference<'a>>) {
    for (name, def) in fields {
        let p = format!("/fields/{}", escape_pointer(name));
        let refs = [
            (&def.list, "list", Expect::List),
            (&def.target, "target", Expect::Kind),
            (&def.members, "members", Expect::Kind),
        ];
        for (target, member, expect) in refs {
            if let Some(target) = target {
                out.push(Reference {
                    pointer: format!("{p}/{member}"),
                    target,
                    expect,
                });
            }
        }
    }
}

fn list_references<'a>(
    member: &str,
    refs: &'a [WordRef],
    expect: Expect,
    out: &mut Vec<Reference<'a>>,
) {
    for (i, target) in refs.iter().enumerate() {
        out.push(Reference {
            pointer: format!("/{member}/{i}"),
            target,
            expect,
        });
    }
}

/// The references of a declaration to other words, by `WordRef`. Field
/// paths of profiles and templates name words of the same space and are
/// not in the list.
pub fn references(declaration: &Declaration) -> Vec<Reference<'_>> {
    let mut out = Vec::new();
    match declaration {
        Declaration::Kind(d) => {
            field_references(&d.fields, &mut out);
            list_references("rules", &d.rules, Expect::Rule, &mut out);
        }
        Declaration::Aspect(d) => {
            list_references("applies_to", &d.applies_to, Expect::Kind, &mut out);
            field_references(&d.fields, &mut out);
            list_references("rules", &d.rules, Expect::Rule, &mut out);
        }
        Declaration::List(_) => {}
        Declaration::Rule(d) => {
            out.push(Reference {
                pointer: "/on".into(),
                target: &d.on,
                expect: Expect::KindOrAspect,
            });
            for (alias, target) in &d.uses {
                out.push(Reference {
                    pointer: format!("/uses/{}", escape_pointer(alias)),
                    target,
                    expect: Expect::Any,
                });
            }
        }
        Declaration::Profile(d) => {
            list_references("applies_to", &d.applies_to, Expect::Kind, &mut out);
            list_references("rules", &d.rules, Expect::Rule, &mut out);
        }
        Declaration::Template(d) => {
            out.push(Reference {
                pointer: "/kind".into(),
                target: &d.kind,
                expect: Expect::Kind,
            });
            for (i, child) in d.children.iter().enumerate() {
                out.push(Reference {
                    pointer: format!("/children/{i}/kind"),
                    target: &child.kind,
                    expect: Expect::Kind,
                });
            }
        }
    }
    out
}

/// The field paths of a profile or a template. They name words of the
/// same space.
pub fn field_paths(declaration: &Declaration) -> Vec<&FieldPath> {
    match declaration {
        Declaration::Profile(d) => d.requires.iter().collect(),
        Declaration::Template(d) => d
            .values
            .keys()
            .chain(d.children.iter().flat_map(|c| c.values.keys()))
            .chain(d.children.iter().map(|c| &c.link))
            .collect(),
        _ => Vec::new(),
    }
}

/// True when a declaration names a word of its own space `space`, by a
/// reference or by a field path.
pub fn uses_word(declaration: &Declaration, space: &SpaceName, name: &WordName) -> bool {
    let local = |r: &WordRef| r.name == *name && r.space.as_ref().is_none_or(|s| s == space);
    references(declaration).iter().any(|r| local(r.target))
        || field_paths(declaration).iter().any(|p| p.word == *name)
}

/// The release that the declaration names, if any.
pub fn declared_release(declaration: &Declaration) -> Option<u32> {
    match declaration {
        Declaration::Kind(d) => d.release,
        Declaration::Aspect(d) => d.release,
        Declaration::List(d) => d.release,
        Declaration::Rule(d) => d.release,
        Declaration::Profile(d) => d.release,
        Declaration::Template(d) => d.release,
    }
}

/// The declaration with the release member removed. The word row holds
/// the release.
pub fn without_release(mut declaration: Declaration) -> Declaration {
    match &mut declaration {
        Declaration::Kind(d) => d.release = None,
        Declaration::Aspect(d) => d.release = None,
        Declaration::List(d) => d.release = None,
        Declaration::Rule(d) => d.release = None,
        Declaration::Profile(d) => d.release = None,
        Declaration::Template(d) => d.release = None,
    }
    declaration
}

/// Sets the member `published` of a declaration.
pub fn set_published(declaration: &mut Declaration, published: bool) {
    match declaration {
        Declaration::Kind(d) => d.published = published,
        Declaration::Aspect(d) => d.published = published,
        Declaration::List(d) => d.published = published,
        Declaration::Rule(d) => d.published = published,
        Declaration::Profile(d) => d.published = published,
        Declaration::Template(d) => d.published = published,
    }
}

/// Parses a declaration from JSON. A bad shape gives a report with one
/// error.
pub fn parse(value: &Value) -> Result<Declaration, DeclarationReport> {
    serde_json::from_value(value.clone()).map_err(|e| DeclarationReport {
        ok: false,
        errors: vec![DeclarationError {
            pointer: String::new(),
            code: Code::ValidationFailed,
            message: e.to_string(),
            position: None,
        }],
        cost: 0,
    })
}

/// Checks one declaration against the words that it sees: shape, limits,
/// references and each CEL expression. `words` must hold the declared word
/// itself and the pins of the declaration. `agent` refuses expressions that
/// name sensitive fields.
pub fn check(
    words: &WordSet,
    declaration: &Declaration,
    rules: &dyn RuleEngine,
    agent: bool,
) -> DeclarationReport {
    run(words, declaration, rules, agent, false)
}

/// Checks a word of a pack for a new space. A word of another space can
/// be missing: that space can come later.
pub fn check_pack_word(
    words: &WordSet,
    declaration: &Declaration,
    rules: &dyn RuleEngine,
) -> DeclarationReport {
    run(words, declaration, rules, false, true)
}

fn run(
    words: &WordSet,
    declaration: &Declaration,
    rules: &dyn RuleEngine,
    agent: bool,
    open_pins: bool,
) -> DeclarationReport {
    let mut checker = Checker {
        words,
        rules,
        agent,
        open_pins,
        report: DeclarationReport::default(),
    };
    checker.declaration(declaration);
    let mut report = checker.report;
    report.ok = report.errors.is_empty();
    report
}

/// Field types that can hold a key or a unique value.
fn is_scalar(ty: FieldType) -> bool {
    matches!(
        ty,
        FieldType::String
            | FieldType::Integer
            | FieldType::Decimal
            | FieldType::Date
            | FieldType::Timestamp
            | FieldType::Enum
            | FieldType::Ref
            | FieldType::Url
            | FieldType::Ip
            | FieldType::Cidr
            | FieldType::Mac
    )
}

/// True when a JSON Schema has a `$ref` that leaves the document.
fn has_external_ref(schema: &Value) -> bool {
    match schema {
        Value::Object(map) => map.iter().any(|(key, value)| {
            let external = matches!(key.as_str(), "$ref" | "$dynamicRef")
                && value.as_str().is_some_and(|r| !r.starts_with('#'));
            external || has_external_ref(value)
        }),
        Value::Array(items) => items.iter().any(has_external_ref),
        _ => false,
    }
}

struct Checker<'a> {
    words: &'a WordSet,
    rules: &'a dyn RuleEngine,
    agent: bool,
    /// A missing word of another space is no error.
    open_pins: bool,
    report: DeclarationReport,
}

impl<'a> Checker<'a> {
    fn error(&mut self, code: Code, pointer: impl Into<String>, message: impl Into<String>) {
        self.report.errors.push(DeclarationError {
            pointer: pointer.into(),
            code,
            message: message.into(),
            position: None,
        });
    }

    fn invalid(&mut self, pointer: impl Into<String>, message: impl Into<String>) {
        self.error(Code::ValidationFailed, pointer, message);
    }

    /// The word that a reference names, or an error.
    fn resolve(&mut self, pointer: &str, target: &WordRef, expect: Expect) -> Option<&'a Word> {
        let words = self.words;
        let other_space = target.space.as_ref().is_some_and(|s| s != words.space());
        if other_space && target.release.is_none() {
            self.invalid(
                pointer,
                format!("a word of another space needs a release, for example {target}@1"),
            );
            return None;
        }
        match words.resolve(target) {
            None if other_space && self.open_pins => None,
            None if other_space => {
                self.error(
                    Code::WordUnknown,
                    pointer,
                    format!("{target} is not a published word"),
                );
                None
            }
            None => {
                self.error(Code::WordUnknown, pointer, format!("no word {target}"));
                None
            }
            Some(word) if !expect.allows(word.wtype) => {
                self.invalid(
                    pointer,
                    format!("{target} is a {}, not {}", word.wtype, expect.what()),
                );
                None
            }
            Some(word) if word.state == WordState::Retired => {
                self.invalid(pointer, format!("{target} is retired"));
                None
            }
            Some(word) => Some(word),
        }
    }

    /// Checks one CEL expression and adds its static cost.
    fn cel(
        &mut self,
        pointer: &str,
        source: &str,
        on: &WordRef,
        usage: Usage,
        uses: &BTreeMap<String, WordRef>,
    ) -> u64 {
        if source.len() > limits::CEL_BYTES {
            self.error(Code::CelInvalid, pointer, "an expression has at most 4 KiB");
            return 0;
        }
        let params = BTreeMap::new();
        let env = CheckEnv {
            words: self.words,
            on,
            usage,
            uses,
            params: &params,
            agent: self.agent,
        };
        match self.rules.check(source, &env) {
            Ok(checked) => checked.static_cost,
            Err(error) => {
                self.report.errors.push(DeclarationError {
                    pointer: pointer.to_owned(),
                    code: Code::CelInvalid,
                    message: error.reason,
                    position: error
                        .position
                        .map(|(line, column)| Position { line, column }),
                });
                0
            }
        }
    }

    fn declaration(&mut self, declaration: &Declaration) {
        let description = declaration.description();
        if description.trim().is_empty() {
            self.invalid("/description", "a description is required");
        } else if description.chars().count() > limits::DESCRIPTION_CHARS {
            self.invalid("/description", "a description has at most 2000 characters");
        }
        if declared_release(declaration) == Some(0) {
            self.invalid("/release", "a release starts at 1");
        }
        for reference in references(declaration) {
            self.resolve(&reference.pointer, reference.target, reference.expect);
        }
        match declaration {
            Declaration::Kind(d) => self.kind(d),
            Declaration::Aspect(d) => self.aspect(d),
            Declaration::List(d) => self.list(d),
            Declaration::Rule(d) => self.rule(d),
            Declaration::Profile(d) => self.profile(d),
            Declaration::Template(d) => self.template(d),
        }
    }

    fn kind(&mut self, kind: &KindDecl) {
        let on = WordRef::local(kind.name.clone());
        self.fields(&on, &kind.fields, true);
        let mut seen = BTreeSet::new();
        for (i, key) in kind.keys.iter().enumerate() {
            if !is_short_name(key) {
                self.invalid(
                    format!("/keys/{i}"),
                    "a key name matches ^[a-z][a-z0-9-]{0,47}$",
                );
            }
            if !seen.insert(key) {
                self.invalid(
                    format!("/keys/{i}"),
                    format!("the key {key} is listed twice"),
                );
            }
            let givers = kind
                .fields
                .values()
                .filter(|f| f.key.as_ref() == Some(key))
                .count();
            if givers != 1 {
                self.invalid(
                    format!("/keys/{i}"),
                    format!("exactly one field gives the key {key}, not {givers}"),
                );
            }
        }
        for (name, def) in &kind.fields {
            if let Some(key) = &def.key
                && !kind.keys.contains(key)
            {
                self.invalid(
                    format!("/fields/{}/key", escape_pointer(name)),
                    format!("the key {key} is not in keys"),
                );
            }
        }
        if let Some(life_cycle) = &kind.life_cycle {
            let states: BTreeSet<&String> = life_cycle.states.iter().collect();
            if life_cycle.states.is_empty() {
                self.invalid("/life_cycle/states", "a life cycle has states");
            }
            if states.len() != life_cycle.states.len() {
                self.invalid("/life_cycle/states", "a state is listed twice");
            }
            for (i, state) in life_cycle.states.iter().enumerate() {
                if !is_short_name(state) {
                    self.invalid(
                        format!("/life_cycle/states/{i}"),
                        "a state matches ^[a-z][a-z0-9-]{0,47}$",
                    );
                }
            }
            if !states.contains(&life_cycle.initial) {
                self.invalid("/life_cycle/initial", "the initial state is not a state");
            }
            for (from, next) in &life_cycle.transitions {
                let p = format!("/life_cycle/transitions/{}", escape_pointer(from));
                if !states.contains(from) {
                    self.invalid(&p, format!("{from} is not a state"));
                }
                for (i, to) in next.iter().enumerate() {
                    if !states.contains(to) {
                        self.invalid(format!("{p}/{i}"), format!("{to} is not a state"));
                    }
                }
            }
        }
        for (name, pool) in &kind.pools {
            let p = format!("/pools/{}", escape_pointer(name));
            if !name.is_empty() && !is_short_name(name) {
                self.invalid(&p, "a pool name is empty or matches ^[a-z][a-z0-9-]{0,47}$");
            }
            for (bound, member) in [(&pool.min, "min"), (&pool.max, "max")] {
                if let Bound::Field(field) = bound {
                    let integer = kind
                        .fields
                        .get(field)
                        .is_some_and(|f| f.ty == FieldType::Integer);
                    if !integer {
                        self.invalid(
                            format!("{p}/{member}"),
                            format!("{field} is not an integer field of the kind"),
                        );
                    }
                }
            }
            if let (Bound::Value(min), Bound::Value(max)) = (&pool.min, &pool.max)
                && min > max
            {
                self.invalid(&p, "min is above max");
            }
        }
    }

    fn aspect(&mut self, aspect: &AspectDecl) {
        if aspect.applies_to.is_empty() {
            self.invalid("/applies_to", "an aspect applies to one or more kinds");
        }
        let on = WordRef::local(aspect.name.clone());
        self.fields(&on, &aspect.fields, false);
    }

    fn fields(&mut self, on: &WordRef, fields: &BTreeMap<String, FieldDef>, in_kind: bool) {
        if fields.len() > limits::FIELDS_PER_WORD {
            self.invalid("/fields", "a word has at most 200 fields");
        }
        for (name, def) in fields {
            self.field(on, name, def, fields, in_kind);
        }
        if in_kind {
            let parents: Vec<&String> = fields
                .iter()
                .filter(|(_, f)| f.parent)
                .map(|(n, _)| n)
                .collect();
            if parents.len() > 1 {
                self.invalid("/fields", "a kind has at most one parent field");
            }
            let ends: Vec<_> = fields.values().filter_map(|f| f.end).collect();
            let (a, b) = (
                ends.iter()
                    .filter(|e| **e == bembel_core::field::End::A)
                    .count(),
                ends.iter()
                    .filter(|e| **e == bembel_core::field::End::B)
                    .count(),
            );
            if !ends.is_empty() && (a != 1 || b != 1) {
                self.invalid(
                    "/fields",
                    "an edge kind has exactly one end a and one end b",
                );
            }
        }
    }

    /// Checks a property that only some field types have.
    fn only(&mut self, p: &str, member: &str, present: bool, allowed: bool, types: &str) {
        if present && !allowed {
            self.invalid(
                format!("{p}/{member}"),
                format!("only {types} have {member}"),
            );
        }
    }

    fn field(
        &mut self,
        on: &WordRef,
        name: &str,
        def: &FieldDef,
        siblings: &BTreeMap<String, FieldDef>,
        in_kind: bool,
    ) {
        let p = format!("/fields/{}", escape_pointer(name));
        let ty = def.ty;
        if !is_short_name(name) {
            self.invalid(&p, "a field name matches ^[a-z][a-z0-9-]{0,47}$");
        }
        if ty.pack().is_some()
            && !self
                .words
                .packs()
                .iter()
                .any(|pack| pack.field_types().contains(&ty))
        {
            self.invalid(
                format!("{p}/type"),
                format!("no pack with the type {ty} is loaded"),
            );
        }
        let is = |types: &[FieldType]| types.contains(&ty);

        self.only(
            &p,
            "list",
            def.list.is_some(),
            is(&[FieldType::Enum, FieldType::Set]),
            "enum and set fields",
        );
        if ty == FieldType::Enum && def.list.is_none() {
            self.invalid(format!("{p}/list"), "an enum field needs a list");
        }
        self.only(
            &p,
            "target",
            def.target.is_some(),
            ty == FieldType::Ref,
            "ref fields",
        );
        if ty == FieldType::Ref && def.target.is_none() {
            self.invalid(format!("{p}/target"), "a ref field needs a target");
        }
        self.only(
            &p,
            "unit",
            def.unit.is_some(),
            ty == FieldType::Quantity,
            "quantity fields",
        );
        if let Some(unit) = &def.unit
            && units::dimension(unit).is_none()
        {
            self.invalid(format!("{p}/unit"), format!("unknown unit {unit}"));
        }
        self.only(
            &p,
            "pattern",
            def.pattern.is_some(),
            ty == FieldType::String,
            "string fields",
        );
        if let Some(pattern) = &def.pattern {
            if pattern.len() > limits::STRING_BYTES {
                self.invalid(format!("{p}/pattern"), "a pattern has at most 1 KiB");
            } else if let Err(e) = Regex::new(pattern) {
                self.invalid(format!("{p}/pattern"), format!("bad pattern: {e}"));
            }
        }
        let edge_end = ty == FieldType::Ref && def.end.is_some();
        self.only(
            &p,
            "min",
            def.min.is_some(),
            ty == FieldType::Integer,
            "integer fields",
        );
        self.only(
            &p,
            "max",
            def.max.is_some(),
            ty == FieldType::Integer || edge_end,
            "integer fields and edge ends",
        );
        match (ty, def.max) {
            (FieldType::Integer, Some(Max::None)) => {
                self.invalid(format!("{p}/max"), "the max of an integer is a number");
            }
            (FieldType::Integer, Some(Max::N(max))) if def.min.is_some_and(|min| min > max) => {
                self.invalid(format!("{p}/min"), "min is above max");
            }
            (FieldType::Ref, Some(Max::N(max))) if max < 1 => {
                self.invalid(format!("{p}/max"), "an edge end takes at least 1 edge");
            }
            _ => {}
        }
        self.only(
            &p,
            "schema",
            def.schema.is_some(),
            ty == FieldType::Json,
            "json fields",
        );
        if let Some(schema) = &def.schema {
            if !schema.is_object() {
                self.invalid(format!("{p}/schema"), "a JSON Schema is an object");
            } else if has_external_ref(schema) {
                self.invalid(
                    format!("{p}/schema"),
                    "a JSON Schema may not use an external $ref",
                );
            } else if let Err(e) = jsonschema::validator_for(schema) {
                self.invalid(format!("{p}/schema"), format!("not a JSON Schema: {e}"));
            }
        }
        self.only(
            &p,
            "parent",
            def.parent,
            ty == FieldType::Ref && in_kind,
            "ref fields of kinds",
        );
        self.only(
            &p,
            "end",
            def.end.is_some(),
            ty == FieldType::Ref && in_kind,
            "ref fields of kinds",
        );
        self.only(
            &p,
            "pool",
            def.pool.is_some(),
            ty == FieldType::Integer,
            "integer fields",
        );
        if let Some(pool) = &def.pool {
            let (field, pool_name) = pool.split_once('#').unwrap_or((pool, ""));
            let named_ok = pool_name.is_empty() || is_short_name(pool_name);
            let is_ref = siblings.get(field).is_some_and(|f| f.ty == FieldType::Ref);
            if !named_ok || !is_ref {
                self.invalid(
                    format!("{p}/pool"),
                    "pool names a ref field of the same word, with an optional #name",
                );
            }
        }
        self.only(
            &p,
            "members",
            def.members.is_some(),
            ty == FieldType::Text,
            "text fields",
        );
        if let Some(key) = &def.key {
            if !in_kind {
                self.invalid(format!("{p}/key"), "only fields of kinds give keys");
            } else if !is_short_name(key) {
                self.invalid(
                    format!("{p}/key"),
                    "a key name matches ^[a-z][a-z0-9-]{0,47}$",
                );
            }
            if !is_scalar(ty) {
                self.invalid(format!("{p}/key"), format!("a {ty} field gives no key"));
            }
        }
        if def.unique.is_some() && !is_scalar(ty) {
            self.invalid(
                format!("{p}/unique"),
                format!("a {ty} field cannot be unique"),
            );
        }
        match def.mode {
            Mode::Intended => {
                if !def.sources.is_empty() {
                    self.invalid(format!("{p}/sources"), "only observed fields have sources");
                }
                if def.max_age.is_some() {
                    self.invalid(format!("{p}/max_age"), "only observed fields have max_age");
                }
            }
            Mode::Observed | Mode::Both => {
                if def.sources.is_empty() {
                    self.invalid(format!("{p}/sources"), "an observed field needs sources");
                }
                for (i, source) in def.sources.iter().enumerate() {
                    if !is_short_name(source) {
                        self.invalid(
                            format!("{p}/sources/{i}"),
                            "a source matches ^[a-z][a-z0-9-]{0,47}$",
                        );
                    }
                }
            }
        }
        if def.mode == Mode::Observed && def.required {
            self.invalid(
                format!("{p}/required"),
                "an observed field is not in values",
            );
        }
        if def.drift.is_some() && def.mode != Mode::Both {
            self.invalid(
                format!("{p}/drift"),
                "only fields with mode both have drift",
            );
        }
        if let Some(max_age) = &def.max_age
            && parse_iso_duration(max_age).is_none()
        {
            self.invalid(format!("{p}/max_age"), "max_age is an ISO 8601 duration");
        }
        if let Some(after) = def.drift.as_ref().and_then(|d| d.after.as_ref())
            && parse_iso_duration(after).is_none()
        {
            self.invalid(format!("{p}/drift/after"), "after is an ISO 8601 duration");
        }
        if let Some(compute) = &def.compute {
            let clash = [
                (def.required, "required"),
                (def.default.is_some(), "default"),
                (def.key.is_some(), "key"),
                (def.unique.is_some(), "unique"),
                (def.pool.is_some(), "pool"),
                (def.from.is_some(), "from"),
                (def.mode != Mode::Intended, "mode"),
            ];
            for (present, member) in clash {
                if present {
                    self.invalid(
                        format!("{p}/{member}"),
                        format!("a computed field has no {member}"),
                    );
                }
            }
            let cost = self.cel(
                &format!("{p}/compute"),
                compute,
                on,
                Usage::Compute,
                &BTreeMap::new(),
            );
            self.report.cost += cost;
        }
        if let Some(default) = &def.default {
            if def.mode == Mode::Observed {
                self.invalid(format!("{p}/default"), "an observed field has no default");
            } else if def.compute.is_none()
                && let Err(message) = check_value(def, default, self.words)
            {
                self.invalid(format!("{p}/default"), message);
            }
        }
        if let Some(from) = &def.from {
            let (field, rest) = from.split_once('.').unwrap_or((from, ""));
            let syntax = is_short_name(field) && (rest.is_empty() || is_short_name(rest));
            if !syntax {
                self.invalid(
                    format!("{p}/from"),
                    "from names a ref field, with an optional .field",
                );
            } else if siblings.get(field).is_some_and(|f| f.ty != FieldType::Ref) {
                self.invalid(format!("{p}/from"), format!("{field} is not a ref field"));
            }
        }
        for (text, member) in [(&def.label, "label"), (&def.description, "description")] {
            if let Some(text) = text {
                self.local_text(&format!("{p}/{member}"), text);
            }
        }
    }

    fn local_text(&mut self, p: &str, text: &bembel_core::field::LocalText) {
        use bembel_core::field::LocalText;
        let texts: Vec<&String> = match text {
            LocalText::Plain(text) => vec![text],
            LocalText::ByLanguage(map) => {
                if map.is_empty() {
                    self.invalid(p, "a text map needs one language or more");
                }
                map.values().collect()
            }
        };
        for text in texts {
            if text.trim().is_empty() {
                self.invalid(p, "a text is not empty");
            } else if text.chars().count() > limits::DESCRIPTION_CHARS {
                self.invalid(p, "a text has at most 2000 characters");
            }
        }
    }

    fn list(&mut self, list: &ListDecl) {
        if list.values.is_empty() {
            self.invalid("/values", "a list has one value or more");
        }
        if list.values.len() > limits::LIST_ITEMS {
            self.invalid("/values", "a list has at most 1000 values");
        }
        let mut seen = BTreeSet::new();
        for (i, value) in list.values.iter().enumerate() {
            let p = format!("/values/{i}");
            if value.value.trim().is_empty() {
                self.invalid(&p, "a list value is not empty");
            } else if value.value.len() > limits::STRING_BYTES {
                self.invalid(&p, "a list value has at most 1 KiB");
            }
            if !seen.insert(&value.value) {
                self.invalid(&p, format!("{} is in the list twice", value.value));
            }
            if let Some(label) = &value.label {
                self.local_text(&format!("{p}/label"), label);
            }
        }
    }

    fn rule(&mut self, rule: &RuleDecl) {
        for alias in rule.uses.keys() {
            if !is_short_name(alias) {
                self.invalid(
                    format!("/uses/{}", escape_pointer(alias)),
                    "an alias matches ^[a-z][a-z0-9-]{0,47}$",
                );
            }
        }
        let mut cost = 0;
        if let Some(when) = &rule.when {
            cost += self.cel("/when", when, &rule.on, Usage::When, &rule.uses);
        }
        cost += self.cel(
            "/check",
            &rule.check,
            &rule.on,
            Usage::RuleCheck,
            &rule.uses,
        );
        self.report.cost += cost;
        if rule.message.trim().is_empty() {
            self.invalid("/message", "a message is required");
        }
        self.placeholders(rule);
    }

    /// Checks the `{path}` placeholders of a rule message.
    fn placeholders(&mut self, rule: &RuleDecl) {
        let words = self.words;
        let Ok(pattern) = Regex::new(r"\{([^{}]*)\}") else {
            return;
        };
        for capture in pattern.captures_iter(&rule.message) {
            let text = &capture[1];
            let Some((alias, field)) = text.split_once('.') else {
                if !matches!(text, "id" | "kind" | "space" | "state") {
                    self.invalid(
                        "/message",
                        format!("{{{text}}} is not alias.field or a record member"),
                    );
                }
                continue;
            };
            let word = match rule.uses.get(alias) {
                Some(target) => words.resolve(target),
                None => {
                    let mut found: Vec<&Word> = words
                        .iter()
                        .chain(words.pins().map(|(_, w)| w))
                        .filter(|w| w.name.alias() == alias && w.state != WordState::Retired)
                        .collect();
                    found.dedup_by(|a, b| a.name == b.name);
                    if found.len() > 1 {
                        self.invalid(
                            "/message",
                            format!("the alias {alias} names more than one word; use uses"),
                        );
                        continue;
                    }
                    found.pop()
                }
            };
            let def = word.and_then(|w| w.declaration.fields()?.get(field));
            match def {
                None => self.invalid("/message", format!("{{{text}}} names no field")),
                Some(def) if def.is_redacted_for_agents() => {
                    self.invalid("/message", format!("{{{text}}} names a sensitive field"))
                }
                Some(_) => {}
            }
        }
    }

    fn profile(&mut self, profile: &ProfileDecl) {
        if profile.applies_to.is_empty() {
            self.invalid("/applies_to", "a profile applies to one or more kinds");
        }
        for (i, path) in profile.requires.iter().enumerate() {
            self.field_path(&format!("/requires/{i}"), path);
        }
        if let Some(when) = &profile.when {
            let mut cost = 0;
            for kind in &profile.applies_to {
                cost = cost.max(self.cel("/when", when, kind, Usage::Profile, &BTreeMap::new()));
            }
            self.report.cost += cost;
        }
    }

    /// Checks that a field path names a field of a kind or an aspect.
    fn field_path(&mut self, p: &str, path: &FieldPath) {
        let target = WordRef::local(path.word.clone());
        if let Some(word) = self.resolve(p, &target, Expect::KindOrAspect)
            && word
                .declaration
                .fields()
                .is_none_or(|f| !f.contains_key(&path.field))
        {
            self.invalid(p, format!("{} has no field {}", path.word, path.field));
        }
    }

    fn template(&mut self, template: &TemplateDecl) {
        self.values("/values", &template.kind, &template.values);
        for (i, child) in template.children.iter().enumerate() {
            let p = format!("/children/{i}");
            if child.count == 0 || child.count as usize > limits::LIST_ITEMS {
                self.invalid(format!("{p}/count"), "count is from 1 to 1000");
            }
            if let Some(name) = &child.name
                && name.trim().is_empty()
            {
                self.invalid(format!("{p}/name"), "a name pattern is not empty");
            }
            self.values(&format!("{p}/values"), &child.kind, &child.values);
            let link = self
                .local_fields(&child.kind)
                .and_then(|fields| fields.get(&child.link).copied());
            match link {
                Some(def)
                    if def.ty == FieldType::Ref
                        && def
                            .target
                            .as_ref()
                            .is_some_and(|t| t.name == template.kind.name) => {}
                _ => self.invalid(
                    format!("{p}/link"),
                    format!(
                        "{} is not a ref field of {} with the target {}",
                        child.link, child.kind, template.kind
                    ),
                ),
            }
        }
    }

    /// The fields of a local kind with its aspects. `None` for a kind of
    /// another space or an unknown kind.
    fn local_fields(&self, kind: &WordRef) -> Option<BTreeMap<FieldPath, &'a FieldDef>> {
        let words = self.words;
        let local = kind.space.as_ref().is_none_or(|s| s == words.space());
        (local && words.get(&kind.name).is_some()).then(|| words.fields_of(&kind.name))
    }

    /// Checks the values of a template for a kind.
    fn values(&mut self, p: &str, kind: &WordRef, values: &Values) {
        if values.is_empty() {
            return;
        }
        let Some(fields) = self.local_fields(kind) else {
            return;
        };
        for (path, value) in values {
            let vp = format!("{p}/{}", escape_pointer(&path.to_string()));
            match fields.get(path) {
                None => self.invalid(&vp, format!("{path} is not a field of {kind}")),
                Some(def) if !def.is_writable() => {
                    self.invalid(&vp, format!("{path} is read only"));
                }
                Some(def) => {
                    if let Err(message) = check_value(def, value, self.words) {
                        self.invalid(&vp, message);
                    }
                }
            }
        }
    }
}

/// One difference between two revisions of a word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeItem {
    /// JSON pointer into the declaration.
    pub pointer: String,
    pub reason: String,
}

/// The kind of a change of a word. See `design/words#breaking-changes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// No difference.
    Same,
    /// The revision goes up.
    Additive(Vec<ChangeItem>),
    /// The release goes up. In the first release: `422 word.breaking`.
    Breaking(Vec<ChangeItem>),
}

impl Change {
    pub fn is_breaking(&self) -> bool {
        matches!(self, Change::Breaking(_))
    }
}

#[derive(Default)]
struct Diff {
    additive: Vec<ChangeItem>,
    breaking: Vec<ChangeItem>,
}

impl Diff {
    fn add(&mut self, pointer: impl Into<String>, reason: impl Into<String>) {
        self.additive.push(ChangeItem {
            pointer: pointer.into(),
            reason: reason.into(),
        });
    }

    fn breaks(&mut self, pointer: impl Into<String>, reason: impl Into<String>) {
        self.breaking.push(ChangeItem {
            pointer: pointer.into(),
            reason: reason.into(),
        });
    }

    /// An added item is breaking with `stricter`, else additive; a removed
    /// item is the other way round.
    fn set_change<T: Ord + std::fmt::Display>(
        &mut self,
        p: &str,
        old: &[T],
        new: &[T],
        added_breaks: bool,
    ) {
        let (old_set, new_set): (BTreeSet<&T>, BTreeSet<&T>) =
            (old.iter().collect(), new.iter().collect());
        for item in new_set.difference(&old_set) {
            if added_breaks {
                self.breaks(p, format!("adds {item}"));
            } else {
                self.add(p, format!("adds {item}"));
            }
        }
        for item in old_set.difference(&new_set) {
            if added_breaks {
                self.add(p, format!("removes {item}"));
            } else {
                self.breaks(p, format!("removes {item}"));
            }
        }
    }
}

/// Normalises white space of an expression.
fn normal(expr: &str) -> String {
    expr.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when `new` is `old op x` or `x op old`. With `||` the new check
/// passes each record that the old check passes; with `&&` the new
/// precondition selects fewer records.
fn extends(old: &str, new: &str, op: &str) -> bool {
    let (old, new) = (normal(old), normal(new));
    let wrapped = format!("({old})");
    // Without parentheses, `old` must have no operator of lower precedence.
    let bare_ok = !old.contains('?') && (op == "||" || !old.contains("||"));
    let mut forms = vec![wrapped];
    if bare_ok {
        forms.push(old);
    }
    forms.iter().any(|form| {
        let head = new
            .strip_prefix(form.as_str())
            .and_then(|rest| rest.strip_prefix(&format!(" {op} ")))
            .is_some_and(|rest| !rest.is_empty());
        let tail = new
            .strip_suffix(form.as_str())
            .and_then(|rest| rest.strip_suffix(&format!(" {op} ")))
            .is_some_and(|rest| !rest.is_empty());
        head || tail
    })
}

/// Compares a precondition `when`. A new `when` selects fewer records.
fn compare_when(diff: &mut Diff, p: &str, old: &Option<String>, new: &Option<String>) {
    match (old, new) {
        (None, Some(_)) => diff.add(p, "adds a precondition"),
        (Some(_), None) => diff.breaks(p, "removes the precondition"),
        (Some(o), Some(n)) if normal(o) != normal(n) => {
            if extends(o, n, "&&") {
                diff.add(p, "narrows the precondition");
            } else {
                diff.breaks(p, "other precondition");
            }
        }
        _ => {}
    }
}

/// The limit of an edge end or an integer: `None` is no limit.
fn limit(def: &FieldDef) -> Option<i64> {
    match def.max {
        Some(Max::N(n)) => Some(n),
        Some(Max::None) => None,
        None if def.end.is_some() => Some(1),
        None => None,
    }
}

fn compare_field(diff: &mut Diff, p: &str, old: &FieldDef, new: &FieldDef) {
    if old.ty != new.ty {
        diff.breaks(p, format!("other type: {} to {}", old.ty, new.ty));
        return;
    }
    let breaking_if_changed = [
        (old.unit != new.unit, "unit", "other unit"),
        (old.list != new.list, "list", "other list"),
        (old.target != new.target, "target", "other target"),
        (old.key != new.key, "key", "other key"),
        (old.parent != new.parent, "parent", "other parent link"),
        (old.end != new.end, "end", "other edge end"),
        (old.pool != new.pool, "pool", "other pool"),
        (old.members != new.members, "members", "other member kind"),
        (
            old.compute.is_some() != new.compute.is_some(),
            "compute",
            "computed or stored",
        ),
    ];
    for (changed, member, reason) in breaking_if_changed {
        if changed {
            diff.breaks(format!("{p}/{member}"), reason);
        }
    }
    match (old.required, new.required) {
        (false, true) => diff.breaks(format!("{p}/required"), "becomes required"),
        (true, false) => diff.add(format!("{p}/required"), "becomes optional"),
        _ => {}
    }
    match (&old.unique, &new.unique) {
        (None, Some(_)) => diff.breaks(format!("{p}/unique"), "becomes unique"),
        (Some(_), None) => diff.add(format!("{p}/unique"), "no longer unique"),
        _ => {}
    }
    match (&old.pattern, &new.pattern) {
        (Some(o), Some(n)) if o != n => diff.breaks(format!("{p}/pattern"), "other pattern"),
        (None, Some(_)) => diff.breaks(format!("{p}/pattern"), "adds a pattern"),
        (Some(_), None) => diff.add(format!("{p}/pattern"), "removes the pattern"),
        _ => {}
    }
    match (&old.schema, &new.schema) {
        (Some(o), Some(n)) if o != n => diff.breaks(format!("{p}/schema"), "other schema"),
        (None, Some(_)) => diff.breaks(format!("{p}/schema"), "adds a schema"),
        (Some(_), None) => diff.add(format!("{p}/schema"), "removes the schema"),
        _ => {}
    }
    match (old.min, new.min) {
        (o, Some(n)) if o.is_none_or(|o| n > o) => {
            diff.breaks(format!("{p}/min"), "higher minimum");
        }
        (o, n) if o != n => diff.add(format!("{p}/min"), "lower minimum"),
        _ => {}
    }
    match (limit(old), limit(new)) {
        (o, Some(n)) if o.is_none_or(|o| n < o) => {
            diff.breaks(format!("{p}/max"), "lower maximum");
        }
        (o, n) if o != n => diff.add(format!("{p}/max"), "higher maximum"),
        _ => {}
    }
    match (old.mode, new.mode) {
        (o, n) if o == n => {}
        (Mode::Intended | Mode::Observed, Mode::Both) => {
            diff.add(format!("{p}/mode"), "adds intended or observed values");
        }
        _ => diff.breaks(format!("{p}/mode"), "other mode"),
    }
    // A field that stops being sensitive shows its values to agents: only
    // a breaking change does that.
    match (old.sensitive, new.sensitive) {
        (true, false) => diff.breaks(format!("{p}/sensitive"), "drops sensitive"),
        (false, true) => diff.add(format!("{p}/sensitive"), "adds sensitive"),
        _ => {}
    }
    let additive_members = [
        (old.label != new.label, "label"),
        (old.description != new.description, "description"),
        (old.default != new.default, "default"),
        (old.from != new.from, "from"),
        (old.sources != new.sources, "sources"),
        (old.max_age != new.max_age, "max_age"),
        (old.drift != new.drift, "drift"),
        (
            old.compute.is_some() && new.compute.is_some() && old.compute != new.compute,
            "compute",
        ),
    ];
    for (changed, member) in additive_members {
        if changed {
            diff.add(format!("{p}/{member}"), format!("other {member}"));
        }
    }
}

fn compare_fields(
    diff: &mut Diff,
    old: &BTreeMap<String, FieldDef>,
    new: &BTreeMap<String, FieldDef>,
) {
    for (name, old_def) in old {
        let p = format!("/fields/{}", escape_pointer(name));
        match new.get(name) {
            None => diff.breaks(p, format!("removes the field {name}")),
            Some(new_def) => compare_field(diff, &p, old_def, new_def),
        }
    }
    for (name, new_def) in new {
        if old.contains_key(name) {
            continue;
        }
        let p = format!("/fields/{}", escape_pointer(name));
        if new_def.required {
            diff.breaks(p, format!("adds the required field {name}"));
        } else {
            diff.add(p, format!("adds the optional field {name}"));
        }
    }
}

fn compare_kind(diff: &mut Diff, old: &KindDecl, new: &KindDecl) {
    compare_fields(diff, &old.fields, &new.fields);
    for key in &old.keys {
        if !new.keys.contains(key) {
            diff.breaks("/keys", format!("removes the key {key}"));
        }
    }
    for key in &new.keys {
        if old.keys.contains(key) {
            continue;
        }
        let required = new
            .fields
            .values()
            .any(|f| f.key.as_ref() == Some(key) && f.required);
        if required {
            diff.breaks("/keys", format!("adds the required key {key}"));
        } else {
            diff.add("/keys", format!("adds the optional key {key}"));
        }
    }
    match (&old.life_cycle, &new.life_cycle) {
        (None, Some(_)) => diff.breaks("/life_cycle", "adds a life cycle"),
        (Some(_), None) => diff.breaks("/life_cycle", "removes the life cycle"),
        (Some(o), Some(n)) if o != n => {
            diff.set_change("/life_cycle/states", &o.states, &n.states, false);
            let pairs = |lc: &bembel_core::word::LifeCycle| -> Vec<String> {
                lc.transitions
                    .iter()
                    .flat_map(|(from, next)| next.iter().map(move |to| format!("{from} -> {to}")))
                    .collect()
            };
            diff.set_change("/life_cycle/transitions", &pairs(o), &pairs(n), false);
            if o.initial != n.initial {
                diff.add("/life_cycle/initial", "other initial state");
            }
        }
        _ => {}
    }
    for (name, pool) in &old.pools {
        let p = format!("/pools/{}", escape_pointer(name));
        match new.pools.get(name) {
            None => diff.breaks(p, "removes the pool"),
            Some(n) if n != pool => diff.breaks(p, "other pool bounds"),
            Some(_) => {}
        }
    }
    for name in new.pools.keys() {
        if !old.pools.contains_key(name) {
            diff.add(format!("/pools/{}", escape_pointer(name)), "adds a pool");
        }
    }
    compare_rule_list(diff, &old.rules, &new.rules);
}

/// The rules that a kind or an aspect lists. A new or a removed rule is
/// additive.
fn compare_rule_list(diff: &mut Diff, old: &[WordRef], new: &[WordRef]) {
    let (o, n): (BTreeSet<_>, BTreeSet<_>) = (old.iter().collect(), new.iter().collect());
    if o != n {
        diff.add("/rules", "other rules");
    }
}

fn compare_aspect(diff: &mut Diff, old: &AspectDecl, new: &AspectDecl) {
    diff.set_change("/applies_to", &old.applies_to, &new.applies_to, false);
    compare_fields(diff, &old.fields, &new.fields);
    compare_rule_list(diff, &old.rules, &new.rules);
}

fn compare_list(diff: &mut Diff, old: &ListDecl, new: &ListDecl) {
    let old_values: Vec<&str> = old.values.iter().map(|v| v.value.as_str()).collect();
    let new_values: Vec<&str> = new.values.iter().map(|v| v.value.as_str()).collect();
    let removed: Vec<&str> = old_values
        .iter()
        .filter(|v| !new_values.contains(v))
        .copied()
        .collect();
    if !removed.is_empty() {
        diff.breaks("/values", format!("removes {}", removed.join(", ")));
    } else if new_values.starts_with(&old_values) {
        if new_values.len() > old_values.len() {
            diff.add("/values", "adds values at the end");
        }
    } else {
        diff.breaks("/values", "adds values before the end or moves values");
    }
    for (i, value) in new.values.iter().enumerate() {
        let before = old.values.iter().find(|v| v.value == value.value);
        if before.is_some_and(|b| b.label != value.label) {
            diff.add(format!("/values/{i}/label"), "other label");
        }
    }
}

fn compare_rule(diff: &mut Diff, old: &RuleDecl, new: &RuleDecl) {
    if old.on != new.on {
        diff.breaks("/on", "checks other records");
    }
    if old.uses != new.uses {
        diff.breaks("/uses", "other aliases");
    }
    if new.level > old.level {
        diff.breaks(
            "/level",
            format!("higher level: {} to {}", old.level, new.level),
        );
    } else if new.level < old.level {
        diff.add(
            "/level",
            format!("lower level: {} to {}", old.level, new.level),
        );
    }
    if normal(&old.check) != normal(&new.check) {
        if extends(&old.check, &new.check, "||") {
            diff.add("/check", "the check passes more records");
        } else {
            diff.breaks("/check", "stricter check");
        }
    }
    compare_when(diff, "/when", &old.when, &new.when);
    if old.message != new.message {
        diff.add("/message", "other message");
    }
}

fn compare_profile(diff: &mut Diff, old: &ProfileDecl, new: &ProfileDecl) {
    diff.set_change("/applies_to", &old.applies_to, &new.applies_to, true);
    diff.set_change("/requires", &old.requires, &new.requires, true);
    diff.set_change("/rules", &old.rules, &new.rules, true);
    for (o, n, member) in [
        (old.no_sketch, new.no_sketch, "no_sketch"),
        (old.no_estimates, new.no_estimates, "no_estimates"),
    ] {
        match (o, n) {
            (false, true) => diff.breaks(format!("/{member}"), "stricter profile"),
            (true, false) => diff.add(format!("/{member}"), "looser profile"),
            _ => {}
        }
    }
    compare_when(diff, "/when", &old.when, &new.when);
}

fn compare_template(diff: &mut Diff, old: &TemplateDecl, new: &TemplateDecl) {
    if old.kind != new.kind {
        diff.breaks("/kind", "a template of another kind");
    }
    if old.values != new.values || old.children != new.children {
        diff.add("", "other values or children");
    }
}

/// Classifies the change from `old` to `new` with the table of
/// `design/words#breaking-changes`. The release and the member `published`
/// do not count.
pub fn classify(old: &Declaration, new: &Declaration) -> Change {
    let normalise = |d: &Declaration| {
        let mut d = without_release(d.clone());
        set_published(&mut d, false);
        d
    };
    let (old, new) = (normalise(old), normalise(new));
    if old == new {
        return Change::Same;
    }
    let mut diff = Diff::default();
    if old.description() != new.description() {
        diff.add("/description", "other description");
    }
    match (&old, &new) {
        (Declaration::Kind(o), Declaration::Kind(n)) => compare_kind(&mut diff, o, n),
        (Declaration::Aspect(o), Declaration::Aspect(n)) => compare_aspect(&mut diff, o, n),
        (Declaration::List(o), Declaration::List(n)) => compare_list(&mut diff, o, n),
        (Declaration::Rule(o), Declaration::Rule(n)) => compare_rule(&mut diff, o, n),
        (Declaration::Profile(o), Declaration::Profile(n)) => compare_profile(&mut diff, o, n),
        (Declaration::Template(o), Declaration::Template(n)) => {
            compare_template(&mut diff, o, n);
        }
        (o, n) => diff.breaks(
            "/word",
            format!("other word type: {} to {}", o.word_type(), n.word_type()),
        ),
    }
    if !diff.breaking.is_empty() {
        Change::Breaking(diff.breaking)
    } else {
        if diff.additive.is_empty() {
            diff.add("", "other declaration");
        }
        Change::Additive(diff.additive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_rules::NoRules;

    // The engine has no YAML reader: tests write JSON.
    fn decl(json: &str) -> Declaration {
        serde_json::from_str(json).unwrap()
    }

    fn word(json: &str) -> Word {
        let declaration = decl(json);
        Word {
            name: declaration.name().clone(),
            wtype: declaration.word_type(),
            release: 1,
            revision: 1,
            state: WordState::Active,
            published: declaration.published(),
            seq: 1,
            declaration,
        }
    }

    const HOST: &str = r#"{"word": "kind", "name": "config/host", "description": "A host.",
        "keys": ["fqdn"],
        "fields": {"fqdn": {"type": "string", "key": "fqdn", "required": true},
                   "role": {"type": "enum", "list": "config/role"},
                   "cores": {"type": "integer", "min": 1},
                   "power": {"type": "quantity", "unit": "W"}},
        "life_cycle": {"states": ["planned", "active", "retired"], "initial": "planned",
                       "transitions": {"planned": ["active"], "active": ["retired"]}}}"#;
    const ROLE: &str = r#"{"word": "list", "name": "config/role", "description": "Roles.",
        "values": ["compute", "storage"]}"#;

    fn set() -> WordSet {
        WordSet::new("cfg".parse().unwrap(), [word(HOST), word(ROLE)])
    }

    /// Changes the JSON of a declaration and classifies the change.
    fn change(base: &str, edit: impl FnOnce(&mut Value)) -> Change {
        let old: Value = serde_json::from_str(base).unwrap();
        let mut new = old.clone();
        edit(&mut new);
        classify(
            &serde_json::from_value(old).unwrap(),
            &serde_json::from_value(new).unwrap(),
        )
    }

    fn additive(change: &Change) -> bool {
        matches!(change, Change::Additive(_))
    }

    fn breaking(change: &Change) -> bool {
        change.is_breaking()
    }

    // Field row.

    #[test]
    fn a_new_optional_field_is_additive() {
        let c = change(HOST, |d| {
            d["fields"]["rack"] = serde_json::json!({"type": "string"})
        });
        assert!(additive(&c), "{c:?}");
    }

    #[test]
    fn rename_remove_type_unit_required_and_unique_are_breaking() {
        let rename = change(HOST, |d| {
            let cores = d["fields"]["cores"].take();
            d["fields"].as_object_mut().unwrap().remove("cores");
            d["fields"]["cpu-cores"] = cores;
        });
        assert!(breaking(&rename), "rename {rename:?}");
        let remove = change(HOST, |d| {
            d["fields"].as_object_mut().unwrap().remove("cores");
        });
        assert!(breaking(&remove), "remove");
        let other_type = change(HOST, |d| d["fields"]["cores"]["type"] = "decimal".into());
        assert!(breaking(&other_type), "type");
        let other_unit = change(HOST, |d| d["fields"]["power"]["unit"] = "kW".into());
        assert!(breaking(&other_unit), "unit");
        let required = change(HOST, |d| d["fields"]["cores"]["required"] = true.into());
        assert!(breaking(&required), "required");
        let new_required = change(HOST, |d| {
            d["fields"]["rack"] = serde_json::json!({"type": "string", "required": true});
        });
        assert!(breaking(&new_required), "new required field");
        let unique = change(HOST, |d| d["fields"]["cores"]["unique"] = "space".into());
        assert!(breaking(&unique), "unique");
    }

    #[test]
    fn looser_fields_are_additive() {
        let optional = change(HOST, |d| d["fields"]["fqdn"]["required"] = false.into());
        assert!(additive(&optional));
        let lower = change(HOST, |d| d["fields"]["cores"]["min"] = 0.into());
        assert!(additive(&lower));
        let higher = change(HOST, |d| d["fields"]["cores"]["min"] = 2.into());
        assert!(breaking(&higher));
        let label = change(HOST, |d| d["fields"]["cores"]["label"] = "Cores".into());
        assert!(additive(&label));
        let description = change(HOST, |d| d["description"] = "A computer.".into());
        assert!(additive(&description));
    }

    // List row.

    #[test]
    fn a_new_value_at_the_end_and_a_new_label_are_additive() {
        let end = change(ROLE, |d| {
            d["values"] = serde_json::json!(["compute", "storage", "login"])
        });
        assert!(additive(&end), "{end:?}");
        let label = change(ROLE, |d| {
            d["values"][0] = serde_json::json!({"value": "compute", "label": {"en": "Compute"}});
        });
        assert!(additive(&label), "{label:?}");
    }

    #[test]
    fn remove_rename_split_and_merge_of_values_are_breaking() {
        let remove = change(ROLE, |d| d["values"] = serde_json::json!(["compute"]));
        assert!(breaking(&remove));
        let rename = change(ROLE, |d| {
            d["values"] = serde_json::json!(["compute", "disk"])
        });
        assert!(breaking(&rename));
        let split = change(ROLE, |d| {
            d["values"] = serde_json::json!(["compute", "storage-hdd", "storage-ssd"]);
        });
        assert!(breaking(&split));
        let merge = change(ROLE, |d| d["values"] = serde_json::json!(["node"]));
        assert!(breaking(&merge));
        let middle = change(ROLE, |d| {
            d["values"] = serde_json::json!(["compute", "login", "storage"]);
        });
        assert!(breaking(&middle));
    }

    // Rule row.

    const RULE: &str = r#"{"word": "rule", "name": "config/has-cores", "description": "Cores.",
        "on": "config/host", "check": "has(self.host.cores)", "level": "warning",
        "message": "The host has no cores."}"#;

    #[test]
    fn a_new_rule_at_any_level_is_additive() {
        let listed = change(HOST, |d| {
            d["rules"] = serde_json::json!(["config/has-cores"])
        });
        assert!(additive(&listed), "{listed:?}");
        let lower = change(RULE, |d| d["level"] = "info".into());
        assert!(additive(&lower));
        let looser = change(RULE, |d| {
            d["check"] = "has(self.host.cores) || self.state == 'planned'".into();
        });
        assert!(additive(&looser), "{looser:?}");
        let message = change(RULE, |d| d["message"] = "No cores.".into());
        assert!(additive(&message));
    }

    #[test]
    fn a_higher_level_and_a_stricter_check_are_breaking() {
        let higher = change(RULE, |d| d["level"] = "stop".into());
        assert!(breaking(&higher));
        let stricter = change(RULE, |d| {
            d["check"] = "has(self.host.cores) && self.host.cores > 1".into();
        });
        assert!(breaking(&stricter));
        let wider = change(RULE, |d| d["on"] = "config/group".into());
        assert!(breaking(&wider));
        let narrower = change(RULE, |d| d["when"] = "self.state == 'active'".into());
        assert!(additive(&narrower));
    }

    // Kind row.

    #[test]
    fn a_new_aspect_and_a_new_optional_key_are_additive() {
        let aspect = r#"{"word": "aspect", "name": "config/patching", "description": "Patch data.",
            "applies_to": ["config/host"], "fields": {"ring": {"type": "string"}}}"#;
        let applies = change(aspect, |d| {
            d["applies_to"] = serde_json::json!(["config/host", "config/group"]);
        });
        assert!(additive(&applies), "{applies:?}");
        let key = change(HOST, |d| {
            d["keys"] = serde_json::json!(["fqdn", "serial"]);
            d["fields"]["serial"] = serde_json::json!({"type": "string", "key": "serial"});
        });
        assert!(additive(&key), "{key:?}");
        let narrower = change(aspect, |d| d["applies_to"] = serde_json::json!([]));
        assert!(breaking(&narrower));
    }

    #[test]
    fn a_new_required_key_and_a_new_life_cycle_rule_are_breaking() {
        let key = change(HOST, |d| {
            d["keys"] = serde_json::json!(["fqdn", "serial"]);
            d["fields"]["serial"] =
                serde_json::json!({"type": "string", "key": "serial", "required": true});
        });
        assert!(breaking(&key));
        let transition = change(HOST, |d| {
            d["life_cycle"]["transitions"]["planned"] = serde_json::json!([]);
        });
        assert!(breaking(&transition), "{transition:?}");
        let state = change(HOST, |d| {
            d["life_cycle"]["states"] = serde_json::json!(["planned", "active"]);
            d["life_cycle"]["transitions"]["active"] = serde_json::json!([]);
        });
        assert!(breaking(&state));
        let looser = change(HOST, |d| {
            d["life_cycle"]["transitions"]["planned"] = serde_json::json!(["active", "retired"]);
        });
        assert!(additive(&looser), "{looser:?}");
        let mut no_cycle: Value = serde_json::from_str(HOST).unwrap();
        no_cycle.as_object_mut().unwrap().remove("life_cycle");
        let added = change(&no_cycle.to_string(), |d| {
            d["life_cycle"] = serde_json::from_str::<Value>(HOST).unwrap()["life_cycle"].clone();
        });
        assert!(breaking(&added));
    }

    #[test]
    fn profiles_templates_and_types() {
        let profile = r#"{"word": "profile", "name": "config/ready", "description": "Ready.",
            "applies_to": ["config/host"], "requires": ["config/host.fqdn"]}"#;
        let more = change(profile, |d| {
            d["requires"] = serde_json::json!(["config/host.fqdn", "config/host.role"]);
        });
        assert!(breaking(&more));
        let less = change(profile, |d| d["requires"] = serde_json::json!([]));
        assert!(additive(&less));
        let other = classify(&decl(HOST), &decl(ROLE));
        assert!(breaking(&other));
        assert_eq!(classify(&decl(HOST), &decl(HOST)), Change::Same);
        let published = change(HOST, |d| d["published"] = true.into());
        assert_eq!(published, Change::Same);
        let release = change(HOST, |d| d["release"] = 1.into());
        assert_eq!(release, Change::Same);
    }

    #[test]
    fn extends_needs_the_whole_old_expression() {
        assert!(extends("a", "a || b", "||"));
        assert!(extends("a", "b || a", "||"));
        assert!(extends("a || b", "(a || b) && c", "&&"));
        assert!(!extends("a || b", "a || b && c", "&&"));
        assert!(!extends("a", "ab || c", "||"));
        assert!(!extends("a", "a ||", "||"));
    }

    // The declaration check.

    fn check_json(set: &WordSet, json: &str) -> DeclarationReport {
        let declaration = decl(json);
        let mut set = set.clone();
        set.put(word(json));
        check(&set, &declaration, &NoRules, false)
    }

    fn pointers(report: &DeclarationReport) -> Vec<&str> {
        report.errors.iter().map(|e| e.pointer.as_str()).collect()
    }

    #[test]
    fn the_fixture_words_pass() {
        let set = set();
        for json in [HOST, ROLE, RULE] {
            let report = check_json(&set, json);
            assert!(report.ok, "{json}: {:?}", report.errors);
        }
    }

    #[test]
    fn shape_and_limits() {
        let report = check_json(
            &set(),
            r#"{"word": "kind", "name": "config/vm", "description": " ",
            "keys": ["name", "name"],
            "fields": {"Name": {"type": "string"},
                       "size": {"type": "integer", "min": 5, "max": 2, "unit": "W"},
                       "kind": {"type": "enum"},
                       "host": {"type": "ref"},
                       "addr": {"type": "ip"},
                       "pat": {"type": "string", "pattern": "("},
                       "seen": {"type": "string", "mode": "observed", "required": true},
                       "calc": {"type": "integer", "compute": "1", "required": true},
                       "cfg": {"type": "json", "schema": {"$ref": "https://example.org/s.json"}},
                       "start": {"type": "date", "default": "2030-02-30"}}}"#,
        );
        assert!(!report.ok);
        let pointers = pointers(&report);
        for expected in [
            "/description",
            "/keys/0",
            "/keys/1",
            "/fields/Name",
            "/fields/size/min",
            "/fields/size/unit",
            "/fields/kind/list",
            "/fields/host/target",
            "/fields/addr/type",
            "/fields/pat/pattern",
            "/fields/seen/required",
            "/fields/calc/required",
            "/fields/cfg/schema",
            "/fields/start/default",
        ] {
            assert!(pointers.contains(&expected), "{expected} in {pointers:?}");
        }
        assert!(
            report
                .errors
                .iter()
                .all(|e| e.code == Code::ValidationFailed)
        );
    }

    #[test]
    fn references_must_resolve() {
        let report = check_json(
            &set(),
            r#"{"word": "aspect", "name": "config/extra", "description": "More.",
            "applies_to": ["config/role", "config/vm", "phy:physical/device"],
            "fields": {"tier": {"type": "enum", "list": "config/tier"},
                       "dev": {"type": "ref", "target": "phy:physical/device@1"}}}"#,
        );
        let codes: Vec<(&str, Code)> = report
            .errors
            .iter()
            .map(|e| (e.pointer.as_str(), e.code))
            .collect();
        assert!(codes.contains(&("/applies_to/0", Code::ValidationFailed)));
        assert!(codes.contains(&("/applies_to/1", Code::WordUnknown)));
        assert!(codes.contains(&("/applies_to/2", Code::ValidationFailed)));
        assert!(codes.contains(&("/fields/tier/list", Code::WordUnknown)));
        assert!(codes.contains(&("/fields/dev/target", Code::WordUnknown)));
    }

    #[test]
    fn pinned_and_retired_words() {
        let mut set = set();
        let device = word(
            r#"{"word": "kind", "name": "physical/device", "description": "A device.",
            "published": true, "fields": {"name": {"type": "string"}}}"#,
        );
        set.pin("phy:physical/device@1".parse().unwrap(), device);
        let mut retired = word(ROLE);
        retired.state = WordState::Retired;
        set.put(retired);
        let report = check_json(
            &set,
            r#"{"word": "aspect", "name": "config/extra", "description": "More.",
            "applies_to": ["phy:physical/device@1"],
            "fields": {"role": {"type": "enum", "list": "config/role"}}}"#,
        );
        assert_eq!(pointers(&report), ["/fields/role/list"]);
        assert!(report.errors[0].message.contains("retired"));
    }

    #[test]
    fn rule_messages_and_cel() {
        let ok = check_json(
            &set(),
            r#"{"word": "rule", "name": "config/named", "description": "Named.",
            "on": "config/host", "check": "true", "when": "true", "level": "info",
            "message": "Host {host.fqdn} in state {state}."}"#,
        );
        assert!(ok.ok, "{:?}", ok.errors);
        assert_eq!(ok.cost, 2);
        let bad = check_json(
            &set(),
            r#"{"word": "rule", "name": "config/named", "description": "Named.",
            "on": "config/host", "check": "true", "level": "info",
            "message": "Host {host.name} {owner}."}"#,
        );
        assert_eq!(pointers(&bad), ["/message", "/message"]);
        let long = format!(
            r#"{{"word": "rule", "name": "config/long", "description": "Long.",
            "on": "config/host", "check": "{}", "level": "info", "message": "Long."}}"#,
            "a".repeat(5000)
        );
        let long = check_json(&set(), &long);
        assert_eq!(long.errors[0].code, Code::CelInvalid);
    }

    #[test]
    fn templates_and_profiles() {
        let port = word(
            r#"{"word": "kind", "name": "config/nic", "description": "A NIC.",
            "fields": {"host": {"type": "ref", "target": "config/host"},
                       "name": {"type": "string"}}}"#,
        );
        let mut set = set();
        set.put(port);
        let ok = check_json(
            &set,
            r#"{"word": "template", "name": "config/two-nics", "description": "Two NICs.",
            "kind": "config/host", "values": {"config/host.role": "compute"},
            "children": [{"kind": "config/nic", "count": 2, "name": "eth{n}",
                          "link": "config/nic.host"}]}"#,
        );
        assert!(ok.ok, "{:?}", ok.errors);
        let bad = check_json(
            &set,
            r#"{"word": "template", "name": "config/bad", "description": "Bad.",
            "kind": "config/host", "values": {"config/host.role": "gpu", "config/host.os": "x"},
            "children": [{"kind": "config/nic", "count": 0, "link": "config/nic.name"}]}"#,
        );
        assert_eq!(
            pointers(&bad),
            [
                "/values/config~1host.os",
                "/values/config~1host.role",
                "/children/0/count",
                "/children/0/link"
            ]
        );
        let profile = check_json(
            &set,
            r#"{"word": "profile", "name": "config/ready", "description": "Ready.",
            "applies_to": ["config/host"], "requires": ["config/host.fqdn", "config/host.os"],
            "rules": ["config/role"]}"#,
        );
        assert_eq!(pointers(&profile), ["/rules/0", "/requires/1"]);
    }

    #[test]
    fn references_list_each_word_reference() {
        let refs: Vec<String> = references(&decl(HOST))
            .iter()
            .map(|r| format!("{} {}", r.pointer, r.target))
            .collect();
        assert_eq!(refs, ["/fields/role/list config/role"]);
    }
}
