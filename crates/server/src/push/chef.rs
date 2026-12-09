//! Data bag items on a Chef or Cinc Server. Each call is signed with the
//! client key (`X-Ops-Sign: version=1.3`, RSA with SHA-256). The pusher
//! writes and deletes items of one data bag; it never touches nodes,
//! roles, environments, policy groups or run lists.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bembel_outbound::{Limits, Outbound, Request};
use http::Method;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

/// The time limit of one call.
const TIMEOUT: Duration = Duration::from_secs(20);
/// The largest answer that the pusher reads.
const MAX_ANSWER: usize = 1024 * 1024;

/// The signing client of one Chef organisation.
pub struct Chef<'a> {
    pub client: &'a Outbound,
    /// The organisation URL, for example
    /// `https://chef.example.org/organizations/hpc`.
    pub base: Url,
    pub user: String,
    pub key: RsaKeyPair,
    pub hosts: &'a [String],
}

/// Reads a client key: PEM with `RSA PRIVATE KEY` (PKCS #1) or
/// `PRIVATE KEY` (PKCS #8).
pub fn key(pem: &str) -> Result<RsaKeyPair, String> {
    let body = |label: &str| {
        let begin = format!("-----BEGIN {label}-----");
        let end = format!("-----END {label}-----");
        let start = pem.find(&begin)? + begin.len();
        let stop = pem[start..].find(&end)? + start;
        let text: String = pem[start..stop].split_whitespace().collect();
        STANDARD.decode(text).ok()
    };
    if let Some(der) = body("RSA PRIVATE KEY") {
        return RsaKeyPair::from_der(&der).map_err(|e| format!("the client key: {e}"));
    }
    if let Some(der) = body("PRIVATE KEY") {
        return RsaKeyPair::from_pkcs8(&der).map_err(|e| format!("the client key: {e}"));
    }
    Err("the client key is not an RSA key in PEM form".into())
}

/// The canonical path of the protocol: no double and no trailing slash.
fn canonical_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

/// The headers of a signed call, version 1.3.
pub fn sign_headers(
    key: &RsaKeyPair,
    user: &str,
    method: &Method,
    path: &str,
    body: &[u8],
    timestamp: &str,
) -> Result<Vec<(String, String)>, String> {
    let hash = STANDARD.encode(Sha256::digest(body));
    let text = format!(
        "Method:{}\nPath:{}\nX-Ops-Content-Hash:{hash}\nX-Ops-Sign:version=1.3\n\
         X-Ops-Timestamp:{timestamp}\nX-Ops-UserId:{user}\nX-Ops-Server-API-Version:1",
        method.as_str(),
        canonical_path(path),
    );
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        text.as_bytes(),
        &mut signature,
    )
    .map_err(|_| "the client key cannot sign".to_owned())?;
    let encoded = STANDARD.encode(signature);
    let mut out = vec![
        (
            "x-ops-sign".to_owned(),
            "algorithm=sha256;version=1.3".to_owned(),
        ),
        ("x-ops-userid".to_owned(), user.to_owned()),
        ("x-ops-timestamp".to_owned(), timestamp.to_owned()),
        ("x-ops-content-hash".to_owned(), hash),
        ("x-ops-server-api-version".to_owned(), "1".to_owned()),
    ];
    for (i, chunk) in encoded.as_bytes().chunks(60).enumerate() {
        out.push((
            format!("x-ops-authorization-{}", i + 1),
            String::from_utf8_lossy(chunk).into_owned(),
        ));
    }
    Ok(out)
}

impl Chef<'_> {
    async fn call(&self, method: Method, rest: &str, body: Option<&Value>) -> Result<u16, String> {
        let mut url = self.base.clone();
        let path = format!("{}/{rest}", self.base.path().trim_end_matches('/'));
        url.set_path(&path);
        let bytes = match body {
            Some(value) => serde_json::to_vec(value).map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        let timestamp = jiff::Timestamp::now()
            .strftime("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let headers = sign_headers(&self.key, &self.user, &method, &path, &bytes, &timestamp)?;
        let mut request = Request::new(method, url)
            .header("accept", "application/json")
            .header("x-chef-version", "18.0.0");
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        if body.is_some() {
            request = request.json(bytes);
        }
        let limits = Limits::new("chef", TIMEOUT, MAX_ANSWER).hosts(self.hosts);
        let answer = self
            .client
            .send(request, limits)
            .await
            .map_err(|e| e.to_string())?;
        Ok(answer.status)
    }

    fn unexpected(what: &str, status: u16) -> String {
        format!("{what}: the Chef Server answers {status}")
    }

    /// Creates or replaces an item. A missing data bag is created first.
    pub async fn put_item(&self, bag: &str, item: &str, body: &Value) -> Result<(), String> {
        let status = self
            .call(Method::PUT, &format!("data/{bag}/{item}"), Some(body))
            .await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if status != 404 {
            return Err(Self::unexpected(&format!("item {bag}/{item}"), status));
        }
        let mut status = self
            .call(Method::POST, &format!("data/{bag}"), Some(body))
            .await?;
        if status == 404 {
            let made = self
                .call(Method::POST, "data", Some(&json!({"name": bag})))
                .await?;
            if !(200..300).contains(&made) && made != 409 {
                return Err(Self::unexpected(&format!("data bag {bag}"), made));
            }
            status = self
                .call(Method::POST, &format!("data/{bag}"), Some(body))
                .await?;
        }
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(Self::unexpected(&format!("item {bag}/{item}"), status))
        }
    }

    /// Deletes an item. A missing item is no error.
    pub async fn delete_item(&self, bag: &str, item: &str) -> Result<(), String> {
        let status = self
            .call(Method::DELETE, &format!("data/{bag}/{item}"), None)
            .await?;
        if (200..300).contains(&status) || status == 404 {
            Ok(())
        } else {
            Err(Self::unexpected(&format!("item {bag}/{item}"), status))
        }
    }
}

/// The item of a file of the build: `{"id": <item>, "bembel": <file>}`.
pub fn item_body(item: &str, file: &[u8]) -> Result<Value, String> {
    let data: Value =
        serde_json::from_slice(file).map_err(|e| format!("the item {item} is not JSON: {e}"))?;
    Ok(json!({"id": item, "bembel": data}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_canonical() {
        assert_eq!(
            canonical_path("/organizations//hpc/data/"),
            "/organizations/hpc/data"
        );
        assert_eq!(canonical_path("/"), "/");
    }

    #[test]
    fn a_key_that_is_no_rsa_key_is_refused() {
        assert!(key("no key").is_err());
        assert!(
            key("-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----").is_err()
        );
    }
}
