//! The puller: a daemon on a DNS or DHCP server. It pulls the signed
//! bundle of its export target, checks it, installs it and reports the
//! served serials. See `design/integrations#puller`.
//!
//! | Step | What the puller does |
//! |---|---|
//! | Pull | `exports.bundle` with `If-None-Match`, its generation and its served serials |
//! | Verify | Signature with a trusted key, target, kind, generation, hashes |
//! | Check | The check commands of the kind on the new release |
//! | Install | Each file through a temporary file, `fsync` and `rename`; then the `current` link |
//! | Apply | The apply commands of the kind |
//! | Report | `exports.report` with the build, the result and the served serials |
//! | Keep | The last releases; `rollback` works without Bembel |

use std::path::PathBuf;
use std::time::Duration;

use bembel_core::dto::exports::{DeployDetail, DeployResult, Manifest, ReportBody};
use ed25519_dalek::VerifyingKey;
use rand::RngExt as _;

pub mod config;
pub mod steps;
pub mod store;
pub mod verify;

pub use config::Config;
use steps::StepContext;
use store::{Held, Release, State, Store};
use verify::{Expect, Files, Verified};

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
    /// Install an older release again. It stays until a newer build comes.
    Rollback {
        /// The build to install. Default: the release before the current
        /// one.
        #[arg(long)]
        to: Option<String>,
    },
    /// Pull one time and stop.
    Once,
}

/// What one pull did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The server has no new build.
    NotModified,
    /// A rollback holds the current release.
    Held(String),
    Installed(String),
    Failed {
        build: Option<String>,
        step: &'static str,
        message: String,
    },
}

impl std::fmt::Display for Outcome {
    /// The line that `bembel puller once` prints.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Outcome::NotModified => write!(f, "no new build"),
            Outcome::Held(build) => write!(f, "the rollback to {build} holds; no newer build"),
            Outcome::Installed(build) => write!(f, "installed {build}"),
            Outcome::Failed {
                build,
                step,
                message,
            } => write!(
                f,
                "{}: {step}: {message}",
                build.as_deref().unwrap_or("the bundle")
            ),
        }
    }
}

/// A failed step and its message.
type StepError = (&'static str, String);

/// The puller of one target.
pub struct Puller {
    pub config: Config,
    keys: Vec<(String, VerifyingKey)>,
    pub store: Store,
    http: reqwest::Client,
}

/// Percent-encodes a query value. `/`, `:` and `,` stay.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:,".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn idempotency_key() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    hex::encode(bytes)
}

