//! `bembel <group> <verb>`: one call of an operation of the registry.
//! See `design/contract#cli`.
//!
//! The flags give the flat input of the operation (see
//! `bembel_contract::cli`). `--json` or `--file` give the full body; flags
//! go over it. The answer goes to stdout as a table, JSON or YAML; a problem
//! sets the exit code.

use std::io::{IsTerminal, Write};

use bembel_contract::openapi::input::{Input, Location, Upload};
use bembel_contract::{Header, Idempotency, Operation, Registry, cli};
use bembel_core::Problem;
use clap::ArgMatches;
use serde_json::Value;

use super::Failure;
use super::login::{self, Stored};

/// The operation that `<group> <verb>` names, when the registry has it.
pub fn operation_of<'a>(
    registry: &'a Registry,
    group: &str,
    matches: &ArgMatches,
) -> Option<&'a Operation> {
    let verb = matches.subcommand_name()?;
    registry.get(&format!("{group}.{verb}"))
}

/// The output form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Table,
    Json,
    Yaml,
}

/// Calls the operation on the server of `BEMBEL_URL` and prints the answer.
pub async fn run(
    _registry: &Registry,
    operation: &Operation,
    matches: &ArgMatches,
) -> Result<(), Failure> {
    let verb = matches
        .subcommand_matches(operation.verb())
        .ok_or_else(|| Failure::usage("no verb"))?;
    let url = verb.get_one::<String>(cli::URL).filter(|u| !u.is_empty());
    let token = verb.get_one::<String>(cli::TOKEN).filter(|t| !t.is_empty());
    let stored =
        login::config_dir(|name| std::env::var(name).ok()).and_then(|dir| login::load(&dir));
    let (url, credential) = target(
        url.map(String::as_str),
        token.map(String::as_str),
        stored.as_ref(),
    )?;
    let output = match verb.get_one::<String>(cli::OUTPUT).map(String::as_str) {
        Some("table") => Output::Table,
        Some("yaml") => Output::Yaml,
        Some(_) => Output::Json,
        None if std::io::stdout().is_terminal() => Output::Table,
        None => Output::Json,
    };
    let call = prepare(operation, verb)?;
    let answer = send(&url, credential.as_ref(), operation, call).await?;
    print(&answer, output)
}

/// What a call sends to say who acts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// `--token` or `BEMBEL_TOKEN`: a bearer token.
    Token(String),
    /// The session of `bembel login`: the value of the `Cookie` header.
    Session(String),
}

/// The server and the credential of a call. Without `--url` the server of
/// the stored session counts. A token goes over the session; the session
/// goes only to its own server.
pub fn target(
    url: Option<&str>,
    token: Option<&str>,
    stored: Option<&Stored>,
) -> Result<(String, Option<Credential>), Failure> {
    let url = url
        .or(stored.map(|s| s.url.as_str()))
        .ok_or_else(|| Failure::usage("no server URL: use --url, BEMBEL_URL or bembel login"))?;
    let same = |other: &str| other.trim_end_matches('/') == url.trim_end_matches('/');
    let credential = match token {
        Some(token) => Some(Credential::Token(token.to_owned())),
        None => stored
            .filter(|s| same(&s.url))
            .map(|s| Credential::Session(s.cookie())),
    };
    Ok((url.to_owned(), credential))
}

/// A call that is ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub request: bembel_contract::openapi::input::Request,
    /// The bytes of a file body.
    pub upload: Option<(Upload, String, Vec<u8>)>,
}

