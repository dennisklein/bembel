//! The configuration file `bembel.yaml`. See `reference/config` and
//! `design/operations#configuration`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// A problem with the configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read {0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("{0}")]
    Parse(String),
    #[error("{key}: {message}")]
    Invalid { key: String, message: String },
}

fn invalid(key: &str, message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        key: key.to_owned(),
        message: message.into(),
    }
}

/// Durations in the file use the form `15s`, `50ms`, `30d`.
mod duration {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    use crate::time::{format_duration, parse_duration};

    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&format_duration(*d))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let text = String::deserialize(d)?;
        parse_duration(&text).map_err(serde::de::Error::custom)
    }
}

const fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

const fn days(n: u64) -> Duration {
    Duration::from_secs(n * 86_400)
}

/// Defines a config section with a default for each key.
macro_rules! section {
    ($(#[$doc:meta])* $name:ident { $($(#[$attr:meta])* $field:ident : $ty:ty = $default:expr,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name {
            $($(#[$attr])* pub $field: $ty,)*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $default,)* }
            }
        }
    };
}

section! {
    /// `db`: the database connection.
    DbConfig {
        host: String = "bembel-db-rw".into(),
        port: u16 = 5432,
        name: String = "bembel".into(),
        user_file: String = "/run/secrets/db/username".into(),
        password_file: String = "/run/secrets/db/password".into(),
        ssl_mode: String = "verify-full".into(),
        ssl_root_cert_file: String = "/run/secrets/db/ca.crt".into(),
        max_conns: u32 = 20,
        /// Reads. Writes use the operation timeout.
        #[serde(with = "duration")]
        statement_timeout: Duration = secs(15),
    }
}

/// One mapping of a trusted issuer: `sub` values to a service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectMap {
    /// A regular expression for the claim `sub`.
    pub pattern: String,
    /// The name of the service subject.
    pub service: String,
}

/// An issuer whose JWTs authenticate services. Each issuer is a separate
/// trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedIssuer {
    pub issuer: String,
    pub audience: String,
    /// Default: from the issuer.
    #[serde(default)]
    pub discovery_url: String,
    pub subjects: Vec<SubjectMap>,
}

section! {
    /// `auth`: the OIDC provider and the sessions.
    AuthConfig {
        issuer: String = String::new(),
        /// Default: from the issuer.
        discovery_url: String = String::new(),
        allow_http_issuer: bool = false,
        client_id: String = "bembel".into(),
        client_secret_file: String = "/run/secrets/oidc/client-secret".into(),
        groups_claim: String = "groups".into(),
        session_key_file: String = "/run/secrets/session/key".into(),
        #[serde(with = "duration")]
        person_token_max_idle: Duration = days(30),
        trusted_issuers: Vec<TrustedIssuer> = Vec::new(),
    }
}

/// A named outbound credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub file: String,
    pub allowed_hosts: Vec<String>,
    pub spaces: Vec<String>,
}

section! {
    /// `exports`: the signing key of bundles.
    ExportsConfig {
        signing_key_file: String = "/run/secrets/export/ed25519.pem".into(),
        key_id: String = "export-1".into(),
    }
}

section! {
    /// `outbound`: the outbound HTTP client.
    OutboundConfig {
        /// Private ranges that outbound calls may reach.
        allow_private: Vec<String> = Vec::new(),
        /// Ranges that no outbound call reaches, also when
        /// `allow_private` lists them: the pod and service ranges.
        deny: Vec<String> = Vec::new(),
    }
}

section! {
    /// `webhooks`: the senders of events to receivers.
    WebhooksConfig {
        /// The key that seals the secrets of the webhooks. Empty: no
        /// webhooks.
        secret_key_file: String = String::new(),
        /// How long the delivery log keeps a delivered event.
        #[serde(with = "duration")]
        delivery_retention: Duration = days(30),
    }
}

section! {
    /// `limits`: rate, body and lock limits.
    LimitsConfig {
        calls_per_second: u32 = 50,
        commands_per_second: u32 = 10,
        body_bytes: usize = 4 * 1024 * 1024,
        collector_body_bytes: usize = 16 * 1024 * 1024,
        import_body_bytes: usize = 64 * 1024 * 1024,
        /// Wait of a command, a forecast or a join for the sequence lock.
        #[serde(with = "duration")]
        lock_wait: Duration = secs(5),
    }
}

