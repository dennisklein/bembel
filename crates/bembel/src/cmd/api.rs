//! `bembel <group> <verb>`: one call of an operation of the registry.
//! See `design/contract#cli`.

use bembel_contract::{Operation, Registry};
use clap::ArgMatches;

use super::Failure;

/// The operation that `<group> <verb>` names, when the registry has it.
pub fn operation_of<'a>(
    registry: &'a Registry,
    group: &str,
    matches: &ArgMatches,
) -> Option<&'a Operation> {
    let verb = matches.subcommand_name()?;
    registry.get(&format!("{group}.{verb}"))
}

/// Calls the operation on the server of `BEMBEL_URL` and prints the answer.
pub async fn run(
    _registry: &Registry,
    operation: &Operation,
    _matches: &ArgMatches,
) -> Result<(), Failure> {
    Err(format!("the call of {} is not implemented", operation.name).into())
}
