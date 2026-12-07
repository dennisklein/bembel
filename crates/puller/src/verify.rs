//! The check of a signed bundle: the signature with a trusted key, the
//! target, the generation and all hashes. `bembel exports sync` uses it
//! too.

use std::collections::BTreeMap;
use std::io::Read as _;

use bembel_core::SpaceName;
use bembel_core::dto::exports::{Manifest, TargetKind, TargetName};
pub use ed25519_dalek::VerifyingKey;
use ed25519_dalek::{Signature, Verifier as _};
use sha2::{Digest as _, Sha256};

/// The files of a bundle, by path.
pub type Files = BTreeMap<String, Vec<u8>>;

pub const MANIFEST: &str = "manifest.json";
pub const SIGNATURE: &str = "manifest.json.sig";
pub const BUNDLE: &str = "bundle.tar";

/// The three parts of an envelope as the server sent them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub manifest: Vec<u8>,
    pub signature: Vec<u8>,
    pub bundle: Vec<u8>,
}

/// A bundle that passed the check.
#[derive(Debug, Clone, PartialEq)]
pub struct Verified {
    pub manifest: Manifest,
    /// The signed bytes of the manifest.
    pub manifest_bytes: Vec<u8>,
    pub signature: Vec<u8>,
    pub files: Files,
}

/// What the bundle must name.
#[derive(Debug, Clone, Copy)]
pub struct Expect<'a> {
    pub space: &'a SpaceName,
    pub target: &'a TargetName,
    /// `None` accepts each kind.
    pub kind: Option<TargetKind>,
    /// The generation of the installed bundle. A lower one fails.
    pub generation: Option<i64>,
}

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

/// The regular files of a tar. Another entry type, an unsafe path or a
/// path two times fails.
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

/// Splits the envelope of `exports.bundle`.
pub fn open_envelope(bytes: &[u8]) -> Result<Envelope, String> {
    let mut parts = untar(bytes)?;
    let mut take = |name: &str| {
        parts
            .remove(name)
            .ok_or_else(|| format!("the envelope has no {name}"))
    };
    let envelope = Envelope {
        manifest: take(MANIFEST)?,
        signature: take(SIGNATURE)?,
        bundle: take(BUNDLE)?,
    };
    if let Some(other) = parts.keys().next() {
        return Err(format!("the envelope holds the unknown part {other}"));
    }
    Ok(envelope)
}

/// Checks the signature of manifest bytes with the trusted key of its
/// `key_id`.
pub fn check_signature(
    manifest_bytes: &[u8],
    signature: &[u8],
    keys: &[(String, VerifyingKey)],
) -> Result<Manifest, String> {
    let manifest: Manifest =
        serde_json::from_slice(manifest_bytes).map_err(|e| format!("the manifest: {e}"))?;
    let key = keys
        .iter()
        .find(|(id, _)| *id == manifest.key_id)
        .map(|(_, key)| key)
        .ok_or_else(|| format!("the key {} is not trusted", manifest.key_id))?;
    let signature = Signature::from_slice(signature).map_err(|_| "the signature has a bad form")?;
    key.verify(manifest_bytes, &signature)
        .map_err(|_| "the signature does not match the manifest".to_owned())?;
    Ok(manifest)
}

/// Checks that the files are the files of the manifest.
pub fn check_files(manifest: &Manifest, files: &Files) -> Result<(), String> {
    for (path, data) in files {
        let wanted = manifest
            .files
            .get(path)
            .ok_or_else(|| format!("{path} is not in the manifest"))?;
        if sha256_hex(data) != *wanted {
            return Err(format!("the hash of {path} does not match"));
        }
    }
    if let Some(missing) = manifest.files.keys().find(|p| !files.contains_key(*p)) {
        return Err(format!("{missing} is missing"));
    }
    Ok(())
}

/// Checks an envelope: signature, target, kind, generation and hashes.
pub fn verify(
    envelope: Envelope,
    keys: &[(String, VerifyingKey)],
    expect: Expect<'_>,
) -> Result<Verified, String> {
    let manifest = check_signature(&envelope.manifest, &envelope.signature, keys)?;
    if manifest.format != Manifest::FORMAT {
        return Err(format!(
            "the manifest format {} is unknown",
            manifest.format
        ));
    }
    if &manifest.space != expect.space || &manifest.target != expect.target {
        return Err(format!(
            "the bundle is for {}/{}, not for {}/{}",
            manifest.space, manifest.target, expect.space, expect.target
        ));
    }
    if let Some(kind) = expect.kind
        && manifest.kind != kind
    {
        return Err(format!(
            "the bundle is of kind {}, not {kind}",
            manifest.kind
        ));
    }
    if let Some(generation) = expect.generation
        && manifest.generation < generation
    {
        return Err(format!(
            "the generation {} is lower than the installed {generation}",
            manifest.generation
        ));
    }
    if sha256_hex(&envelope.bundle) != manifest.bundle_sha256 {
        return Err("the hash of bundle.tar does not match".into());
    }
    let files = untar(&envelope.bundle)?;
    check_files(&manifest, &files)?;
    Ok(Verified {
        manifest,
        manifest_bytes: envelope.manifest,
        signature: envelope.signature,
        files,
    })
}
