//! The check and apply commands with their placeholders.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::{Each, Step};
use crate::verify::Files;

/// The most time that one command may take.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// A zone of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    pub view: String,
    pub zone: String,
    /// The path in the release.
    pub path: String,
}

/// The zones and view files of the files of a BIND release.
pub fn zones(files: &Files) -> (Vec<(String, String)>, Vec<Zone>) {
    let mut views = Vec::new();
    let mut zones = Vec::new();
    for path in files.keys() {
        let Some(rest) = path.strip_prefix("zones/") else {
            continue;
        };
        match rest.split_once('/') {
            None => {
                if let Some(view) = rest.strip_suffix(".conf") {
                    views.push((view.to_owned(), path.clone()));
                }
            }
            Some((view, file)) => {
                if let Some(zone) = file.strip_suffix(".zone") {
                    zones.push(Zone {
                        view: view.to_owned(),
                        zone: zone.to_owned(),
                        path: path.clone(),
                    });
                }
            }
        }
    }
    (views, zones)
}

/// The zones whose file differs from the file of the release before.
pub fn changed_zones(new: &Files, old: &Files) -> Vec<Zone> {
    zones(new)
        .1
        .into_iter()
        .filter(|z| old.get(&z.path) != new.get(&z.path))
        .collect()
}

/// What the placeholders name.
#[derive(Debug, Clone)]
pub struct StepContext {
    pub release: PathBuf,
    pub current: PathBuf,
    pub main: Option<PathBuf>,
    pub views: Vec<(String, String)>,
    pub zones: Vec<Zone>,
    pub changed: Vec<Zone>,
}

fn fill(word: &str, cx: &StepContext, view: &str, zone: &str, file: &Path) -> String {
    word.replace("{release}", &cx.release.display().to_string())
        .replace("{current}", &cx.current.display().to_string())
        .replace(
            "{main}",
            &cx.main
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        )
        .replace("{view}", view)
        .replace("{zone}", zone)
        .replace("{file}", &file.display().to_string())
}

async fn command(words: Vec<String>, dir: &Path) -> Result<(), String> {
    let (program, args) = words.split_first().ok_or("a step has no command")?;
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(COMMAND_TIMEOUT, command.output())
        .await
        .map_err(|_| format!("{} takes longer than {COMMAND_TIMEOUT:?}", words.join(" ")))?
        .map_err(|e| format!("{program}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let mut message = format!("{} fails with {}", words.join(" "), output.status);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let text: String = text.trim().chars().take(2000).collect();
    if !text.is_empty() {
        message.push_str(": ");
        message.push_str(&text);
    }
    Err(message)
}

/// Runs the steps in order. The first failure stops them.
pub async fn run(steps: &[Step], cx: &StepContext) -> Result<(), String> {
    for step in steps {
        let calls: Vec<(String, String, PathBuf)> = match step.each {
            Each::Once => vec![(String::new(), String::new(), cx.release.clone())],
            Each::View => cx
                .views
                .iter()
                .map(|(view, path)| (view.clone(), String::new(), cx.release.join(path)))
                .collect(),
            Each::Zone => cx
                .zones
                .iter()
                .map(|z| (z.view.clone(), z.zone.clone(), cx.release.join(&z.path)))
                .collect(),
            Each::ChangedZone => cx
                .changed
                .iter()
                .map(|z| (z.view.clone(), z.zone.clone(), cx.release.join(&z.path)))
                .collect(),
        };
        for (view, zone, file) in calls {
            let words = step
                .run
                .iter()
                .map(|w| fill(w, cx, &view, &zone, &file))
                .collect();
            command(words, &cx.release).await?;
        }
    }
    Ok(())
}
