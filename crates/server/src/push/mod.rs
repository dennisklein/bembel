//! The export pusher: it writes each new build of a target with `push`
//! through the outbound client. A `git` target gets a merge request on
//! GitHub or GitLab; a `chef-data-bag` target gets data bag items. The
//! status of a GitOps controller comes back through `exports.status`.
//! See `design/integrations#gitops-export`.
//!
//! - One row of `export_push` per target holds the last build that the
//!   pusher worked on, its state and the merge request.
//! - A failed push waits 1 min, 5 min, 15 min, 30 min, then 1 h between
//!   attempts. A new build starts again at once.
//! - Each write checks the lease of the worker before its commit.

pub mod chef;
pub mod forge;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use bembel_adapters::bundle;
use bembel_adapters::exports as export_ops;
use bembel_adapters::targets::{self, BuildRow, PushRow};
use bembel_core::dto::exports::{
    ControllerAnswer, ControllerStatus, DeployDetail, DeployResult, Manifest, PushState, PushTo,
    ReportBody, TargetDeclaration, TargetName,
};
use bembel_core::id::{BuildId, FieldPath, ThingId, WordName};
use bembel_core::time::SignedDuration;
use bembel_core::{Actor, Problem, Result, SpaceName};
use bembel_engine::observations::{KindFields, Observation, check_observed};
use bembel_outbound::Outbound;
use bembel_outbound::credential;
use bembel_store::DbResultExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::state::AppState;
use crate::workers::Worker;

/// The interval of the worker.
pub const PERIOD: Duration = Duration::from_secs(30);
/// The waits after failed attempts, in seconds. The last one repeats.
pub const DELAYS: [i64; 5] = [60, 300, 900, 1800, 3600];
/// The longest error text in a push row.
const MAX_ERROR: usize = 512;
/// The source of the observed controller status.
pub const SOURCE: &str = "gitops";

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(Pusher::default())]
}

/// The worker. It makes its outbound client from the configuration on
/// first use.
#[derive(Default)]
pub struct Pusher {
    client: OnceLock<Outbound>,
}

#[async_trait]
impl Worker for Pusher {
    fn name(&self) -> &'static str {
        "export-pusher"
    }

    fn period(&self) -> Duration {
        PERIOD
    }

    async fn tick(&self, state: &AppState, stop: &CancellationToken) -> Result<()> {
        let client = self
            .client
            .get_or_init(|| crate::metrics::outbound_client(state.config()));
        run(state, client, stop).await.map(|_| ())
    }
}

/// One run over all targets with `push`. It returns the count of pushes
/// and merges that it saw.
pub async fn run(state: &AppState, client: &Outbound, stop: &CancellationToken) -> Result<usize> {
    let rows: Vec<(i16, String, String)> = sqlx::query_as(
        "SELECT t.space, s.name, t.name FROM export_target t JOIN space s ON s.id = t.space \
         WHERE t.body ? 'push' ORDER BY t.space, t.name",
    )
    .fetch_all(state.pool())
    .await
    .db()?;
    let mut done = 0;
    for (space, space_name, target) in rows {
        if stop.is_cancelled() {
            break;
        }
        match step(state, client, space, &space_name, &target).await {
            Ok(true) => done += 1,
            Ok(false) => {}
            Err(problem) => tracing::warn!(%problem, target, "an export push step fails"),
        }
    }
    Ok(done)
}

fn declaration(body: &Value) -> Result<TargetDeclaration> {
    serde_json::from_value(body.clone()).map_err(Problem::internal)
}

fn uuid_at(detail: &Value, key: &str) -> Option<Uuid> {
    detail.get(key)?.as_str()?.parse().ok()
}

