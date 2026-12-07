//! What the check of an expression needs and gives.
//! See `design/rules#declaration-check`.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bembel_core::field::FieldDef;
use bembel_core::id::{FieldPath, WordRef};
use bembel_core::problem::{Code, Problem};
use bembel_core::word::Word;

use crate::snapshot::Relation;

/// The cost limits of the rule language. See `design/rules#cost-limits`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleLimits {
    pub max_static_cost: u64,
    pub max_runtime_cost: u64,
    pub eval_timeout: Duration,
}

impl Default for RuleLimits {
    fn default() -> Self {
        Self {
            max_static_cost: 1_000_000,
            max_runtime_cost: 100_000,
            eval_timeout: Duration::from_millis(50),
        }
    }
}

/// Where an expression runs. It decides the variables and the result type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Usage {
    /// `check` of a rule: boolean.
    RuleCheck,
    /// `when` of a rule: boolean.
    When,
    /// `when` of a profile: boolean. `passes()` is refused.
    Profile,
    /// `compute` of a field: a value.
    Compute,
    /// `where` of a query, a screen or a computed group: boolean, with
    /// `params`.
    Filter,
    /// A computed column: a value, with `params`.
    Column,
}

impl Usage {
    /// True when the result must be a boolean.
    pub fn is_boolean(self) -> bool {
        matches!(
            self,
            Usage::RuleCheck | Usage::When | Usage::Profile | Usage::Filter
        )
    }

    /// True when the expression can read `params`.
    pub fn has_params(self) -> bool {
        matches!(self, Usage::Filter | Usage::Column)
    }

    /// The usage of an expression of a declaration, by the JSON pointer of
    /// [`Declaration::expressions`](bembel_core::word::Declaration::expressions).
    pub fn of(declaration: &bembel_core::word::Declaration, pointer: &str) -> Usage {
        use bembel_core::word::Declaration;
        match (declaration, pointer) {
            (Declaration::Rule(_), "/check") => Usage::RuleCheck,
            (Declaration::Rule(_), _) => Usage::When,
            (Declaration::Profile(_), _) => Usage::Profile,
            _ => Usage::Compute,
        }
    }
}

/// The words that an expression can see.
pub trait WordLookup {
    /// A word of the space, or a pinned published word of another space.
    fn word(&self, name: &WordRef) -> Option<&Word>;

    /// The definition of a field.
    fn field(&self, path: &FieldPath) -> Option<&FieldDef>;

    /// The aspects that apply to a kind.
    fn aspects_of(&self, kind: &WordRef) -> Vec<&Word>;

    /// True when the list holds the value.
    fn list_has(&self, list: &WordRef, value: &str) -> Option<bool>;
}

/// The input of a check.
pub struct CheckEnv<'a> {
    pub words: &'a dyn WordLookup,
    /// The kind or aspect of `self`.
    pub on: &'a WordRef,
    pub usage: Usage,
    /// Aliases that the declaration gives in `uses`.
    pub uses: &'a BTreeMap<String, WordRef>,
    /// The typed parameters of a screen or a query.
    pub params: &'a BTreeMap<String, FieldDef>,
    /// True: refuse an expression that names a `sensitive` or `secret-ref`
    /// field.
    pub agent: bool,
}

/// One relation call of a checked expression. The snapshot loader runs one
/// query for each.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RelationCall {
    pub relation: Relation,
    /// The kind whose records the call starts from.
    pub from: WordRef,
    /// 1 for a call on `self`; 2 for a call on the result of another call.
    pub depth: u8,
}

/// An expression that passed the check.
#[derive(Clone)]
pub struct Checked {
    pub source: String,
    pub usage: Usage,
    pub static_cost: u64,
    /// The relation calls, for the snapshot loader.
    pub relations: Vec<RelationCall>,
    /// The kinds that the relation calls read from `on`: the read paths of
    /// the impact set.
    pub reads: Vec<WordRef>,
    /// True: the expression impacts all records of its `on` kind.
    pub impacts_all: bool,
    /// The field paths that the expression names.
    pub fields: Vec<FieldPath>,
    /// The compiled program of the rule engine.
    pub program: Arc<dyn Any + Send + Sync>,
}

impl std::fmt::Debug for Checked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Checked")
            .field("source", &self.source)
            .field("static_cost", &self.static_cost)
            .finish_non_exhaustive()
    }
}

/// A failed check. It gives `422 cel.invalid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CelError {
    /// Line and column, from 1.
    pub position: Option<(u32, u32)>,
    pub reason: String,
}

impl CelError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            position: None,
            reason: reason.into(),
        }
    }
}

impl From<CelError> for Problem {
    fn from(error: CelError) -> Self {
        let mut problem = Problem::new(Code::CelInvalid)
            .detail(error.reason.clone())
            .with("reason", error.reason);
        if let Some((line, column)) = error.position {
            problem = problem.with(
                "position",
                serde_json::json!({"line": line, "column": column}),
            );
        }
        problem
    }
}
