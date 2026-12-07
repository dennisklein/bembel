//! `bembel login`. See `design/access#login`.

use super::Failure;

#[derive(Debug, Clone, clap::Args)]
pub struct LoginArgs {
    /// The base URL of the server.
    #[arg(long, env = "BEMBEL_URL")]
    pub url: Option<String>,
}

pub async fn run(_args: LoginArgs) -> Result<(), Failure> {
    Err("login is not implemented".to_owned().into())
}