/// One step of one target: a push of a new build, a retry, or a look at
/// the open merge request.
pub async fn step(
    state: &AppState,
    client: &Outbound,
    space: i16,
    space_name: &str,
    target: &str,
) -> Result<bool> {
    let space_name: SpaceName = space_name.parse().map_err(Problem::internal)?;
    let mut conn = state.pool().acquire().await.db()?;
    let Some(row) = targets::target(&mut conn, space, target).await.db()? else {
        return Ok(false);
    };
    let declaration = declaration(&row.body)?;
    let Some(push) = declaration.push.clone() else {
        return Ok(false);
    };
    let Some(current) = targets::current_build(&mut conn, space, target)
        .await
        .db()?
    else {
        return Ok(false);
    };
    let previous = targets::push_row(&mut conn, space, target).await.db()?;
    drop(conn);
    let now = crate::webhooks::now(&state.engine);
    let forge = push.to != PushTo::Chef;
    if let Some(prev) = &previous
        && prev.build == current.id
    {
        match prev.state.as_str() {
            "pushed" if forge => {
                return track(state, client, &declaration, &space_name, prev).await;
            }
            "failed" if prev.next_at <= now => {}
            _ => return Ok(false),
        }
    }
    let mut detail = previous
        .as_ref()
        .map(|p| p.detail.clone())
        .unwrap_or_else(|| json!({}));
    let attempts = match &previous {
        Some(p) if p.build == current.id => p.attempts,
        _ => 0,
    };
    let outcome = match push.to {
        PushTo::Chef => {
            push_chef(state, client, &declaration, &space_name, &current, &detail).await
        }
        _ => push_forge(state, client, &declaration, &space_name, target, &current).await,
    };
    let mut next = PushRow {
        space,
        target: target.to_owned(),
        build: current.id,
        state: PushState::Pushed.as_str().to_owned(),
        attempts: attempts + 1,
        next_at: now,
        error: None,
        detail: json!({}),
        updated_at: now,
    };
    match outcome {
        Ok(fields) => {
            if let Value::Object(map) = &mut detail {
                for key in ["number", "url", "head", "merge_commit", "closed"] {
                    map.remove(key);
                }
                if let Value::Object(fields) = fields {
                    map.extend(fields);
                }
                map.insert("pushed".into(), current.id.to_string().into());
            }
            next.attempts = 0;
            next.detail = detail;
            crate::metrics::observe_push(target, "pushed");
        }
        Err(error) => {
            let wait = DELAYS[(attempts as usize).min(DELAYS.len() - 1)];
            next.state = PushState::Failed.as_str().to_owned();
            next.next_at = now + SignedDuration::from_secs(wait);
            next.error = Some(cut(&error));
            next.detail = detail;
            crate::metrics::observe_push(target, "failed");
            tracing::warn!(target, error, "an export push fails");
        }
    }
    save(state, &next).await?;
    Ok(true)
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_ERROR) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_owned(),
    }
}

/// Writes a push row in a transaction that checks the lease.
async fn save(state: &AppState, row: &PushRow) -> Result<()> {
    let mut tx = state.pool().begin().await.db()?;
    targets::put_push(&mut tx, row).await.db()?;
    bembel_engine::write::before_commit(&mut tx, &()).await?;
    tx.commit().await.db()
}

fn files(build: &BuildRow) -> Result<bundle::Files> {
    match &build.bundle {
        Some(bytes) => bundle::untar(bytes).map_err(Problem::internal),
        None => Ok(bundle::Files::new()),
    }
}

fn manifest(build: &BuildRow) -> Result<Manifest> {
    let value = build
        .manifest
        .clone()
        .ok_or_else(|| Problem::internal("a built build has no manifest"))?;
    serde_json::from_value(value).map_err(Problem::internal)
}

/// The secret and the hosts of the credential of a target.
fn secret<'c>(
    state: &'c AppState,
    declaration: &TargetDeclaration,
    space: &SpaceName,
) -> std::result::Result<(bembel_outbound::Secret, &'c [String]), String> {
    let name = declaration
        .credential
        .as_deref()
        .ok_or("the target has no credential")?;
    credential::secret(state.config(), name, space).map_err(|p| p.detail.unwrap_or(p.title))
}

fn forge<'a>(
    state: &'a AppState,
    client: &'a Outbound,
    declaration: &'a TargetDeclaration,
    space: &SpaceName,
) -> std::result::Result<forge::Forge<'a>, String> {
    let push = declaration.push.as_ref().ok_or("the target has no push")?;
    let (token, hosts) = secret(state, declaration, space)?;
    Ok(forge::Forge {
        client,
        push,
        token,
        hosts,
    })
}

async fn push_forge(
    state: &AppState,
    client: &Outbound,
    declaration: &TargetDeclaration,
    space: &SpaceName,
    target: &str,
    build: &BuildRow,
) -> std::result::Result<Value, String> {
    let forge = forge(state, client, declaration, space)?;
    let files = files(build).map_err(|p| p.to_string())?;
    let manifest = manifest(build).map_err(|p| p.to_string())?;
    let title = format!("Bembel export {target}, build {}", manifest.generation);
    let message = format!("{title}\n\n{}\n", manifest.trailers().join("\n"));
    let root = declaration.root.as_deref().unwrap_or_default();
    let pushed = forge.push(target, root, &files, &title, &message).await?;
    Ok(json!({"number": pushed.number, "url": pushed.url, "head": pushed.head}))
}

