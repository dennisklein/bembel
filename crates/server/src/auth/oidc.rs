//! The client of an OIDC provider: discovery, JWKS, JWT checks and the
//! token endpoint. See `design/access#login`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bembel_core::Timestamp;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

/// The algorithms that a JWT may use.
pub const ALGORITHMS: &[Algorithm] = &[Algorithm::RS256, Algorithm::ES256, Algorithm::EdDSA];

/// The clock skew that the time checks allow.
pub const SKEW_SECONDS: i64 = 30;

/// The shortest time between two JWKS reads for an unknown `kid`.
pub const JWKS_REFRESH: Duration = Duration::from_secs(60);

/// The time limit of one call to the provider.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a provider call or a JWT check failed. The text goes to the log;
/// the client sees `auth.invalid-token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcError(pub String);

impl std::fmt::Display for OidcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn fail(text: impl Into<String>) -> OidcError {
    OidcError(text.into())
}

/// The endpoints of a provider.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Discovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    #[serde(default)]
    pub device_authorization_endpoint: Option<String>,
    #[serde(default)]
    pub end_session_endpoint: Option<String>,
}

/// The answer of the token endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct TokenAnswer {
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

/// A refusal of the token endpoint, as in RFC 6749 and RFC 8628.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TokenRefusal {
    pub error: String,
    #[serde(default)]
    pub error_description: Option<String>,
}

/// The result of a call to the token endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenResult {
    Tokens(TokenAnswer),
    Refused(TokenRefusal),
}

#[derive(Default)]
struct Cache {
    discovery: Option<Discovery>,
    jwks: Option<JwkSet>,
    jwks_read: Option<Instant>,
}

/// One provider: an issuer and its discovery document.
pub struct Provider {
    pub issuer: String,
    discovery_url: String,
    http: reqwest::Client,
    cache: tokio::sync::Mutex<Cache>,
}

/// The HTTP client for providers: a time limit and no redirects.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

impl Provider {
    /// The provider of an issuer, shared in the process. An empty
    /// `discovery_url` means the well-known path of the issuer.
    pub fn get(issuer: &str, discovery_url: &str) -> Arc<Provider> {
        // Key: (issuer, discovery URL).
        type Providers = Mutex<HashMap<(String, String), Arc<Provider>>>;
        static PROVIDERS: OnceLock<Providers> = OnceLock::new();
        let mut providers = PROVIDERS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        providers
            .entry((issuer.to_owned(), discovery_url.to_owned()))
            .or_insert_with(|| {
                Arc::new(Provider {
                    issuer: issuer.to_owned(),
                    discovery_url: if discovery_url.is_empty() {
                        format!(
                            "{}/.well-known/openid-configuration",
                            issuer.trim_end_matches('/')
                        )
                    } else {
                        discovery_url.to_owned()
                    },
                    http: http_client(),
                    cache: Default::default(),
                })
            })
            .clone()
    }

    /// The discovery document. The server calls the token, JWKS and device
    /// endpoints through the host of `discovery_url`, so a provider that
    /// browsers reach under another name still works.
    pub async fn discovery(&self) -> Result<Discovery, OidcError> {
        let mut cache = self.cache.lock().await;
        if let Some(discovery) = &cache.discovery {
            return Ok(discovery.clone());
        }
        let discovery = self.read_discovery().await?;
        cache.discovery = Some(discovery.clone());
        Ok(discovery)
    }

    /// Reads the discovery document again: the run-time check of the
    /// provider. A good document goes into the cache.
    pub async fn check(&self) -> Result<(), OidcError> {
        let discovery = self.read_discovery().await?;
        self.cache.lock().await.discovery = Some(discovery);
        Ok(())
    }

    /// Reads and checks the discovery document.
    async fn read_discovery(&self) -> Result<Discovery, OidcError> {
        let answer = self
            .http
            .get(&self.discovery_url)
            .send()
            .await
            .map_err(|e| fail(format!("discovery: {e}")))?;
        if !answer.status().is_success() {
            return Err(fail(format!("discovery: status {}", answer.status())));
        }
        let mut discovery: Discovery = answer
            .json()
            .await
            .map_err(|e| fail(format!("discovery: {e}")))?;
        if discovery.issuer.trim_end_matches('/') != self.issuer.trim_end_matches('/') {
            return Err(fail(format!(
                "discovery names the issuer {}, not {}",
                discovery.issuer, self.issuer
            )));
        }
        for endpoint in [&mut discovery.token_endpoint, &mut discovery.jwks_uri] {
            *endpoint = backchannel(&self.issuer, &self.discovery_url, endpoint);
        }
        if let Some(endpoint) = &mut discovery.device_authorization_endpoint {
            *endpoint = backchannel(&self.issuer, &self.discovery_url, endpoint);
        }
        Ok(discovery)
    }

