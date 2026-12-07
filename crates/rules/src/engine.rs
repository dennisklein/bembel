//! The rule engine interface, the CEL engine and a stand-in for tests.

use crate::builtin::Builtin;
use crate::checker;
use crate::env::{CelError, CheckEnv, Checked, RuleLimits};
use crate::eval::Runtime;
use crate::function::FunctionDef;
use crate::program::Program;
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
    runtime: Runtime,
}

impl CelRules {
    /// `pack_functions` come from `Pack::functions` of each pack. A pack
    /// function with the name of a function of the grammar is dropped.
    pub fn new(limits: RuleLimits, pack_functions: Vec<FunctionDef>) -> Self {
        let mut functions: Vec<FunctionDef> = Vec::new();
        for function in pack_functions {
            let taken = Builtin::of(function.name).is_some()
                || RESERVED.contains(&function.name)
                || functions.iter().any(|f| f.name == function.name);
            if !taken {
                functions.push(function);
            }
        }
        Self {
            runtime: Runtime::new(limits.clone()),
            limits,
            functions,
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

/// Names of CEL functions and macros that a pack cannot take.
const RESERVED: &[&str] = &[
    "size",
    "contains",
    "startsWith",
    "endsWith",
    "matches",
    "string",
    "int",
    "uint",
    "double",
    "bytes",
    "timestamp",
    "duration",
    "max",
    "min",
    "has",
    "all",
    "exists",
    "exists_one",
    "existsOne",
    "map",
    "filter",
    "type",
    "dyn",
];

impl RuleEngine for CelRules {
    fn check(&self, source: &str, env: &CheckEnv<'_>) -> Result<Checked, CelError> {
        checker::check(
            self.runtime.env(),
            &self.functions,
            &self.limits,
            source,
            env,
        )
    }

    fn eval(&self, expr: &Checked, input: &EvalInput<'_>) -> Result<Value, EvalError> {
        let Some(program) = expr.program.downcast_ref::<Program>() else {
            return Err(EvalError::Error(
                "the CEL engine did not check the expression".into(),
            ));
        };
        self.runtime.eval(&self.functions, program, input)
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
                .is_ok()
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
