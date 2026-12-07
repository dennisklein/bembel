//! `bembel lint ansible`: the check of the variable namespace. See
//! `design/integrations#variable-namespace`.
//!
//! Bembel sets all `bembel_*` variables as host variables. A repository
//! that sets a `bembel_*` name itself hides or changes them. The check
//! fails for a static inventory, `host_vars/`, play `vars`, `vars_files`,
//! role `vars/`, block and task `vars`, `include_vars` files, `set_fact`
//! and `register`. It warns for `group_vars/` and role `defaults/`.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

use serde_yaml_ng::Value;

/// The prefix of the names that Bembel owns.
pub const PREFIX: &str = "bembel_";

/// How bad a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Warning,
    Error,
}

/// One `bembel_*` name that the repository sets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub path: PathBuf,
    /// The first line that names the variable; 0 when unknown.
    pub line: usize,
    pub level: Level,
    pub name: String,
    /// Where the name is set, for example `play vars`.
    pub place: &'static str,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = match self.level {
            Level::Warning => "warning",
            Level::Error => "error",
        };
        write!(
            f,
            "{}:{}: {level}: {} is set in {}; Bembel owns bembel_* names",
            self.path.display(),
            self.line,
            self.name,
            self.place
        )
    }
}

/// The result of a check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// Files that are no valid YAML.
    pub unreadable: Vec<(PathBuf, String)>,
}

impl Report {
    /// True when the check fails.
    pub fn fails(&self) -> bool {
        self.findings.iter().any(|f| f.level == Level::Error)
    }
}

const TASK_KEYWORDS: &[&str] = &["block", "rescue", "always"];
const SET_FACT: &[&str] = &[
    "set_fact",
    "ansible.builtin.set_fact",
    "ansible.legacy.set_fact",
];
const INCLUDE_VARS: &[&str] = &[
    "include_vars",
    "ansible.builtin.include_vars",
    "ansible.legacy.include_vars",
];

fn is_yaml(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e, "yml" | "yaml" | "json"))
}

fn names(value: &Value) -> Vec<String> {
    match value {
        Value::Mapping(map) => map
            .keys()
            .filter_map(Value::as_str)
            .filter(|k| k.starts_with(PREFIX))
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn get<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    value.as_mapping()?.get(key)
}

/// The kind of a file by its place in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    HostVars,
    GroupVars,
    RoleVars,
    RoleDefaults,
    Tasks,
    Inventory,
    Other,
}

fn classify(path: &Path) -> FileKind {
    let parts: Vec<&str> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    let has = |name: &str| parts.contains(&name);
    if has("host_vars") {
        return FileKind::HostVars;
    }
    if has("group_vars") {
        return FileKind::GroupVars;
    }
    if let Some(at) = parts.iter().position(|p| *p == "roles")
        && let Some(dir) = parts.get(at + 2)
    {
        return match *dir {
            "vars" => FileKind::RoleVars,
            "defaults" => FileKind::RoleDefaults,
            "tasks" | "handlers" => FileKind::Tasks,
            _ => FileKind::Other,
        };
    }
    if has("tasks") || has("handlers") {
        return FileKind::Tasks;
    }
    let file = parts.last().copied().unwrap_or_default();
    if has("inventory")
        || has("inventories")
        || file.starts_with("hosts")
        || file.starts_with("inventory")
    {
        return FileKind::Inventory;
    }
    FileKind::Other
}

struct Checker {
    report: Report,
    /// Files that a play or a task names as variable files.
    var_files: BTreeSet<PathBuf>,
}

impl Checker {
    fn add(&mut self, path: &Path, text: &str, name: String, level: Level, place: &'static str) {
        let line = text
            .lines()
            .position(|l| l.contains(&name))
            .map_or(0, |n| n + 1);
        self.report.findings.push(Finding {
            path: path.to_owned(),
            line,
            level,
            name,
            place,
        });
    }