    /// The keys of the provider. `refresh` reads them again, at most once
    /// per [`JWKS_REFRESH`].
    async fn keys(&self, refresh: bool) -> Result<JwkSet, OidcError> {
        let discovery = self.discovery().await?;
        let mut cache = self.cache.lock().await;
        let stale = cache
            .jwks_read
            .is_none_or(|at| at.elapsed() >= JWKS_REFRESH);
        if let Some(jwks) = &cache.jwks
            && !(refresh && stale)
        {
            return Ok(jwks.clone());
        }
        let jwks: JwkSet = self
            .http
            .get(&discovery.jwks_uri)
            .send()
            .await
            .map_err(|e| fail(format!("jwks: {e}")))?
            .json()
            .await
            .map_err(|e| fail(format!("jwks: {e}")))?;
        cache.jwks = Some(jwks.clone());
        cache.jwks_read = Some(Instant::now());
        Ok(jwks)
    }

    /// Checks a JWT of this issuer: the signature with the JWKS, `iss`,
    /// `aud`, `exp` and `nbf` with 30 s skew, and the algorithm. It gives
    /// the claims.
    pub async fn verify(
        &self,
        jwt: &str,
        audience: &str,
        now: Timestamp,
    ) -> Result<Value, OidcError> {
        let header = jsonwebtoken::decode_header(jwt).map_err(|e| fail(format!("jwt: {e}")))?;
        if !ALGORITHMS.contains(&header.alg) {
            return Err(fail(format!("jwt: algorithm {:?}", header.alg)));
        }
        let mut jwks = self.keys(false).await?;
        let mut key = find_key(&jwks, header.kid.as_deref(), header.alg);
        if key.is_none() {
            jwks = self.keys(true).await?;
            key = find_key(&jwks, header.kid.as_deref(), header.alg);
        }
        let key = key.ok_or_else(|| fail("jwt: no key for the kid"))?;
        let mut validation = Validation::new(header.alg);
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        validation.required_spec_claims.clear();
        let data = jsonwebtoken::decode::<Value>(jwt, &key, &validation)
            .map_err(|e| fail(format!("jwt: {e}")))?;
        check_claims(&data.claims, &self.issuer, audience, now)?;
        Ok(data.claims)
    }

    /// Calls the token endpoint with a form.
    pub async fn token(&self, form: &[(&str, &str)]) -> Result<TokenResult, OidcError> {
        let discovery = self.discovery().await?;
        self.post_form(&discovery.token_endpoint, form).await
    }

    /// Starts a device grant at the device endpoint.
    pub async fn device(&self, form: &[(&str, &str)]) -> Result<Value, OidcError> {
        let discovery = self.discovery().await?;
        let endpoint = discovery
            .device_authorization_endpoint
            .ok_or_else(|| fail("the provider has no device endpoint"))?;
        let answer = self.post(&endpoint, form).await?;
        let status = answer.status();
        let body: Value = answer
            .json()
            .await
            .map_err(|e| fail(format!("device: {e}")))?;
        if !status.is_success() {
            return Err(fail(format!("device: status {status}: {body}")));
        }
        Ok(body)
    }

