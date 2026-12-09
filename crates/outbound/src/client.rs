//! The outbound HTTP client. See `design/operations#credentials`.
//!
//! 1. The URL uses `https`, has no user info and names a host.
//! 2. With a host list, the host must be on it.
//! 3. The client resolves the host and checks each address with the
//!    [`Policy`]. One denied address denies the call.
//! 4. It connects only to the checked addresses: the resolver of the
//!    client gives them. An IP literal is checked before the call.
//! 5. It follows no redirect and uses no proxy. A `3xx` is an answer.
//! 6. The answer body has a size limit.

use std::error::Error as StdError;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

use crate::policy::{Class, Policy};

/// The time limit of the connection, with the name resolution.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the client keeps the addresses of the database host.
const DATABASE_TTL: Duration = Duration::from_secs(60);

/// Why an outbound call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutboundError {
    /// The URL, the host or an address is not allowed.
    #[error("the call is denied: {0}")]
    Denied(String),
    #[error("the call reached its time limit")]
    Timeout,
    #[error("the answer is larger than {0} bytes")]
    TooLarge(usize),
    /// A network or protocol error.
    #[error("the call failed: {0}")]
    Failed(String),
}

impl OutboundError {
    /// The label of the metric: `denied`, `timeout` or `failed`.
    pub fn label(&self) -> &'static str {
        match self {
            OutboundError::Denied(_) => "denied",
            OutboundError::Timeout => "timeout",
            OutboundError::TooLarge(_) | OutboundError::Failed(_) => "failed",
        }
    }
}

/// The error of the resolver when the policy denies an address. The
/// client finds it in the source chain of the transport error.
#[derive(Debug)]
struct DeniedName(String);

impl std::fmt::Display for DeniedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl StdError for DeniedName {}

/// One outbound request.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    pub url: Url,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Bytes,
}

impl Request {
    pub fn new(method: Method, url: Url) -> Self {
        Self {
            method,
            url,
            headers: Vec::new(),
            body: Bytes::new(),
        }
    }

    /// Adds a header. A value that is no header text is left out.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            self.headers.push((name, value));
        }
        self
    }

    /// A JSON body with its content type.
    pub fn json(self, body: impl Into<Bytes>) -> Self {
        let mut out = self.header("content-type", "application/json");
        out.body = body.into();
        out
    }
}

/// The limits and the host list of one call.
#[derive(Debug, Clone, Copy)]
pub struct Limits<'a> {
    /// What the call is for, for the log and the metric, for example
    /// `webhook`.
    pub purpose: &'static str,
    /// The hosts that the call may reach. `None`: any host.
    pub hosts: Option<&'a [String]>,
    /// The time limit of the whole call.
    pub timeout: Duration,
    /// The most bytes of the answer body.
    pub max_body: usize,
}

impl<'a> Limits<'a> {
    pub fn new(purpose: &'static str, timeout: Duration, max_body: usize) -> Self {
        Self {
            purpose,
            hosts: None,
            timeout,
            max_body,
        }
    }

    pub fn hosts(mut self, hosts: &'a [String]) -> Self {
        self.hosts = Some(hosts);
        self
    }
}

/// An answer of the remote side.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Counts the outcome of each call: purpose and `ok`, `denied`,
/// `timeout` or `failed`.
pub type Observer = Arc<dyn Fn(&'static str, &'static str) + Send + Sync>;

/// The addresses of the database host, kept for [`DATABASE_TTL`].
struct Database {
    host: Option<String>,
    port: u16,
    cache: Mutex<Option<(Instant, Vec<IpAddr>)>>,
}

impl Database {
    async fn addresses(&self) -> Vec<IpAddr> {
        let Some(host) = &self.host else {
            return Vec::new();
        };
        if let Ok(ip) = host.parse::<IpAddr>() {
            return vec![ip];
        }
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, list)) = cache.as_ref()
                && at.elapsed() < DATABASE_TTL
            {
                return list.clone();
            }
        }
        let found = tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio::net::lookup_host((host.as_str(), self.port)),
        )
        .await;
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        match found {
            Ok(Ok(addrs)) => {
                let list: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
                *cache = Some((Instant::now(), list.clone()));
                list
            }
            // Keep the last known addresses.
            _ => cache.as_ref().map(|(_, l)| l.clone()).unwrap_or_default(),
        }
    }
}

