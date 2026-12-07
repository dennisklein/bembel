//! The scenario runner: steps over REST, CLI and MCP against a running
//! server. See `design/testing#contract-tests`.
//!
//! A scenario is a YAML file:
//!
//! ```yaml
//! name: a dry run changes nothing
//! vars: {space: cfg}
//! steps:
//!   - name: submit
//!     rest: {method: POST, path: "/v1/spaces/${space}/branches/main/commands",
//!            headers: {idempotency-key: key-00001}, body: {commands: [], dry_run: true}}
//!     expect: {status: 200, body: {events: []}}
//!     save: {head: /head}
//!   - cli: [records, get, --space, "${space}", --thing, "${thing}", -o, json]
//!     expect: {exit: 5}
//!   - mcp: {tool: records_get, arguments: {space: "${space}", thing: "${thing}"}}
//!     expect: {is_error: true, code: not-found}
//! ```
//!
//! `${name}` takes a variable. A string that is only `${name}` takes the
//! JSON value of the variable. `save` stores a value of the answer, by
//! JSON pointer, as a variable. `expect.body` matches a part of the answer:
//! each member of an expected object must match, arrays match item by
//! item, and the string `<any>` matches each value.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// One scenario file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    #[serde(default)]
    pub vars: BTreeMap<String, Value>,
    pub steps: Vec<Step>,
}

impl Scenario {
    pub fn from_yaml(text: &str) -> Result<Self, String> {
        bembel_core::yaml::from_str(text).map_err(|e| e.to_string())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_yaml(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// One step: one call and its expectation.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Step {
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub action: Action,
    #[serde(default)]
    pub expect: Expect,
    /// Variable name to JSON pointer into the answer.
    #[serde(default)]
    pub save: BTreeMap<String, String>,
}

/// The call of a step.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Rest(Rest),
    /// The arguments of `bembel`. The runner sets `BEMBEL_URL` and
    /// `BEMBEL_TOKEN`.
    Cli(Vec<String>),
    Mcp(Mcp),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rest {
    pub method: String,
    /// The path with `/v1`, and an optional query.
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mcp {
    /// A tool for `tools/call`.
    #[serde(default)]
    pub tool: Option<String>,
    /// Another method, for example `tools/list`.
    #[serde(default)]
    pub method: Option<String>,
    /// The tool arguments, or the parameters of the method.
    #[serde(default)]
    pub arguments: Map<String, Value>,
}

/// What a step expects. Empty members are not checked.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// The HTTP status of a REST step.
    pub status: Option<u16>,
    /// The exit code of a CLI step.
    pub exit: Option<i32>,
    /// `isError` of an MCP step.
    pub is_error: Option<bool>,
    /// The problem code of a refused call.
    pub code: Option<String>,
    /// A part of the JSON answer.
    pub body: Option<Value>,
    /// Headers of a REST answer.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// The answer of one step.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// The HTTP status, the exit code, or 1 for an MCP error.
    pub status: i32,
    pub headers: BTreeMap<String, String>,
    /// The JSON answer: the REST body, the CLI stdout, the MCP structured
    /// content. `null` when it is no JSON.
    pub body: Value,
    /// The text answer: the CLI stderr, or the raw body.
    pub text: String,
}

/// A step that does not meet its expectation.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub scenario: String,
    pub step: usize,
    pub name: String,
    pub message: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: step {} ({}): {}",
            self.scenario, self.step, self.name, self.message
        )
    }
}

impl std::error::Error for Failure {}

/// Runs scenarios against one server.
#[derive(Debug, Clone)]
pub struct Runner {
    base_url: String,
    token: Option<String>,
    cli: Option<PathBuf>,
    client: reqwest::Client,
}

