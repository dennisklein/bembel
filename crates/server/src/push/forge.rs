//! Merge requests on GitHub and GitLab. The pusher keeps one branch
//! `bembel/<target>` and one open merge request per target. Each push
//! makes one commit on the base branch with the files of the build under
//! `root`: adds, changes and deletes. Files outside `root` stay.

use std::collections::BTreeMap;
use std::time::Duration;

use bembel_core::dto::exports::{PushSettings, PushTo};
use bembel_outbound::{Limits, Outbound, Request, Response, Secret};
use http::Method;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use url::Url;

/// The time limit of one call.
const TIMEOUT: Duration = Duration::from_secs(30);
/// The largest answer: a recursive tree of a big repository.
const MAX_ANSWER: usize = 16 * 1024 * 1024;
/// The most pages of a GitLab tree listing, at 100 entries each.
const MAX_PAGES: u32 = 200;

/// The forge of one target.
pub struct Forge<'a> {
    pub client: &'a Outbound,
    pub push: &'a PushSettings,
    pub token: Secret,
    pub hosts: &'a [String],
}

/// What a push left on the forge.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pushed {
    /// The merge request: its number and its web URL. `None`: the base
    /// branch already holds the files.
    pub number: Option<u64>,
    pub url: Option<String>,
    /// The head commit of the branch.
    pub head: Option<String>,
}

/// The state of a merge request.
#[derive(Debug, Clone, PartialEq)]
pub enum MergeState {
    Open,
    Merged(String),
    Closed,
}

/// The Git blob id of a file.
pub fn blob_sha(data: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", data.len()).as_bytes());
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// One change of a commit.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Write {
        path: String,
        text: String,
        new: bool,
    },
    Delete {
        path: String,
    },
}

/// The changes that make the files under `root` of the base equal to the
/// build. `base` holds the blob id of each file of the base under `root`.
pub fn changes(
    root: &str,
    files: &BTreeMap<String, Vec<u8>>,
    base: &BTreeMap<String, String>,
) -> Result<Vec<Change>, String> {
    let mut out = Vec::new();
    for (path, data) in files.iter().filter(|(p, _)| p.starts_with(root)) {
        if base.get(path).is_some_and(|sha| *sha == blob_sha(data)) {
            continue;
        }
        let text =
            String::from_utf8(data.clone()).map_err(|_| format!("the file {path} is not UTF-8"))?;
        out.push(Change::Write {
            path: path.clone(),
            text,
            new: !base.contains_key(path),
        });
    }
    for path in base.keys().filter(|p| !files.contains_key(*p)) {
        out.push(Change::Delete { path: path.clone() });
    }
    Ok(out)
}

fn field<'v>(value: &'v Value, pointer: &str) -> Result<&'v Value, String> {
    value
        .pointer(pointer)
        .ok_or_else(|| format!("the forge answer has no {pointer}"))
}

fn text(value: &Value, pointer: &str) -> Result<String, String> {
    field(value, pointer)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("the forge answer has no text at {pointer}"))
}

