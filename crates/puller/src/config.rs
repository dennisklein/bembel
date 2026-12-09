//! The puller configuration: `/etc/bembel/puller.yaml`.

use std::path::{Path, PathBuf};

use bembel_core::SpaceName;
use bembel_core::dto::exports::{TargetKind, TargetName};
use ed25519_dalek::VerifyingKey;
use ed25519_dalek::pkcs8::DecodePublicKey as _;
use serde::Deserialize;

use crate::steps::KEA;

/// A key that may sign a manifest. During a key rotation the puller
/// trusts two keys.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedKey {
    /// The `key_id` of the manifests that this key signs.
    pub id: String,
    /// The public key: PEM (`BEGIN PUBLIC KEY`) or the 32 raw bytes in
    /// base64.
    pub public_key: String,
}

impl TrustedKey {
    pub fn verifying_key(&self) -> Result<VerifyingKey, String> {
        let text = self.public_key.trim();
        if text.starts_with("-----BEGIN") {
            return VerifyingKey::from_public_key_pem(text)
                .map_err(|e| format!("the key {}: {e}", self.id));
        }
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(|e| format!("the key {}: {e}", self.id))?;
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| format!("the key {} does not have 32 bytes", self.id))?;
        VerifyingKey::from_bytes(&bytes).map_err(|e| format!("the key {}: {e}", self.id))
    }
}

/// When a step runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Each {
    /// One time.
    #[default]
    Once,
    /// For each view conf file: `{view}`, `{file}`.
    View,
    /// For each zone: `{view}`, `{zone}`, `{file}`.
    Zone,
    /// For each zone whose file changed: `{view}`, `{zone}`, `{file}`.
    ChangedZone,
}

/// A command of the check or the apply. The words can hold the
/// placeholders `{release}` (the directory of the release), `{current}`,
/// `{main}` (the staged copy of the Kea main file), `{view}`, `{zone}` and
/// `{file}`.
///
/// The first word `{kea}` sends the second word as a control command to
/// the Kea socket. The step fails unless Kea answers with `result` 0.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub run: Vec<String>,
    #[serde(default)]
    pub each: Each,
}

fn step(run: &[&str], each: Each) -> Step {
    Step {
        run: run.iter().map(|s| (*s).to_owned()).collect(),
        each,
    }
}

/// The puller configuration.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The base URL of Bembel, for example `https://bembel.example.org`.
    pub url: String,
    /// The token of a service with the role `puller` for this target.
    #[serde(default)]
    pub token: Option<String>,
    /// A file that holds the token.
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    pub space: SpaceName,
    pub target: TargetName,
    pub kind: TargetKind,
    pub trusted_keys: Vec<TrustedKey>,
    /// The directory of the releases and of the `current` link. Default:
    /// `/var/lib/bembel/bind` or `/var/lib/bembel/kea`.
    #[serde(default)]
    pub dir: Option<PathBuf>,
    /// Seconds between two pulls.
    #[serde(default = "interval")]
    pub interval: u64,
    /// The most seconds that the puller adds to the interval.
    #[serde(default = "jitter")]
    pub jitter: u64,
    /// The Kea main file. The check runs on a copy that includes the
    /// files of the new release.
    #[serde(default)]
    pub kea_config: Option<PathBuf>,
    /// The Kea control socket of the `{kea}` steps. Default:
    /// `/run/kea/kea4-ctrl-socket` or `/run/kea/kea6-ctrl-socket`.
    #[serde(default)]
    pub kea_socket: Option<PathBuf>,
    /// True when BIND has the views of the bundle. The default apply then
    /// names the view: `rndc reload {zone} in {view}`. Without views BIND
    /// has only its implicit view `_default`, so the default apply runs
    /// `rndc reload {zone}`.
    #[serde(default)]
    pub bind_views: bool,
    #[serde(default)]
    pub check: Option<Vec<Step>>,
    #[serde(default)]
    pub apply: Option<Vec<Step>>,
    /// The releases that stay on disk.
    #[serde(default = "keep")]
    pub keep: usize,
}

fn interval() -> u64 {
    60
}

fn jitter() -> u64 {
    15
}

fn keep() -> usize {
    5
}

