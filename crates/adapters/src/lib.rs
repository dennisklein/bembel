//! Adapters: code between Bembel and other tools.
//! See `design/integrations#adapter-model`.
//!
//! - Exports render the export model of a pack to files, pack them in a
//!   bundle and sign it.
//! - Imports read a foreign format and give a command file.

pub mod bind;
pub mod build;
pub mod bundle;
pub mod command_file;
pub mod csv_import;
pub mod detach;
pub mod exports;
pub mod git;
pub mod imports;
pub mod kea;
pub mod lint;
pub mod ona;
pub mod operation;
pub mod query;
pub mod targets;