section! {
    /// `query`: bounds of one query call.
    QueryConfig {
        #[serde(with = "duration")]
        timeout: Duration = secs(5),
        max_scan: u32 = 10_000,
        max_sort: u32 = 5_000,
    }
}

section! {
    /// `rules`: CEL cost limits.
    RulesConfig {
        max_static_cost: u64 = 1_000_000,
        max_runtime_cost: u64 = 100_000,
        #[serde(with = "duration")]
        eval_timeout: Duration = Duration::from_millis(50),
        #[serde(with = "duration")]
        command_timeout: Duration = secs(2),
    }
}

section! {
    /// `join`: limits of one join.
    JoinConfig {
        max_records: u32 = 20_000,
        #[serde(with = "duration")]
        timeout: Duration = secs(25),
        #[serde(with = "duration")]
        rules_timeout: Duration = secs(20),
        /// With more retired or deleted records, `four-eyes` applies.
        bulk_threshold: u32 = 50,
    }
}

section! {
    /// `agents`: limits for agent branches.
    AgentsConfig {
        max_open_branches: u32 = 20,
        #[serde(with = "duration")]
        branch_idle: Duration = days(30),
    }
}

section! {
    /// `outbox`.
    OutboxConfig {
        #[serde(with = "duration")]
        retention: Duration = days(7),
    }
}

section! {
    /// `observations`.
    ObservationsConfig {
        #[serde(with = "duration")]
        retention: Duration = days(30),
    }
}

section! {
    /// `audit`.
    AuditConfig {
        #[serde(with = "duration")]
        retention: Duration = days(365),
        #[serde(with = "duration")]
        access_retention: Duration = days(90),
    }
}

section! {
    /// `adapters`. Later.
    AdaptersConfig {
        #[serde(with = "duration")]
        inbox_retention: Duration = days(14),
    }
}

section! {
    /// `atlas`. Later.
    AtlasConfig {
        enabled: bool = false,
    }
}

section! {
    /// `ui`: links of the web UI.
    UiConfig {
        help_url: String = String::new(),
        accessibility_statement_url: String = String::new(),
        feedback_url: String = String::new(),
    }
}

section! {
    /// `slot`. Later.
    SlotConfig {
        origin: String = String::new(),
    }
}

section! {
    /// `chat.limits`. Later.
    ChatLimits {
        messages_per_minute: u32 = 6,
        tool_calls_per_turn: u32 = 8,
        tool_result_bytes: u32 = 16_384,
        tokens_per_day: u64 = 400_000,
        tokens_per_day_instance: u64 = 5_000_000,
        #[serde(with = "duration")]
        turn_timeout: Duration = secs(180),
    }
}

section! {
    /// `chat`. Later.
    ChatConfig {
        enabled: bool = false,
        endpoint: String = String::new(),
        model: String = String::new(),
        context_tokens: u64 = 0,
        api_key_file: String = String::new(),
        ca_file: String = String::new(),
        #[serde(with = "duration")]
        timeout: Duration = secs(120),
        limits: ChatLimits = ChatLimits::default(),
        #[serde(with = "duration")]
        retention: Duration = days(30),
    }
}

section! {
    /// `log`.
    LogConfig {
        level: String = "info".into(),
        /// `json` or `text`.
        format: String = "json".into(),
    }
}

section! {
    /// `tracing`.
    TracingConfig {
        otlp_endpoint: String = String::new(),
    }
}

section! {
    /// All keys of `bembel.yaml`.
    Config {
        instance: String = "dc1".into(),
        public_url: String = "https://bembel.example.org".into(),
        listen: String = ":8080".into(),
        metrics_listen: String = ":9090".into(),
        db: DbConfig = DbConfig::default(),
        auth: AuthConfig = AuthConfig::default(),
        credentials: BTreeMap<String, Credential> = BTreeMap::new(),
        /// The allowed URI schemes of `secret-ref` fields.
        secret_ref_schemes: Vec<String> = vec!["vault".into(), "k8s".into()],
        exports: ExportsConfig = ExportsConfig::default(),
        outbound: OutboundConfig = OutboundConfig::default(),
        webhooks: WebhooksConfig = WebhooksConfig::default(),
        limits: LimitsConfig = LimitsConfig::default(),
        query: QueryConfig = QueryConfig::default(),
        rules: RulesConfig = RulesConfig::default(),
        join: JoinConfig = JoinConfig::default(),
        agents: AgentsConfig = AgentsConfig::default(),
        outbox: OutboxConfig = OutboxConfig::default(),
        observations: ObservationsConfig = ObservationsConfig::default(),
        audit: AuditConfig = AuditConfig::default(),
        adapters: AdaptersConfig = AdaptersConfig::default(),
        atlas: AtlasConfig = AtlasConfig::default(),
        ui: UiConfig = UiConfig::default(),
        slot: SlotConfig = SlotConfig::default(),
        chat: ChatConfig = ChatConfig::default(),
        log: LogConfig = LogConfig::default(),
        tracing: TracingConfig = TracingConfig::default(),
    }
}

