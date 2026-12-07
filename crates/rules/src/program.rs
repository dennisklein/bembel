//! The compiled form of a checked expression: the parsed tree and what the
//! evaluation needs to turn records into CEL values.

use std::collections::{BTreeMap, HashMap};

use bembel_core::field::{FieldDef, FieldType};
use bembel_core::id::{FieldPath, WordName};
use bembel_core::time::parse_iso_duration;
use bembel_core::time::{SignedDuration, days};

use crate::snapshot::Snapshot;

/// The members of a record value. An alias with one of these names is
/// hidden.
pub(crate) const MEMBERS: &[&str] = &["id", "kind", "space", "state", "sketch", "estimates"];

/// The default `max_age` of observed values.
pub(crate) const DEFAULT_MAX_AGE_DAYS: i64 = 7;

/// What the evaluation knows of one field.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FieldInfo {
    pub ty: FieldType,
    pub sensitive: bool,
    /// The sources of observed values, in priority order.
    pub sources: Vec<String>,
    /// Older observed values do not count.
    pub max_age: SignedDuration,
}

impl FieldInfo {
    pub(crate) fn of(def: &FieldDef) -> Self {
        Self {
            ty: def.ty,
            sensitive: def.is_redacted_for_agents(),
            sources: def.sources.clone(),
            max_age: def
                .max_age
                .as_deref()
                .and_then(parse_iso_duration)
                .unwrap_or(days(DEFAULT_MAX_AGE_DAYS)),
        }
    }
}

/// The aliases of the records of one kind.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Shape {
    /// Alias to word. `None`: two words have the alias.
    pub aliases: BTreeMap<String, Option<WordName>>,
}

impl Shape {
    /// The word of an alias. `Err` names an alias of two words.
    pub(crate) fn word(&self, alias: &str) -> Option<Result<&WordName, ()>> {
        self.aliases.get(alias).map(|w| w.as_ref().ok_or(()))
    }
}

/// A checked program. [`crate::Checked::program`] holds it.
#[derive(Debug)]
pub(crate) struct Program {
    pub expr: cel::IdedExpr,
    /// The kind or aspect of `self`.
    pub on: WordName,
    /// The shapes of the record kinds that the expression reads, by kind.
    /// The shape of `on` serves `self` when its kind has no own shape.
    pub shapes: HashMap<WordName, Shape>,
    /// The aliases of `uses` and of the string arguments of functions.
    pub aliases: BTreeMap<String, WordName>,
    /// The fields of the words of all shapes.
    pub fields: HashMap<FieldPath, FieldInfo>,
    /// True: an agent wrote the expression. The evaluation hides the
    /// `sensitive` and `secret-ref` values of all records from it.
    pub agent: bool,
}

impl Program {
    /// True when the evaluation hides the values of a field: the program
    /// is of an agent, and the field is redacted or no word describes it.
    pub(crate) fn hides(&self, path: &FieldPath, snapshot: &Snapshot) -> bool {
        if !self.agent {
            return false;
        }
        let known = self.fields.get(path).map(|info| info.sensitive);
        let described = snapshot.field(path).map(|meta| meta.redacted);
        match (known, described) {
            (None, None) => true,
            (known, described) => known.unwrap_or(false) || described.unwrap_or(false),
        }
    }

    /// The type of a field: from the words of the check, else from the
    /// description of the snapshot.
    pub(crate) fn field_type(&self, path: &FieldPath, snapshot: &Snapshot) -> Option<FieldType> {
        self.fields
            .get(path)
            .map(|info| info.ty)
            .or_else(|| snapshot.field(path).map(|meta| meta.ty))
    }

    /// The shape of a record of a kind. `is_self`: fall back to the shape
    /// of `on`.
    pub(crate) fn shape_of(&self, kind: &WordName, is_self: bool) -> Option<&Shape> {
        self.shapes
            .get(kind)
            .or_else(|| is_self.then(|| self.shapes.get(&self.on)).flatten())
    }

    /// The field path of `alias.field` for a record of a kind.
    pub(crate) fn resolve_path(&self, kind: &WordName, text: &str) -> Option<FieldPath> {
        let (alias, field) = text.split_once('.')?;
        let word = self
            .shape_of(kind, false)
            .and_then(|shape| shape.word(alias)?.ok())
            .or_else(|| self.aliases.get(alias))?;
        FieldPath::new(word.clone(), field).ok()
    }

    /// The field path of `alias.field` without a record.
    pub(crate) fn resolve_free_path(&self, text: &str) -> Option<FieldPath> {
        let (alias, field) = text.split_once('.')?;
        let word = self.aliases.get(alias).or_else(|| {
            self.shapes
                .values()
                .find_map(|shape| shape.word(alias)?.ok())
        })?;
        FieldPath::new(word.clone(), field).ok()
    }
}
