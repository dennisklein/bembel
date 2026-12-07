//! `bembel import ona|csv`. See `design/integrations#imports`.
//!
//! The helpers read a source, print the row problems, and upload one
//! command file for each space to `imports.create`. Then they wait for
//! the operation. `--out` writes the files instead.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bembel_adapters::command_file::{CommandFile, PART, RowProblem};
use bembel_adapters::{csv_import, ona};
use bembel_core::Timestamp;
use bembel_core::id::ChangeSetId;
use bembel_core::{Problem, SpaceName};
use serde_json::{Value, json};

use super::Failure;

#[derive(Debug, Clone, clap::Args)]
pub struct ImportArgs {
    #[command(subcommand)]
    pub command: ImportCommand,
}

/// The server and the token of the uploads.
#[derive(Debug, Clone, clap::Args)]
pub struct RemoteArgs {
    /// The base URL of the server, for example https://bembel.example.org.
    #[arg(long, env = "BEMBEL_URL")]
    pub url: Option<String>,
    /// A `bmb_*` token with `branch.write` in the spaces of the import.
    #[arg(long, env = "BEMBEL_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum ImportCommand {
    /// Import an OpenNetAdmin database into `cfg` and `net`.
    Ona {
        /// The map file: VRFs, blocks, zones, owner team, attributes.
        #[arg(long)]
        map: PathBuf,
        /// A directory with one `<table>.tsv` of `mysql --batch` for each
        /// table.
        #[arg(long, conflicts_with = "dsn")]
        tables: Option<PathBuf>,
        /// The URL of the database with a read-only account.
        #[arg(long)]
        dsn: Option<String>,
        /// The space of the hosts.
        #[arg(long, default_value = "cfg")]
        cfg_space: SpaceName,
        /// The space of the network records: VRFs, VLANs, prefixes and DNS
        /// zones.
        #[arg(long, default_value = "net")]
        net_space: SpaceName,
        /// The name of the import branches. Default: `import/ona-<date>`.
        #[arg(long)]
        branch: Option<String>,
        /// Write `<space>.json` into this directory and upload nothing.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        remote: RemoteArgs,
    },
    /// Import DCIM data from CSV files: one file for each kind.
    Csv {
        /// The map file: one entry for each CSV file, with the kind and the
        /// columns.
        #[arg(long)]
        map: PathBuf,
        /// The space of the records.
        #[arg(long, default_value = "phy")]
        space: SpaceName,
        /// The name of the import branch. Default: `import/csv-<date>`.
        #[arg(long)]
        branch: Option<String>,
        /// Write the command file here and upload nothing.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        remote: RemoteArgs,
        /// The CSV files. The file name selects the map entry.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
}

/// Reads a file. A file that cannot be read gives exit code 1.
fn read(path: &Path) -> Result<Vec<u8>, Failure> {
    std::fs::read(path).map_err(|e| Failure::from(format!("{}: {e}", path.display())))
}

fn read_text(path: &Path) -> Result<String, Failure> {
    std::fs::read_to_string(path).map_err(|e| Failure::from(format!("{}: {e}", path.display())))
}

fn branch_name(given: Option<String>, source: &str) -> String {
    given.unwrap_or_else(|| format!("import/{source}-{}", Timestamp::now().format("%Y%m%d-%H%M")))
}

fn print_problems(problems: &[RowProblem]) {
    for problem in problems {
        eprintln!("{problem}");
    }
    if !problems.is_empty() {
        eprintln!("{} rows stay out of the import", problems.len());
    }
}

/// A client of the server for the helpers.
pub struct Remote {
    http: reqwest::Client,
    url: String,
    token: String,
}

impl Remote {
    pub fn new(args: &RemoteArgs) -> Result<Self, Failure> {
        let url = args
            .url
            .clone()
            .ok_or_else(|| Failure::usage("give --url or BEMBEL_URL"))?;
        let token = args
            .token
            .clone()
            .ok_or_else(|| Failure::usage("give --token or BEMBEL_TOKEN"))?;
        let http = reqwest::Client::builder()
            .user_agent(concat!("bembel/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            url: url.trim_end_matches('/').to_owned(),
            token,
        })
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}/v1{path}", self.url)
    }

    pub fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.http.get(self.url(path)).bearer_auth(&self.token)
    }

    pub fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
    }

    /// Sends a request. An answer with a problem becomes a failure.
    pub async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, Failure> {
        let response = request.send().await.map_err(|e| e.to_string())?;
        let status = response.status();
        if status.is_success() || status.as_u16() == 304 {
            return Ok(response);
        }
        let body = response.bytes().await.unwrap_or_default();
        match serde_json::from_slice::<Problem>(&body) {
            Ok(problem) => Err(Failure::from(&problem)),
            Err(_) => Err(format!("the server answers {status}").into()),
        }
    }

    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, Failure> {
        let response = self.send(request).await?;
        response.json().await.map_err(|e| e.to_string().into())
    }

    /// Uploads a command file and waits for the import branch.
    pub async fn import(&self, file: &CommandFile) -> Result<Value, Failure> {
        let boundary = format!("bembel-{}", uuid::Uuid::new_v4().simple());
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{PART}\"; \
             filename=\"commands.json\"\r\nContent-Type: application/json\r\n\r\n"
        )
        .into_bytes();
        body.extend(file.to_bytes());
        body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
        let request = self
            .post(&format!("/spaces/{}/imports", file.space))
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        let operation = self.json(request).await?;
        let id = operation["id"]
            .as_str()
            .ok_or_else(|| Failure::from("the answer names no operation".to_owned()))?
            .to_owned();
        eprintln!("{}: operation {id}", file.space);
        self.wait(&id).await
    }

    /// Polls an operation until it ends and gives its result.
    pub async fn wait(&self, id: &str) -> Result<Value, Failure> {
        let mut pause = Duration::from_millis(500);
        loop {
            let operation = self.json(self.get(&format!("/operations/{id}"))).await?;
            match operation["state"].as_str() {
                Some("done") => return Ok(operation["result"].clone()),
                Some("failed") => {
                    let problem: Problem = serde_json::from_value(operation["problem"].clone())
                        .map_err(|e| e.to_string())?;
                    return Err(Failure::from(&problem));
                }
                _ => {}
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(5));
        }
    }
}

