//! The puller: a daemon on a DNS or DHCP server. It pulls the signed
//! bundle of its export target, checks it, installs it and reports the
//! served serials. See `design/integrations#puller`.

use std::path::PathBuf;

/// The arguments of `bembel puller`.
#[derive(Debug, Clone, clap::Args)]
pub struct PullerArgs {
    /// The puller configuration file.
    #[arg(
        long,
        env = "BEMBEL_PULLER_CONFIG",
        default_value = "/etc/bembel/puller.yaml"
    )]
    pub config: PathBuf,
    #[command(subcommand)]
    pub command: Option<PullerCommand>,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum PullerCommand {
    /// Install the bundle before the current one again.
    Rollback,
}

/// Runs the daemon, or one `rollback`.
pub async fn run(args: PullerArgs) -> Result<(), String> {
    let what = match args.command {
        Some(PullerCommand::Rollback) => "puller rollback",
        None => "puller",
    };
    Err(format!("{what} is not implemented"))
}
