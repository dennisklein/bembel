//! `bembel login`. See `design/access#login`.
//!
//! The server runs the device grant with the provider. The CLI shows the
//! code, polls the server, and keeps the CLI session in `session.json` of
//! its configuration directory, file mode `0600`. The CLI sends the session
//! as the cookie `bembel_session`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bembel_core::Problem;
use bembel_core::dto::access::{CliSession, DeviceError, DevicePoll, DeviceStart};
use bembel_server::auth::standard::SESSION_COOKIE;
use serde::{Deserialize, Serialize};

use super::Failure;

/// The file of the CLI session in the configuration directory.
pub const SESSION_FILE: &str = "session.json";

/// The wait for one answer of the server.
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, clap::Args)]
pub struct LoginArgs {
    /// The base URL of the server.
    #[arg(long, env = "BEMBEL_URL")]
    pub url: Option<String>,
}

/// A CLI session with the server that gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    pub url: String,
    #[serde(flatten)]
    pub session: CliSession,
}

impl Stored {
    /// The value of the `Cookie` header for calls with this session.
    pub fn cookie(&self) -> String {
        format!("{SESSION_COOKIE}={}", self.session.session)
    }
}

/// The configuration directory of the CLI: `BEMBEL_CONFIG_DIR`, else
/// `$XDG_CONFIG_HOME/bembel`, else `$HOME/.config/bembel`.
pub fn config_dir(var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|v| !v.is_empty());
    if let Some(dir) = set("BEMBEL_CONFIG_DIR") {
        return Some(dir.into());
    }
    if let Some(dir) = set("XDG_CONFIG_HOME") {
        return Some(Path::new(&dir).join("bembel"));
    }
    set("HOME").map(|home| Path::new(&home).join(".config").join("bembel"))
}

/// Reads the stored session. A missing or bad file gives `None`.
pub fn load(dir: &Path) -> Option<Stored> {
    let text = std::fs::read(dir.join(SESSION_FILE)).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Writes the session to `session.json` with file mode `0600`. The
/// directory gets mode `0700` when the call makes it.
pub fn save(dir: &Path, stored: &Stored) -> Result<PathBuf, Failure> {
    let fail = |e: std::io::Error| Failure::from(format!("{}: {e}", dir.display()));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(fail)?;
    let path = dir.join(SESSION_FILE);
    let temp = dir.join(format!(".{SESSION_FILE}.new"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp).map_err(fail)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(fail)?;
    }
    let text = serde_json::to_vec_pretty(stored).map_err(|e| e.to_string())?;
    file.write_all(&text).map_err(fail)?;
    file.sync_all().map_err(fail)?;
    std::fs::rename(&temp, &path).map_err(fail)?;
    Ok(path)
}

/// The failure of an answer that is not a success.
async fn refusal(response: reqwest::Response) -> Failure {
    let status = response.status();
    match response.json::<Problem>().await {
        Ok(problem) => Failure::from(&problem),
        Err(_) => Failure::from(format!("the server answered {status}")),
    }
}

fn unreachable(error: reqwest::Error) -> Failure {
    Failure::from(format!("the server is not reachable: {error}"))
}

/// Runs the device grant through the server and returns the new CLI
/// session. The code and the address go to `out`.
pub async fn login(
    client: &reqwest::Client,
    url: &str,
    out: &mut dyn Write,
) -> Result<CliSession, Failure> {
    let base = url.trim_end_matches('/');
    let response = client
        .post(format!("{base}/auth/login/device"))
        .send()
        .await
        .map_err(unreachable)?;
    if !response.status().is_success() {
        return Err(refusal(response).await);
    }
    let start: DeviceStart = response.json().await.map_err(unreachable)?;
    let shown = match &start.verification_uri_complete {
        Some(complete) => format!(
            "Open {complete}\nor open {} and enter the code {}",
            start.verification_uri, start.user_code
        ),
        None => format!(
            "Open {} and enter the code {}",
            start.verification_uri, start.user_code
        ),
    };
    writeln!(out, "{shown}").map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(start.expires_in);
    let mut interval = start.interval.max(1);
    let poll = DevicePoll {
        device_code: start.device_code,
    };
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if Instant::now() >= deadline {
            return Err("the code expired; run `bembel login` again"
                .to_owned()
                .into());
        }
        let response = client
            .post(format!("{base}/auth/login/device/token"))
            .json(&poll)
            .send()
            .await
            .map_err(unreachable)?;
        let status = response.status();
        if status.is_success() {
            return response.json().await.map_err(unreachable);
        }
        if status != reqwest::StatusCode::BAD_REQUEST {
            return Err(refusal(response).await);
        }
        let error: DeviceError = response.json().await.map_err(unreachable)?;
        match error.error.as_str() {
            "authorization_pending" => {}
            "slow_down" => interval += 5,
            "access_denied" => return Err("the login was refused".to_owned().into()),
            "expired_token" => {
                return Err("the code expired; run `bembel login` again"
                    .to_owned()
                    .into());
            }
            other => {
                let detail = error.error_description.unwrap_or_default();
                return Err(format!("the login failed: {other} {detail}")
                    .trim_end()
                    .to_owned()
                    .into());
            }
        }
    }
}

