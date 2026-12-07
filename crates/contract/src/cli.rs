//! The CLI tree of the registry: `bembel <group> <verb>` with clap.
//! See `design/contract#cli`.

use crate::registry::Registry;

/// One command for each group, with one subcommand for each verb that has
/// `cli` in `clients`.
pub fn commands(_registry: &Registry) -> Vec<clap::Command> {
    Vec::new()
}
