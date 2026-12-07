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
    /// Manage export targets and sync a git export into a work tree.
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

    /// The gaps of one command and its subcommands: a command without a
    /// purpose line, and a flag or an argument without help text.
    fn help_gaps(command: &Command, path: &str, gaps: &mut Vec<String>) {
        let about = command
            .get_about()
            .map(|a| a.to_string())
            .unwrap_or_default();
        if about.trim().is_empty() {
            gaps.push(format!("{path}: no purpose line"));
        }
        for arg in command.get_arguments() {
            let id = arg.get_id().as_str();
            if arg.is_hide_set() || matches!(id, "help" | "version") {
                continue;
            }
            let mut help = arg.get_help().map(|h| h.to_string()).unwrap_or_default();
            // The CLI adds these hints to the text of a field. Alone they
            // say nothing about the value.
            for hint in [
                "A JSON value.",
                "One JSON value for each flag.",
                "Separate values with commas.",
                "Repeat the flag for each value.",
            ] {
                help = help.replace(hint, "");
            }
            if help.trim().is_empty() {
                gaps.push(format!("{path} {id}: no help text"));
            }
        }
        for sub in command.get_subcommands() {
            if sub.get_name() != "help" && !sub.is_hide_set() {
                help_gaps(sub, &format!("{path} {}", sub.get_name()), gaps);
            }
        }
    }

    #[test]
    fn each_command_and_flag_has_help() {
        let mut command = command(&Registry::standard());
        command.build();
        let mut gaps = Vec::new();
        help_gaps(&command, "bembel", &mut gaps);
        assert!(gaps.is_empty(), "{} gaps:\n{}", gaps.len(), gaps.join("\n"));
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