impl Config {
    /// Reads and checks a configuration file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("the configuration {}: {e}", path.display()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = bembel_core::yaml::config_from_str(text)
            .map_err(|e| format!("the configuration: {e}"))?;
        config.check()?;
        Ok(config)
    }

    fn check(&self) -> Result<(), String> {
        if self.kind == TargetKind::Git {
            return Err("a git target has no puller; use `bembel exports sync`".into());
        }
        if self.trusted_keys.is_empty() || self.trusted_keys.len() > 2 {
            return Err("give one or two trusted keys".into());
        }
        for key in &self.trusted_keys {
            key.verifying_key()?;
        }
        if self.keep == 0 {
            return Err("keep at least 1 release".into());
        }
        Ok(())
    }

    /// The token: `token`, else the content of `token_file`.
    pub fn token(&self) -> Result<String, String> {
        if let Some(token) = &self.token {
            return Ok(token.clone());
        }
        let path = self.token_file.as_ref().ok_or("give token or token_file")?;
        std::fs::read_to_string(path)
            .map(|t| t.trim().to_owned())
            .map_err(|e| format!("the token file {}: {e}", path.display()))
    }

    pub fn dir(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(|| match self.kind {
            TargetKind::Bind => PathBuf::from("/var/lib/bembel/bind"),
            _ => PathBuf::from("/var/lib/bembel/kea"),
        })
    }

    /// The check steps: the configured ones or the default of the kind.
    pub fn check_steps(&self) -> Vec<Step> {
        if let Some(steps) = &self.check {
            return steps.clone();
        }
        match self.kind {
            TargetKind::Bind => vec![
                step(&["named-checkconf", "{file}"], Each::View),
                step(&["named-checkzone", "{zone}", "{file}"], Each::Zone),
            ],
            TargetKind::KeaDhcp4 if self.kea_config.is_some() => {
                vec![step(&["kea-dhcp4", "-t", "{main}"], Each::Once)]
            }
            TargetKind::KeaDhcp6 if self.kea_config.is_some() => {
                vec![step(&["kea-dhcp6", "-t", "{main}"], Each::Once)]
            }
            _ => Vec::new(),
        }
    }

    /// The Kea control socket: `kea_socket` or the default of the kind.
    pub fn kea_socket(&self) -> PathBuf {
        self.kea_socket.clone().unwrap_or_else(|| match self.kind {
            TargetKind::KeaDhcp6 => PathBuf::from("/run/kea/kea6-ctrl-socket"),
            _ => PathBuf::from("/run/kea/kea4-ctrl-socket"),
        })
    }

    /// The apply steps: the configured ones or the default of the kind.
    pub fn apply_steps(&self) -> Vec<Step> {
        if let Some(steps) = &self.apply {
            return steps.clone();
        }
        match self.kind {
            TargetKind::Bind => {
                let reload: &[&str] = if self.bind_views {
                    &["rndc", "reload", "{zone}", "in", "{view}"]
                } else {
                    &["rndc", "reload", "{zone}"]
                };
                vec![
                    step(&["rndc", "reconfig"], Each::Once),
                    step(reload, Each::ChangedZone),
                ]
            }
            TargetKind::KeaDhcp4 | TargetKind::KeaDhcp6 => {
                vec![step(&[KEA, "config-reload"], Each::Once)]
            }
            TargetKind::Git | TargetKind::ChefDataBag => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> String {
        use base64::Engine as _;
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key();
        base64::engine::general_purpose::STANDARD.encode(key.to_bytes())
    }

    #[test]
    fn a_config_with_defaults() {
        let key = key();
        let config = Config::parse(&format!(
            "url: https://bembel.example.org\ntoken: t\nspace: net\ntarget: dns-primary\n\
             kind: bind\ntrusted_keys: [{{id: export-1, public_key: \"{key}\"}}]\n"
        ))
        .unwrap();
        assert_eq!(config.interval, 60);
        assert_eq!(config.keep, 5);
        assert_eq!(config.dir(), PathBuf::from("/var/lib/bembel/bind"));
        assert_eq!(config.check_steps().len(), 2);
        assert_eq!(config.apply_steps()[1].each, Each::ChangedZone);
    }

    fn words(steps: &[Step]) -> Vec<String> {
        steps.iter().map(|s| s.run.join(" ")).collect()
    }

    #[test]
    fn the_bind_apply_names_the_view_only_for_a_server_with_views() {
        let key = key();
        let base = format!(
            "url: https://bembel.example.org\ntoken: t\nspace: net\ntarget: dns-primary\n\
             kind: bind\ntrusted_keys: [{{id: export-1, public_key: \"{key}\"}}]\n"
        );
        // Without views BIND has only the view `_default`: no view name.
        let flat = Config::parse(&base).unwrap();
        assert_eq!(
            words(&flat.apply_steps()),
            ["rndc reconfig", "rndc reload {zone}"]
        );
        let views = Config::parse(&format!("{base}bind_views: true\n")).unwrap();
        assert_eq!(
            words(&views.apply_steps()),
            ["rndc reconfig", "rndc reload {zone} in {view}"]
        );
    }

    #[test]
    fn the_kea_apply_is_a_control_command_on_the_socket_of_the_kind() {
        let key = key();
        let base = format!(
            "url: https://bembel.example.org\ntoken: t\nspace: net\ntarget: dhcp-a\n\
             trusted_keys: [{{id: export-1, public_key: \"{key}\"}}]\n"
        );
        let v4 = Config::parse(&format!("{base}kind: kea-dhcp4\n")).unwrap();
        assert_eq!(words(&v4.apply_steps()), ["{kea} config-reload"]);
        assert_eq!(v4.kea_socket(), PathBuf::from("/run/kea/kea4-ctrl-socket"));
        let v6 = Config::parse(&format!(
            "{base}kind: kea-dhcp6\nkea_socket: /run/kea/ctrl6\n"
        ))
        .unwrap();
        assert_eq!(words(&v6.apply_steps()), ["{kea} config-reload"]);
        assert_eq!(v6.kea_socket(), PathBuf::from("/run/kea/ctrl6"));
    }

    #[test]
    fn bad_configs_fail() {
        let key = key();
        let base = "url: https://bembel.example.org\ntoken: t\nspace: net\ntarget: t\n";
        assert!(
            Config::parse(&format!(
                "{base}kind: git\ntrusted_keys: [{{id: a, public_key: \"{key}\"}}]\n"
            ))
            .is_err()
        );
        assert!(Config::parse(&format!("{base}kind: bind\ntrusted_keys: []\n")).is_err());
        assert!(
            Config::parse(&format!(
                "{base}kind: bind\ntrusted_keys: [{{id: a, public_key: x}}]\n"
            ))
            .is_err()
        );
    }
}
