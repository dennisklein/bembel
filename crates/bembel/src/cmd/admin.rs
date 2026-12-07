//! `bembel admin bootstrap|check|restore-finish`. See `design/access#grants` and `design/operations#backup-and-restore`.

use super::Failure;

#[derive(Debug, Clone, clap::Args)]
pub struct AdminArgs {
    #[command(subcommand)]
    pub command: AdminCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum AdminCommand {
    /// Create the first team and its `landscape.admin` grant.
    Bootstrap {
        /// The handle of the team.
        #[arg(long)]
        team: String,
        /// The OIDC group of the team.
        #[arg(long)]
        oidc_group: String,
    },
    /// Check the consistency of the stored state.
    Check,
    /// End a restore: leave a sequence gap in each space.
    RestoreFinish,
}

pub async fn run(args: AdminArgs) -> Result<(), Failure> {
    let what = match args.command {
        AdminCommand::Bootstrap { .. } => "admin bootstrap",
        AdminCommand::Check => "admin check",
        AdminCommand::RestoreFinish => "admin restore-finish",
    };
    Err(format!("{what} is not implemented").into())
}
