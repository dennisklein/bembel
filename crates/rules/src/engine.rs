//! The rule engine interface, the CEL engine and a stand-in for tests.

use crate::env::{CelError, CheckEnv, Checked, RuleLimits};
use crate::function::FunctionDef;
use crate::value::{EvalError, EvalInput, Value};

/// Checks and evaluates expressions. The engine holds one for all spaces.
pub trait RuleEngine: Send + Sync + 'static {
    /// Runs the declaration check, steps 1 to 7.
    fn check(&self, source: &str, env: &CheckEnv<'_>) -> Result<Checked, CelError>;

    /// Evaluates a checked expression for one record. It never reads the
    /// database and ends at the limits.
    fn eval(&self, expr: &Checked, input: &EvalInput<'_>) -> Result<Value, EvalError>;
}

/// The CEL engine with the functions of the grammar and the packs.
pub struct CelRules {
    limits: RuleLimits,
    functions: Vec<FunctionDef>,
}

impl CelRules {
    /// `pack_functions` come from `Pack::functions` of each pack.
    pub fn new(limits: RuleLimits, pack_functions: Vec<FunctionDef>) -> Self {
        Self {
            limits,
            functions: pack_functions,
        }
    }

    pub fn limits(&self) -> &RuleLimits {
        &self.limits
    }

    /// The functions that the packs add.
    pub fn pack_functions(&self) -> &[FunctionDef] {
        &self.functions
    }
}

impl RuleEngine for CelRules {
    fn check(&self, _source: &str, _env: &CheckEnv<'_>) -> Result<Checked, CelError> {
        Err(CelError::new("the CEL check is not implemented"))
    }

    fn eval(&self, _expr: &Checked, _input: &EvalInput<'_>) -> Result<Value, EvalError> {
        Err(EvalError::Error(
            "the CEL evaluation is not implemented".into(),
        ))
    }
}

/// A rule engine without CEL, for tests of other parts: each expression
/// passes the check, and each evaluation gives `true`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoRules;

impl RuleEngine for NoRules {
    fn check(&self, source: &str, env: &CheckEnv<'_>) -> Result<Checked, CelError> {
        Ok(Checked {
            source: source.to_owned(),
            usage: env.usage,
            static_cost: 1,
            relations: Vec::new(),
            reads: Vec::new(),
            impacts_all: false,
            fields: Vec::new(),
            program: std::sync::Arc::new(()),
        })
    }

    fn eval(&self, _expr: &Checked, _input: &EvalInput<'_>) -> Result<Value, EvalError> {
        Ok(Value::Bool(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{Usage, WordLookup};
    use bembel_core::field::FieldDef;
    use bembel_core::id::{FieldPath, WordRef};
    use bembel_core::word::Word;
    use std::collections::BTreeMap;

    struct NoWords;

    impl WordLookup for NoWords {
        fn word(&self, _: &WordRef) -> Option<&Word> {
            None
        }
        fn field(&self, _: &FieldPath) -> Option<&FieldDef> {
            None
        }
        fn aspects_of(&self, _: &WordRef) -> Vec<&Word> {
            Vec::new()
        }
        fn list_has(&self, _: &WordRef, _: &str) -> Option<bool> {
            None
        }
    }

    #[test]
    fn the_stand_in_passes_each_expression() {
        let on: WordRef = "physical/rack".parse().unwrap();
        let (uses, params) = (BTreeMap::new(), BTreeMap::new());
        let env = CheckEnv {
            words: &NoWords,
            on: &on,
            usage: Usage::RuleCheck,
            uses: &uses,
            params: &params,
            agent: false,
        };
        let checked = NoRules.check("self.state != 'retired'", &env).unwrap();
        assert_eq!(checked.usage, Usage::RuleCheck);
        assert!(
            CelRules::new(RuleLimits::default(), Vec::new())
                .check("true", &env)
                .is_err()
        );
    }

    #[test]
    fn a_failed_check_is_a_cel_invalid_problem() {
        let problem: bembel_core::Problem = CelError {
            position: Some((1, 7)),
            reason: "unknown function now()".into(),
        }
        .into();
        assert_eq!(problem.status, 422);
        assert_eq!(problem.extra["position"]["column"], 7);
    }
}
