//! The check and apply commands with their placeholders.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::config::{Each, Step};
use crate::verify::Files;

/// The most time that one command may take.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// The first word of a step that sends a Kea control command.
pub const KEA: &str = "{kea}";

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
    /// The Kea control socket of the `{kea}` steps.
    pub kea_socket: PathBuf,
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

/// Sends a control command to Kea and checks its answer. Kea answers
/// with one JSON map, or through the control agent with a list of maps.
/// Each map must have `result` 0.
async fn kea(socket: &Path, words: &[String]) -> Result<(), String> {
    let [name] = words else {
        return Err(format!(
            "{KEA} takes one control command, for example {KEA} config-reload"
        ));
    };
    let call = async {
        let mut stream = tokio::net::UnixStream::connect(socket)
            .await
            .map_err(|e| format!("the Kea socket {}: {e}", socket.display()))?;
        let request = serde_json::json!({ "command": name }).to_string();
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| format!("the Kea socket {}: {e}", socket.display()))?;
        // Kea closes the connection after the answer. Stop at the end of
        // the first complete JSON value too.
        let mut answer = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let read = stream
                .read(&mut buffer)
                .await
                .map_err(|e| format!("the Kea socket {}: {e}", socket.display()))?;
            if read == 0 {
                break;
            }
            answer.extend_from_slice(&buffer[..read]);
            if serde_json::from_slice::<Value>(&answer).is_ok() {
                break;
            }
        }
        Ok::<_, String>(answer)
    };
    let answer = tokio::time::timeout(COMMAND_TIMEOUT, call)
        .await
        .map_err(|_| format!("Kea takes longer than {COMMAND_TIMEOUT:?} for {name}"))??;
    let answer: Value = serde_json::from_slice(&answer)
        .map_err(|e| format!("Kea answers {name} with no JSON: {e}"))?;
    let answers: Vec<&Value> = match &answer {
        Value::Array(list) => list.iter().collect(),
        one => vec![one],
    };
    if answers.is_empty() {
        return Err(format!("Kea answers {name} with an empty list"));
    }
    for one in answers {
        let result = one.get("result").and_then(Value::as_i64);
        if result != Some(0) {
            let text = one.get("text").and_then(Value::as_str).unwrap_or_default();
            let text: String = text.chars().take(2000).collect();
            let result = result.map_or_else(|| "none".to_owned(), |r| r.to_string());
            return Err(format!("Kea answers {name} with result {result}: {text}"));
        }
    }
    Ok(())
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
            let words: Vec<String> = step
                .run
                .iter()
                .map(|w| fill(w, cx, &view, &zone, &file))
                .collect();
            match words.split_first() {
                Some((first, rest)) if first == KEA => kea(&cx.kea_socket, rest).await?,
                _ => command(words, &cx.release).await?,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake Kea: it reads one command and sends the answer.
    async fn fake_kea(socket: &Path, answer: &'static str) -> tokio::task::JoinHandle<String> {
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while serde_json::from_slice::<Value>(&request).is_err() {
                let read = stream.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..read]);
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        })
    }

    fn context(dir: &Path) -> StepContext {
        StepContext {
            release: dir.to_owned(),
            current: dir.join("current"),
            main: None,
            kea_socket: dir.join("kea.sock"),
            views: Vec::new(),
            zones: Vec::new(),
            changed: Vec::new(),
        }
    }

    fn reload() -> Vec<Step> {
        vec![Step {
            run: vec![KEA.into(), "config-reload".into()],
            each: Each::Once,
        }]
    }

    #[tokio::test]
    async fn a_kea_step_passes_when_kea_answers_result_0() {
        let dir = tempfile::tempdir().unwrap();
        let cx = context(dir.path());
        let kea = fake_kea(
            &cx.kea_socket,
            r#"{ "result": 0, "text": "Configuration successful." }"#,
        )
        .await;
        run(&reload(), &cx).await.unwrap();
        let request: Value = serde_json::from_str(&kea.await.unwrap()).unwrap();
        assert_eq!(request, serde_json::json!({"command": "config-reload"}));
    }

    #[tokio::test]
    async fn a_kea_step_fails_when_kea_refuses_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let cx = context(dir.path());
        // The answer of kea-dhcp4 2.4 to a subnet with a bad option.
        let _kea = fake_kea(
            &cx.kea_socket,
            r#"{ "result": 1, "text": "Config reload failed: subnet configuration failed" }"#,
        )
        .await;
        let error = run(&reload(), &cx).await.unwrap_err();
        assert_eq!(
            error,
            "Kea answers config-reload with result 1: Config reload failed: subnet configuration failed"
        );

        // The control agent answers with a list.
        let dir = tempfile::tempdir().unwrap();
        let cx = context(dir.path());
        let _kea = fake_kea(
            &cx.kea_socket,
            r#"[{ "result": 0 }, { "result": 1, "text": "no" }]"#,
        )
        .await;
        let error = run(&reload(), &cx).await.unwrap_err();
        assert!(error.contains("result 1: no"), "{error}");
    }

    #[tokio::test]
    async fn a_kea_step_fails_without_a_socket() {
        let dir = tempfile::tempdir().unwrap();
        let error = run(&reload(), &context(dir.path())).await.unwrap_err();
        assert!(error.starts_with("the Kea socket"), "{error}");
    }
}
