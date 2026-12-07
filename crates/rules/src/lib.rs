//! The rule language: the check of a CEL expression, its evaluation over an
//! in-memory snapshot, the custom functions and the cost limits.
//! See `design/rules` and `reference/cel`.
//!
//! Only this crate imports `cel`. Its types never show in the public
//! interface: other crates see [`Value`], [`Checked`] and [`RuleEngine`].

pub mod engine;
pub mod env;
pub mod function;
pub mod snapshot;
pub mod value;

pub use engine::{CelRules, NoRules, RuleEngine};
pub use env::{CelError, CheckEnv, Checked, RelationCall, RuleLimits, Usage, WordLookup};
pub use function::{FunctionDef, FunctionImpl};
pub use snapshot::{Relation, RuleContext, Snapshot};
pub use value::{EvalError, EvalInput, Value};