/// Ends a session on the server. Errors do not count: the session ends
/// itself later.
async fn logout(client: &reqwest::Client, stored: &Stored) {
    let base = stored.url.trim_end_matches('/');
    let _ = client
        .post(format!("{base}/auth/logout"))
        .header(reqwest::header::COOKIE, stored.cookie())
        .send()
        .await;
}

/// Logs in, stores the session and ends the old session of the same
/// server.
pub async fn login_and_save(
    client: &reqwest::Client,
    url: &str,
    dir: &Path,
    out: &mut dyn Write,
) -> Result<(Stored, PathBuf), Failure> {
    let parsed = url::Url::parse(url).map_err(|e| Failure::usage(format!("--url: {e}")))?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(Failure::usage("--url must use https or http"));
    }
    let old = load(dir);
    let session = login(client, url, out).await?;
    let stored = Stored {
        url: url.trim_end_matches('/').to_owned(),
        session,
    };
    let path = save(dir, &stored)?;
    if let Some(old) = old
        && old.url == stored.url
        && old.session.session != stored.session.session
    {
        logout(client, &old).await;
    }
    Ok((stored, path))
}

pub async fn run(args: LoginArgs) -> Result<(), Failure> {
    let url = args
        .url
        .ok_or_else(|| Failure::usage("set --url or BEMBEL_URL"))?;
    let dir = config_dir(|name| std::env::var(name).ok())
        .ok_or_else(|| Failure::usage("no configuration directory: set BEMBEL_CONFIG_DIR"))?;
    let client = reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let mut err = std::io::stderr();
    let (stored, path) = login_and_save(&client, &url, &dir, &mut err).await?;
    eprintln!(
        "logged in as {} ({}); the session is in {}",
        stored.session.handle,
        stored.session.subject,
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_configuration_directory() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(
            config_dir(env(&[("BEMBEL_CONFIG_DIR", "/a"), ("HOME", "/h")])),
            Some(PathBuf::from("/a"))
        );
        assert_eq!(
            config_dir(env(&[("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/bembel"))
        );
        assert_eq!(
            config_dir(env(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.config/bembel"))
        );
        assert_eq!(config_dir(env(&[])), None);
    }

    /// A server with canned answers: the device start, one pending poll, a
    /// session, and a logout. It keeps the request lines and cookies.
    async fn canned_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            let mut polls = 0;
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut data = Vec::new();
                let mut buf = [0u8; 4096];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&buf[..n]);
                }
                let text = String::from_utf8_lossy(&data).into_owned();
                let line = text.lines().next().unwrap_or_default().to_owned();
                let cookie = text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                    .map(|l| l[7..].trim().to_owned());
                log.lock()
                    .unwrap()
                    .push(format!("{line} {}", cookie.unwrap_or_default()));
                let (status, body) = if line.starts_with("POST /auth/login/device/token") {
                    polls += 1;
                    if polls == 1 {
                        (
                            "400 Bad Request",
                            r#"{"error":"authorization_pending"}"#.to_owned(),
                        )
                    } else {
                        (
                            "200 OK",
                            r#"{"session":"s1","csrf":"c1","subject":"person:01JF5D2K8M7N6P5Q4R3S2T1V0W","handle":"alice","idle_end":"2026-12-07T10:00:00Z","total_end":"2026-12-08T02:00:00Z"}"#.to_owned(),
                        )
                    }
                } else if line.starts_with("POST /auth/login/device") {
                    (
                        "200 OK",
                        r#"{"device_code":"dc","user_code":"BMBL-0001","verification_uri":"https://id.example.org/device","expires_in":60,"interval":1}"#.to_owned(),
                    )
                } else {
                    ("200 OK", r#"{"end_session_url":null}"#.to_owned())
                };
                let answer = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        (url, seen)
    }

    #[tokio::test]
    async fn login_polls_and_stores_the_session() {
        let (url, seen) = canned_server().await;
        let dir = tempfile::tempdir().unwrap();
        let old = Stored {
            url: url.clone(),
            session: CliSession {
                session: "s0".into(),
                csrf: "c0".into(),
                subject: "person:01JF5D2K8M7N6P5Q4R3S2T1V0W".parse().unwrap(),
                handle: "alice".into(),
                idle_end: bembel_core::Timestamp::now(),
                total_end: bembel_core::Timestamp::now(),
            },
        };
        save(dir.path(), &old).unwrap();

        let client = reqwest::Client::new();
        let mut out = Vec::new();
        let (stored, path) = login_and_save(&client, &format!("{url}/"), dir.path(), &mut out)
            .await
            .unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert!(shown.contains("https://id.example.org/device"), "{shown}");
        assert!(shown.contains("BMBL-0001"), "{shown}");
        assert_eq!(stored.session.session, "s1");
        assert_eq!(stored.url, url);
        assert_eq!(load(dir.path()), Some(stored.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 4, "{seen:?}");
        assert!(seen[3].starts_with("POST /auth/logout"), "{seen:?}");
        assert!(seen[3].ends_with("bembel_session=s0"), "{seen:?}");
        assert_eq!(stored.cookie(), "bembel_session=s1");

        let bad = login_and_save(&client, "ftp://example.org", dir.path(), &mut Vec::new()).await;
        assert_eq!(bad.unwrap_err().code, 2);
    }
}
