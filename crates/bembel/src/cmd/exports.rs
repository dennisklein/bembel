//! `bembel exports sync`. See `design/integrations#gitops-export`.
//!
//! The helper pulls the signed bundle of a git target with
//! `If-None-Match`, checks it, writes the adds, changes and deletes under
//! the root of the target, and prints the commit trailers.

use std::path::{Path, PathBuf};

use bembel_core::SpaceName;
use bembel_core::dto::exports::{TargetKind, TargetName};
use bembel_puller::config::TrustedKey;
use bembel_puller::store::{read_tree, write_atomic};
use bembel_puller::verify::{self, Expect, Files, VerifyingKey};
use serde::{Deserialize, Serialize};

use super::Failure;
use super::import::{Remote, RemoteArgs};

#[derive(Debug, Clone, clap::Args)]
pub struct ExportsArgs {
    #[command(subcommand)]
    pub command: ExportsCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum ExportsCommand {
    /// Write the files of a git export target into a work tree and print
    /// the commit trailers.
    Sync {
        /// The name of the export target. Its kind must be `git`.
        target: TargetName,
        /// The space of the export target.
        #[arg(long)]
        space: SpaceName,
        /// The work tree. The files go below the root of the target.
        #[arg(long)]
        into: PathBuf,
        /// A trusted key `<key id>=<public key>`. The key is base64 of the
        /// 32 bytes, a PEM text or the path of a PEM file. Repeat the flag or
        /// separate the keys with commas: at most two, for a key rotation.
        #[arg(
            long = "trusted-key",
            env = "BEMBEL_EXPORT_KEYS",
            value_delimiter = ',',
            required = true
        )]
        trusted_keys: Vec<String>,
        /// The file of the last synced build. Default:
        /// `<into>/.bembel-export-<target>.json`.
        #[arg(long)]
        state: Option<PathBuf>,
        #[command(flatten)]
        remote: PullArgs,
    },
}

/// The server and the token of a sync.
#[derive(Debug, Clone, clap::Args)]
pub struct PullArgs {
    /// The base URL of the server, for example https://bembel.example.org.
    #[arg(long, env = "BEMBEL_URL")]
    pub url: Option<String>,
    /// A `bmb_*` token with `export.pull` on the target, for example a
    /// service token with the role `puller`.
    #[arg(long, env = "BEMBEL_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
}

impl From<PullArgs> for RemoteArgs {
    fn from(args: PullArgs) -> Self {
        Self {
            url: args.url,
            token: args.token,
        }
    }
}

/// The last synced build: the `ETag` of its bundle and its generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    pub etag: Option<String>,
    pub generation: Option<i64>,
}

/// The counts of a sync.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub added: usize,
    pub changed: usize,
    pub deleted: usize,
}

/// Fails unless `dir` is below `base` after the links resolve.
fn inside(base: &Path, dir: &Path) -> Result<(), String> {
    let real = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if real.starts_with(base) {
        Ok(())
    } else {
        Err(format!(
            "{} leads outside {}",
            dir.display(),
            base.display()
        ))
    }
}

