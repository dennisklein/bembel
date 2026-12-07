//! `bembel import ona|csv`. See `design/integrations#imports`.

use super::Failure;

#[derive(Debug, Clone, clap::Args)]
pub struct ImportArgs {
    #[command(subcommand)]
    pub command: ImportCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum ImportCommand {
    /// Import an OpenNetAdmin database dump.
    Ona,
    /// Import DCIM data from CSV files.
    Csv,
}

pub async fn run(args: ImportArgs) -> Result<(), Failure> {
    let what = match args.command {
        ImportCommand::Ona => "import ona",
        ImportCommand::Csv => "import csv",
    };
    Err(format!("{what} is not implemented").into())
}
