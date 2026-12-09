//! Named credentials of the configuration. See `design/operations#credentials`.
//!
//! - A declaration names a credential, never a path or a value.
//! - The credential lists its spaces (empty: all) and its hosts. An empty
//!   host list allows no host.
//! - The client reads the file at each outbound call, so a new secret
//!   needs no restart.

use std::fmt;

use bembel_core::config::{Credential, read_secret};
use bembel_core::{Config, Problem, SpaceName};

/// A secret of a credential file. Its debug form hides the value.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([hidden])")
    }
}

/// The credential `name` when the configuration has it for `space`.
pub fn lookup<'c>(config: &'c Config, name: &str, space: &SpaceName) -> Option<&'c Credential> {
    config
        .credentials
        .get(name)
        .filter(|c| c.spaces.is_empty() || c.spaces.iter().any(|s| s == space.as_str()))
}

/// The secret of the credential `name` for a call in `space`, and its
/// allowed hosts. A missing credential is a validation problem of the
/// declaration; a missing or empty file is a fault of the server.
pub fn secret<'c>(
    config: &'c Config,
    name: &str,
    space: &SpaceName,
) -> Result<(Secret, &'c [String]), Problem> {
    let credential = lookup(config, name, space).ok_or_else(|| {
        Problem::validation(
            "/credential",
            format!("the configuration has no credential {name} for {space}"),
        )
    })?;
    let text = read_secret(&credential.file).map_err(|_| {
        Problem::internal(format!("the file of the credential {name} cannot be read"))
    })?;
    if text.is_empty() {
        return Err(Problem::internal(format!(
            "the file of the credential {name} is empty"
        )));
    }
    Ok((Secret(text), &credential.allowed_hosts))
}

/// True when the credential `name` allows `host`. The comparison ignores
/// case and a final dot.
pub fn allows_host(credential: &Credential, host: &str) -> bool {
    let host = host.trim_end_matches('.');
    credential
        .allowed_hosts
        .iter()
        .any(|h| h.trim().trim_end_matches('.').eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn config(dir: &std::path::Path) -> Config {
        let file = dir.join("token");
        std::fs::write(&file, "s3cret\n").unwrap();
        let mut credentials = BTreeMap::new();
        credentials.insert(
            "git".to_owned(),
            Credential {
                file: file.display().to_string(),
                allowed_hosts: vec!["git.example.org".into()],
                spaces: vec!["cfg".into()],
            },
        );
        credentials.insert(
            "any".to_owned(),
            Credential {
                file: dir.join("missing").display().to_string(),
                allowed_hosts: vec![],
                spaces: vec![],
            },
        );
        Config {
            credentials,
            ..Config::default()
        }
    }

    #[test]
    fn a_credential_keeps_to_its_spaces_and_hosts() {
        let dir = std::env::temp_dir().join(format!("bembel-cred-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = config(&dir);
        let cfg: SpaceName = "cfg".parse().unwrap();
        let net: SpaceName = "net".parse().unwrap();
        let (secret, hosts) = secret(&config, "git", &cfg).unwrap();
        assert_eq!(secret.expose(), "s3cret");
        assert_eq!(format!("{secret:?}"), "Secret([hidden])");
        assert_eq!(hosts, ["git.example.org"]);
        assert_eq!(secret_status(&config, "git", &net), 422);
        assert_eq!(secret_status(&config, "nope", &cfg), 422);
        assert_eq!(secret_status(&config, "any", &net), 500);
        let git = &config.credentials["git"];
        assert!(allows_host(git, "GIT.example.org."));
        assert!(!allows_host(git, "example.org"));
        assert!(!allows_host(&config.credentials["any"], "git.example.org"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn secret_status(config: &Config, name: &str, space: &SpaceName) -> u16 {
        secret(config, name, space).expect_err("a refusal").status
    }
}
