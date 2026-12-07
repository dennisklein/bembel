//! The git export: the file set of a target. See `design/integrations#gitops-export`.
//!
//! - The target owns all files under `root` and no file outside it.
//! - A file holds one record of the query result: its plain fields under
//!   `values` and the computed columns of `fields` under `fields`. Keys are
//!   sorted; line ends are LF.
//! - A record that fails the gate keeps its last file.
//! - Only a retired record, or a record that leaves the query, loses its
//!   file. More than `max_deletes` deletes stop the build.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::Values;
use bembel_core::dto::exports::{BuildError, GitFormat, HeldBack, TargetDeclaration};
use bembel_core::id::{ThingId, WordName};
use serde_json::{Map, Value};

use crate::bundle::{Files, is_safe_path};

/// The code of a build that would delete too many files.
pub const TOO_MANY_DELETES: &str = "export.too-many-deletes";
/// The code of a bad path.
pub const BAD_PATH: &str = "export.path";

/// One record of the query result at the snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct GitRow {
    pub thing: ThingId,
    pub kind: WordName,
    pub state: Option<String>,
    pub values: Values,
    /// The computed columns of `fields`, by their spec.
    pub columns: BTreeMap<String, Value>,
    /// Why the record fails the gate. `None`: it passes.
    pub held: Option<String>,
}

/// The file set of one build.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileSet {
    pub files: Files,
    /// The thing of each file, by path.
    pub paths: BTreeMap<String, String>,
    pub held_back: Vec<HeldBack>,
}

fn error(code: &str, message: impl Into<String>) -> BuildError {
    BuildError {
        code: code.into(),
        message: message.into(),
    }
}

/// Checks the git members of a declaration. The message names the member.
pub fn check_declaration(declaration: &TargetDeclaration) -> Result<(), (String, String)> {
    let fail = |member: &str, message: &str| Err((member.to_owned(), message.to_owned()));
    let Some(query) = &declaration.query else {
        return fail("query", "a git target needs a query");
    };
    match query.split_once('@') {
        Some((name, revision))
            if !name.is_empty() && revision.parse::<u32>().is_ok_and(|r| r > 0) => {}
        _ => return fail("query", "the query must be pinned: name@revision"),
    }
    let Some(root) = &declaration.root else {
        return fail("root", "a git target needs a root");
    };
    if !root.ends_with('/') || !is_safe_path(root.trim_end_matches('/')) {
        return fail("root", "the root is a relative directory that ends with /");
    }
    let Some(path) = &declaration.path else {
        return fail("path", "a git target needs a path");
    };
    if !path.contains('{') || placeholders(path).is_err() {
        return fail(
            "path",
            "the path names a field in braces, for example {host.fqdn}",
        );
    }
    if !is_safe_path(&path.replace(['{', '}'], "")) {
        return fail("path", "the path is relative and has no .. part");
    }
    Ok(())
}

/// The `{alias.field}` names of a path template.
fn placeholders(template: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let end = rest[start..].find('}').ok_or("an open brace in the path")?;
        let inner = &rest[start + 1..start + end];
        let (alias, field) = inner
            .split_once('.')
            .filter(|(a, f)| !a.is_empty() && !f.is_empty())
            .ok_or_else(|| format!("{{{inner}}} is not alias.field"))?;
        out.push((alias.to_owned(), field.to_owned()));
        rest = &rest[start + end + 1..];
    }
    if rest.contains('}') {
        return Err("a close brace without an open brace".into());
    }
    Ok(out)
}

/// The path of a record below the root. A placeholder names a plain
/// field, or a computed column of the same spec.
fn path_of(template: &str, row: &GitRow) -> Result<String, String> {
    let mut out = template.to_owned();
    for (alias, field) in placeholders(template)? {
        let value = row
            .values
            .iter()
            .find(|(path, _)| path.word.alias() == alias && path.field == field)
            .map(|(_, value)| value)
            .or_else(|| row.columns.get(&format!("{alias}.{field}")))
            .ok_or_else(|| format!("the record {} has no value {alias}.{field}", row.thing))?;
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return Err(format!("the value {alias}.{field} is not text or a number")),
        };
        if text.is_empty() {
            return Err(format!(
                "the value {alias}.{field} of {} is empty",
                row.thing
            ));
        }
        out = out.replace(&format!("{{{alias}.{field}}}"), &text);
    }
    Ok(out)
}

