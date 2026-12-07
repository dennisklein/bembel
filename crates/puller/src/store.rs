//! The releases on disk.
//!
//! ```text
//! <dir>/releases/<build>/...      the files of a release
//! <dir>/meta/<build>/manifest.json, manifest.json.sig
//! <dir>/current -> releases/<build>
//! <dir>/state.json
//! <dir>/.lock                     one pull or rollback at a time
//! ```

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::verify::{Files, MANIFEST, SIGNATURE, Verified, is_safe_path};

/// One installed release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub build: String,
    pub generation: i64,
}

/// A rollback holds its release until a build with a higher generation
/// than `until` comes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub build: String,
    pub until: i64,
}

/// What the puller keeps between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The releases on disk, oldest first.
    #[serde(default)]
    pub releases: Vec<Release>,
    #[serde(default)]
    pub current: Option<String>,
    /// The newest build that the puller installed: the `If-None-Match`.
    #[serde(default)]
    pub latest: Option<String>,
    /// The highest installed generation.
    #[serde(default)]
    pub generation: Option<i64>,
    #[serde(default)]
    pub held: Option<Held>,
}

/// The directory of the puller.
#[derive(Debug, Clone)]
pub struct Store {
    pub dir: PathBuf,
}

fn io(what: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", what.display())
}

/// Writes a file through a temporary file, `fsync` and `rename`. A link
/// at the path or at the temporary path is replaced, never followed.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = parent.join(format!(".{name}.tmp"));
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(&temp, e)),
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| io(&temp, e))?;
    file.write_all(data).map_err(|e| io(&temp, e))?;
    file.sync_all().map_err(|e| io(&temp, e))?;
    fs::rename(&temp, path).map_err(|e| io(path, e))?;
    sync_dir(parent)
}

fn sync_dir(dir: &Path) -> Result<(), String> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| io(dir, e))
}

