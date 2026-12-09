//! The entries, one file for each area. The order of [`all`] is the order
//! of all generated documents.

use crate::operation::Operation;

pub mod access;
pub mod branches;
pub mod change_sets;
pub mod commands;
pub mod exports;
pub mod findings;
pub mod holds;
pub mod observations;
pub mod operations;
pub mod records;
pub mod screens;
pub mod spaces;
pub mod webhooks;
pub mod words;

/// All entries.
pub fn all() -> Vec<Operation> {
    [
        records::operations(),
        findings::operations(),
        commands::operations(),
        words::operations(),
        branches::operations(),
        change_sets::operations(),
        holds::operations(),
        screens::operations(),
        observations::operations(),
        exports::operations(),
        webhooks::operations(),
        operations::operations(),
        access::operations(),
        spaces::operations(),
    ]
    .concat()
}