impl Puller {
    pub fn new(config: Config) -> Result<Self, String> {
        let keys = config
            .trusted_keys
            .iter()
            .map(|k| Ok((k.id.clone(), k.verifying_key()?)))
            .collect::<Result<Vec<_>, String>>()?;
        let http = reqwest::Client::builder()
            .user_agent(concat!("bembel-puller/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| e.to_string())?;
        let store = Store::new(config.dir());
        Ok(Self {
            config,
            keys,
            store,
            http,
        })
    }

    fn url(&self, tail: &str) -> String {
        format!(
            "{}/v1/spaces/{}/exports/{}/{tail}",
            self.config.url.trim_end_matches('/'),
            self.config.space,
            self.config.target
        )
    }

    fn manifest_of(&self, build: &str) -> Option<Manifest> {
        let (bytes, _) = self.store.meta(build).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// The served serials: the serials of the current release.
    fn served(&self, state: &State) -> std::collections::BTreeMap<String, u32> {
        state
            .current
            .as_deref()
            .and_then(|b| self.manifest_of(b))
            .map(|m| m.serials)
            .unwrap_or_default()
    }

    /// `exports.bundle`: `None` for `304`.
    async fn fetch(&self, state: &State) -> Result<Option<Vec<u8>>, String> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(generation) = state.generation {
            query.push(("generation", generation.to_string()));
        }
        let serials: Vec<String> = self
            .served(state)
            .iter()
            .map(|(zone, serial)| format!("{zone}:{serial}"))
            .collect();
        if !serials.is_empty() {
            query.push(("serials", serials.join(",")));
        }
        let query: Vec<String> = query
            .iter()
            .map(|(name, value)| format!("{name}={}", encode(value)))
            .collect();
        let mut url = self.url("bundle");
        if !query.is_empty() {
            url = format!("{url}?{}", query.join("&"));
        }
        let mut request = self.http.get(url).bearer_auth(self.config.token()?);
        if let Some(latest) = &state.latest {
            request = request.header("If-None-Match", format!("\"{latest}\""));
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        match response.status().as_u16() {
            304 => Ok(None),
            200 => Ok(Some(
                response.bytes().await.map_err(|e| e.to_string())?.to_vec(),
            )),
            status => {
                let body = response.text().await.unwrap_or_default();
                Err(format!("exports.bundle answers {status}: {body}"))
            }
        }
    }

    /// `exports.report`. A failure only goes to the log.
    async fn report(&self, build: &str, result: DeployResult, detail: DeployDetail) {
        let Ok(build) = build.parse() else {
            return;
        };
        let body = ReportBody {
            build,
            result,
            detail,
        };
        let token = match self.config.token() {
            Ok(token) => token,
            Err(error) => {
                tracing::warn!(%error, "no report");
                return;
            }
        };
        let sent = self
            .http
            .post(self.url("reports"))
            .bearer_auth(token)
            .header("Idempotency-Key", idempotency_key())
            .json(&body)
            .send()
            .await;
        match sent {
            Ok(response) if response.status().is_success() => {}
            Ok(response) => tracing::warn!(status = %response.status(), "the report fails"),
            Err(error) => tracing::warn!(%error, "the report fails"),
        }
    }

    async fn report_failure(&self, state: &State, build: &str, step: &'static str, message: &str) {
        let detail = DeployDetail {
            serials: self.served(state),
            step: Some(step.into()),
            message: Some(message.into()),
        };
        self.report(build, DeployResult::Failed, detail).await;
    }

    /// The staged copy of the Kea main file that includes the files of
    /// the release.
    fn stage_main(
        &self,
        release: &std::path::Path,
        build: &str,
    ) -> Result<Option<PathBuf>, String> {
        let Some(main) = &self.config.kea_config else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(main).map_err(|e| format!("{}: {e}", main.display()))?;
        let current = format!("{}/", self.store.current_link().display());
        // Without this include the staged copy holds the old release, and
        // the check would test the wrong files.
        if !text.contains(&current) {
            return Err(format!(
                "{} includes no file below {current}; the check cannot test the new release",
                main.display()
            ));
        }
        let staged = text.replace(&current, &format!("{}/", release.display()));
        let path = self.store.dir.join(format!(".check-{build}.conf"));
        store::write_atomic(&path, staged.as_bytes())?;
        Ok(Some(path))
    }

    fn context(&self, build: &str, files: &Files, old: &Files) -> StepContext {
        let (views, zones) = steps::zones(files);
        StepContext {
            release: self.store.release_dir(build),
            current: self.store.current_link(),
            main: None,
            kea_socket: self.config.kea_socket(),
            views,
            zones,
            changed: steps::changed_zones(files, old),
        }
    }

    /// Checks, installs and applies a release that is on disk.
    async fn activate(
        &self,
        build: &str,
        files: &Files,
        previous: Option<&str>,
    ) -> Result<(), StepError> {
        let old = match previous {
            Some(previous) => self.store.files(previous).unwrap_or_default(),
            None => Files::new(),
        };
        let mut cx = self.context(build, files, &old);
        if matches!(
            self.config.kind,
            bembel_core::dto::exports::TargetKind::KeaDhcp4
                | bembel_core::dto::exports::TargetKind::KeaDhcp6
        ) {
            for (path, data) in files {
                serde_json::from_slice::<serde_json::Value>(data)
                    .map_err(|e| ("check", format!("{path} is not JSON: {e}")))?;
            }
        }
        cx.main = self
            .stage_main(&cx.release, build)
            .map_err(|e| ("check", e))?;
        let checked = steps::run(&self.config.check_steps(), &cx).await;
        if let Some(main) = &cx.main {
            let _ = std::fs::remove_file(main);
        }
        checked.map_err(|e| ("check", e))?;
        self.store.swap(build).map_err(|e| ("install", e))?;
        if let Err(message) = steps::run(&self.config.apply_steps(), &cx).await {
            // The release before stays the served one.
            if let Some(previous) = previous
                && self.store.swap(previous).is_ok()
            {
                let back = self.context(previous, &old, files);
                if let Err(error) = steps::run(&self.config.apply_steps(), &back).await {
                    tracing::warn!(%error, "the apply of the release before fails too");
                }
            }
            return Err(("apply", message));
        }
        Ok(())
    }

    /// Stages, checks, installs and applies a verified bundle.
    async fn install(&self, state: &mut State, verified: &Verified) -> Result<(), StepError> {
        let build = verified.manifest.build.to_string();
        self.store.stage(verified).map_err(|e| ("install", e))?;
        let previous = state.current.clone();
        let activated = self
            .activate(&build, &verified.files, previous.as_deref())
            .await;
        // Without a release before, a failed apply keeps the checked
        // release in place: the DNS or DHCP server then starts with its
        // files. Its include must exist before the server runs.
        let first = previous.is_none() && matches!(activated, Err(("apply", _)));
        if let Err(error) = &activated
            && !first
        {
            if previous.as_deref() != Some(build.as_str()) {
                self.store.remove(&build);
            }
            return Err(error.clone());
        }
        state.releases.retain(|r| r.build != build);
        state.releases.push(Release {
            build: build.clone(),
            generation: verified.manifest.generation,
        });
        state.current = Some(build.clone());
        state.latest = Some(build);
        state.generation = Some(
            state
                .generation
                .unwrap_or(i64::MIN)
                .max(verified.manifest.generation),
        );
        state.held = None;
        self.store.prune(state, self.config.keep);
        self.store.save(state).map_err(|e| ("install", e))?;
        activated
    }

    /// Takes the lock of the puller directory. A pull and a rollback hold
    /// it from the read of the state to its save, so that neither undoes
    /// the other. The lock goes with the returned file.
    async fn lock(&self) -> Result<std::fs::File, String> {
        let file = self.store.open_lock()?;
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("{}: {e}", self.store.lock_path().display()));
            }
        }
        tracing::info!("another pull or rollback runs; the puller waits for it");
        let path = self.store.lock_path();
        tokio::task::spawn_blocking(move || file.lock().map(|()| file))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// One pull: fetch, verify, check, install, apply, report.
    pub async fn pull_once(&self) -> Result<Outcome, String> {
        let _lock = self.lock().await?;
        let mut state = self.store.state()?;
        if state.current.is_none() {
            state.current = self.store.current();
        }
        let Some(bytes) = self.fetch(&state).await? else {
            return Ok(Outcome::NotModified);
        };
        let envelope = match verify::open_envelope(&bytes) {
            Ok(envelope) => envelope,
            Err(message) => {
                return Ok(Outcome::Failed {
                    build: None,
                    step: "verify",
                    message,
                });
            }
        };
        let claimed: Option<Manifest> = serde_json::from_slice(&envelope.manifest).ok();
        let claimed = claimed.map(|m| m.build.to_string());
        let expect = Expect {
            space: &self.config.space,
            target: &self.config.target,
            kind: Some(self.config.kind),
            generation: state.generation,
        };
        let verified = match verify::verify(envelope, &self.keys, expect) {
            Ok(verified) => verified,
            Err(message) => {
                if let Some(build) = &claimed {
                    self.report_failure(&state, build, "verify", &message).await;
                }
                return Ok(Outcome::Failed {
                    build: claimed,
                    step: "verify",
                    message,
                });
            }
        };
        let build = verified.manifest.build.to_string();
        if state.current.as_deref() == Some(build.as_str()) {
            state.latest = Some(build);
            self.store.save(&state)?;
            return Ok(Outcome::NotModified);
        }
        if let Some(held) = &state.held
            && verified.manifest.generation <= held.until
        {
            return Ok(Outcome::Held(held.build.clone()));
        }
        match self.install(&mut state, &verified).await {
            Ok(()) => {
                let detail = DeployDetail {
                    serials: verified.manifest.serials.clone(),
                    step: None,
                    message: None,
                };
                self.report(&build, DeployResult::Ok, detail).await;
                tracing::info!(%build, generation = verified.manifest.generation, "installed");
                Ok(Outcome::Installed(build))
            }
            Err((step, message)) => {
                self.report_failure(&state, &build, step, &message).await;
                Ok(Outcome::Failed {
                    build: Some(build),
                    step,
                    message,
                })
            }
        }
    }

    /// Installs an older release again without Bembel. It stays until a
    /// build with a higher generation than the newest installed one comes.
    pub async fn rollback(&self, to: Option<&str>) -> Result<String, String> {
        let _lock = self.lock().await?;
        let mut state = self.store.state()?;
        let current = state.current.clone().or_else(|| self.store.current());
        let target = match to {
            Some(build) => build.to_owned(),
            None => {
                let at = state
                    .releases
                    .iter()
                    .position(|r| Some(&r.build) == current.as_ref())
                    .ok_or("the current release is not in the state file")?;
                state
                    .releases
                    .get(
                        at.checked_sub(1)
                            .ok_or("no release before the current one")?,
                    )
                    .map(|r| r.build.clone())
                    .ok_or("no release before the current one")?
            }
        };
        if Some(&target) == current.as_ref() {
            return Err(format!("{target} is the current release"));
        }
        let (manifest_bytes, signature) = self
            .store
            .meta(&target)
            .map_err(|e| format!("no release {target}: {e}"))?;
        let manifest = verify::check_signature(&manifest_bytes, &signature, &self.keys)?;
        let files = self.store.files(&target)?;
        verify::check_files(&manifest, &files)?;
        self.activate(&target, &files, current.as_deref())
            .await
            .map_err(|(step, message)| format!("{step}: {message}"))?;
        state.current = Some(target.clone());
        state.held = Some(Held {
            build: target.clone(),
            until: state.generation.unwrap_or(manifest.generation),
        });
        self.store.save(&state)?;
        Ok(target)
    }

    /// Pulls until the process gets a stop signal.
    pub async fn daemon(&self) -> Result<(), String> {
        loop {
            match self.pull_once().await {
                Ok(Outcome::Failed {
                    build,
                    step,
                    message,
                }) => tracing::warn!(?build, step, %message, "a pull fails"),
                Ok(Outcome::Held(build)) => tracing::info!(%build, "a rollback holds the release"),
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "a pull fails"),
            }
            let jitter = if self.config.jitter == 0 {
                0
            } else {
                rand::rng().random_range(0..=self.config.jitter)
            };
            let wait = Duration::from_secs(self.config.interval + jitter);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = tokio::signal::ctrl_c() => return Ok(()),
            }
        }
    }
}

