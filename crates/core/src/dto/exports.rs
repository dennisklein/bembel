//! Request and answer types of the export, import and puller operations,
//! and the manifest of a bundle. See `design/integrations#dns-and-dhcp-exports`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::access::SubjectId;
use crate::id::{BranchId, BuildId, ChangeSetId, IdError, OperationId, SpaceName, WordRef};
use crate::macros::{string_form, text_enum};
use crate::page::PageParams;
use crate::problem::Problem;
use crate::time::Timestamp;

/// The name of an export target: `^[a-z][a-z0-9-]{0,47}$`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TargetName(String);

impl TargetName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TargetName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for TargetName {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        if crate::id::is_short_name(s) {
            Ok(Self(s.to_owned()))
        } else {
            Err(IdError::new("export target name", s))
        }
    }
}
string_form!(TargetName, "TargetName", "^[a-z][a-z0-9-]{0,47}$");

text_enum! {
    /// The kind of an export target.
    TargetKind, "export target kind" {
        Bind => "bind",
        KeaDhcp4 => "kea-dhcp4",
        KeaDhcp6 => "kea-dhcp6",
        Git => "git",
        ChefDataBag => "chef-data-bag",
    }
}

impl TargetKind {
    /// True for the kinds that a pack source serves: DNS and DHCP.
    pub fn is_pack_kind(self) -> bool {
        !self.is_query_kind()
    }

    /// True for the kinds whose rows come from a pinned team query: `git`
    /// and `chef-data-bag`.
    pub fn is_query_kind(self) -> bool {
        matches!(self, TargetKind::Git | TargetKind::ChefDataBag)
    }
}

text_enum! {
    /// Where the server pushes the builds of a target.
    PushTo, "push destination" {
        Github => "github",
        Gitlab => "gitlab",
        Chef => "chef",
    }
}

/// The push of a target: the server writes each new build to a forge or
/// a Chef server through the outbound client, with the credential of the
/// target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PushSettings {
    /// `github` or `gitlab` for a `git` target: a merge request. `chef` for
    /// a `chef-data-bag` target: data bag items.
    pub to: PushTo,
    /// The `https` base URL of the API, for example
    /// `https://api.github.com`, `https://gitlab.example.org/api/v4` or
    /// `https://chef.example.org/organizations/hpc`. Its host must be in
    /// `allowed_hosts` of the credential.
    pub url: String,
    /// `github`, `gitlab`: the repository, for example `infra/cluster-state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// `github`, `gitlab`: the base branch of the merge request. Default
    /// `main`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `chef`: the client name that signs the calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// `github`, `gitlab`: the field that gets the controller status of each
    /// record as an observed value, for example `config/host.deployed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<String>,
}

impl PushSettings {
    pub fn branch(&self) -> &str {
        self.branch.as_deref().unwrap_or("main")
    }
}

text_enum! {
    /// What starts a build.
    Trigger, "trigger" {
        Join => "join",
        Manual => "manual",
    }
}

#[allow(
    clippy::derivable_impls,
    reason = "text_enum! puts no attribute on a variant"
)]
impl Default for Trigger {
    fn default() -> Self {
        Trigger::Join
    }
}