    fn vars(&mut self, path: &Path, text: &str, value: &Value, level: Level, place: &'static str) {
        for name in names(value) {
            self.add(path, text, name, level, place);
        }
    }

    /// Checks a list of tasks, blocks included.
    fn tasks(&mut self, path: &Path, text: &str, tasks: &Value) {
        let Some(list) = tasks.as_sequence() else {
            return;
        };
        for task in list {
            if let Some(vars) = get(task, "vars") {
                let place = if TASK_KEYWORDS.iter().any(|k| get(task, k).is_some()) {
                    "block vars"
                } else {
                    "task vars"
                };
                self.vars(path, text, vars, Level::Error, place);
            }
            for key in SET_FACT {
                if let Some(facts) = get(task, key) {
                    self.vars(path, text, facts, Level::Error, "set_fact");
                }
            }
            if let Some(name) = get(task, "register").and_then(Value::as_str)
                && name.starts_with(PREFIX)
            {
                self.add(path, text, name.to_owned(), Level::Error, "register");
            }
            for key in INCLUDE_VARS {
                let file = match get(task, key) {
                    Some(Value::String(file)) => Some(file.clone()),
                    Some(args) => get(args, "file").and_then(Value::as_str).map(str::to_owned),
                    None => None,
                };
                if let Some(file) = file {
                    self.name_file(path, &file, &["vars"]);
                }
            }
            for key in TASK_KEYWORDS {
                if let Some(inner) = get(task, key) {
                    self.tasks(path, text, inner);
                }
            }
        }
    }