/// The prefix of environment variables. `__` separates levels:
/// `db.max_conns` is `BEMBEL_DB__MAX_CONNS`.
pub const ENV_PREFIX: &str = "BEMBEL_";

impl Config {
    /// Loads the file, then the environment over it. Flags of the command
    /// line come last; the caller applies them.
    pub fn load<I>(file: Option<&Path>, env: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let text = match file {
            Some(path) => {
                std::fs::read_to_string(path).map_err(|e| ConfigError::Read(path.to_owned(), e))?
            }
            None => String::new(),
        };
        Self::from_yaml(&text, env)
    }

    /// Parses YAML text, then applies the environment over it.
    pub fn from_yaml<I>(text: &str, env: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut tree: Value = if text.trim().is_empty() {
            Value::Object(Default::default())
        } else {
            crate::yaml::config_from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?
        };
        if !tree.is_object() {
            return Err(ConfigError::Parse("the file must hold a map".into()));
        }
        // Only keys of the file form count, so `BEMBEL_URL` of the CLI is no
        // server setting.
        let known = serde_json::to_value(Config::default()).unwrap_or_default();
        for (name, value) in env {
            let Some(path) = name.strip_prefix(ENV_PREFIX) else {
                continue;
            };
            let path: Vec<String> = path.split("__").map(str::to_lowercase).collect();
            if known.get(&path[0]).is_none() {
                continue;
            }
            let parsed: Value =
                crate::yaml::config_from_str(&value).unwrap_or(Value::String(value.clone()));
            let mut node = &mut tree;
            for key in &path[..path.len() - 1] {
                node = &mut node[key.as_str()];
                if node.is_null() {
                    *node = Value::Object(Default::default());
                }
            }
            node[path[path.len() - 1].as_str()] = parsed;
        }
        let config: Config =
            serde_json::from_value(tree).map_err(|e| ConfigError::Parse(e.to_string()))?;
        config.check()?;
        Ok(config)
    }

    /// Checks what needs no file and no network.
    pub fn check(&self) -> Result<(), ConfigError> {
        if !crate::id::is_space_name(&self.instance) {
            return Err(invalid("instance", "must match ^[a-z][a-z0-9-]{0,15}$"));
        }
        let url =
            url::Url::parse(&self.public_url).map_err(|e| invalid("public_url", e.to_string()))?;
        if !matches!(url.scheme(), "https" | "http") {
            return Err(invalid("public_url", "must use https or http"));
        }
        listen_addr(&self.listen).map_err(|m| invalid("listen", m))?;
        listen_addr(&self.metrics_listen).map_err(|m| invalid("metrics_listen", m))?;
        if self.auth.issuer.starts_with("http://") && !self.auth.allow_http_issuer {
            return Err(invalid(
                "auth.issuer",
                "an http issuer needs auth.allow_http_issuer",
            ));
        }
        if self.chat.enabled && (self.chat.endpoint.is_empty() || self.chat.model.is_empty()) {
            return Err(invalid("chat", "enabled needs endpoint and model"));
        }
        if self.chat.enabled && self.chat.context_tokens < 128_000 {
            return Err(invalid("chat.context_tokens", "must be at least 128000"));
        }
        if !matches!(self.log.format.as_str(), "json" | "text") {
            return Err(invalid("log.format", "must be json or text"));
        }
        for (key, list) in [
            ("outbound.allow_private", &self.outbound.allow_private),
            ("outbound.deny", &self.outbound.deny),
        ] {
            for text in list {
                let text = text.trim();
                if text.parse::<ipnet::IpNet>().is_err()
                    && text.parse::<std::net::IpAddr>().is_err()
                {
                    return Err(invalid(key, format!("{text:?} is no CIDR range")));
                }
            }
        }
        Ok(())
    }