async fn push_chef(
    state: &AppState,
    client: &Outbound,
    declaration: &TargetDeclaration,
    space: &SpaceName,
    build: &BuildRow,
    detail: &Value,
) -> std::result::Result<Value, String> {
    let push = declaration.push.as_ref().ok_or("the target has no push")?;
    let (key, hosts) = secret(state, declaration, space)?;
    let chef = chef::Chef {
        client,
        base: url::Url::parse(&push.url).map_err(|e| format!("the Chef URL: {e}"))?,
        user: push.client.clone().unwrap_or_default(),
        key: chef::key(key.expose())?,
        hosts,
    };
    let bag = declaration
        .root
        .as_deref()
        .unwrap_or_default()
        .trim_end_matches('/');
    let item_of = |path: &str| -> std::result::Result<String, String> {
        let item = path
            .strip_prefix(bag)
            .and_then(|p| p.strip_prefix('/'))
            .and_then(|p| p.strip_suffix(".json"))
            .unwrap_or_default();
        if export_ops::is_data_bag_name(item) {
            Ok(item.to_owned())
        } else {
            Err(format!(
                "{path} gives no data bag item name: use letters, digits, _ and -"
            ))
        }
    };
    let files = files(build).map_err(|p| p.to_string())?;
    // The items of the last pushed build: unchanged items stay, gone items
    // go.
    let before = match uuid_at(detail, "pushed") {
        Some(id) => {
            let mut conn = state.pool().acquire().await.map_err(|e| e.to_string())?;
            match targets::build(&mut conn, build.space, &build.target, id)
                .await
                .map_err(|e| e.to_string())?
            {
                Some(old) => self::files(&old).map_err(|p| p.to_string())?,
                None => bundle::Files::new(),
            }
        }
        None => bundle::Files::new(),
    };
    let mut written = 0;
    for (path, data) in &files {
        let item = item_of(path)?;
        if before.get(path) == Some(data) {
            continue;
        }
        chef.put_item(bag, &item, &chef::item_body(&item, data)?)
            .await?;
        written += 1;
    }
    let mut deleted = 0;
    for path in before.keys().filter(|p| !files.contains_key(*p)) {
        chef.delete_item(bag, &item_of(path)?).await?;
        deleted += 1;
    }
    Ok(json!({"written": written, "deleted": deleted}))
}

/// Looks at the open merge request of a pushed build: a merge moves the
/// row to `merged` and keeps the merge commit for the controller status.
async fn track(
    state: &AppState,
    client: &Outbound,
    declaration: &TargetDeclaration,
    space: &SpaceName,
    row: &PushRow,
) -> Result<bool> {
    let Some(number) = row.detail.get("number").and_then(Value::as_u64) else {
        return Ok(false);
    };
    if row.detail.get("closed") == Some(&Value::Bool(true)) {
        return Ok(false);
    }
    let forge = forge(state, client, declaration, space).map_err(Problem::internal)?;
    let merge = match forge.merge_state(number).await {
        Ok(merge) => merge,
        Err(error) => {
            tracing::warn!(target = row.target, error, "a merge request cannot be read");
            return Ok(false);
        }
    };
    let mut next = row.clone();
    next.updated_at = crate::webhooks::now(&state.engine);
    match merge {
        forge::MergeState::Open => return Ok(false),
        forge::MergeState::Closed => {
            next.detail["closed"] = Value::Bool(true);
        }
        forge::MergeState::Merged(commit) => {
            next.state = PushState::Merged.as_str().to_owned();
            next.detail["merge_commit"] = commit.clone().into();
            next.detail["merged"] = json!({"build": row.build.to_string(), "commit": commit});
            crate::metrics::observe_push(&row.target, "merged");
        }
    }
    save(state, &next).await?;
    Ok(true)
}

/// `exports.status`: maps the commit of a controller to the last merged
/// build that it holds, reports the deployment of that build, and
/// observes the status on the field `push.observe` of each record of the
/// build.
pub async fn status(
    state: &AppState,
    actor: &Actor,
    space: &SpaceName,
    target: &TargetName,
    body: ControllerStatus,
) -> Result<ControllerAnswer> {
    static CLIENT: OnceLock<Outbound> = OnceLock::new();
    let client = CLIENT.get_or_init(|| crate::metrics::outbound_client(state.config()));
    status_with(state, client, actor, space, target, body).await
}

