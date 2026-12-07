//! Branches: create, list, get, diff, close. See
//! `design/branch-and-join#branches`.

use bembel_core::command::ConflictResolve;
use bembel_core::{Problem, Result};

use crate::write::WriteCx;

/// Runs `conflict.resolve`: the branch takes a side of a listed conflict.
/// `index` is the place of the command in its batch.
pub async fn resolve_conflict(
    _cx: &mut WriteCx<'_>,
    index: usize,
    _command: &ConflictResolve,
) -> Result<()> {
    Err(Problem::not_implemented("conflict.resolve").at_command(index))
}
