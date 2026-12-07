//! `bembel config check [--offline]`. See `reference/config`.

use bembel_server::auth::oidc::Provider;

use super::{ConfigFile, Failure};

#[derive(Debug, Clone, clap::Args)]
pub struct ConfigArgs {
    #[command(flatten)]
    pub file: ConfigFile,
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Debug, Clone, Copy, clap::Subcommand)]
pub enum ConfigCommand {
    /// Check the configuration and its secret files. Without `--offline`
    /// the check also reads the database and the OIDC issuer.
    Check {
        /// Check only what needs no network.
        #[arg(long)]
        offline: bool,
    },
}

pub async fn run(args: ConfigArgs) -> Result<(), Failure> {
    let config = args.file.load()?;
    let ConfigCommand::Check { offline } = args.command;
    config
        .check_secret_files()
        .map_err(|e| Failure::usage(e.to_string()))?;
    if !offline {
        let pool = bembel_store::connect(&config.db)
            .await
            .map_err(|e| e.to_string())?;
        let mut conn = pool.acquire().await.map_err(|e| format!("database: {e}"))?;
        bembel_store::migrate::check_schema(&mut conn, env!("CARGO_PKG_VERSION")).await?;
        if !config.auth.issuer.is_empty() {
            Provider::get(&config.auth.issuer, &config.auth.discovery_url)
                .discovery()
                .await
                .map_err(|e| format!("auth.issuer: {e}"))?;
        }
    }
    println!("the configuration is valid");
    Ok(())
}