/// A JSON value with the keys of each object in order.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let ordered: BTreeMap<&String, Value> =
                map.iter().map(|(k, v)| (k, sorted(v))).collect();
            Value::Object(ordered.into_iter().map(|(k, v)| (k.clone(), v)).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// The file content of one record.
pub fn content(row: &GitRow, format: GitFormat) -> Result<Vec<u8>, String> {
    let mut values = Map::new();
    for (path, value) in &row.values {
        values.insert(path.to_string(), value.clone());
    }
    let mut doc = Map::new();
    doc.insert("id".into(), row.thing.to_string().into());
    doc.insert("kind".into(), row.kind.to_string().into());
    if let Some(state) = &row.state {
        doc.insert("state".into(), state.clone().into());
    }
    doc.insert("values".into(), Value::Object(values));
    if !row.columns.is_empty() {
        let columns = row.columns.clone().into_iter().collect();
        doc.insert("fields".into(), Value::Object(columns));
    }
    let doc = sorted(&Value::Object(doc));
    let mut text = match format {
        GitFormat::Json => serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?,
        GitFormat::Yaml => bembel_core::yaml::to_string(&doc).map_err(|e| e.to_string())?,
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text.into_bytes())
}

/// What the build before left.
#[derive(Debug, Clone, Copy)]
pub struct Previous<'a> {
    pub files: &'a Files,
    /// The thing of each file, by path.
    pub paths: &'a BTreeMap<String, String>,
}

