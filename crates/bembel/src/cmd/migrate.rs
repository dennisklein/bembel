//! `bembel migrate up|status`. See `design/operations#migrations`.

use std::time::Duration;

use bembel_store::migrate;

use super::{ConfigFile, Failure};

/// The wait for a database that still starts.
const CONNECT_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, clap::Args)]
pub struct MigrateArgs {
    #[command(flatten)]
    pub file: ConfigFile,
    #[command(subcommand)]
    pub command: MigrateCommand,
}

#[derive(Debug, Clone, Copy, clap::Subcommand)]
pub enum MigrateCommand {
    /// Apply the pending migrations. Other pods wait on an advisory lock.
    Up,
    /// List the migrations and their state.
    Status,
}

pub async fn run(args: MigrateArgs) -> Result<(), Failure> {
    let config = args.file.load()?;
    let options = bembel_store::pool::connect_options(&config.db).map_err(|e| e.to_string())?;
    let mut conn = migrate::connect_wait(&options, CONNECT_WAIT)
        .await
        .map_err(|e| format!("database: {e}"))?;
    match args.command {
        MigrateCommand::Up => {
            migrate::up(&mut conn, migrate::RUNTIME_ROLE)
                .await
                .map_err(|e| e.to_string())?;
            println!("the schema is up to date");
        }
        MigrateCommand::Status => {
            let rows = migrate::status(&mut conn)
                .await
                .map_err(|e| e.to_string())?;
            for row in &rows {
                let state = if row.applied { "applied" } else { "pending" };
                println!("{:04}  {state:<8} {}", row.version, row.description);
            }
            if rows.iter().any(|row| !row.applied) {
                return Err("migrations are pending".to_owned().into());
            }
        }
    }
    Ok(())
}
