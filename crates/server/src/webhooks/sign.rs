//! The secrets and signatures of webhooks. See `design/contract#webhooks`.
//!
//! | Header | Content |
//! |---|---|
//! | `webhook-id` | The event id, the same in each attempt |
//! | `webhook-timestamp` | Unix seconds of the attempt |
//! | `webhook-signature` | `v1,<base64>` of HMAC-SHA256 over `<id>.<timestamp>.<body>`. The key is the base64 part of the secret after `whsec_`. During a rotation the header holds two signatures, separated by a space. |
//! | `X-Bembel-Signature` | Only with `body-hmac`: `sha256=<hex>` of HMAC-SHA256 over the body. The key is the full secret text. |
//! | `X-Bembel-Hmac-Sha256` | Only with `body-hmac`: the same digest without the prefix. |

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bembel_core::dto::webhooks::SignatureScheme;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::auth::secret::random_bytes;

/// The prefix of a webhook secret.
pub const SECRET_PREFIX: &str = "whsec_";

/// A new secret: `whsec_` and 32 random bytes in base64.
pub fn new_secret() -> String {
    format!("{SECRET_PREFIX}{}", STANDARD.encode(random_bytes::<32>()))
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().to_vec()
}

/// The key of the Standard Webhooks signature: the bytes of the base64
/// part of the secret.
fn standard_key(secret: &str) -> Vec<u8> {
    let body = secret.strip_prefix(SECRET_PREFIX).unwrap_or(secret);
    STANDARD
        .decode(body)
        .unwrap_or_else(|_| body.as_bytes().to_vec())
}

/// The headers of one attempt. `secrets` holds the current secret first,
/// then the secret before the last rotation while it is still valid.
pub fn headers(
    scheme: SignatureScheme,
    secrets: &[&str],
    id: &str,
    timestamp: i64,
    body: &[u8],
) -> Vec<(&'static str, String)> {
    let stamp = timestamp.to_string();
    let signatures: Vec<String> = secrets
        .iter()
        .map(|secret| {
            let mac = hmac(
                &standard_key(secret),
                &[id.as_bytes(), b".", stamp.as_bytes(), b".", body],
            );
            format!("v1,{}", STANDARD.encode(mac))
        })
        .collect();
    let mut out = vec![
        ("webhook-id", id.to_owned()),
        ("webhook-timestamp", stamp),
        ("webhook-signature", signatures.join(" ")),
    ];
    if scheme == SignatureScheme::BodyHmac
        && let Some(current) = secrets.first()
    {
        let digest = hex::encode(hmac(current.as_bytes(), &[body]));
        out.push(("x-bembel-signature", format!("sha256={digest}")));
        out.push(("x-bembel-hmac-sha256", digest));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test vector of the receivers. The Python tests of the
    /// collection check the same values with the algorithms of Standard
    /// Webhooks, Event-Driven Ansible and Semaphore.
    const VECTOR: &str =
        include_str!("../../../../integrations/ansible/tests/unit/fixtures/webhook-vector.json");
    const SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
    const ID: &str = "dc1/cfg/48230";
    const TIMESTAMP: i64 = 1_793_000_000;
    const BODY: &str = r#"{"type":"bembel.branch.joined"}"#;

    #[test]
    fn the_signatures_match_the_vector_of_the_receivers() {
        let vector: serde_json::Value = serde_json::from_str(VECTOR).unwrap();
        let text = |key: &str| vector[key].as_str().unwrap().to_owned();
        let body = text("body");
        let out = headers(
            SignatureScheme::BodyHmac,
            &[&text("secret")],
            &text("id"),
            vector["timestamp"].as_i64().unwrap(),
            body.as_bytes(),
        );
        assert_eq!(out.len(), 5);
        for (name, value) in out {
            assert_eq!(vector["headers"][name], value.as_str(), "{name}");
        }
    }

    #[test]
    fn standard_webhooks_signature() {
        let out = headers(
            SignatureScheme::Standard,
            &[SECRET],
            ID,
            TIMESTAMP,
            BODY.as_bytes(),
        );
        assert_eq!(out[0], ("webhook-id", ID.to_owned()));
        assert_eq!(out[1], ("webhook-timestamp", "1793000000".to_owned()));
        assert!(out[2].1.starts_with("v1,"));
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn body_hmac_adds_two_headers_with_the_current_secret() {
        let old = "whsec_b2xkIHNlY3JldCBvZiB0aGUgd2ViaG9vaw==";
        let out = headers(
            SignatureScheme::BodyHmac,
            &[SECRET, old],
            ID,
            TIMESTAMP,
            BODY.as_bytes(),
        );
        let signatures = &out[2].1;
        assert_eq!(signatures.split(' ').count(), 2, "{signatures}");
        let digest = hex::encode(hmac(SECRET.as_bytes(), &[BODY.as_bytes()]));
        assert_eq!(out[3], ("x-bembel-signature", format!("sha256={digest}")));
        assert_eq!(out[4], ("x-bembel-hmac-sha256", digest));
    }

    #[test]
    fn secrets_are_new_and_long() {
        let (a, b) = (new_secret(), new_secret());
        assert_ne!(a, b);
        assert!(a.starts_with(SECRET_PREFIX));
        assert_eq!(standard_key(&a).len(), 32);
    }
}