text_enum! {
    /// The file format of a git target.
    GitFormat, "git format" {
        Yaml => "yaml",
        Json => "json",
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// The declaration of an export target: the body of `exports.put`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TargetDeclaration {
    /// The target name. When given, it equals the name in the path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<TargetName>,
    /// The kind of the target. It sets the files of the bundle.
    pub kind: TargetKind,
    /// `join`: a join in a space that the target reads starts a build.
    /// `manual`: only `exports.build` starts one.
    #[serde(default, skip_serializing_if = "is_default")]
    pub trigger: Trigger,
    /// The export gate: a profile. A record that fails it stays out of the
    /// bundle; the build report lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<WordRef>,
    /// More spaces that the target reads. A join in one of them starts a
    /// build, and the snapshot holds their `seq`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<SpaceName>,
    /// `git`: a pinned team query, `name@revision`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// `git`: the file format. Default `yaml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<GitFormat>,
    /// `git`: the directory that the target owns, for example `facts/hosts/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// `git`: the path of a file below `root`, with field names in braces,
    /// for example `{host.fqdn}.yaml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `git`: the most files that one build deletes. Default 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_deletes: Option<u32>,
    /// The name of a credential of the configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// `git`, `chef-data-bag`: the server pushes each new build. A
    /// `chef-data-bag` target needs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushSettings>,
    /// Settings that the export source and the renderer read, for example
    /// `base_dir` of a BIND target.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
}

impl TargetDeclaration {
    /// The default of `max_deletes`.
    pub const MAX_DELETES: u32 = 5;

    pub fn max_deletes(&self) -> u32 {
        self.max_deletes.unwrap_or(Self::MAX_DELETES)
    }

    /// The file format: `json` for a `chef-data-bag` target, else
    /// `format` with the default `yaml`.
    pub fn format(&self) -> GitFormat {
        match self.kind {
            TargetKind::ChefDataBag => GitFormat::Json,
            _ => self.format.unwrap_or(GitFormat::Yaml),
        }
    }
}

/// The pin of a target to an older build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Pin {
    /// The build whose content the target serves.
    pub build: BuildId,
    /// Why the target stays on this build.
    pub reason: String,
}

/// An export target in an answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Target {
    pub space: SpaceName,
    pub name: TargetName,
    pub declaration: TargetDeclaration,
    /// The revision of the declaration: the `ETag`.
    pub revision: i32,
    /// The highest generation that a build made or a puller reported.
    pub generation: i64,
    /// The build that `exports.bundle` gives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_build: Option<BuildId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<Pin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pull_at: Option<Timestamp>,
    /// The state of the push of a target with `push`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushStatus>,
}

text_enum! {
    /// The state of the push of one build.
    PushState, "push state" {
        Pending => "pending",
        Pushed => "pushed",
        Merged => "merged",
        Failed => "failed",
    }
}

/// The state of the push of a target: the last build that the pusher
/// worked on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushStatus {
    pub build: BuildId,
    /// `pushed`: the merge request or the items are written. `merged`: the
    /// merge request is merged. `failed`: the next attempt waits.
    pub state: PushState,
    pub attempts: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `github`, `gitlab`: the URL of the merge request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_request: Option<String>,
    /// `github`, `gitlab`: the merge commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_commit: Option<String>,
    pub updated_at: Timestamp,
}

impl Manifest {
    /// The commit trailers of a build: `Bembel-Export`, one
    /// `Bembel-Snapshot` per space and one `Bembel-Change-Set` per change
    /// set since the build before.
    pub fn trailers(&self) -> Vec<String> {
        let mut out = vec![format!("Bembel-Export: {}", self.target)];
        for (space, seq) in &self.snapshot {
            out.push(format!("Bembel-Snapshot: {}/{space}/{seq}", self.instance));
        }
        for change_set in &self.change_sets {
            out.push(format!("Bembel-Change-Set: {change_set}"));
        }
        out
    }
}

/// The body of `exports.status`: the state of a GitOps controller. It
/// takes the event of the Flux notification controller (provider
/// `generic`) or this short form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ControllerStatus {
    /// The commit that the controller applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// `ready` or `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// A message of the controller, for the deploy report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Flux: `info` or `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    /// Flux: `revision` holds the commit, for example `main@sha1:<sha>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, String>>,
    /// Flux: the reconciled object.
    #[serde(
        default,
        rename = "involvedObject",
        skip_serializing_if = "Option::is_none"
    )]
    pub involved_object: Option<Value>,
    /// Flux: the reason, for example `ReconciliationSucceeded`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ControllerStatus {
    /// The commit: `revision`, or the SHA of the Flux `metadata.revision`.
    pub fn commit(&self) -> Option<String> {
        let text = self
            .revision
            .clone()
            .or_else(|| self.metadata.as_ref()?.get("revision").cloned())?;
        let sha = text.rsplit(':').next().unwrap_or(&text);
        let sha = sha.rsplit('@').next().unwrap_or(sha);
        (sha.len() >= 7 && sha.len() <= 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| sha.to_ascii_lowercase())
    }

    /// True for a failure: `status: failed` or Flux severity `error`.
    pub fn failed(&self) -> bool {
        self.status.as_deref() == Some("failed") || self.severity.as_deref() == Some("error")
    }
}