/// Encodes one path segment, for example a GitLab project path.
fn segment(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

impl Forge<'_> {
    fn branch(&self, target: &str) -> String {
        format!("bembel/{target}")
    }

    fn url(&self, rest: &str) -> Result<Url, String> {
        let base = self.push.url.trim_end_matches('/');
        Url::parse(&format!("{base}/{rest}")).map_err(|e| format!("the forge URL: {e}"))
    }

    async fn call(
        &self,
        method: Method,
        rest: &str,
        body: Option<Value>,
    ) -> Result<Response, String> {
        let mut request = Request::new(method, self.url(rest)?);
        request = match self.push.to {
            PushTo::Github => request
                .header("authorization", &format!("Bearer {}", self.token.expose()))
                .header("accept", "application/vnd.github+json")
                .header("x-github-api-version", "2022-11-28"),
            _ => request.header("private-token", self.token.expose()),
        };
        if let Some(body) = body {
            request = request.json(serde_json::to_vec(&body).map_err(|e| e.to_string())?);
        }
        let limits = Limits::new("forge", TIMEOUT, MAX_ANSWER).hosts(self.hosts);
        self.client
            .send(request, limits)
            .await
            .map_err(|e| e.to_string())
    }

    async fn json(&self, method: Method, rest: &str, body: Option<Value>) -> Result<Value, String> {
        let what = format!("{method} {}", rest.split('?').next().unwrap_or(rest));
        let answer = self.call(method, rest, body).await?;
        if !answer.is_success() {
            return Err(format!("{what}: the forge answers {}", answer.status));
        }
        serde_json::from_slice(&answer.body).map_err(|e| format!("{what}: {e}"))
    }

    fn project(&self) -> String {
        segment(self.push.repository.as_deref().unwrap_or_default())
    }

    fn repo(&self) -> &str {
        self.push.repository.as_deref().unwrap_or_default()
    }

    /// Writes the files of a build under `root` and opens or updates the
    /// merge request.
    pub async fn push(
        &self,
        target: &str,
        root: &str,
        files: &BTreeMap<String, Vec<u8>>,
        title: &str,
        message: &str,
    ) -> Result<Pushed, String> {
        match self.push.to {
            PushTo::Github => self.push_github(target, root, files, title, message).await,
            _ => self.push_gitlab(target, root, files, title, message).await,
        }
    }

    async fn push_github(
        &self,
        target: &str,
        root: &str,
        files: &BTreeMap<String, Vec<u8>>,
        title: &str,
        message: &str,
    ) -> Result<Pushed, String> {
        let repo = self.repo();
        let base = self.push.branch();
        let reference = self
            .json(
                Method::GET,
                &format!("repos/{repo}/git/ref/heads/{base}"),
                None,
            )
            .await?;
        let base_sha = text(&reference, "/object/sha")?;
        let commit = self
            .json(
                Method::GET,
                &format!("repos/{repo}/git/commits/{base_sha}"),
                None,
            )
            .await?;
        let tree_sha = text(&commit, "/tree/sha")?;
        let tree = self
            .json(
                Method::GET,
                &format!("repos/{repo}/git/trees/{tree_sha}?recursive=1"),
                None,
            )
            .await?;
        if tree["truncated"] == true {
            return Err("the tree of the base branch is too large to list".into());
        }
        let mut known = BTreeMap::new();
        for entry in field(&tree, "/tree")?.as_array().into_iter().flatten() {
            if entry["type"] == "blob"
                && let (Some(path), Some(sha)) = (entry["path"].as_str(), entry["sha"].as_str())
                && path.starts_with(root)
            {
                known.insert(path.to_owned(), sha.to_owned());
            }
        }
        let changes = changes(root, files, &known)?;
        let branch = self.branch(target);
        let open = self.open_github(&branch).await?;
        if changes.is_empty() {
            return Ok(Pushed {
                head: Some(base_sha),
                ..open.unwrap_or_default()
            });
        }
        let entries: Vec<Value> = changes
            .iter()
            .map(|change| match change {
                Change::Write { path, text, .. } => {
                    json!({"path": path, "mode": "100644", "type": "blob", "content": text})
                }
                Change::Delete { path } => {
                    json!({"path": path, "mode": "100644", "type": "blob", "sha": null})
                }
            })
            .collect();
        let new_tree = self
            .json(
                Method::POST,
                &format!("repos/{repo}/git/trees"),
                Some(json!({"base_tree": tree_sha, "tree": entries})),
            )
            .await?;
        let new_commit = self
            .json(
                Method::POST,
                &format!("repos/{repo}/git/commits"),
                Some(json!({"message": message, "tree": text(&new_tree, "/sha")?, "parents": [base_sha]})),
            )
            .await?;
        let head = text(&new_commit, "/sha")?;
        let moved = self
            .call(
                Method::PATCH,
                &format!("repos/{repo}/git/refs/heads/{branch}"),
                Some(json!({"sha": head, "force": true})),
            )
            .await?;
        if !moved.is_success() {
            self.json(
                Method::POST,
                &format!("repos/{repo}/git/refs"),
                Some(json!({"ref": format!("refs/heads/{branch}"), "sha": head})),
            )
            .await?;
        }
        let pull = match open {
            Some(pull) => pull,
            None => {
                let made = self
                    .json(
                        Method::POST,
                        &format!("repos/{repo}/pulls"),
                        Some(
                            json!({"title": title, "head": branch, "base": base, "body": message}),
                        ),
                    )
                    .await?;
                Pushed {
                    number: field(&made, "/number")?.as_u64(),
                    url: Some(text(&made, "/html_url")?),
                    head: None,
                }
            }
        };
        Ok(Pushed {
            head: Some(head),
            ..pull
        })
    }

    async fn open_github(&self, branch: &str) -> Result<Option<Pushed>, String> {
        let repo = self.repo();
        let owner = repo.split('/').next().unwrap_or_default();
        let list = self
            .json(
                Method::GET,
                &format!(
                    "repos/{repo}/pulls?state=open&head={}&base={}",
                    segment(&format!("{owner}:{branch}")),
                    segment(self.push.branch())
                ),
                None,
            )
            .await?;
        Ok(list.as_array().and_then(|l| l.first()).map(|pull| Pushed {
            number: pull["number"].as_u64(),
            url: pull["html_url"].as_str().map(str::to_owned),
            head: None,
        }))
    }

    async fn push_gitlab(
        &self,
        target: &str,
        root: &str,
        files: &BTreeMap<String, Vec<u8>>,
        title: &str,
        message: &str,
    ) -> Result<Pushed, String> {
        let project = self.project();
        let base = self.push.branch();
        let mut known = BTreeMap::new();
        for page in 1..=MAX_PAGES {
            let list = self
                .json(
                    Method::GET,
                    &format!(
                        "projects/{project}/repository/tree?path={}&recursive=true&ref={}&per_page=100&page={page}",
                        segment(root.trim_end_matches('/')),
                        segment(base)
                    ),
                    None,
                )
                .await
                .or_else(|e| if e.ends_with("404") { Ok(json!([])) } else { Err(e) })?;
            let entries = list.as_array().cloned().unwrap_or_default();
            for entry in &entries {
                if entry["type"] == "blob"
                    && let (Some(path), Some(sha)) = (entry["path"].as_str(), entry["id"].as_str())
                {
                    known.insert(path.to_owned(), sha.to_owned());
                }
            }
            if entries.len() < 100 {
                break;
            }
            if page == MAX_PAGES {
                return Err("the root of the base branch has too many files to list".into());
            }
        }
        let changes = changes(root, files, &known)?;
        let branch = self.branch(target);
        let open = self.open_gitlab(&branch).await?;
        if changes.is_empty() {
            return Ok(open.unwrap_or_default());
        }
        let actions: Vec<Value> = changes
            .iter()
            .map(|change| match change {
                Change::Write { path, text, new } => json!({
                    "action": if *new { "create" } else { "update" },
                    "file_path": path, "content": text,
                }),
                Change::Delete { path } => json!({"action": "delete", "file_path": path}),
            })
            .collect();
        let commit = self
            .json(
                Method::POST,
                &format!("projects/{project}/repository/commits"),
                Some(json!({
                    "branch": branch, "start_branch": base, "force": true,
                    "commit_message": message, "actions": actions,
                })),
            )
            .await?;
        let head = text(&commit, "/id")?;
        let request = match open {
            Some(request) => request,
            None => {
                let made = self
                    .json(
                        Method::POST,
                        &format!("projects/{project}/merge_requests"),
                        Some(json!({
                            "source_branch": branch, "target_branch": base, "title": title,
                            "description": message, "remove_source_branch": true,
                        })),
                    )
                    .await?;
                Pushed {
                    number: field(&made, "/iid")?.as_u64(),
                    url: Some(text(&made, "/web_url")?),
                    head: None,
                }
            }
        };
        Ok(Pushed {
            head: Some(head),
            ..request
        })
    }

    async fn open_gitlab(&self, branch: &str) -> Result<Option<Pushed>, String> {
        let list = self
            .json(
                Method::GET,
                &format!(
                    "projects/{}/merge_requests?state=opened&source_branch={}&target_branch={}",
                    self.project(),
                    segment(branch),
                    segment(self.push.branch())
                ),
                None,
            )
            .await?;
        Ok(list
            .as_array()
            .and_then(|l| l.first())
            .map(|request| Pushed {
                number: request["iid"].as_u64(),
                url: request["web_url"].as_str().map(str::to_owned),
                head: None,
            }))
    }

    /// The state of a merge request, with the commit on the base branch
    /// after a merge.
    pub async fn merge_state(&self, number: u64) -> Result<MergeState, String> {
        match self.push.to {
            PushTo::Github => {
                let pull = self
                    .json(
                        Method::GET,
                        &format!("repos/{}/pulls/{number}", self.repo()),
                        None,
                    )
                    .await?;
                if pull["merged"] == true {
                    return Ok(MergeState::Merged(text(&pull, "/merge_commit_sha")?));
                }
                Ok(if pull["state"] == "closed" {
                    MergeState::Closed
                } else {
                    MergeState::Open
                })
            }
            _ => {
                let request = self
                    .json(
                        Method::GET,
                        &format!("projects/{}/merge_requests/{number}", self.project()),
                        None,
                    )
                    .await?;
                match request["state"].as_str() {
                    Some("merged") => {
                        let sha = ["/merge_commit_sha", "/squash_commit_sha", "/sha"]
                            .iter()
                            .find_map(|p| request.pointer(p)?.as_str().map(str::to_owned))
                            .ok_or("the merged merge request names no commit")?;
                        Ok(MergeState::Merged(sha))
                    }
                    Some("closed") => Ok(MergeState::Closed),
                    _ => Ok(MergeState::Open),
                }
            }
        }
    }

    /// True when `revision` holds the commit `merged`: the same commit or a
    /// later one on its line.
    pub async fn holds(&self, revision: &str, merged: &str) -> Result<bool, String> {
        if revision.eq_ignore_ascii_case(merged) || merged.starts_with(revision) {
            return Ok(true);
        }
        match self.push.to {
            PushTo::Github => {
                let compare = self
                    .json(
                        Method::GET,
                        &format!("repos/{}/compare/{merged}...{revision}", self.repo()),
                        None,
                    )
                    .await?;
                Ok(matches!(
                    compare["status"].as_str(),
                    Some("ahead" | "identical")
                ))
            }
            _ => {
                let compare = self
                    .json(
                        Method::GET,
                        &format!(
                            "projects/{}/repository/compare?from={revision}&to={merged}&straight=true",
                            self.project()
                        ),
                        None,
                    )
                    .await?;
                Ok(compare["commits"].as_array().is_some_and(Vec::is_empty))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_ids_are_those_of_git() {
        // `printf 'hello\n' | git hash-object --stdin`
        assert_eq!(
            blob_sha(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    #[test]
    fn changes_keep_files_outside_the_root() {
        let files = BTreeMap::from([
            ("facts/a.yaml".to_owned(), b"a: 1\n".to_vec()),
            ("facts/b.yaml".to_owned(), b"b: 2\n".to_vec()),
        ]);
        let base = BTreeMap::from([
            ("facts/a.yaml".to_owned(), blob_sha(b"a: 1\n")),
            ("facts/c.yaml".to_owned(), blob_sha(b"c: 3\n")),
        ]);
        let got = changes("facts/", &files, &base).unwrap();
        assert_eq!(
            got,
            vec![
                Change::Write {
                    path: "facts/b.yaml".into(),
                    text: "b: 2\n".into(),
                    new: true
                },
                Change::Delete {
                    path: "facts/c.yaml".into()
                },
            ]
        );
    }

    #[test]
    fn project_paths_are_one_segment() {
        assert_eq!(segment("infra/cluster-state"), "infra%2Fcluster-state");
    }
}
