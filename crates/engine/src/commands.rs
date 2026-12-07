//! `commands.submit`: one batch of commands in one transaction.
//! See `design/branch-and-join#commands`.

use bembel_core::{Actor, BranchSel, CommandBatch, CommandResult, Problem, Result, SpaceName};

use crate::engine::Engine;

impl Engine {
    /// Runs a batch on a branch, or on main with `main.write`. All commands
    /// commit, or none. `dry_run` gives the events and findings and commits
    /// nothing.
    pub async fn submit(
        &self,
        _actor: &Actor,
        _space: &SpaceName,
        _branch: &BranchSel,
        _batch: CommandBatch,
    ) -> Result<CommandResult> {
        Err(Problem::not_implemented("commands.submit"))
    }
}