/// The resolver of the client: it resolves a name and checks each
/// address.
struct CheckedResolver {
    policy: Arc<Policy>,
    database: Arc<Database>,
}

impl Resolve for CheckedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let (policy, database) = (self.policy.clone(), self.database.clone());
        let host = name.as_str().to_owned();
        Box::pin(async move {
            type Fault = Box<dyn StdError + Send + Sync>;
            let found =
                tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host.as_str(), 0)))
                    .await;
            let addrs: Vec<SocketAddr> = match found {
                Ok(Ok(addrs)) => addrs.collect(),
                Ok(Err(error)) => return Err(Fault::from(error)),
                Err(_) => return Err(Fault::from(format!("{host} does not resolve in time"))),
            };
            if addrs.is_empty() {
                return Err(Fault::from(format!("{host} has no address")));
            }
            let db = database.addresses().await;
            for addr in &addrs {
                if let Err(class) = policy.check(addr.ip(), &db) {
                    let reason = format!("{host} resolves to {}", class.as_str());
                    return Err(Fault::from(DeniedName(reason)));
                }
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// The outbound client. A clone shares the connection pool.
#[derive(Clone)]
pub struct Outbound {
    http: reqwest::Client,
    policy: Arc<Policy>,
    database: Arc<Database>,
    observer: Option<Observer>,
}

impl std::fmt::Debug for Outbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outbound")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl Outbound {
    /// A client with the policy. `database` is the host and port of
    /// `db.host`; its addresses are denied.
    pub fn new(policy: Policy, database: Option<(String, u16)>) -> Self {
        let policy = Arc::new(policy);
        let database = Arc::new(Database {
            port: database.as_ref().map_or(5432, |(_, p)| *p),
            host: database.map(|(h, _)| h),
            cache: Mutex::new(None),
        });
        let resolver = CheckedResolver {
            policy: policy.clone(),
            database: database.clone(),
        };
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent(concat!("bembel/", env!("CARGO_PKG_VERSION")))
            .dns_resolver(resolver)
            .build()
            .unwrap_or_default();
        Self {
            http,
            policy,
            database,
            observer: None,
        }
    }

    /// Counts each call with `observer`.
    pub fn with_observer(mut self, observer: Observer) -> Self {
        self.observer = Some(observer);
        self
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Checks the URL without a call; see [`check_url`].
    pub fn check_url(&self, url: &Url, hosts: Option<&[String]>) -> Result<(), OutboundError> {
        check_url(&self.policy, url, hosts)
    }

    /// Sends one request.
    pub async fn send(
        &self,
        request: Request,
        limits: Limits<'_>,
    ) -> Result<Response, OutboundError> {
        let result = self.send_checked(request, &limits).await;
        let label = match &result {
            Ok(_) => "ok",
            Err(e) => e.label(),
        };
        if let Err(OutboundError::Denied(reason)) = &result {
            tracing::warn!(purpose = limits.purpose, %reason, "an outbound call is denied");
        }
        if let Some(observer) = &self.observer {
            observer(limits.purpose, label);
        }
        result
    }

    async fn send_checked(
        &self,
        request: Request,
        limits: &Limits<'_>,
    ) -> Result<Response, OutboundError> {
        self.check_url(&request.url, limits.hosts)?;
        let ip = match request.url.host() {
            Some(Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
            Some(Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
            _ => None,
        };
        if let Some(ip) = ip {
            let db = self.database.addresses().await;
            self.policy.check(ip, &db).map_err(|class: Class| {
                OutboundError::Denied(format!("{ip} is {}", class.as_str()))
            })?;
        }
        let mut builder = self
            .http
            .request(request.method, request.url)
            .timeout(limits.timeout)
            .body(request.body);
        for (name, value) in request.headers {
            builder = builder.header(name, value);
        }
        let started = Instant::now();
        let mut answer = builder.send().await.map_err(transport)?;
        let status = answer.status().as_u16();
        let headers = answer.headers().clone();
        if answer
            .content_length()
            .is_some_and(|n| n > limits.max_body as u64)
        {
            return Err(OutboundError::TooLarge(limits.max_body));
        }
        let mut body = BytesMut::new();
        loop {
            let left = limits.timeout.saturating_sub(started.elapsed());
            let chunk = tokio::time::timeout(left, answer.chunk())
                .await
                .map_err(|_| OutboundError::Timeout)?
                .map_err(transport)?;
            let Some(chunk) = chunk else { break };
            if body.len() + chunk.len() > limits.max_body {
                return Err(OutboundError::TooLarge(limits.max_body));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Response {
            status,
            headers,
            body: body.freeze(),
        })
    }
}

/// Checks a URL without a call: the scheme, the user info, the host
/// list and an IP literal. The client checks a name when it resolves it.
pub fn check_url(
    policy: &Policy,
    url: &Url,
    hosts: Option<&[String]>,
) -> Result<(), OutboundError> {
    let deny = |m: String| Err(OutboundError::Denied(m));
    match url.scheme() {
        "https" => {}
        "http" if policy.allows_http() => {}
        other => return deny(format!("the scheme {other} is not https")),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return deny("the URL holds user info".into());
    }
    let Some(host) = url.host() else {
        return deny("the URL names no host".into());
    };
    if let Some(list) = hosts {
        let name = host_text(&host);
        if !list.iter().any(|h| same_host(h, &name)) {
            return deny(format!("the host {name} is not an allowed host"));
        }
    }
    let ip = match host {
        Host::Ipv4(v4) => Some(IpAddr::V4(v4)),
        Host::Ipv6(v6) => Some(IpAddr::V6(v6)),
        Host::Domain(_) => None,
    };
    if let Some(ip) = ip {
        policy
            .check(ip, &[])
            .map_err(|class| OutboundError::Denied(format!("{ip} is {}", class.as_str())))?;
    }
    Ok(())
}

/// The host of a URL as text, without brackets and without a final dot.
fn host_text(host: &Host<&str>) -> String {
    match host {
        Host::Domain(name) => name.trim_end_matches('.').to_ascii_lowercase(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    }
}

/// True when an entry of a host list names the host. The comparison
/// ignores case and a final dot.
fn same_host(entry: &str, host: &str) -> bool {
    let entry = entry.trim().trim_end_matches('.');
    let entry = entry
        .strip_prefix('[')
        .and_then(|e| e.strip_suffix(']'))
        .unwrap_or(entry);
    entry.eq_ignore_ascii_case(host)
}

/// The error of a failed transport. A denied name of the resolver gives
/// [`OutboundError::Denied`].
fn transport(error: reqwest::Error) -> OutboundError {
    if error.is_timeout() {
        return OutboundError::Timeout;
    }
    let mut source: Option<&(dyn StdError + 'static)> = error.source();
    while let Some(inner) = source {
        if let Some(denied) = inner.downcast_ref::<DeniedName>() {
            return OutboundError::Denied(denied.0.clone());
        }
        source = inner.source();
    }
    OutboundError::Failed(without_url(&error))
}

/// The text of a transport error without the URL, which can hold a
/// token in its query.
fn without_url(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    if let Some(url) = error.url() {
        text = text.replace(url.as_str(), "the URL");
    }
    let mut source = error.source();
    while let Some(inner) = source {
        text.push_str(": ");
        text.push_str(&inner.to_string());
        source = inner.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_lists_ignore_case_and_a_final_dot() {
        assert!(same_host("Git.Example.org", "git.example.org"));
        assert!(same_host("git.example.org.", "git.example.org"));
        assert!(same_host("[2001:db8::1]", "2001:db8::1"));
        assert!(!same_host("example.org", "git.example.org"));
    }

    #[test]
    fn urls_need_https_a_host_and_no_user_info() {
        let client = Outbound::new(Policy::default(), None);
        let check =
            |url: &str, hosts: Option<&[String]>| client.check_url(&url.parse().unwrap(), hosts);
        assert!(check("https://hooks.example.org/x", None).is_ok());
        assert!(check("http://hooks.example.org/x", None).is_err());
        assert!(check("ftp://hooks.example.org/x", None).is_err());
        assert!(check("https://user:pw@hooks.example.org/x", None).is_err());
        let hosts = ["git.example.org".to_owned()];
        assert!(check("https://git.example.org/api", Some(&hosts)).is_ok());
        assert!(check("https://GIT.example.org./api", Some(&hosts)).is_ok());
        assert!(check("https://evil.example.org/api", Some(&hosts)).is_err());
        assert!(check("https://git.example.org.evil.example/", Some(&hosts)).is_err());
        assert!(check("https://hooks.example.org/x", Some(&[])).is_err());
    }
}
