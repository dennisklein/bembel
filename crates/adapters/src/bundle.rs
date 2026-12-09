//! The bundle: `bundle.tar`, `manifest.json` and its Ed25519 signature.
//! See `design/integrations#build`.
//!
//! - `bundle.tar` holds the files. Its bytes depend only on the files: the
//!   entries are in path order, with mode `0644`, owner 0 and time 0.
//! - `manifest.json` is the RFC 8785 (JCS) form of [`Manifest`].
//! - `manifest.json.sig` is the raw 64-byte signature of `manifest.json`.
//!
//! `exports.bundle` sends the three parts as one tar, the envelope, in
//! this order: `manifest.json`, `manifest.json.sig`, `bundle.tar`.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;

use bembel_core::dto::exports::Manifest;
use ed25519_dalek::pkcs8::DecodePrivateKey as _;
use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use sha2::{Digest as _, Sha256};

/// The files of a bundle, by path.
pub type Files = BTreeMap<String, Vec<u8>>;

pub const MANIFEST: &str = "manifest.json";
pub const SIGNATURE: &str = "manifest.json.sig";
pub const BUNDLE: &str = "bundle.tar";
/// The media type of the envelope.
pub const MEDIA_TYPE: &str = "application/x-tar";

/// SHA-256 in lower-case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// True for a relative path without `.`, `..` or empty parts.
pub fn is_safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// A tar of the files with fixed headers: the same files give the same
/// bytes.
pub fn tar(files: &Files) -> Result<Vec<u8>, String> {
    let mut builder = tar::Builder::new(Vec::new());
    builder.mode(tar::HeaderMode::Deterministic);
    for (path, data) in files {
        if !is_safe_path(path) {
            return Err(format!("the path {path} is not safe"));
        }
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_size(data.len() as u64);
        builder
            .append_data(&mut header, path, data.as_slice())
            .map_err(|e| format!("tar {path}: {e}"))?;
    }
    builder.into_inner().map_err(|e| format!("tar: {e}"))
}

/// The regular files of a tar. Another entry type or an unsafe path fails.
pub fn untar(bytes: &[u8]) -> Result<Files, String> {
    let mut archive = tar::Archive::new(bytes);
    let mut files = Files::new();
    for entry in archive.entries().map_err(|e| format!("tar: {e}"))? {
        let mut entry = entry.map_err(|e| format!("tar: {e}"))?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            return Err("the tar holds an entry that is not a regular file".into());
        }
        let path = entry
            .path()
            .map_err(|e| format!("tar: {e}"))?
            .to_str()
            .ok_or("a tar path is not UTF-8")?
            .to_owned();
        if !is_safe_path(&path) {
            return Err(format!("the tar path {path} is not safe"));
        }
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|e| format!("tar {path}: {e}"))?;
        if files.insert(path.clone(), data).is_some() {
            return Err(format!("the tar holds {path} twice"));
        }
    }
    Ok(files)
}

/// The export key of the instance.
pub struct Signer {
    key: SigningKey,
    key_id: String,
}

impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Signer")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

impl Signer {
    pub fn new(key: SigningKey, key_id: impl Into<String>) -> Self {
        Self {
            key,
            key_id: key_id.into(),
        }
    }

    /// Reads a PKCS #8 PEM file (`exports.signing_key_file`).
    pub fn load(path: &Path, key_id: &str) -> Result<Self, String> {
        let pem = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read the export key {}: {e}", path.display()))?;
        Self::from_pem(&pem, key_id)
            .map_err(|e| format!("the export key {} is not valid: {e}", path.display()))
    }

    /// Reads a PKCS #8 PEM text.
    pub fn from_pem(pem: &str, key_id: &str) -> Result<Self, String> {
        let key = SigningKey::from_pkcs8_pem(pem).map_err(|e| e.to_string())?;
        Ok(Self::new(key, key_id))
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.key.verifying_key()
    }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.key.sign(message).to_bytes().to_vec()
    }
}

/// The JCS bytes of a manifest: the signed form.
pub fn manifest_bytes(manifest: &Manifest) -> Result<Vec<u8>, String> {
    serde_json_canonicalizer::to_vec(manifest).map_err(|e| format!("manifest: {e}"))
}

/// A signed bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub manifest: Manifest,
    pub tar: Vec<u8>,
    pub signature: Vec<u8>,
}

/// What the build gives to [`seal`]: the manifest without hashes and key.
#[derive(Debug, Clone)]
pub struct Unsealed {
    pub manifest: Manifest,
    pub files: Files,
}

/// Packs the files, fills in the hashes and the key id, and signs the
/// manifest.
pub fn seal(unsealed: Unsealed, signer: &Signer) -> Result<Sealed, String> {
    let tar = tar(&unsealed.files)?;
    let mut manifest = unsealed.manifest;
    manifest.format = Manifest::FORMAT;
    manifest.key_id = signer.key_id().to_owned();
    manifest.bundle_sha256 = sha256_hex(&tar);
    manifest.files = unsealed
        .files
        .iter()
        .map(|(path, data)| (path.clone(), sha256_hex(data)))
        .collect();
    let signature = signer.sign(&manifest_bytes(&manifest)?);
    Ok(Sealed {
        manifest,
        tar,
        signature,
    })
}

