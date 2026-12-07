//! `bembel exports sync`. See `design/integrations#gitops-export`.

use super::Failure;

#[derive(Debug, Clone, clap::Args)]
pub struct ExportsArgs {
    #[command(subcommand)]
    pub command: ExportsCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum ExportsCommand {
    /// Write the files of a git export target into a work tree and commit.
    Sync,
}

pub async fn run(args: ExportsArgs) -> Result<(), Failure> {
    let what = match args.command {
        ExportsCommand::Sync => "exports sync",
    };
    Err(format!("{what} is not implemented").into())
}