    /// The secret files that the configuration uses, each with its key.
    /// The export key is not in the list: only a build reads it.
    pub fn secret_files(&self) -> Vec<(String, &str)> {
        let mut files = vec![
            ("db.user_file".to_owned(), self.db.user_file.as_str()),
            (
                "db.password_file".to_owned(),
                self.db.password_file.as_str(),
            ),
        ];
        if matches!(self.db.ssl_mode.as_str(), "verify-ca" | "verify-full") {
            files.push((
                "db.ssl_root_cert_file".to_owned(),
                self.db.ssl_root_cert_file.as_str(),
            ));
        }
        if !self.auth.issuer.is_empty() {
            files.push((
                "auth.client_secret_file".to_owned(),
                self.auth.client_secret_file.as_str(),
            ));
            files.push((
                "auth.session_key_file".to_owned(),
                self.auth.session_key_file.as_str(),
            ));
        }
        for (name, credential) in &self.credentials {
            files.push((format!("credentials.{name}.file"), credential.file.as_str()));
        }
        if !self.webhooks.secret_key_file.is_empty() {
            files.push((
                "webhooks.secret_key_file".to_owned(),
                self.webhooks.secret_key_file.as_str(),
            ));
        }
        if self.chat.enabled {
            let chat = [
                ("chat.api_key_file", self.chat.api_key_file.as_str()),
                ("chat.ca_file", self.chat.ca_file.as_str()),
            ];
            files.extend(
                chat.into_iter()
                    .filter(|(_, path)| !path.is_empty())
                    .map(|(key, path)| (key.to_owned(), path)),
            );
        }
        files
    }

    /// Reads each secret file that the configuration uses. A missing or an
    /// empty file is an error.
    pub fn check_secret_files(&self) -> Result<(), ConfigError> {
        for (key, path) in self.secret_files() {
            if read_secret(path)?.is_empty() {
                return Err(invalid(&key, format!("the file {path} is empty")));
            }
        }
        Ok(())
    }
}

/// The socket address of a `listen` key. `:8080` listens on all addresses.
pub fn listen_addr(listen: &str) -> Result<std::net::SocketAddr, String> {
    let text = match listen.strip_prefix(':') {
        Some(port) => format!("0.0.0.0:{port}"),
        None => listen.to_owned(),
    };
    text.parse()
        .map_err(|_| format!("{listen:?} is no listen address"))
}