/// The regular files under a directory, by relative path. A symbolic
/// link below the directory fails: the walk never leaves the directory.
pub fn read_tree(root: &Path) -> Result<Files, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Files) -> Result<(), String> {
        for entry in fs::read_dir(dir).map_err(|e| io(dir, e))? {
            let entry = entry.map_err(|e| io(dir, e))?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| io(&path, e))?;
            if kind.is_symlink() {
                return Err(format!("{} is a symbolic link", path.display()));
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_str()
                    .ok_or("a path is not UTF-8")?
                    .replace('\\', "/");
                out.insert(relative, fs::read(&path).map_err(|e| io(&path, e))?);
            }
        }
        Ok(())
    }
    let mut out = Files::new();
    walk(root, root, &mut out)?;
    Ok(out)
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.dir.join(".lock")
    }

    /// Opens the lock file. The caller locks it.
    pub fn open_lock(&self) -> Result<File, String> {
        fs::create_dir_all(&self.dir).map_err(|e| io(&self.dir, e))?;
        let path = self.lock_path();
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| io(&path, e))
    }

    pub fn current_link(&self) -> PathBuf {
        self.dir.join("current")
    }

    pub fn release_dir(&self, build: &str) -> PathBuf {
        self.dir.join("releases").join(build)
    }

    fn meta_dir(&self, build: &str) -> PathBuf {
        self.dir.join("meta").join(build)
    }

    pub fn state(&self) -> Result<State, String> {
        let path = self.state_path();
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| io(&path, e.into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(io(&path, e)),
        }
    }

    pub fn save(&self, state: &State) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
        write_atomic(&self.state_path(), &bytes)
    }

    /// Writes a release: each file through a temporary file, `fsync` and
    /// `rename`, then the directory under its final name.
    pub fn stage(&self, verified: &Verified) -> Result<PathBuf, String> {
        let build = verified.manifest.build.to_string();
        let releases = self.dir.join("releases");
        let temp = releases.join(format!(".{build}.new"));
        if temp.exists() {
            fs::remove_dir_all(&temp).map_err(|e| io(&temp, e))?;
        }
        for (path, data) in &verified.files {
            if !is_safe_path(path) {
                return Err(format!("the path {path} is not safe"));
            }
            write_atomic(&temp.join(path), data)?;
        }
        fs::create_dir_all(&temp).map_err(|e| io(&temp, e))?;
        let meta = self.meta_dir(&build);
        write_atomic(&meta.join(MANIFEST), &verified.manifest_bytes)?;
        write_atomic(&meta.join(SIGNATURE), &verified.signature)?;
        let target = self.release_dir(&build);
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| io(&target, e))?;
        }
        fs::rename(&temp, &target).map_err(|e| io(&target, e))?;
        sync_dir(&releases)?;
        Ok(target)
    }

    /// Removes a release and its manifest.
    pub fn remove(&self, build: &str) {
        let _ = fs::remove_dir_all(self.release_dir(build));
        let _ = fs::remove_dir_all(self.meta_dir(build));
    }

    /// The build that `current` names, when its release is on disk.
    pub fn current(&self) -> Option<String> {
        let target = fs::read_link(self.current_link()).ok()?;
        let build = target.file_name()?.to_str()?.to_owned();
        self.release_dir(&build).is_dir().then_some(build)
    }

    /// Points `current` to a release: a new link, then `rename` over the
    /// old one.
    pub fn swap(&self, build: &str) -> Result<(), String> {
        let link = self.current_link();
        let temp = self.dir.join(".current.new");
        let _ = fs::remove_file(&temp);
        let target = Path::new("releases").join(build);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &temp).map_err(|e| io(&temp, e))?;
        #[cfg(not(unix))]
        return Err("the puller needs symbolic links".into());
        fs::rename(&temp, &link).map_err(|e| io(&link, e))?;
        sync_dir(&self.dir)
    }

    /// The files of a release.
    pub fn files(&self, build: &str) -> Result<Files, String> {
        read_tree(&self.release_dir(build))
    }

    /// The stored manifest and signature of a release.
    pub fn meta(&self, build: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
        let dir = self.meta_dir(build);
        let manifest = fs::read(dir.join(MANIFEST)).map_err(|e| io(&dir, e))?;
        let signature = fs::read(dir.join(SIGNATURE)).map_err(|e| io(&dir, e))?;
        Ok((manifest, signature))
    }

    /// Keeps the newest `keep` releases and the current and held ones.
    pub fn prune(&self, state: &mut State, keep: usize) {
        let mut keep_set: Vec<String> = state
            .releases
            .iter()
            .rev()
            .take(keep)
            .map(|r| r.build.clone())
            .collect();
        keep_set.extend(state.current.clone());
        keep_set.extend(state.held.as_ref().map(|h| h.build.clone()));
        let (kept, gone): (Vec<Release>, Vec<Release>) = state
            .releases
            .drain(..)
            .partition(|r| keep_set.contains(&r.build));
        for release in gone {
            self.remove(&release.build);
        }
        state.releases = kept;
    }

    /// The releases on disk, by build: for a check of the state file.
    pub fn on_disk(&self) -> BTreeMap<String, PathBuf> {
        let dir = self.dir.join("releases");
        let mut out = BTreeMap::new();
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && !name.starts_with('.')
            {
                out.insert(name.to_owned(), path);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn write_atomic_replaces_links_and_never_follows_them() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "kept").unwrap();
        let tree = dir.path().join("tree");
        fs::create_dir(&tree).unwrap();
        std::os::unix::fs::symlink(&victim, tree.join(".a.yaml.tmp")).unwrap();
        std::os::unix::fs::symlink(&victim, tree.join("b.yaml")).unwrap();

        write_atomic(&tree.join("a.yaml"), b"a").unwrap();
        write_atomic(&tree.join("b.yaml"), b"b").unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "kept");
        assert_eq!(fs::read_to_string(tree.join("a.yaml")).unwrap(), "a");
        assert!(!tree.join("b.yaml").is_symlink());
        assert_eq!(fs::read_to_string(tree.join("b.yaml")).unwrap(), "b");
    }

    #[cfg(unix)]
    #[test]
    fn read_tree_refuses_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::write(tree.join("sub/a.yaml"), "a").unwrap();
        assert_eq!(read_tree(&tree).unwrap().len(), 1);
        std::os::unix::fs::symlink(dir.path(), tree.join("sub/out")).unwrap();
        let error = read_tree(&tree).unwrap_err();
        assert!(error.ends_with("sub/out is a symbolic link"), "{error}");
    }
}
