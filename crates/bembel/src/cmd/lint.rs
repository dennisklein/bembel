//! `bembel lint ansible`. See `design/integrations#variable-namespace`.

use super::Failure;

#[derive(Debug, Clone, clap::Args)]
pub struct LintArgs {
    #[command(subcommand)]
    pub command: LintCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum LintCommand {
    /// Check that Ansible files set no `bembel_*` variable.
    Ansible {
        /// Files or directories of an Ansible project.
        paths: Vec<std::path::PathBuf>,
    },
}

pub async fn run(args: LintArgs) -> Result<(), Failure> {
    let what = match args.command {
        LintCommand::Ansible { .. } => "lint ansible",
    };
    Err(format!("{what} is not implemented").into())
}