    /// Notes a variable file that a play or a task names, relative to the
    /// file or to one of the given directories beside it.
    fn name_file(&mut self, from: &Path, file: &str, dirs: &[&str]) {
        if file.contains("{{") {
            return;
        }
        let base = from.parent().unwrap_or(Path::new("."));
        let mut candidates = vec![base.join(file)];
        for dir in dirs {
            candidates.push(base.join("..").join(dir).join(file));
        }
        if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
            self.var_files.insert(found);
        }
    }

    fn playbook(&mut self, path: &Path, text: &str, plays: &[Value]) {
        for play in plays {
            if let Some(vars) = get(play, "vars") {
                self.vars(path, text, vars, Level::Error, "play vars");
            }
            if let Some(files) = get(play, "vars_files").and_then(Value::as_sequence) {
                for file in files {
                    let names: Vec<&str> = match file {
                        Value::String(s) => vec![s.as_str()],
                        Value::Sequence(options) => {
                            options.iter().filter_map(Value::as_str).collect()
                        }
                        _ => Vec::new(),
                    };
                    for name in names {
                        self.name_file(path, name, &[]);
                    }
                }
            }
            for key in ["pre_tasks", "tasks", "post_tasks", "handlers"] {
                if let Some(tasks) = get(play, key) {
                    self.tasks(path, text, tasks);
                }
            }
        }
    }

    /// A YAML inventory: hosts and groups with `vars` and `children`.
    fn inventory(&mut self, path: &Path, text: &str, group: &Value) {
        let Some(map) = group.as_mapping() else {
            return;
        };
        for (_, body) in map {
            if let Some(vars) = get(body, "vars") {
                self.vars(path, text, vars, Level::Error, "a static inventory");
            }
            if let Some(hosts) = get(body, "hosts").and_then(Value::as_mapping) {
                for host_vars in hosts.values() {
                    self.vars(path, text, host_vars, Level::Error, "a static inventory");
                }
            }
            if let Some(children) = get(body, "children") {
                self.inventory(path, text, children);
            }
        }
    }

    /// An INI inventory: `host key=value` lines and `[group:vars]`.
    fn ini_inventory(&mut self, path: &Path, text: &str) {
        let mut in_vars = false;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') {
                in_vars = line.ends_with(":vars]");
                continue;
            }
            let words: Vec<&str> = if in_vars {
                vec![line]
            } else {
                line.split_whitespace().skip(1).collect()
            };
            for word in words {
                let name = word.split('=').next().unwrap_or_default().trim();
                if name.starts_with(PREFIX) && word.contains('=') {
                    self.add(
                        path,
                        text,
                        name.to_owned(),
                        Level::Error,
                        "a static inventory",
                    );
                }
            }
        }
    }

    fn file(&mut self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let kind = classify(path);
        if !is_yaml(path) {
            if kind == FileKind::Inventory
                || matches!(kind, FileKind::HostVars | FileKind::GroupVars)
            {
                // `host_vars/<host>` and INI inventories have no extension.
                if let Ok(value) = serde_yaml_ng::from_str::<Value>(&text)
                    && value.is_mapping()
                    && kind != FileKind::Inventory
                {
                    self.vars_file(path, &text, &value, kind);
                } else if kind == FileKind::Inventory {
                    self.ini_inventory(path, &text);
                }
            }
            return;
        }
        let value: Value = match serde_yaml_ng::from_str(&text) {
            Ok(value) => value,
            Err(e) => {
                self.report
                    .unreadable
                    .push((path.to_owned(), e.to_string()));
                return;
            }
        };
        match kind {
            FileKind::HostVars
            | FileKind::GroupVars
            | FileKind::RoleVars
            | FileKind::RoleDefaults => {
                self.vars_file(path, &text, &value, kind);
            }
            FileKind::Tasks => self.tasks(path, &text, &value),
            FileKind::Inventory => self.inventory(path, &text, &value),
            FileKind::Other => match &value {
                Value::Sequence(plays)
                    if plays.iter().any(|p| {
                        get(p, "hosts").is_some() || get(p, "import_playbook").is_some()
                    }) =>
                {
                    self.playbook(path, &text, plays);
                }
                Value::Mapping(_) if get(&value, "all").is_some() => {
                    self.inventory(path, &text, &value);
                }
                _ => {}
            },
        }
    }

    fn vars_file(&mut self, path: &Path, text: &str, value: &Value, kind: FileKind) {
        let (level, place) = match kind {
            FileKind::HostVars => (Level::Error, "host_vars/"),
            FileKind::GroupVars => (Level::Warning, "group_vars/"),
            FileKind::RoleVars => (Level::Error, "role vars/"),
            _ => (Level::Warning, "role defaults/"),
        };
        self.vars(path, text, value, level, place);
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
    entries.sort();
    for path in entries {
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'));
        if hidden {
            continue;
        }
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Checks the files under each path.
pub fn check(paths: &[PathBuf]) -> Report {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            walk(path, &mut files);
        } else {
            files.push(path.clone());
        }
    }
    let mut checker = Checker {
        report: Report::default(),
        var_files: BTreeSet::new(),
    };
    for file in &files {
        checker.file(file);
    }
    let named: Vec<PathBuf> = std::mem::take(&mut checker.var_files).into_iter().collect();
    for path in named {
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(value) = serde_yaml_ng::from_str::<Value>(&text)
        {
            let place = if classify(&path) == FileKind::RoleVars {
                "role vars/"
            } else {
                "a vars file"
            };
            checker.vars(&path, &text, &value, Level::Error, place);
        }
    }
    let mut report = checker.report;
    report.findings.sort();
    report
        .findings
        .dedup_by(|a, b| a.path == b.path && a.name == b.name && a.level == b.level);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn found(report: &Report) -> Vec<(String, Level, String, &'static str)> {
        report
            .findings
            .iter()
            .map(|f| {
                let name = f.path.file_name().unwrap().to_string_lossy().into_owned();
                (name, f.level, f.name.clone(), f.place)
            })
            .collect()
    }

    #[test]
    fn each_place_of_the_namespace_rule() {
        let dir = tree(&[
            (
                "site.yml",
                "- hosts: all\n  vars:\n    bembel_role: x\n    ntp: y\n  vars_files: [vars/extra.yml]\n  tasks:\n    - name: a\n      set_fact:\n        bembel_state: x\n    - name: b\n      command: id\n      register: bembel_id\n    - block:\n        - include_vars: more.yml\n      vars:\n        bembel_site: x\n    - name: c\n      debug: {msg: hi}\n      vars:\n        bembel_rack: x\n",
            ),
            ("vars/extra.yml", "bembel_image: rocky\nother: 1\n"),
            ("more.yml", "bembel_groups: []\n"),
            (
                "host_vars/cn-017.example.org.yml",
                "bembel_primary_address: 192.0.2.17\n",
            ),
            ("group_vars/all.yml", "bembel_context: main\n"),
            ("roles/base/vars/main.yml", "bembel_services: []\n"),
            (
                "roles/base/defaults/main.yml",
                "bembel_site: site-a\nbase_ok: 1\n",
            ),
            (
                "roles/base/tasks/main.yml",
                "- ansible.builtin.set_fact:\n    bembel_x: 1\n",
            ),
            (
                "inventory/hosts.yml",
                "all:\n  hosts:\n    cn-017.example.org:\n      bembel_role: compute\n  children:\n    gpu:\n      vars:\n        bembel_groups: [gpu]\n",
            ),
            (
                "inventory/hosts",
                "[gpu]\ncn-017.example.org bembel_role=compute ansible_host=192.0.2.17\n[gpu:vars]\nbembel_state=active\n",
            ),
        ]);
        let report = check(&[dir.path().to_owned()]);
        assert!(report.fails());
        let found = found(&report);
        let has = |file: &str, name: &str, level: Level| {
            found
                .iter()
                .any(|(f, l, n, _)| f == file && n == name && *l == level)
        };
        assert!(has("site.yml", "bembel_role", Level::Error));
        assert!(has("site.yml", "bembel_state", Level::Error));
        assert!(has("site.yml", "bembel_id", Level::Error));
        assert!(has("site.yml", "bembel_site", Level::Error));
        assert!(has("site.yml", "bembel_rack", Level::Error));
        assert!(has("extra.yml", "bembel_image", Level::Error));
        assert!(has("more.yml", "bembel_groups", Level::Error));
        assert!(has(
            "cn-017.example.org.yml",
            "bembel_primary_address",
            Level::Error
        ));
        assert!(has("all.yml", "bembel_context", Level::Warning));
        assert!(has("main.yml", "bembel_services", Level::Error));
        assert!(has("main.yml", "bembel_site", Level::Warning));
        assert!(has("main.yml", "bembel_x", Level::Error));
        assert!(has("hosts.yml", "bembel_role", Level::Error));
        assert!(has("hosts.yml", "bembel_groups", Level::Error));
        assert!(has("hosts", "bembel_role", Level::Error));
        assert!(has("hosts", "bembel_state", Level::Error));
        assert!(
            !found
                .iter()
                .any(|(_, _, n, _)| n == "ntp" || n == "base_ok")
        );
        let line = report
            .findings
            .iter()
            .find(|f| f.name == "bembel_rack")
            .unwrap()
            .line;
        assert_eq!(line, 20);
    }

    #[test]
    fn warnings_alone_pass() {
        let dir = tree(&[("group_vars/all.yml", "bembel_context: main\n")]);
        let report = check(&[dir.path().to_owned()]);
        assert!(!report.fails());
        assert_eq!(report.findings.len(), 1);
        assert!(
            report.findings[0]
                .to_string()
                .contains("warning: bembel_context")
        );
    }

    #[test]
    fn a_clean_tree_passes() {
        let dir = tree(&[(
            "site.yml",
            "- hosts: all\n  tasks:\n    - debug: {msg: \"{{ bembel_role }}\"}\n",
        )]);
        let report = check(&[dir.path().to_owned()]);
        assert!(report.findings.is_empty());
    }
}