/// The request of a call from its flags, `--json` and `--file`.
pub fn prepare(operation: &Operation, verb: &ArgMatches) -> Result<Prepared, Failure> {
    let input = Input::of(operation);
    let mut args = cli::arguments(operation, verb).map_err(Failure::usage)?;
    if operation.idempotency == Idempotency::Required
        && operation.headers.contains(&Header::IdempotencyKey)
        && !args.contains_key("idempotency_key")
    {
        // The call works without a key; a retry needs the same key.
        let key = format!("cli-{}", uuid::Uuid::new_v4().simple());
        args.insert("idempotency_key".into(), key.into());
    }
    // Only entries with a body have `--json` and `--file`.
    let flag = |id: &str| verb.try_get_one::<String>(id).ok().flatten();
    let file = flag(cli::FILE);
    let upload = match (input.upload, file) {
        (Some(kind), Some(path)) => {
            let bytes = std::fs::read(path).map_err(|e| Failure::usage(format!("{path}: {e}")))?;
            let name = std::path::Path::new(path)
                .file_name()
                .map_or("upload".to_owned(), |n| n.to_string_lossy().into_owned());
            Some((kind, name, bytes))
        }
        (Some(_), None) => return Err(Failure::usage("the operation needs --file")),
        (None, _) => None,
    };
    let base: Option<Value> = match (input.upload, flag(cli::JSON), file) {
        (Some(_), _, _) => None,
        (None, Some(text), _) => {
            Some(serde_json::from_str(text).map_err(|e| Failure::usage(format!("--json: {e}")))?)
        }
        (None, None, Some(path)) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| Failure::usage(format!("{path}: {e}")))?;
            Some(serde_json::from_str(&text).map_err(|e| Failure::usage(format!("{path}: {e}")))?)
        }
        (None, None, None) => None,
    };
    let whole = input
        .fields
        .iter()
        .any(|f| f.location == Location::WholeBody);
    if let (true, Some(base)) = (whole, &base) {
        args.insert("body".into(), base.clone());
    }
    let mut request = input.split(operation, &args).map_err(Failure::usage)?;
    if let (false, Some(base)) = (whole, base) {
        let Value::Object(mut body) = base else {
            return Err(Failure::usage(
                "the body of --json or --file must be an object",
            ));
        };
        if let Some(Value::Object(flags)) = request.body.take() {
            body.extend(flags);
        }
        request.body = Some(Value::Object(body));
    }
    Ok(Prepared { request, upload })
}

/// The answer of a call: the media type and the body.
#[derive(Debug, Clone, PartialEq)]
pub struct Received {
    pub media: String,
    pub body: Vec<u8>,
}

