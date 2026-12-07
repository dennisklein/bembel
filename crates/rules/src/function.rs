//! Custom functions. The grammar and the packs add them.
//! See `design/rules#custom-functions`.

use std::sync::Arc;

use crate::snapshot::Snapshot;
use crate::value::Value;

/// The code of a function. An `Err` gives the finding `rule.error`.
pub type FunctionImpl = Arc<dyn Fn(&[Value], &Snapshot) -> Result<Value, String> + Send + Sync>;

/// One function of the allow list.
#[derive(Clone)]
pub struct FunctionDef {
    pub name: &'static str,
    /// The allowed count of arguments, inclusive.
    pub args: (usize, usize),
    /// The maximum size of a list result. The checker uses it for the
    /// static cost; 1 for a single value.
    pub max_result: usize,
    pub call: FunctionImpl,
}

impl FunctionDef {
    pub fn new(
        name: &'static str,
        args: (usize, usize),
        max_result: usize,
        call: impl Fn(&[Value], &Snapshot) -> Result<Value, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name,
            args,
            max_result,
            call: Arc::new(call),
        }
    }
}

impl std::fmt::Debug for FunctionDef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FunctionDef")
            .field("name", &self.name)
            .field("args", &self.args)
            .finish_non_exhaustive()
    }
}