fn write_file(path: &Path, file: &CommandFile) -> Result<(), Failure> {
    std::fs::write(path, file.to_bytes())
        .map_err(|e| format!("{}: {e}", path.display()).into())
        .map(|()| eprintln!("{}: {} items", path.display(), file.items.len()))
}

async fn csv(
    map: PathBuf,
    space: SpaceName,
    branch: Option<String>,
    out: Option<PathBuf>,
    remote: RemoteArgs,
    paths: Vec<PathBuf>,
) -> Result<(), Failure> {
    let map = csv_import::read_map(&read_text(&map)?).map_err(Failure::usage)?;
    let mut files = BTreeMap::new();
    for path in &paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Failure::usage(format!("{} has no file name", path.display())))?;
        files.insert(name.to_owned(), read(path)?);
    }
    let branch = branch_name(branch, "csv");
    let output = csv_import::convert(&map, &files, &space, &branch).map_err(Failure::from)?;
    print_problems(&output.problems);
    if output.file.items.is_empty() {
        return Err("no row to import".to_owned().into());
    }
    if let Some(out) = out {
        return write_file(&out, &output.file);
    }
    let remote = Remote::new(&remote)?;
    let result = remote.import(&output.file).await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&result).unwrap_or_default()
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn ona_import(
    map: PathBuf,
    tables: Option<PathBuf>,
    dsn: Option<String>,
    cfg_space: SpaceName,
    net_space: SpaceName,
    branch: Option<String>,
    out: Option<PathBuf>,
    remote: RemoteArgs,
) -> Result<(), Failure> {
    let map = ona::read_map(&read_text(&map)?).map_err(Failure::usage)?;
    let dir = match (tables, dsn) {
        (Some(dir), _) => dir,
        (None, Some(_)) => {
            return Err(Failure::usage(
                "this build reads no MariaDB database; write each table with \
                 `mysql --batch -e 'SELECT * FROM <table>' > <table>.tsv` and give --tables",
            ));
        }
        (None, None) => return Err(Failure::usage("give --tables")),
    };
    let mut tables = ona::Tables::new();
    for table in ona::TABLES {
        let path = dir.join(format!("{table}.tsv"));
        if !path.exists() {
            eprintln!("{}: no file; the table counts as empty", path.display());
            continue;
        }
        let rows = ona::read_tsv(&read_text(&path)?)
            .map_err(|e| Failure::usage(format!("{}: {e}", path.display())))?;
        tables.insert((*table).to_owned(), rows);
    }
    let branch = branch_name(branch, "ona");
    let output = ona::convert(&tables, &map, &cfg_space, &net_space, &branch);
    print_problems(&output.problems);
    let files: Vec<&CommandFile> = [&output.cfg, &output.net]
        .into_iter()
        .filter(|f| !f.items.is_empty())
        .collect();
    if files.is_empty() {
        return Err("no row to import".to_owned().into());
    }
    if let Some(out) = out {
        std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        for file in files {
            write_file(&out.join(format!("{}.json", file.space)), file)?;
        }
        return Ok(());
    }
    let remote = Remote::new(&remote)?;
    // The first branch opens the change set and the next ones join it at
    // once: so `net` can name the proposed interfaces of the `cfg` branch.
    let several = files.len() > 1;
    let mut change_set: Option<ChangeSetId> = None;
    let mut last = Value::Null;
    for file in files {
        let mut file = file.clone();
        file.change_set = change_set;
        let result = remote.import(&file).await?;
        eprintln!(
            "{}: branch {} with {} commands",
            file.space, result["branch"], result["commands"]
        );
        if several && change_set.is_none() {
            let body = json!({
                "title": format!("OpenNetAdmin import {branch}"),
                "branches": [result["branch"]],
            });
            let answer = remote.json(remote.post("/change-sets").json(&body)).await?;
            let id = answer["id"].as_str().unwrap_or_default();
            change_set = Some(id.parse().map_err(|e| format!("change set {id}: {e}"))?);
        }
        last = result["branch"].clone();
    }
    match change_set {
        Some(id) => println!("change set {id}"),
        None => println!("branch {last}"),
    }
    Ok(())
}

pub async fn run(args: ImportArgs) -> Result<(), Failure> {
    match args.command {
        ImportCommand::Csv {
            map,
            space,
            branch,
            out,
            remote,
            files,
        } => csv(map, space, branch, out, remote, files).await,
        ImportCommand::Ona {
            map,
            tables,
            dsn,
            cfg_space,
            net_space,
            branch,
            out,
            remote,
        } => ona_import(map, tables, dsn, cfg_space, net_space, branch, out, remote).await,
    }
}
