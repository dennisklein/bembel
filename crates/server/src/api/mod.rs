//! The handlers of the operations, one file for each area. The files have
//! the names of the entry files in `bembel_contract::ops`.

use crate::call::Route;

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

/// All handlers.
pub fn routes() -> Vec<Route> {
    [
        records::routes(),
        findings::routes(),
        commands::routes(),
        words::routes(),
        branches::routes(),
        change_sets::routes(),
        holds::routes(),
        screens::routes(),
        observations::routes(),
        exports::routes(),
        webhooks::routes(),
        operations::routes(),
        access::routes(),
        spaces::routes(),
    ]
    .concat()
}
