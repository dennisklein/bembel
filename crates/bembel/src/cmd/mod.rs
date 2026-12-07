//! The subcommands.

use std::path::PathBuf;

use bembel_core::{Config, Problem};

pub mod admin;
pub mod api;
pub mod config;
pub mod exports;
pub mod import;
pub mod lint;
pub mod login;
pub mod migrate;
pub mod server;

/// Why a subcommand failed, with the exit code.
/// See `design/contract#cli`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: u8,
    pub message: String,
}

impl Failure {
    /// A usage error: exit code 2.
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { code: 1, message }
    }
}

impl From<&Problem> for Failure {
    fn from(problem: &Problem) -> Self {
        let code = match problem.status {
            401 => 3,
            403 => 4,
            404 => 5,
            409 => 6,
            _ => 1,
        };
        let detail = problem.detail.as_deref().unwrap_or(&problem.title);
        Self {
            code,
            message: format!("{}: {detail}", problem.code),
        }
    }
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        Self::from(&problem)
    }
}

/// The flag of the subcommands that read `bembel.yaml`.
#[derive(Debug, Clone, clap::Args)]
pub struct ConfigFile {
    /// The configuration file. Environment variables `BEMBEL_*` go over it.
    #[arg(long, env = "BEMBEL_CONFIG", global = true)]
    pub config: Option<PathBuf>,
}

impl ConfigFile {
    /// Loads the file and the environment, and checks the result.
    pub fn load(&self) -> Result<Config, Failure> {
        let config = Config::load(self.config.as_deref(), std::env::vars())
            .map_err(|e| Failure::usage(e.to_string()))?;
        config.check().map_err(|e| Failure::usage(e.to_string()))?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::Code;

    #[test]
    fn exit_codes_of_problems() {
        let code = |c: Code| Failure::from(Problem::new(c)).code;
        assert_eq!(code(Code::AuthRequired), 3);
        assert_eq!(code(Code::PermissionDenied), 4);
        assert_eq!(code(Code::NotFound), 5);
        assert_eq!(code(Code::KeyTaken), 6);
        assert_eq!(code(Code::ValidationFailed), 1);
        assert_eq!(Failure::usage("x").code, 2);
    }
}