    async fn post(&self, url: &str, form: &[(&str, &str)]) -> Result<reqwest::Response, OidcError> {
        let body = serde_urlencoded::to_string(form).map_err(|e| fail(e.to_string()))?;
        self.http
            .post(url)
            .header(
                http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .header(http::header::ACCEPT, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| fail(format!("{url}: {e}")))
    }

    async fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<TokenResult, OidcError> {
        let answer = self.post(url, form).await?;
        let status = answer.status();
        let body: Value = answer
            .json()
            .await
            .map_err(|e| fail(format!("token: {e}")))?;
        if status.is_success() {
            serde_json::from_value(body)
                .map(TokenResult::Tokens)
                .map_err(|e| fail(format!("token: {e}")))
        } else {
            serde_json::from_value(body.clone())
                .map(TokenResult::Refused)
                .map_err(|_| fail(format!("token: status {status}: {body}")))
        }
    }
}

/// An endpoint on the host of the issuer moves to the host of the discovery
/// URL.
fn backchannel(issuer: &str, discovery_url: &str, endpoint: &str) -> String {
    let (Ok(issuer), Ok(discovery), Ok(mut url)) = (
        Url::parse(issuer),
        Url::parse(discovery_url),
        Url::parse(endpoint),
    ) else {
        return endpoint.to_owned();
    };
    if issuer.origin() == discovery.origin() || url.origin() != issuer.origin() {
        return endpoint.to_owned();
    }
    let moved = url.set_scheme(discovery.scheme()).is_ok()
        && url.set_host(discovery.host_str()).is_ok()
        && url.set_port(discovery.port()).is_ok();
    if moved {
        url.to_string()
    } else {
        endpoint.to_owned()
    }
}

/// The key for a `kid`. Without a `kid`, the one key of the algorithm
/// family.
fn find_key(jwks: &JwkSet, kid: Option<&str>, alg: Algorithm) -> Option<DecodingKey> {
    let family = alg.family();
    let fits = |jwk: &&jsonwebtoken::jwk::Jwk| {
        DecodingKey::from_jwk(jwk).is_ok_and(|key| key.family() == family)
    };
    let jwk = match kid {
        Some(kid) => jwks.find(kid).filter(fits)?,
        None => {
            let mut candidates = jwks.keys.iter().filter(fits);
            let first = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            first
        }
    };
    DecodingKey::from_jwk(jwk).ok()
}

/// The claim checks after the signature: `iss`, `aud`, `exp`, `nbf`.
pub fn check_claims(
    claims: &Value,
    issuer: &str,
    audience: &str,
    now: Timestamp,
) -> Result<(), OidcError> {
    if claims["iss"].as_str() != Some(issuer) {
        return Err(fail("jwt: wrong issuer"));
    }
    let aud_ok = match &claims["aud"] {
        Value::String(aud) => aud == audience,
        Value::Array(list) => list.iter().any(|a| a.as_str() == Some(audience)),
        _ => false,
    };
    if !aud_ok {
        return Err(fail("jwt: wrong audience"));
    }
    let now = now.as_second();
    let exp = claims["exp"].as_i64().ok_or_else(|| fail("jwt: no exp"))?;
    if now > exp + SKEW_SECONDS {
        return Err(fail("jwt: expired"));
    }
    if let Some(nbf) = claims["nbf"].as_i64()
        && now + SKEW_SECONDS < nbf
    {
        return Err(fail("jwt: not yet valid"));
    }
    Ok(())
}

/// The groups of the claim `name`. Keycloak can give group paths such as
/// `/bembel-admins`; the leading `/` goes.
pub fn groups(claims: &Value, name: &str) -> Vec<String> {
    claims[name]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(|g| g.trim_start_matches('/').to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).unwrap()
    }

    #[test]
    fn claim_checks() {
        let claims = json!({"iss": "https://id.example.org", "aud": ["bembel", "x"], "exp": 1000, "nbf": 900});
        let check = |now| check_claims(&claims, "https://id.example.org", "bembel", at(now));
        assert!(check(950).is_ok());
        assert!(check(1030).is_ok());
        assert!(check(1031).is_err());
        assert!(check(870).is_ok());
        assert!(check(869).is_err());
        assert!(check_claims(&claims, "https://id.example.org", "other", at(950)).is_err());
        assert!(check_claims(&claims, "https://other.example.org", "bembel", at(950)).is_err());
        assert!(check_claims(&json!({"iss": "i", "aud": "a"}), "i", "a", at(1)).is_err());
    }

    #[test]
    fn group_paths_lose_the_slash() {
        let claims = json!({"groups": ["/bembel-admins", "net-team", 7]});
        assert_eq!(groups(&claims, "groups"), ["bembel-admins", "net-team"]);
        assert!(groups(&claims, "roles").is_empty());
    }

    #[test]
    fn backchannel_endpoints_move_to_the_discovery_host() {
        let issuer = "http://localhost:8180/realms/dev";
        let discovery = "http://keycloak.dev.svc:8080/realms/dev/.well-known/openid-configuration";
        assert_eq!(
            backchannel(issuer, discovery, "http://localhost:8180/realms/dev/token"),
            "http://keycloak.dev.svc:8080/realms/dev/token"
        );
        assert_eq!(
            backchannel(
                issuer,
                "http://localhost:8180/x",
                "http://localhost:8180/realms/dev/token"
            ),
            "http://localhost:8180/realms/dev/token"
        );
    }
}