impl Runner {
    /// A runner for the server at `base_url`, for example
    /// `http://127.0.0.1:8080`.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            token: None,
            cli: None,
            client: reqwest::Client::new(),
        }
    }

    /// The bearer token of all steps.
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// The `bembel` binary of CLI steps.
    pub fn cli(mut self, binary: impl Into<PathBuf>) -> Self {
        self.cli = Some(binary.into());
        self
    }

    /// Runs all steps in order. It stops at the first failed step and
    /// returns the answers of all steps otherwise.
    pub async fn run(&self, scenario: &Scenario) -> Result<Vec<Answer>, Failure> {
        let mut vars = scenario.vars.clone();
        let mut answers = Vec::new();
        for (index, step) in scenario.steps.iter().enumerate() {
            let fail = |message: String| Failure {
                scenario: scenario.name.clone(),
                step: index + 1,
                name: step.name.clone(),
                message,
            };
            let answer = self.step(&step.action, &vars, index).await.map_err(fail)?;
            check(&step.expect, &step.action, &answer).map_err(fail)?;
            for (name, pointer) in &step.save {
                let value = answer
                    .body
                    .pointer(pointer)
                    .cloned()
                    .ok_or_else(|| fail(format!("save {name}: no value at {pointer}")))?;
                vars.insert(name.clone(), value);
            }
            answers.push(answer);
        }
        Ok(answers)
    }

    async fn step(
        &self,
        action: &Action,
        vars: &BTreeMap<String, Value>,
        index: usize,
    ) -> Result<Answer, String> {
        match action {
            Action::Rest(rest) => self.rest(rest, vars).await,
            Action::Cli(args) => self.run_cli(args, vars).await,
            Action::Mcp(mcp) => self.mcp(mcp, vars, index).await,
        }
    }

    async fn rest(&self, rest: &Rest, vars: &BTreeMap<String, Value>) -> Result<Answer, String> {
        let method = reqwest::Method::from_bytes(rest.method.as_bytes())
            .map_err(|e| format!("method: {e}"))?;
        let url = format!("{}{}", self.base_url, text(&rest.path, vars));
        let mut request = self.client.request(method, url);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        for (name, value) in &rest.headers {
            request = request.header(name.as_str(), text(value, vars));
        }
        if let Some(body) = &rest.body {
            request = request.json(&substitute(body, vars));
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        let status = i32::from(response.status().as_u16());
        let headers = response
            .headers()
            .iter()
            .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let raw = response.text().await.map_err(|e| e.to_string())?;
        Ok(Answer {
            status,
            headers,
            body: serde_json::from_str(&raw).unwrap_or(Value::Null),
            text: raw,
        })
    }

    async fn run_cli(
        &self,
        args: &[String],
        vars: &BTreeMap<String, Value>,
    ) -> Result<Answer, String> {
        let binary = self.cli.as_ref().ok_or("the runner has no CLI binary")?;
        let args: Vec<String> = args.iter().map(|a| text(a, vars)).collect();
        let mut command = tokio::process::Command::new(binary);
        command
            .args(&args)
            .env("BEMBEL_URL", &self.base_url)
            .env_remove("BEMBEL_CONFIG");
        match &self.token {
            Some(token) => command.env("BEMBEL_TOKEN", token),
            None => command.env_remove("BEMBEL_TOKEN"),
        };
        let output = command.output().await.map_err(|e| e.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        Ok(Answer {
            status: output.status.code().unwrap_or(-1),
            headers: BTreeMap::new(),
            body: serde_json::from_str(&stdout).unwrap_or(Value::Null),
            text: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    async fn mcp(
        &self,
        mcp: &Mcp,
        vars: &BTreeMap<String, Value>,
        index: usize,
    ) -> Result<Answer, String> {
        let arguments = substitute(&Value::Object(mcp.arguments.clone()), vars);
        let (method, params) = match (&mcp.tool, &mcp.method) {
            (Some(tool), None) => (
                "tools/call".to_owned(),
                json!({"name": text(tool, vars), "arguments": arguments}),
            ),
            (None, Some(method)) => (method.clone(), arguments),
            _ => return Err("an MCP step names a tool or a method".into()),
        };
        let id = index + 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut request = self
            .client
            .post(format!("{}/mcp", self.base_url))
            .header("accept", "application/json, text/event-stream")
            .json(&message);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let headers: BTreeMap<String, String> = response
            .headers()
            .iter()
            .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let raw = response.text().await.map_err(|e| e.to_string())?;
        if !(200..300).contains(&status) {
            // A refusal before MCP: the body is a problem.
            return Ok(Answer {
                status: i32::from(status),
                headers,
                body: serde_json::from_str(&raw).unwrap_or(Value::Null),
                text: raw,
            });
        }
        let reply = rpc_reply(&raw, id).ok_or_else(|| format!("no MCP reply in {raw:?}"))?;
        let (failed, body) = match (&reply["error"], &reply["result"]) {
            (Value::Null, result) if mcp.tool.is_some() => (
                result["isError"] == Value::Bool(true),
                result["structuredContent"].clone(),
            ),
            (Value::Null, result) => (false, result.clone()),
            (error, _) => (true, error.clone()),
        };
        Ok(Answer {
            status: i32::from(failed),
            headers,
            body,
            text: raw,
        })
    }
}

/// The JSON-RPC reply with `id` in a JSON or an SSE answer.
fn rpc_reply(raw: &str, id: usize) -> Option<Value> {
    let is_reply = |v: &Value| v["id"] == json!(id);
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        return is_reply(&value).then_some(value);
    }
    raw.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
        .find(is_reply)
}

/// Checks an answer against the expectation of its step.
pub fn check(expect: &Expect, action: &Action, answer: &Answer) -> Result<(), String> {
    let show = || format!("answer {}: {}", answer.status, answer.text);
    if let Some(status) = expect.status
        && (!matches!(action, Action::Rest(_) | Action::Mcp(_))
            || answer.status != i32::from(status))
    {
        return Err(format!("status {status} expected; {}", show()));
    }
    if let Some(exit) = expect.exit
        && answer.status != exit
    {
        return Err(format!("exit code {exit} expected; {}", show()));
    }
    if let Some(is_error) = expect.is_error
        && (answer.status == 1) != is_error
    {
        return Err(format!("isError {is_error} expected; {}", show()));
    }
    if let Some(code) = &expect.code {
        let found = match action {
            Action::Cli(_) => answer.text.contains(code.as_str()),
            _ => answer.body["code"] == Value::String(code.clone()),
        };
        if !found {
            return Err(format!("problem code {code} expected; {}", show()));
        }
    }
    if let Some(body) = &expect.body {
        matches(body, &answer.body, "").map_err(|e| format!("{e}; {}", show()))?;
    }
    for (name, value) in &expect.headers {
        if answer.headers.get(&name.to_lowercase()) != Some(value) {
            return Err(format!("header {name}: {value} expected; {}", show()));
        }
    }
    Ok(())
}

/// Matches an expected part against a JSON value.
pub fn matches(expected: &Value, actual: &Value, at: &str) -> Result<(), String> {
    match (expected, actual) {
        (Value::String(s), _) if s == "<any>" => {
            if actual.is_null() {
                Err(format!("{at}: a value expected"))
            } else {
                Ok(())
            }
        }
        (Value::Object(want), Value::Object(have)) => {
            for (key, value) in want {
                let path = format!("{at}/{key}");
                match have.get(key) {
                    Some(found) => matches(value, found, &path)?,
                    None if value.is_null() => {}
                    None => return Err(format!("{path}: missing")),
                }
            }
            Ok(())
        }
        (Value::Array(want), Value::Array(have)) => {
            if want.len() != have.len() {
                return Err(format!(
                    "{at}: {} items expected, {} found",
                    want.len(),
                    have.len()
                ));
            }
            for (i, (w, h)) in want.iter().zip(have).enumerate() {
                matches(w, h, &format!("{at}/{i}"))?;
            }
            Ok(())
        }
        _ if expected == actual => Ok(()),
        _ => Err(format!("{at}: {expected} expected, {actual} found")),
    }
}

/// The text with each `${name}` replaced.
fn text(template: &str, vars: &BTreeMap<String, Value>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                match vars.get(name) {
                    Some(Value::String(s)) => out.push_str(s),
                    Some(other) => out.push_str(&other.to_string()),
                    None => out.push_str(&rest[start..start + 3 + end]),
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// A JSON value with each `${name}` replaced. A string that is only
/// `${name}` takes the JSON value of the variable.
fn substitute(value: &Value, vars: &BTreeMap<String, Value>) -> Value {
    match value {
        Value::String(s) => {
            let whole = s
                .strip_prefix("${")
                .and_then(|r| r.strip_suffix('}'))
                .filter(|name| !name.contains(['$', '{', '}']))
                .and_then(|name| vars.get(name));
            match whole {
                Some(found) => found.clone(),
                None => Value::String(text(s, vars)),
            }
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| substitute(v, vars)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), substitute(v, vars)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};

    const SCENARIO: &str = r#"
name: echo
vars: {space: cfg, size: 3}
steps:
  - name: echo a body
    rest:
      method: POST
      path: /v1/echo/${space}
      headers: {x-test: "${size}"}
      body: {n: "${size}", text: "space ${space}"}
    expect:
      status: 200
      body: {path: /v1/echo/cfg, body: {n: 3, text: space cfg}, header: "3"}
      headers: {x-echo: "yes"}
    save: {seen: /body/text}
  - name: a refusal
    rest: {method: POST, path: /v1/fail, body: {}}
    expect: {status: 404, code: not-found}
  - name: list over MCP
    mcp: {method: tools/list}
    expect: {is_error: false, body: {tools: [{name: "<any>"}]}}
  - name: call over MCP
    mcp: {tool: echo, arguments: {text: "${seen}"}}
    expect: {is_error: false, body: {text: space cfg}}
"#;

    async fn echo(
        uri: axum::http::Uri,
        headers: axum::http::HeaderMap,
        Json(body): Json<Value>,
    ) -> ([(&'static str, &'static str); 1], Json<Value>) {
        let header = headers
            .get("x-test")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        (
            [("x-echo", "yes")],
            Json(json!({"path": uri.path(), "body": body, "header": header})),
        )
    }

    async fn fail() -> (axum::http::StatusCode, Json<Value>) {
        (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"code": "not-found", "status": 404})),
        )
    }

    async fn mcp(Json(message): Json<Value>) -> Json<Value> {
        let id = message["id"].clone();
        let result = match message["method"].as_str() {
            Some("tools/list") => json!({"tools": [{"name": "echo"}]}),
            _ => json!({"isError": false, "structuredContent": message["params"]["arguments"]}),
        };
        Json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    async fn server() -> String {
        let app = Router::new()
            .route("/v1/echo/{space}", post(echo))
            .route("/v1/fail", post(fail))
            .route("/mcp", post(mcp));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn a_scenario_runs_over_rest_and_mcp() {
        let scenario = Scenario::from_yaml(SCENARIO).expect("scenario");
        let runner = Runner::new(server().await).token("bmb_agt_test");
        let answers = runner.run(&scenario).await.expect("all steps pass");
        assert_eq!(answers.len(), 4);
        assert_eq!(answers[0].status, 200);
    }

    #[tokio::test]
    async fn a_failed_step_names_itself() {
        let mut scenario = Scenario::from_yaml(SCENARIO).expect("scenario");
        scenario.steps[1].expect.status = Some(200);
        let failure = Runner::new(server().await)
            .run(&scenario)
            .await
            .expect_err("step 2 fails");
        assert_eq!((failure.step, failure.name.as_str()), (2, "a refusal"));
        assert!(failure.to_string().contains("status 200 expected"));

        let cli = Scenario::from_yaml("name: c\nsteps:\n  - cli: [--help]\n").expect("scenario");
        let failure = Runner::new("http://127.0.0.1:1")
            .run(&cli)
            .await
            .expect_err("no binary");
        assert!(failure.message.contains("no CLI binary"));
    }

    #[test]
    fn substitution() {
        let vars: BTreeMap<String, Value> =
            [("a".to_owned(), json!(5)), ("b".to_owned(), json!("x"))].into();
        assert_eq!(text("${a}-${b}-${c}", &vars), "5-x-${c}");
        assert_eq!(text("no ${end", &vars), "no ${end");
        assert_eq!(
            substitute(&json!({"n": "${a}", "s": "${a}${b}", "l": ["${b}"]}), &vars),
            json!({"n": 5, "s": "5x", "l": ["x"]})
        );
    }

    #[test]
    fn partial_matches() {
        let have = json!({"a": 1, "b": [1, {"c": 2, "d": 3}], "e": "x"});
        assert!(matches(&json!({"b": [1, {"c": 2}]}), &have, "").is_ok());
        assert!(matches(&json!({"e": "<any>", "f": null}), &have, "").is_ok());
        assert!(matches(&json!({"b": [1]}), &have, "").is_err());
        assert!(matches(&json!({"a": 2}), &have, "").is_err());
        assert!(matches(&json!({"g": "<any>"}), &have, "").is_err());
    }

    #[test]
    fn rpc_replies() {
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n\n";
        assert_eq!(rpc_reply(sse, 2).expect("reply")["id"], 2);
        assert!(rpc_reply(sse, 3).is_none());
    }
}