/// Writes the files of a bundle into a work tree. The target owns all
/// files under `root`: a file there that the bundle does not hold goes.
///
/// A symbolic link in the root or below it stops the sync before it
/// writes or deletes a file, so the sync never reaches outside the root.
pub fn sync_files(into: &Path, root: &str, files: &Files) -> Result<Counts, String> {
    if !root.ends_with('/') || !verify::is_safe_path(root.trim_end_matches('/')) {
        return Err(format!("the root {root} is not a relative directory"));
    }
    if let Some(outside) = files.keys().find(|p| !p.starts_with(root)) {
        return Err(format!(
            "the bundle holds {outside} outside the root {root}"
        ));
    }
    let mut base = into.to_path_buf();
    for part in root.trim_end_matches('/').split('/') {
        base.push(part);
        match std::fs::symlink_metadata(&base) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "{} is a symbolic link; the sync writes nothing through it",
                    base.display()
                ));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(format!("{} is not a directory", base.display()));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", base.display())),
        }
    }
    let old: Files = if base.is_dir() {
        read_tree(&base)
            .map_err(|e| format!("{e}; the sync writes nothing through it"))?
            .into_iter()
            .map(|(path, data)| (format!("{root}{path}"), data))
            .collect()
    } else {
        Files::new()
    };
    let mut counts = Counts::default();
    if files.is_empty() && old.is_empty() {
        return Ok(counts);
    }
    std::fs::create_dir_all(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    let real_base = std::fs::canonicalize(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    for (path, data) in files {
        match old.get(path) {
            Some(before) if before == data => continue,
            Some(_) => counts.changed += 1,
            None => counts.added += 1,
        }
        let full = into.join(path);
        let parent = full.parent().unwrap_or(&base);
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        inside(&real_base, parent)?;
        write_atomic(&full, data)?;
    }
    for path in old.keys().filter(|p| !files.contains_key(*p)) {
        let full = into.join(path);
        inside(&real_base, full.parent().unwrap_or(&base))?;
        std::fs::remove_file(&full).map_err(|e| format!("{}: {e}", full.display()))?;
        counts.deleted += 1;
        // Empty directories below the root go too.
        let mut dir = full.parent();
        while let Some(d) = dir {
            if d == base || !d.starts_with(&base) || std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }
    Ok(counts)
}

/// The trusted keys of `--trusted-key`: `<key id>=<key>`. The key is
/// base64 of the 32 bytes, a PEM text or the path of a PEM file.
fn trusted(keys: &[String]) -> Result<Vec<(String, VerifyingKey)>, Failure> {
    if keys.is_empty() || keys.len() > 2 {
        return Err(Failure::usage("give one or two trusted keys"));
    }
    keys.iter()
        .map(|text| {
            let (id, key) = text
                .split_once('=')
                .ok_or_else(|| Failure::usage(format!("{text} is not <key id>=<key>")))?;
            let public_key = if Path::new(key).is_file() {
                std::fs::read_to_string(key).map_err(|e| Failure::usage(format!("{key}: {e}")))?
            } else {
                key.to_owned()
            };
            let trusted = TrustedKey {
                id: id.to_owned(),
                public_key,
            };
            Ok((
                id.to_owned(),
                trusted.verifying_key().map_err(Failure::usage)?,
            ))
        })
        .collect()
}

/// The commit trailers of a build.
pub fn trailers(
    target: &TargetName,
    manifest: &bembel_core::dto::exports::Manifest,
) -> Vec<String> {
    let mut out = vec![format!("Bembel-Export: {target}")];
    for (space, seq) in &manifest.snapshot {
        out.push(format!(
            "Bembel-Snapshot: {}/{space}/{seq}",
            manifest.instance
        ));
    }
    for change_set in &manifest.change_sets {
        out.push(format!("Bembel-Change-Set: {change_set}"));
    }
    out
}

async fn sync(
    target: TargetName,
    space: SpaceName,
    into: PathBuf,
    trusted_keys: Vec<String>,
    state_path: Option<PathBuf>,
    remote: PullArgs,
) -> Result<(), Failure> {
    let keys = trusted(&trusted_keys)?;
    let remote = Remote::new(&remote.into())?;
    let state_path =
        state_path.unwrap_or_else(|| into.join(format!(".bembel-export-{target}.json")));
    let state: SyncState = match std::fs::read(&state_path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| Failure::usage(format!("{}: {e}", state_path.display())))?,
        Err(_) => SyncState::default(),
    };
    let mut path = format!("/spaces/{space}/exports/{target}/bundle");
    if let Some(generation) = state.generation {
        path.push_str(&format!("?generation={generation}"));
    }
    let mut request = remote.get(&path);
    if let Some(etag) = &state.etag {
        request = request.header("If-None-Match", etag);
    }
    let response = remote.send(request).await?;
    if response.status().as_u16() == 304 {
        eprintln!("{target}: no new build");
        return Ok(());
    }
    let etag = response
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = response.bytes().await.map_err(|e| e.to_string())?;
    let envelope = verify::open_envelope(&bytes)?;
    let verified = verify::verify(
        envelope,
        &keys,
        Expect {
            space: &space,
            target: &target,
            kind: Some(TargetKind::Git),
            generation: state.generation,
        },
    )?;
    let manifest = &verified.manifest;
    let root = manifest
        .root
        .clone()
        .ok_or_else(|| Failure::from("the manifest names no root".to_owned()))?;
    let counts = sync_files(&into, &root, &verified.files)?;
    let state = SyncState {
        etag: etag.or_else(|| Some(format!("\"{}\"", manifest.build))),
        generation: Some(manifest.generation),
    };
    let bytes = serde_json::to_vec_pretty(&state).map_err(|e| e.to_string())?;
    write_atomic(&state_path, &bytes)?;
    eprintln!(
        "{target}: build {} generation {}: {} added, {} changed, {} deleted",
        manifest.build, manifest.generation, counts.added, counts.changed, counts.deleted
    );
    for line in trailers(&target, manifest) {
        println!("{line}");
    }
    Ok(())
}

pub async fn run(args: ExportsArgs) -> Result<(), Failure> {
    match args.command {
        ExportsCommand::Sync {
            target,
            space,
            into,
            trusted_keys,
            state,
            remote,
        } => sync(target, space, into, trusted_keys, state, remote).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn files(list: &[(&str, &str)]) -> Files {
        list.iter()
            .map(|(p, d)| ((*p).to_owned(), d.as_bytes().to_vec()))
            .collect::<Files>()
    }

    #[test]
    fn a_sync_writes_adds_changes_and_deletes_under_the_root() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "kept").unwrap();
        let first = files(&[
            ("facts/hosts/a.example.org.yaml", "a: 1\n"),
            ("facts/hosts/b.example.org.yaml", "b: 1\n"),
            ("facts/hosts/sub/c.example.org.yaml", "c: 1\n"),
        ]);
        let counts = sync_files(dir.path(), "facts/hosts/", &first).unwrap();
        assert_eq!((counts.added, counts.changed, counts.deleted), (3, 0, 0));

        let second = files(&[
            ("facts/hosts/a.example.org.yaml", "a: 2\n"),
            ("facts/hosts/b.example.org.yaml", "b: 1\n"),
        ]);
        let counts = sync_files(dir.path(), "facts/hosts/", &second).unwrap();
        assert_eq!((counts.added, counts.changed, counts.deleted), (0, 1, 1));
        assert!(!dir.path().join("facts/hosts/sub").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("facts/hosts/a.example.org.yaml")).unwrap(),
            "a: 2\n"
        );
        assert!(dir.path().join("README.md").exists());

        let outside = files(&[("other/x.yaml", "x")]);
        assert!(sync_files(dir.path(), "facts/hosts/", &outside).is_err());
        assert!(sync_files(dir.path(), "../", &second).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_work_tree_stops_the_sync_before_a_change() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(tree.join("facts/hosts")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim.txt"), "kept").unwrap();
        std::fs::write(tree.join("facts/hosts/a.example.org.yaml"), "a: 1\n").unwrap();
        let bundle = files(&[
            ("facts/hosts/a.example.org.yaml", "a: 2\n"),
            ("facts/hosts/evil/planted.yaml", "x"),
        ]);
        let unchanged = |tree: &Path| {
            assert_eq!(
                std::fs::read_to_string(outside.join("victim.txt")).unwrap(),
                "kept"
            );
            assert!(!outside.join("planted.yaml").exists());
            assert_eq!(
                std::fs::read_to_string(tree.join("facts/hosts/a.example.org.yaml")).unwrap(),
                "a: 1\n"
            );
        };

        // A link to a directory below the root.
        symlink(&outside, tree.join("facts/hosts/evil")).unwrap();
        let error = sync_files(&tree, "facts/hosts/", &bundle).unwrap_err();
        assert!(error.contains("evil is a symbolic link"), "{error}");
        unchanged(&tree);

        // A link to a file below the root, or at a temporary path.
        std::fs::remove_file(tree.join("facts/hosts/evil")).unwrap();
        symlink(
            outside.join("victim.txt"),
            tree.join("facts/hosts/.a.example.org.yaml.tmp"),
        )
        .unwrap();
        let error = sync_files(&tree, "facts/hosts/", &bundle).unwrap_err();
        assert!(error.contains("is a symbolic link"), "{error}");
        unchanged(&tree);
        std::fs::remove_file(tree.join("facts/hosts/.a.example.org.yaml.tmp")).unwrap();

        // A link as a part of the root.
        let linked = dir.path().join("linked");
        std::fs::create_dir_all(&linked).unwrap();
        symlink(tree.join("facts"), linked.join("facts")).unwrap();
        let error = sync_files(&linked, "facts/hosts/", &bundle).unwrap_err();
        assert!(error.contains("facts is a symbolic link"), "{error}");
        unchanged(&tree);

        // Without links the same bundle syncs.
        let counts = sync_files(&tree, "facts/hosts/", &bundle).unwrap();
        assert_eq!((counts.added, counts.changed, counts.deleted), (1, 1, 0));
    }

    #[test]
    fn the_trailers_name_the_snapshot_and_the_change_sets() {
        let manifest: bembel_core::dto::exports::Manifest = serde_json::from_value(json!({
            "format": 1, "kind": "git", "target": "cluster-facts", "instance": "dc1",
            "space": "cfg", "build": "build_01JF5B2X9Q8M2Q9W4X6Y1B0C3D", "generation": 4,
            "snapshot": {"cfg": 48230}, "key_id": "export-1", "bundle_sha256": "",
            "files": {}, "root": "facts/hosts/",
            "change_sets": ["cs_01JF5B2X9Q8M2Q9W4X6Y1B0C3E"]
        }))
        .unwrap();
        let target: TargetName = "cluster-facts".parse().unwrap();
        assert_eq!(
            trailers(&target, &manifest),
            [
                "Bembel-Export: cluster-facts",
                "Bembel-Snapshot: dc1/cfg/48230",
                "Bembel-Change-Set: cs_01JF5B2X9Q8M2Q9W4X6Y1B0C3E",
            ]
        );
    }
}