/// Sends a call. A problem from the server, or no answer, is a failure.
pub async fn send(
    url: &str,
    credential: Option<&Credential>,
    operation: &Operation,
    call: Prepared,
) -> Result<Received, Failure> {
    let base = url.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .user_agent(concat!("bembel-cli/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| Failure::from(e.to_string()))?;
    let method = reqwest::Method::from_bytes(operation.method.as_str().as_bytes())
        .map_err(|e| Failure::from(e.to_string()))?;
    let mut target = url::Url::parse(&format!("{base}/v1{}", call.request.path))
        .map_err(|e| Failure::usage(format!("{base}: {e}")))?;
    if !call.request.query.is_empty() {
        target
            .query_pairs_mut()
            .extend_pairs(call.request.query.iter());
    }
    let mut request = client
        .request(method, target)
        .header("bembel-origin", "cli");
    request = match credential {
        Some(Credential::Token(token)) => request.bearer_auth(token),
        Some(Credential::Session(cookie)) => request.header("cookie", cookie),
        None => request,
    };
    for (header, value) in &call.request.headers {
        request = request.header(header.as_str(), value);
    }
    request = match (call.upload, call.request.body) {
        (Some((Upload::Stream(media), _, bytes)), _) => {
            request.header("content-type", media).body(bytes)
        }
        (Some((Upload::Multipart, name, bytes)), _) => {
            let boundary = format!("bembel-{}", uuid::Uuid::new_v4().simple());
            request
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(multipart(&boundary, &name, &bytes))
        }
        (None, Some(body)) => request.json(&body),
        (None, None) => request,
    };
    let response = request
        .send()
        .await
        .map_err(|e| Failure::from(format!("{base}: {e}")))?;
    let status = response.status();
    let media = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let body = response
        .bytes()
        .await
        .map_err(|e| Failure::from(e.to_string()))?
        .to_vec();
    if status.is_success() || status.as_u16() == 304 {
        return Ok(Received { media, body });
    }
    match serde_json::from_slice::<Problem>(&body) {
        Ok(problem) => Err(Failure::from(&problem)),
        Err(_) => Err(Failure::from(format!("the server answers {status}"))),
    }
}

/// A `multipart/form-data` body with one file part named `file`.
fn multipart(boundary: &str, name: &str, bytes: &[u8]) -> Vec<u8> {
    let name = name.replace(['"', '\r', '\n'], "_");
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// Prints an answer in the output form. A body that is no JSON goes to
/// stdout as it is.
pub fn print(answer: &Received, output: Output) -> Result<(), Failure> {
    let mut stdout = std::io::stdout().lock();
    let write = |stdout: &mut std::io::StdoutLock, bytes: &[u8]| {
        stdout
            .write_all(bytes)
            .map_err(|e| Failure::from(e.to_string()))
    };
    if answer.body.is_empty() {
        return Ok(());
    }
    if !answer.media.starts_with("application/json") {
        return write(&mut stdout, &answer.body);
    }
    let value: Value =
        serde_json::from_slice(&answer.body).map_err(|e| Failure::from(e.to_string()))?;
    write(&mut stdout, render(&value, output).as_bytes())
}

/// The text of a JSON answer in an output form.
pub fn render(value: &Value, output: Output) -> String {
    match output {
        Output::Json => {
            let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
            text.push('\n');
            text
        }
        Output::Yaml => bembel_core::yaml::to_string(value).unwrap_or_default(),
        Output::Table => table(value),
    }
}

/// A table: one row for each item of a list, or one row for each member
/// of an object.
fn table(value: &Value) -> String {
    let (rows, next) = match value {
        Value::Object(map) if map.get("items").is_some_and(Value::is_array) => (
            map["items"].as_array().cloned().unwrap_or_default(),
            map.get("next_page_token")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ),
        Value::Array(items) => (items.clone(), None),
        Value::Object(map) => {
            let rows: Vec<Vec<String>> =
                map.iter().map(|(k, v)| vec![k.clone(), cell(v)]).collect();
            return columns(&["FIELD".to_owned(), "VALUE".to_owned()], &rows);
        }
        other => return format!("{}\n", cell(other)),
    };
    let mut names: Vec<String> = Vec::new();
    for row in &rows {
        if let Value::Object(map) = row {
            for (name, value) in map {
                if !value.is_object() && !value.is_array() && !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
    }
    if names.is_empty() {
        names.push("VALUE".to_owned());
    }
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|row| match row {
            Value::Object(map) => names
                .iter()
                .map(|n| map.get(n).map(cell).unwrap_or_default())
                .collect(),
            other => vec![cell(other)],
        })
        .collect();
    let header: Vec<String> = names.iter().map(|n| n.to_uppercase()).collect();
    let mut text = columns(&header, &cells);
    if let Some(token) = next {
        text.push_str(&format!("next_page_token: {token}\n"));
    }
    text
}

fn cell(value: &Value) -> String {
    let text = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let text = text.replace(['\n', '\t'], " ");
    if text.chars().count() > 60 {
        let cut: String = text.chars().take(59).collect();
        format!("{cut}…")
    } else {
        text
    }
}

fn columns(header: &[String], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, c) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(c.chars().count());
            }
        }
    }
    let line = |cells: &[String]| {
        let parts: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c:<width$}", width = widths.get(i).copied().unwrap_or(0)))
            .collect();
        format!("{}\n", parts.join("  ").trim_end())
    };
    let mut text = line(header);
    for row in rows {
        text.push_str(&line(row));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn matches(registry: &Registry, args: &[&str]) -> ArgMatches {
        let command =
            clap::Command::new("bembel").subcommands(bembel_contract::cli::commands(registry));
        let matches = command.try_get_matches_from(args).expect("matches");
        let (_, group) = matches.subcommand().expect("group");
        group.clone()
    }

    #[test]
    fn a_call_uses_the_token_or_the_stored_session() {
        let stored = Stored {
            url: "https://bembel.example.org".into(),
            session: bembel_core::dto::access::CliSession {
                session: "s1".into(),
                csrf: "c1".into(),
                subject: "person:01JF5D2K8M7N6P5Q4R3S2T1V0W".parse().unwrap(),
                handle: "alice".into(),
                idle_end: bembel_core::Timestamp::now(),
                total_end: bembel_core::Timestamp::now(),
            },
        };
        let session = Some(Credential::Session("bembel_session=s1".into()));
        let own = "https://bembel.example.org";
        // No URL: the server of the session.
        assert_eq!(
            target(None, None, Some(&stored)).unwrap(),
            (own.to_owned(), session.clone())
        );
        assert_eq!(
            target(Some("https://bembel.example.org/"), None, Some(&stored)).unwrap(),
            ("https://bembel.example.org/".to_owned(), session)
        );
        // A token goes over the session.
        assert_eq!(
            target(Some(own), Some("bmb_pat_1"), Some(&stored))
                .unwrap()
                .1,
            Some(Credential::Token("bmb_pat_1".into()))
        );
        // Another server never gets the session.
        assert_eq!(
            target(Some("https://other.example.org"), None, Some(&stored))
                .unwrap()
                .1,
            None
        );
        assert_eq!(target(None, None, None).unwrap_err().code, 2);
    }

    #[test]
    fn flags_go_over_the_json_body() {
        let registry = Registry::standard();
        let op = registry.get("commands.submit").expect("entry");
        let group = matches(
            &registry,
            &[
                "bembel",
                "commands",
                "submit",
                "--space",
                "cfg",
                "--branch",
                "main",
                "--json",
                r#"{"commands": [{"op": "record.create"}], "dry_run": false}"#,
                "--dry-run",
            ],
        );
        let verb = group.subcommand_matches("submit").expect("verb");
        let call = prepare(op, verb).expect("prepared");
        assert_eq!(call.request.path, "/spaces/cfg/branches/main/commands");
        assert_eq!(
            call.request.body,
            Some(json!({"commands": [{"op": "record.create"}], "dry_run": true}))
        );
        assert!(call.upload.is_none());
    }

    #[test]
    fn a_required_key_is_made() {
        let op = Operation {
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            ..*Registry::standard().get("commands.submit").expect("entry")
        };
        let registry = Registry::of(vec![op]);
        let group = matches(
            &registry,
            &[
                "bembel", "commands", "submit", "--space", "cfg", "--branch", "main",
            ],
        );
        let verb = group.subcommand_matches("submit").expect("verb");
        let call = prepare(&op, verb).expect("prepared");
        let (header, key) = &call.request.headers[0];
        assert_eq!(*header, Header::IdempotencyKey);
        assert!(key.starts_with("cli-") && key.len() >= 8);
    }

    #[test]
    fn tables() {
        let page = json!({"items": [{"id": "a", "n": 1, "x": {"deep": true}}, {"id": "bb", "m": null}],
                          "next_page_token": "t1"});
        assert_eq!(
            render(&page, Output::Table),
            "ID  N  M\na   1\nbb\nnext_page_token: t1\n"
        );
        let object = json!({"id": "op_1", "state": "done"});
        assert_eq!(
            render(&object, Output::Table),
            "FIELD  VALUE\nid     op_1\nstate  done\n"
        );
        assert_eq!(render(&json!({"a": 1}), Output::Yaml), "a: 1\n");
        assert_eq!(render(&json!({"a": 1}), Output::Json), "{\n  \"a\": 1\n}\n");
    }

    #[test]
    fn a_multipart_body() {
        let body = multipart("b1", "file\"1.yaml", b"x: 1");
        let text = String::from_utf8(body).expect("text");
        assert!(text.starts_with(
            "--b1\r\nContent-Disposition: form-data; name=\"file\"; filename=\"file_1.yaml\""
        ));
        assert!(text.ends_with("x: 1\r\n--b1--\r\n"));
    }
}