/// The envelope of a sealed bundle: the body of `exports.bundle`.
pub fn envelope(sealed: &Sealed) -> Result<Vec<u8>, String> {
    let parts = [
        (MANIFEST, manifest_bytes(&sealed.manifest)?),
        (SIGNATURE, sealed.signature.clone()),
        (BUNDLE, sealed.tar.clone()),
    ];
    let mut builder = tar::Builder::new(Vec::new());
    for (path, data) in parts {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_size(data.len() as u64);
        builder
            .append_data(&mut header, path, data.as_slice())
            .map_err(|e| format!("envelope: {e}"))?;
    }
    builder.into_inner().map_err(|e| format!("envelope: {e}"))
}

/// The `ETag` of a build: its id in quotes.
pub fn etag(build: &bembel_core::BuildId) -> String {
    format!("\"{build}\"")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bembel_core::dto::exports::TargetKind;
    use ed25519_dalek::Verifier as _;

    /// The fixed test key.
    pub(crate) fn signer() -> Signer {
        Signer::new(SigningKey::from_bytes(&[7; 32]), "test-1")
    }

    pub(crate) fn manifest() -> Manifest {
        Manifest {
            format: 0,
            kind: TargetKind::Bind,
            target: "dns-primary".parse().unwrap(),
            instance: "dc1".into(),
            space: "net".parse().unwrap(),
            build: "build_01JF3Z7T5K8M2Q9W4X6Y1B0C3D".parse().unwrap(),
            generation: 3,
            snapshot: BTreeMap::from([("net".into(), 48213)]),
            key_id: String::new(),
            bundle_sha256: String::new(),
            files: BTreeMap::new(),
            serials: BTreeMap::from([("default/example.org".into(), 2026120700)]),
            root: None,
            change_sets: Vec::new(),
        }
    }

    fn files() -> Files {
        Files::from([
            ("zones/default.conf".into(), b"zone".to_vec()),
            ("zones/default/example.org.zone".into(), b"$ORIGIN".to_vec()),
        ])
    }

    #[test]
    fn same_files_same_bytes() {
        let a = tar(&files()).unwrap();
        assert_eq!(a, tar(&files()).unwrap());
        assert_eq!(untar(&a).unwrap(), files());
        let one = sha256_hex(&a);
        let mut other = files();
        other.insert("zones/x.conf".into(), Vec::new());
        assert_ne!(one, sha256_hex(&tar(&other).unwrap()));
    }

    #[test]
    fn unsafe_paths_are_refused() {
        for path in ["/etc/passwd", "../x", "a/../b", "a//b", "", "a/./b"] {
            assert!(!is_safe_path(path), "{path}");
            let files = Files::from([(path.to_owned(), Vec::new())]);
            assert!(tar(&files).is_err(), "{path}");
        }
        assert!(is_safe_path("facts/hosts/cn-017.example.org.yaml"));
    }

    #[test]
    fn a_sealed_bundle_verifies() {
        let signer = signer();
        let sealed = seal(
            Unsealed {
                manifest: manifest(),
                files: files(),
            },
            &signer,
        )
        .unwrap();
        assert_eq!(sealed.manifest.key_id, "test-1");
        assert_eq!(sealed.manifest.files.len(), 2);
        let bytes = manifest_bytes(&sealed.manifest).unwrap();
        let signature = ed25519_dalek::Signature::from_slice(&sealed.signature).unwrap();
        signer.verifying_key().verify(&bytes, &signature).unwrap();
        let mut forged = sealed.manifest.clone();
        forged.generation += 1;
        let forged = manifest_bytes(&forged).unwrap();
        assert!(signer.verifying_key().verify(&forged, &signature).is_err());

        let envelope = envelope(&sealed).unwrap();
        let parts = untar(&envelope).unwrap();
        assert_eq!(parts[MANIFEST], bytes);
        assert_eq!(parts[BUNDLE], sealed.tar);
        assert_eq!(sha256_hex(&parts[BUNDLE]), sealed.manifest.bundle_sha256);
    }

    #[test]
    fn the_key_loads_from_pem() {
        use ed25519_dalek::pkcs8::EncodePrivateKey as _;
        let pem = SigningKey::from_bytes(&[7; 32])
            .to_pkcs8_pem(Default::default())
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ed25519.pem");
        std::fs::write(&path, pem.as_bytes()).unwrap();
        let loaded = Signer::load(&path, "export-1").unwrap();
        assert_eq!(loaded.verifying_key(), signer().verifying_key());
        std::fs::write(&path, "nonsense").unwrap();
        assert!(Signer::load(&path, "export-1").is_err());
    }
}