/// [`status`] with a given outbound client.
pub async fn status_with(
    state: &AppState,
    client: &Outbound,
    actor: &Actor,
    space: &SpaceName,
    target: &TargetName,
    body: ControllerStatus,
) -> Result<ControllerAnswer> {
    let engine = &state.engine;
    let mut conn = state.pool().acquire().await.db()?;
    let space_row = engine.space(&mut conn, space).await?;
    let row = targets::target(&mut conn, space_row.id, target.as_str())
        .await
        .db()?
        .ok_or_else(|| Problem::not_found(format!("no export target {target} in {space}")))?;
    // Before any call to the forge: the grant of a puller names its
    // targets.
    export_ops::check_puller(&mut conn, actor, space_row.id, target).await?;
    let declaration = declaration(&row.body)?;
    let push = declaration
        .push
        .clone()
        .filter(|p| p.to != PushTo::Chef)
        .ok_or_else(|| {
            Problem::validation("/push", format!("the target {target} has no forge push"))
        })?;
    let commit = body
        .commit()
        .ok_or_else(|| Problem::validation("/revision", "no commit SHA in the status"))?;
    let pushed = targets::push_row(&mut conn, space_row.id, target.as_str())
        .await
        .db()?;
    drop(conn);
    let merged = pushed.as_ref().and_then(|p| {
        let merged = p.detail.get("merged")?;
        Some((
            merged.get("build")?.as_str()?.parse::<Uuid>().ok()?,
            merged.get("commit")?.as_str()?.to_owned(),
        ))
    });
    let Some((build, merge_commit)) = merged else {
        return Ok(ControllerAnswer {
            build: None,
            observed: 0,
        });
    };
    let forge = forge(state, client, &declaration, space).map_err(Problem::internal)?;
    let holds = forge
        .holds(&commit, &merge_commit)
        .await
        .map_err(|e| Problem::new(bembel_core::Code::ServerUnavailable).detail(e))?;
    if !holds {
        return Ok(ControllerAnswer {
            build: None,
            observed: 0,
        });
    }
    let failed = body.failed();
    let result = if failed {
        DeployResult::Failed
    } else {
        DeployResult::Ok
    };
    export_ops::report(
        engine,
        actor,
        space,
        target,
        ReportBody {
            build: BuildId::from_uuid(build),
            result,
            detail: DeployDetail {
                step: failed.then(|| "apply".to_owned()),
                message: body.message.clone().map(|m| cut(&m)),
                ..DeployDetail::default()
            },
        },
    )
    .await?;
    let observed = match &push.observe {
        Some(field) => {
            let field: FieldPath = field.parse().map_err(Problem::internal)?;
            let value = if failed { "failed" } else { "ready" };
            observe(
                state, actor, space, &space_row, target, build, &field, value,
            )
            .await?
        }
        None => 0,
    };
    Ok(ControllerAnswer {
        build: Some(BuildId::from_uuid(build)),
        observed,
    })
}

/// Observes `value` on `field` for each record of a build.
#[allow(clippy::too_many_arguments)]
async fn observe(
    state: &AppState,
    actor: &Actor,
    space: &SpaceName,
    space_row: &bembel_store::landscape::SpaceRow,
    target: &TargetName,
    build: Uuid,
    field: &FieldPath,
    value: &str,
) -> Result<usize> {
    let engine = &state.engine;
    let mut conn = state.pool().acquire().await.db()?;
    let Some(row) = targets::build(&mut conn, space_row.id, target.as_str(), build)
        .await
        .db()?
    else {
        return Ok(0);
    };
    let paths: BTreeMap<String, String> = serde_json::from_value(row.paths).unwrap_or_default();
    let things: BTreeSet<Uuid> = paths
        .values()
        .filter_map(|t| t.parse::<ThingId>().ok())
        .map(|t| t.uuid())
        .collect();
    let things: Vec<Uuid> = things.into_iter().collect();
    let kinds: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT ulid, kind FROM thing WHERE ulid = ANY($1)")
            .bind(&things)
            .fetch_all(&mut *conn)
            .await
            .db()?;
    let (main, words) = engine.main_words(&mut conn, space, space_row).await?;
    drop(conn);
    let now = crate::webhooks::now(engine);
    let mut fields = KindFields::default();
    let mut items = Vec::new();
    for (thing, kind) in kinds {
        let Ok(kind) = kind.parse::<WordName>() else {
            continue;
        };
        let defs = fields.of(&words, &kind);
        if let Ok(value) = check_observed(&words, defs, field, SOURCE, &json!(value)) {
            items.push(Observation {
                thing,
                path: field.clone(),
                value,
                as_of: now,
            });
        }
    }
    engine
        .observe(actor, space, space_row, main, &words, SOURCE, &items)
        .await?;
    Ok(items.len())
}