/// The answer of `exports.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ControllerAnswer {
    /// The build that the commit holds. `None`: the commit holds no merged
    /// build of the target yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildId>,
    /// The count of observed values.
    pub observed: usize,
}

/// The path of an operation of one export target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TargetPath {
    /// The name of the space.
    pub space: SpaceName,
    /// The name of the export target.
    pub target: TargetName,
}

text_enum! {
    /// The state of a build.
    BuildState, "build state" {
        Built => "built",
        Failed => "failed",
    }
}

/// A record that the build leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HeldBack {
    /// The full thing id.
    pub thing: String,
    pub reason: String,
}

/// A zone or a subnet that failed its check. It keeps its last good
/// content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FailedPart {
    /// `<view>/<zone>` or `subnet <id>`.
    pub name: String,
    pub reason: String,
    /// True when the bundle holds the last good content of the part.
    pub kept: bool,
}

/// A fault that stops a build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuildError {
    /// A stable code, for example `export.too-many-deletes`.
    pub code: String,
    pub message: String,
}

/// The counts of file changes against the build before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileCounts {
    pub added: u32,
    pub changed: u32,
    pub deleted: u32,
}

/// The report of a build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuildReport {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_back: Vec<HeldBack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<FailedPart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<BuildError>,
    #[serde(default)]
    pub files: FileCounts,
    /// The build whose content a pin copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_from: Option<BuildId>,
}

text_enum! {
    /// The result of a deployment.
    DeployResult, "deploy result" {
        Ok => "ok",
        Failed => "failed",
    }
}

/// What a puller reports beside the result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeployDetail {
    /// BIND: the served serial of each zone, by `<view>/<zone>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub serials: BTreeMap<String, u32>,
    /// The step that failed: `verify`, `check`, `install` or `apply`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The body of `exports.report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportBody {
    /// The build that the puller deployed.
    pub build: BuildId,
    /// The result of the deployment.
    pub result: DeployResult,
    /// The served serials, the failed step and a message.
    #[serde(default)]
    pub detail: DeployDetail,
}

/// One deployment report of a build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Deployment {
    pub puller: SubjectId,
    pub result: DeployResult,
    pub detail: DeployDetail,
    pub at: Timestamp,
}

/// A build in an answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Build {
    pub id: BuildId,
    pub target: TargetName,
    pub generation: i64,
    /// Space name to `seq`.
    pub snapshot: BTreeMap<String, i64>,
    pub state: BuildState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<Manifest>,
    pub report: BuildReport,
    pub created_at: Timestamp,
    pub deployments: Vec<Deployment>,
}

/// The query of `exports.builds`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildsQuery {
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

impl BuildsQuery {
    /// The page part. A query string gives no typed value to a flattened
    /// member, so the members are named here.
    pub fn page(&self) -> PageParams {
        PageParams {
            page_size: self.page_size,
            page_token: self.page_token.clone(),
        }
    }
}

/// The query of `exports.bundle`: what the puller serves now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BundleQuery {
    /// The generation of the installed bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<i64>,
    /// BIND: the served serials, `<view>/<zone>:<serial>` separated by
    /// commas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serials: Option<String>,
}

impl BundleQuery {
    /// The served serials by `<view>/<zone>`. A bad item gives `400`.
    pub fn serials(&self) -> Result<BTreeMap<String, u32>, Problem> {
        let mut out = BTreeMap::new();
        for item in self.serials.iter().flat_map(|s| s.split(',')) {
            if item.is_empty() {
                continue;
            }
            let (zone, serial) = item
                .rsplit_once(':')
                .filter(|(zone, _)| zone.contains('/'))
                .ok_or_else(|| Problem::invalid_request(format!("serials: bad item {item}")))?;
            let serial = serial
                .parse()
                .map_err(|_| Problem::invalid_request(format!("serials: bad serial {item}")))?;
            out.insert(zone.to_owned(), serial);
        }
        Ok(out)
    }
}