/// Renders the file set of a git target from the query result.
pub fn render(
    declaration: &TargetDeclaration,
    rows: &[GitRow],
    previous: Previous<'_>,
) -> Result<FileSet, BuildError> {
    check_declaration(declaration)
        .map_err(|(member, message)| error(BAD_PATH, format!("{member}: {message}")))?;
    let root = declaration.root.as_deref().unwrap_or_default();
    let template = declaration.path.as_deref().unwrap_or_default();
    let format = declaration.format();
    let old_path: BTreeMap<&str, &str> = previous
        .paths
        .iter()
        .map(|(path, thing)| (thing.as_str(), path.as_str()))
        .collect();

    let mut set = FileSet::default();
    let mut present = BTreeSet::new();
    for row in rows {
        let thing = row.thing.to_string();
        present.insert(thing.clone());
        let (path, data) = match &row.held {
            Some(reason) => {
                set.held_back.push(HeldBack {
                    thing: thing.clone(),
                    reason: reason.clone(),
                });
                let kept = old_path
                    .get(thing.as_str())
                    .and_then(|path| Some((*path, previous.files.get(*path)?)));
                match kept {
                    Some((path, data)) => (path.to_owned(), data.clone()),
                    None => continue,
                }
            }
            None => {
                let relative = path_of(template, row).map_err(|e| error(BAD_PATH, e))?;
                let path = format!("{root}{relative}");
                if !is_safe_path(&path) {
                    return Err(error(BAD_PATH, format!("the path {path} is not safe")));
                }
                let data = content(row, format).map_err(|e| error(BAD_PATH, e))?;
                (path, data)
            }
        };
        if let Some(other) = set.paths.insert(path.clone(), thing.clone()) {
            return Err(error(
                BAD_PATH,
                format!("the path {path} is the path of {other} and of {thing}"),
            ));
        }
        set.files.insert(path, data);
    }
    let deletes = previous
        .paths
        .values()
        .filter(|thing| !present.contains(*thing))
        .count();
    if deletes > declaration.max_deletes() as usize {
        return Err(error(
            TOO_MANY_DELETES,
            format!(
                "the build deletes {deletes} files; the limit is {}",
                declaration.max_deletes()
            ),
        ));
    }
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::dto::exports::TargetKind;
    use serde_json::json;

    fn declaration() -> TargetDeclaration {
        bembel_core::yaml::from_str(
            r#"
kind: git
query: cluster-hosts@7
root: facts/hosts/
path: "{host.fqdn}.yaml"
max_deletes: 1
"#,
        )
        .unwrap()
    }

    fn row(n: u8, fqdn: &str) -> GitRow {
        let ulid = format!("01JF3Z7T5K8M2Q9W4X6Y1B0C3{}", (b'A' + n) as char);
        GitRow {
            thing: format!("dc1/cfg:host/{ulid}").parse().unwrap(),
            kind: "config/host".parse().unwrap(),
            state: Some("active".into()),
            values: Values::from([
                ("config/host.fqdn".parse().unwrap(), json!(fqdn)),
                ("config/host.role".parse().unwrap(), json!("compute")),
                (
                    "config/host.labels".parse().unwrap(),
                    json!({"zeta": 1, "alpha": [2, {"b": 1, "a": 0}]}),
                ),
            ]),
            columns: BTreeMap::new(),
            held: None,
        }
    }

    fn first() -> FileSet {
        let empty = (Files::new(), BTreeMap::new());
        render(
            &declaration(),
            &[row(0, "cn-017.example.org"), row(1, "cn-018.example.org")],
            Previous {
                files: &empty.0,
                paths: &empty.1,
            },
        )
        .unwrap()
    }

    #[test]
    fn files_of_the_query_result() {
        let set = first();
        assert_eq!(
            set.files.keys().collect::<Vec<_>>(),
            [
                "facts/hosts/cn-017.example.org.yaml",
                "facts/hosts/cn-018.example.org.yaml"
            ]
        );
        let text = String::from_utf8(set.files["facts/hosts/cn-017.example.org.yaml"].clone());
        insta::assert_snapshot!(text.unwrap());
        let mut json = declaration();
        json.format = Some(GitFormat::Json);
        let empty = (Files::new(), BTreeMap::new());
        let set = render(
            &json,
            &[row(0, "cn-017.example.org")],
            Previous {
                files: &empty.0,
                paths: &empty.1,
            },
        )
        .unwrap();
        let text = String::from_utf8(set.files.values().next().unwrap().clone()).unwrap();
        assert!(text.ends_with("}\n") && !text.contains('\r'));
        let a = text.find("\"alpha\"").unwrap();
        assert!(a < text.find("\"zeta\"").unwrap());
    }

    #[test]
    fn computed_columns_go_to_fields() {
        let mut host = row(0, "cn-017.example.org");
        host.values.clear();
        host.columns = BTreeMap::from([
            ("host.fqdn".to_owned(), json!("cn-017.example.org")),
            ("ref(self, 'host.rack').rack.name".to_owned(), json!("R07")),
        ]);
        let text = String::from_utf8(content(&host, GitFormat::Json).unwrap()).unwrap();
        let doc: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["values"], json!({}));
        assert_eq!(doc["fields"]["ref(self, 'host.rack').rack.name"], "R07");
        // A placeholder reads a column of the same spec.
        assert_eq!(
            path_of("{host.fqdn}.yaml", &host).unwrap(),
            "cn-017.example.org.yaml"
        );
        // A row without columns has no member `fields`.
        let plain = String::from_utf8(content(&row(0, "a"), GitFormat::Json).unwrap()).unwrap();
        assert!(!plain.contains("\"fields\""));
    }

    #[test]
    fn a_held_record_keeps_its_last_file() {
        let before = first();
        let mut held = row(0, "renamed.example.org");
        held.held = Some("misses config/host.os-image".into());
        let set = render(
            &declaration(),
            &[held, row(1, "cn-018.example.org")],
            Previous {
                files: &before.files,
                paths: &before.paths,
            },
        )
        .unwrap();
        assert_eq!(set.files, before.files);
        assert_eq!(set.held_back.len(), 1);
        // A new record that fails the gate gets no file.
        let mut new = row(2, "cn-019.example.org");
        new.held = Some("gap".into());
        let set = render(
            &declaration(),
            &[
                row(0, "cn-017.example.org"),
                row(1, "cn-018.example.org"),
                new,
            ],
            Previous {
                files: &before.files,
                paths: &before.paths,
            },
        )
        .unwrap();
        assert_eq!(set.files.len(), 2);
    }

    #[test]
    fn deletes_are_limited() {
        let before = first();
        let one_left = render(
            &declaration(),
            &[row(0, "cn-017.example.org")],
            Previous {
                files: &before.files,
                paths: &before.paths,
            },
        )
        .unwrap();
        assert_eq!(one_left.files.len(), 1);
        let none_left = render(
            &declaration(),
            &[],
            Previous {
                files: &before.files,
                paths: &before.paths,
            },
        )
        .unwrap_err();
        assert_eq!(none_left.code, TOO_MANY_DELETES);
        // A new path of the same record is no delete.
        let moved = render(
            &declaration(),
            &[row(0, "a.example.org"), row(1, "b.example.org")],
            Previous {
                files: &before.files,
                paths: &before.paths,
            },
        );
        assert!(moved.is_ok());
    }

    #[test]
    fn bad_paths_fail_the_build() {
        let empty = (Files::new(), BTreeMap::new());
        let previous = Previous {
            files: &empty.0,
            paths: &empty.1,
        };
        let two = render(
            &declaration(),
            &[row(0, "same.example.org"), row(1, "same.example.org")],
            previous,
        );
        assert_eq!(two.unwrap_err().code, BAD_PATH);
        let up = render(&declaration(), &[row(0, "../../etc")], previous);
        assert_eq!(up.unwrap_err().code, BAD_PATH);
        let mut no_value = row(0, "x");
        no_value.values.clear();
        assert!(render(&declaration(), &[no_value], previous).is_err());
    }

    #[test]
    fn declaration_checks() {
        let check = |yaml: &str| {
            let d: TargetDeclaration = bembel_core::yaml::from_str(yaml).unwrap();
            assert_eq!(d.kind, TargetKind::Git);
            check_declaration(&d).map_err(|(member, _)| member)
        };
        let base = "kind: git\nroot: facts/\npath: '{host.fqdn}.yaml'\n";
        assert_eq!(check(&format!("{base}query: q@1\n")), Ok(()));
        assert_eq!(check(&format!("{base}query: q\n")), Err("query".into()));
        assert_eq!(check(&format!("{base}query: q@0\n")), Err("query".into()));
        let bad_root = "kind: git\nquery: q@1\nroot: /facts/\npath: '{h.f}'\n";
        assert_eq!(check(bad_root), Err("root".into()));
        let bad_path = "kind: git\nquery: q@1\nroot: f/\npath: '../{h.f}'\n";
        assert_eq!(check(bad_path), Err("path".into()));
        let no_field = "kind: git\nquery: q@1\nroot: f/\npath: 'x.yaml'\n";
        assert_eq!(check(no_field), Err("path".into()));
    }
}