/// Runs the daemon, one pull, or one `rollback`.
pub async fn run(args: PullerArgs) -> Result<(), String> {
    let config = Config::load(&args.config)?;
    let puller = Puller::new(config)?;
    match args.command {
        None => puller.daemon().await,
        Some(PullerCommand::Once) => match puller.pull_once().await? {
            failed @ Outcome::Failed { .. } => Err(failed.to_string()),
            outcome => {
                println!("{outcome}");
                Ok(())
            }
        },
        Some(PullerCommand::Rollback { to }) => {
            let build = puller.rollback(to.as_deref()).await?;
            println!("rolled back to {build}; it stays until a newer build comes");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcomes_read_as_lines() {
        let build = "build_01JF5B2X9Q8M2Q9W4X6Y1B0C3D".to_owned();
        assert_eq!(Outcome::NotModified.to_string(), "no new build");
        assert_eq!(
            Outcome::Installed(build.clone()).to_string(),
            "installed build_01JF5B2X9Q8M2Q9W4X6Y1B0C3D"
        );
        assert_eq!(
            Outcome::Held(build.clone()).to_string(),
            "the rollback to build_01JF5B2X9Q8M2Q9W4X6Y1B0C3D holds; no newer build"
        );
        let failed = Outcome::Failed {
            build: None,
            step: "verify",
            message: "bad signature".into(),
        };
        assert_eq!(failed.to_string(), "the bundle: verify: bad signature");
    }
}
