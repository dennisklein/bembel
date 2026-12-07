//! The command tree: the built-in subcommands, and `<group> <verb>` from
//! the operation registry.

use clap::{ArgMatches, Command, CommandFactory, FromArgMatches, Parser, Subcommand};

use bembel_contract::Registry;

use crate::cmd::{self, Failure};

/// Bembel: a source of truth for the records of an IT department.
#[derive(Debug, Parser)]
#[command(name = "bembel", version, propagate_version = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Builtin,
}

#[derive(Debug, Subcommand)]
pub enum Builtin {
    /// Run the server.
    Server(cmd::server::ServerArgs),
    /// Apply or list the database migrations.
    Migrate(cmd::migrate::MigrateArgs),
    /// Open a CLI session with the device grant.
    Login(cmd::login::LoginArgs),
    /// Run the puller daemon on a DNS or DHCP server.
    Puller(bembel_puller::PullerArgs),
    /// Check the configuration.
    Config(cmd::config::ConfigArgs),
    /// Jobs of the operator: bootstrap, check, restore-finish.
    Admin(cmd::admin::AdminArgs),
    /// Check files of other tools against Bembel rules.
    Lint(cmd::lint::LintArgs),
    /// Import data of another tool as commands on a branch.
    Import(cmd::import::ImportArgs),
    /// Work with export targets from the command line.
    Exports(cmd::exports::ExportsArgs),
}

/// The full command: the built-in subcommands and one subcommand for each
/// group of the registry.
pub fn command(registry: &Registry) -> Command {
    let builtin = Cli::command();
    let taken: Vec<String> = builtin
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect();
    let mut command = builtin;
    for group in bembel_contract::cli::commands(registry) {
        // A built-in subcommand with the same name takes the group in:
        // `exports sync` stands beside `exports list`.
        if taken.iter().any(|name| name == group.get_name()) {
            command = command.mut_subcommand(group.get_name(), |builtin| {
                builtin.subcommands(group.get_subcommands().cloned())
            });
        } else {
            command = command.subcommand(group);
        }
    }
    command
}

/// Runs the subcommand that the arguments name.
pub async fn run(registry: &Registry, matches: &ArgMatches) -> Result<(), Failure> {
    let Some((name, sub)) = matches.subcommand() else {
        return Err(Failure::usage("no subcommand"));
    };
    if let Some(operation) = cmd::api::operation_of(registry, name, sub) {
        return cmd::api::run(registry, operation, sub).await;
    }
    let cli = Cli::from_arg_matches(matches).map_err(|e| Failure::usage(e.to_string()))?;
    match cli.command {
        Builtin::Server(args) => cmd::server::run(args).await,
        Builtin::Migrate(args) => cmd::migrate::run(args).await,
        Builtin::Login(args) => cmd::login::run(args).await,
        Builtin::Puller(args) => bembel_puller::run(args).await.map_err(Failure::from),
        Builtin::Config(args) => cmd::config::run(args).await,
        Builtin::Admin(args) => cmd::admin::run(args).await,
        Builtin::Lint(args) => cmd::lint::run(args).await,
        Builtin::Import(args) => cmd::import::run(args).await,
        Builtin::Exports(args) => cmd::exports::run(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_tree_is_sound() {
        command(&Registry::standard()).debug_assert();
    }

    #[test]
    fn all_helpers_are_subcommands() {
        let command = command(&Registry::standard());
        let names: Vec<&str> = command.get_subcommands().map(|c| c.get_name()).collect();
        for name in [
            "server", "migrate", "login", "puller", "config", "admin", "lint", "import", "exports",
        ] {
            assert!(names.contains(&name), "{name}");
        }
    }
}
