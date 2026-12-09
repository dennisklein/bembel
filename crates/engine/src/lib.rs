//! The engine: commands, primitives, branches, forecast and join, rule
//! runs and queries. See `design/index#code-layout`.
//!
//! Each operation is a method of [`Engine`]. The file of its area holds it.
//! SQL that only this crate needs is in the file that uses it.

pub mod access;
pub mod engine;
pub mod export;
pub mod meter;
pub mod pack;
pub mod wordset;
pub mod write;

// Words and spaces.
pub mod declare;
pub mod rebuild;
pub mod spaces;
pub mod word_commands;
pub mod words;

// Commands and primitives.
pub mod change_sets;
pub mod commands;
pub mod holds;
pub mod patch;
pub mod primitives;
pub mod project;

// Branch and join.
pub mod branches;
pub mod evidence;
pub mod forecast;
pub mod gates;
pub mod join;
pub mod merge;
pub mod review;

// Rules.
pub mod findings;
pub mod profiles;
pub mod rules_run;
pub mod tasks;

// The read side.
pub mod observations;
pub mod query;
pub mod read;
pub mod search;

pub use access::{Access, AllowAll, DenyAll};
pub use engine::Engine;
pub use meter::{Meter, NoMeter, RuleCounts};
pub use pack::{HoldChange, Pack, PackRegistry, PoolRequest, RecordChange, RecordState};
pub use wordset::WordSet;
pub use write::{CommitHook, JoinState, TxMode, WriteCx, WriteFuture, with_commit_hook};
