//! Random secrets, token texts, hashes and the sealed values of the
//! session key. See `design/access#tokens` and `design/access#login`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bembel_core::TokenKind;
use sha2::{Digest, Sha256};

/// Random bytes of a token, a session secret and a CSRF value.
pub const SECRET_BYTES: usize = 32;

/// `n` random bytes from the thread generator, which is a CSPRNG.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    rand::fill(&mut bytes[..]);
    bytes
}

/// A random text for a session secret or a CSRF value: 32 bytes in
/// base64url.
pub fn random_text() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<SECRET_BYTES>())
}

/// A new token: the prefix of the kind and 32 random bytes in base32.
pub fn new_token(kind: TokenKind) -> String {
    let body = data_encoding::BASE32_NOPAD
        .encode(&random_bytes::<SECRET_BYTES>())
        .to_ascii_lowercase();
    format!("{}{body}", kind.prefix())
}

/// The SHA-256 hash that the database stores for a token or a session
/// secret.
pub fn hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

/// The PKCE challenge of a verifier: `BASE64URL(SHA256(verifier))`.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Compares two texts in a time that does not depend on the first
/// difference.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// AES-256-GCM with the session key. It seals the OIDC tokens of a session,
/// the login state cookie and the device code handle.
pub struct Sealer {
    cipher: Aes256Gcm,
}

impl Sealer {
    /// The key is the SHA-256 hash of the secret text, so a secret file of
    /// any length works.
    pub fn new(secret: &[u8]) -> Self {
        let key = Sha256::digest(secret);
        Self {
            cipher: Aes256Gcm::new_from_slice(&key).expect("a 32-byte key"),
        }
    }

    /// The sealer of the file `auth.session_key_file`. Without the file the
    /// process uses a random key: sessions then work only on this replica.
    pub fn for_file(path: &str) -> Arc<Sealer> {
        static SEALERS: OnceLock<Mutex<HashMap<String, Arc<Sealer>>>> = OnceLock::new();
        let mut sealers = SEALERS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sealers
            .entry(path.to_owned())
            .or_insert_with(|| {
                let secret = match bembel_core::config::read_secret(path) {
                    Ok(text) if !text.is_empty() => text.into_bytes(),
                    _ => {
                        tracing::warn!(
                            path,
                            "no session key file; sessions work only on this replica"
                        );
                        random_bytes::<SECRET_BYTES>().to_vec()
                    }
                };
                Arc::new(Sealer::new(&secret))
            })
            .clone()
    }

    /// The nonce, then the ciphertext with its tag. `purpose` binds the value
    /// to one use: a sealed value of one purpose does not open as another.
    pub fn seal(&self, purpose: &str, plain: &[u8]) -> Vec<u8> {
        let nonce_bytes = random_bytes::<12>();
        let nonce = Nonce::<Aes256Gcm>::from(nonce_bytes);
        let payload = aes_gcm::aead::Payload {
            msg: plain,
            aad: purpose.as_bytes(),
        };
        let sealed = self
            .cipher
            .encrypt(&nonce, payload)
            .expect("AES-GCM seals any short value");
        let mut out = nonce_bytes.to_vec();
        out.extend(sealed);
        out
    }

    /// The plain value, or `None` for a value that this key and purpose did
    /// not seal.
    pub fn open(&self, purpose: &str, sealed: &[u8]) -> Option<Vec<u8>> {
        if sealed.len() < 12 {
            return None;
        }
        let (nonce, body) = sealed.split_at(12);
        let nonce = Nonce::<Aes256Gcm>::try_from(nonce).ok()?;
        let payload = aes_gcm::aead::Payload {
            msg: body,
            aad: purpose.as_bytes(),
        };
        self.cipher.decrypt(&nonce, payload).ok()
    }

    /// Seals a JSON value as base64url text.
    pub fn seal_json<T: serde::Serialize>(&self, purpose: &str, value: &T) -> String {
        let plain = serde_json::to_vec(value).unwrap_or_default();
        b64(&self.seal(purpose, &plain))
    }

    pub fn open_json<T: serde::de::DeserializeOwned>(
        &self,
        purpose: &str,
        text: &str,
    ) -> Option<T> {
        let plain = self.open(purpose, &unb64(text)?)?;
        serde_json::from_slice(&plain).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_have_the_prefix_and_32_bytes() {
        let token = new_token(TokenKind::Service);
        assert!(token.starts_with("bmb_svc_"));
        let body = token.trim_start_matches("bmb_svc_").to_ascii_uppercase();
        assert_eq!(
            data_encoding::BASE32_NOPAD
                .decode(body.as_bytes())
                .unwrap()
                .len(),
            32
        );
        assert_ne!(token, new_token(TokenKind::Service));
        assert_eq!(TokenKind::of_token(&token), Some(TokenKind::Service));
        assert_eq!(hash(&token).len(), 32);
    }

    #[test]
    fn sealed_values_open_only_with_key_and_purpose() {
        let sealer = Sealer::new(b"key one");
        let sealed = sealer.seal("session", b"refresh");
        assert_eq!(sealer.open("session", &sealed).unwrap(), b"refresh");
        assert!(sealer.open("login", &sealed).is_none());
        assert!(Sealer::new(b"key two").open("session", &sealed).is_none());
        let text = sealer.seal_json("login", &serde_json::json!({"state": "x"}));
        let back: serde_json::Value = sealer.open_json("login", &text).unwrap();
        assert_eq!(back["state"], "x");
    }

    #[test]
    fn text_compare_and_pkce() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
        // RFC 7636, appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