/// The body of `exports.pin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PinBody {
    /// The build whose content the target serves.
    pub build: BuildId,
    /// Why the target stays on this build.
    pub reason: String,
}

/// The manifest of a bundle: `manifest.json`. The bundle signature signs
/// its exact bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The format version of the bundle.
    pub format: u32,
    pub kind: TargetKind,
    pub target: TargetName,
    pub instance: String,
    pub space: SpaceName,
    pub build: BuildId,
    /// One more for each build of the target.
    pub generation: i64,
    /// Space name to `seq`.
    pub snapshot: BTreeMap<String, i64>,
    /// The id of the signing key.
    pub key_id: String,
    /// SHA-256 of `bundle.tar`, in hex.
    pub bundle_sha256: String,
    /// SHA-256 of each file, in hex, by path.
    pub files: BTreeMap<String, String>,
    /// BIND: the serial of each zone, by `<view>/<zone>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub serials: BTreeMap<String, u32>,
    /// `git`: the directory that the target owns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// `git`: the change sets that joined since the build before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub change_sets: Vec<ChangeSetId>,
}

impl Manifest {
    /// The bundle format of this build.
    pub const FORMAT: u32 = 1;
}

text_enum! {
    /// The state of a long-running operation.
    OperationState, "operation state" {
        Pending => "pending",
        Running => "running",
        Done => "done",
        Failed => "failed",
    }
}

/// A long-running operation: the answer `202` of `exports.build` and
/// `imports.create`. `operations.get` gives the same form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OperationAnswer {
    pub id: OperationId,
    pub state: OperationState,
    pub progress: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
}

/// The result of an `exports.build` operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BuildOutcome {
    /// The new build. `None`: the content did not change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildId>,
    pub state: Option<BuildState>,
    pub report: BuildReport,
}

/// The result of an `imports.create` operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImportResult {
    /// The import branch.
    pub branch: BranchId,
    pub commands: u64,
    /// Commands that a key turned into `record.update`.
    pub updates: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn git_declaration_of_the_design_example() {
        let yaml = r#"
export: cluster-facts
kind: git
trigger: join
query: cluster-hosts@7
format: yaml
root: facts/hosts/
path: "{host.fqdn}.yaml"
max_deletes: 5
gate: config/ready-to-provision
"#;
        let declaration: TargetDeclaration = crate::yaml::from_str(yaml).unwrap();
        assert_eq!(declaration.kind, TargetKind::Git);
        assert_eq!(declaration.max_deletes(), 5);
        assert_eq!(declaration.format(), GitFormat::Yaml);
        let json = serde_json::to_value(&declaration).unwrap();
        assert!(json.get("trigger").is_none(), "the default stays out");
        assert!(serde_json::from_value::<TargetDeclaration>(json!({"kind": "dns"})).is_err());
        assert!(
            serde_json::from_value::<TargetDeclaration>(json!({"kind": "bind", "owner": "x"}))
                .is_err()
        );
    }

    #[test]
    fn target_names() {
        assert!("dns-primary".parse::<TargetName>().is_ok());
        assert!("Dns".parse::<TargetName>().is_err());
        assert!("".parse::<TargetName>().is_err());
    }

    #[test]
    fn served_serials() {
        let query = BundleQuery {
            generation: Some(4),
            serials: Some("default/example.org:2026120701,internal/2.0.192.in-addr.arpa:7".into()),
        };
        let serials = query.serials().unwrap();
        assert_eq!(serials["default/example.org"], 2026120701);
        assert_eq!(serials["internal/2.0.192.in-addr.arpa"], 7);
        let bad = BundleQuery {
            generation: None,
            serials: Some("example.org:1".into()),
        };
        assert_eq!(bad.serials().unwrap_err().status, 400);
    }
}