/// Reads a secret from the file that a `*_file` key names. It cuts the
/// final line break.
pub fn read_secret(path: &str) -> Result<String, ConfigError> {
    let text =
        std::fs::read_to_string(path).map_err(|e| ConfigError::Read(PathBuf::from(path), e))?;
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_secret_files_follow_the_keys_in_use() {
        let keys = |yaml: &str| -> Vec<String> {
            let config = Config::from_yaml(yaml, env(&[])).unwrap();
            config.secret_files().into_iter().map(|(k, _)| k).collect()
        };
        assert_eq!(
            keys("db: {ssl_mode: disable}"),
            ["db.user_file", "db.password_file"]
        );
        assert_eq!(
            keys(
                "auth: {issuer: 'https://id.example.org/realms/main'}\n\
                 credentials: {git: {file: /run/secrets/cred/git, allowed_hosts: [], spaces: []}}"
            ),
            [
                "db.user_file",
                "db.password_file",
                "db.ssl_root_cert_file",
                "auth.client_secret_file",
                "auth.session_key_file",
                "credentials.git.file",
            ]
        );
        let config = Config::from_yaml("db: {ssl_mode: disable}", env(&[])).unwrap();
        assert!(config.check_secret_files().is_err());
    }

    #[test]
    fn defaults_follow_the_reference() {
        let config = Config::from_yaml("", env(&[])).unwrap();
        assert_eq!(config.listen, ":8080");
        assert_eq!(config.db.max_conns, 20);
        assert_eq!(config.db.statement_timeout, secs(15));
        assert_eq!(config.limits.lock_wait, secs(5));
        assert_eq!(config.rules.eval_timeout, Duration::from_millis(50));
        assert_eq!(config.join.timeout, secs(25));
        assert_eq!(config.join.bulk_threshold, 50);
        assert_eq!(config.audit.retention, days(365));
        assert_eq!(config.secret_ref_schemes, ["vault", "k8s"]);
        assert!(!config.chat.enabled);
    }

    #[test]
    fn file_then_environment() {
        let yaml = "instance: lab\ndb: {host: localhost, max_conns: 5}\njoin: {timeout: 10s}\n";
        let config = Config::from_yaml(
            yaml,
            env(&[
                ("BEMBEL_DB__MAX_CONNS", "7"),
                ("BEMBEL_AUTH__ALLOW_HTTP_ISSUER", "true"),
                ("BEMBEL_AUTH__ISSUER", "http://localhost:8180/realms/dev"),
                ("BEMBEL_URL", "https://bembel.example.org"),
                ("PATH", "/usr/bin"),
            ]),
        )
        .unwrap();
        assert_eq!(config.instance, "lab");
        assert_eq!(config.db.host, "localhost");
        assert_eq!(config.db.max_conns, 7);
        assert_eq!(config.join.timeout, secs(10));
        assert!(config.auth.allow_http_issuer);
    }

    /// A local run needs no file: an http issuer and an http public URL
    /// on localhost come from the environment.
    #[test]
    fn a_local_run_from_the_environment() {
        let config = Config::from_yaml(
            "",
            env(&[
                ("BEMBEL_PUBLIC_URL", "http://localhost:8080"),
                ("BEMBEL_AUTH__ISSUER", "http://localhost:8180/realms/bembel"),
                ("BEMBEL_AUTH__ALLOW_HTTP_ISSUER", "true"),
                ("BEMBEL_AUTH__CLIENT_ID", "bembel-dev"),
                ("BEMBEL_AUTH__CLIENT_SECRET_FILE", "/tmp/client-secret"),
                ("BEMBEL_AUTH__SESSION_KEY_FILE", "/tmp/session-key"),
            ]),
        )
        .unwrap();
        assert_eq!(config.public_url, "http://localhost:8080");
        assert_eq!(config.auth.issuer, "http://localhost:8180/realms/bembel");
        assert_eq!(config.auth.client_id, "bembel-dev");
        assert_eq!(config.auth.session_key_file, "/tmp/session-key");
        assert!(config.check().is_ok());
        // Without the switch the http issuer is refused.
        let refused = Config::from_yaml(
            "",
            env(&[("BEMBEL_AUTH__ISSUER", "http://localhost:8180/realms/bembel")]),
        );
        assert!(refused.is_err());
    }

    /// Text that looks like a number stays text, a repeated key keeps its
    /// last value, and durations take their parts in any order.
    #[test]
    fn yaml_and_durations_of_a_file() {
        let yaml = "exports: {key_id: 0001}\n\
                    limits: {lock_wait: 2s}\n\
                    join: {timeout: 30s 1m}\n\
                    limits: {lock_wait: '0'}\n";
        let config = Config::from_yaml(yaml, env(&[])).unwrap();
        assert_eq!(config.exports.key_id, "0001");
        assert_eq!(config.limits.lock_wait, Duration::ZERO);
        assert_eq!(config.limits.calls_per_second, 50);
        assert_eq!(config.join.timeout, secs(90));
        let config = Config::from_yaml(
            "",
            env(&[
                ("BEMBEL_EXPORTS__KEY_ID", "0001"),
                ("BEMBEL_DB__MAX_CONNS", "7"),
            ]),
        )
        .unwrap();
        assert_eq!(config.exports.key_id, "0001");
        assert_eq!(config.db.max_conns, 7);
    }

    #[test]
    fn bad_files_are_refused() {
        assert!(Config::from_yaml("colour: red", env(&[])).is_err());
        assert!(Config::from_yaml("instance: DC1", env(&[])).is_err());
        assert!(Config::from_yaml("join: {timeout: soon}", env(&[])).is_err());
        assert!(Config::from_yaml("chat: {enabled: true}", env(&[])).is_err());
        assert!(Config::from_yaml("auth: {issuer: 'http://id.example.org'}", env(&[])).is_err());
    }

    #[test]
    fn listen_forms() {
        assert_eq!(listen_addr(":8080").unwrap().port(), 8080);
        assert_eq!(listen_addr("127.0.0.1:9090").unwrap().port(), 9090);
        assert!(listen_addr("8080").is_err());
    }
}
