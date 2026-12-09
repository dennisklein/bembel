//! The steps of the `exports.*` operations that read and write the export
//! tables. The handlers add the call parts: path, body, headers.
//! See `reference/api#exports-imports-and-adapters`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use bembel_core::dto::exports::{
    Build, BuildOutcome, BuildReport, BuildState, BundleQuery, Deployment, GitFormat, Manifest,
    Pin, PinBody, PushSettings, PushTo, ReportBody, Target, TargetDeclaration, TargetKind,
    TargetName,
};
use bembel_core::event::EventType;
use bembel_core::id::BuildId;
use bembel_core::page::{Page, PageParams};
use bembel_core::{
    Actor, BranchSel, Code, Config, Problem, Result, SpaceName, SubjectId, SubjectKind,
};
use bembel_engine::Engine;
use bembel_store::landscape::SpaceRow;
use bembel_store::{Conn, DbResultExt};
use serde_json::json;
use uuid::Uuid;

use crate::bind;
use crate::build::{self, Mode};
use crate::bundle::{self, Sealed, Signer};
use crate::git;
use crate::query::QueryRows;
use crate::targets::{self, BuildRow, TargetRow};

/// The `ETag` of a target: its revision in quotes.
pub fn target_etag(revision: i32) -> String {
    format!("\"{revision}\"")
}

/// The loaded signers by key file and key id, with the text of the file.
type SignerCache = BTreeMap<(String, String), (String, Arc<Signer>)>;

/// The signer of the instance from `exports.signing_key_file`. Each call
/// reads the file; a changed file gives a new signer without a restart.
pub fn signer(config: &Config) -> Result<Arc<Signer>> {
    static CACHE: OnceLock<Mutex<SignerCache>> = OnceLock::new();
    let key = (
        config.exports.signing_key_file.clone(),
        config.exports.key_id.clone(),
    );
    let path = std::path::PathBuf::from(&key.0);
    let text = std::fs::read_to_string(&path).map_err(|e| {
        Problem::internal(format!(
            "cannot read the export key {}: {e}",
            path.display()
        ))
    })?;
    let cache = CACHE.get_or_init(Mutex::default);
    if let Some((known, signer)) = cache.lock().map_err(Problem::internal)?.get(&key)
        && *known == text
    {
        return Ok(signer.clone());
    }
    let signer = Signer::from_pem(&text, &key.1)
        .map(Arc::new)
        .map_err(|e| Problem::internal(format!("the export key {}: {e}", path.display())))?;
    if cache
        .lock()
        .map_err(Problem::internal)?
        .insert(key, (text, signer.clone()))
        .is_some()
    {
        tracing::info!(path = %path.display(), "the export signing key changed");
    }
    Ok(signer)
}

fn declaration(row: &TargetRow) -> Result<TargetDeclaration> {
    serde_json::from_value(row.body.clone())
        .map_err(|e| Problem::internal(format!("export target {}: {e}", row.name)))
}

fn not_found(space: &SpaceName, name: &str) -> Problem {
    Problem::not_found(format!("no export target {name} in {space}"))
}

/// The answer form of a target row.
pub async fn answer(conn: &mut Conn, space: &SpaceName, row: &TargetRow) -> Result<Target> {
    let current = targets::current_build_id(conn, row.space, &row.name)
        .await
        .db()?;
    Ok(Target {
        space: space.clone(),
        name: row.name.parse().map_err(Problem::internal)?,
        declaration: declaration(row)?,
        revision: row.revision,
        generation: row.generation,
        current_build: current.map(BuildId::from_uuid),
        pin: match (row.pinned_build, &row.pin_reason) {
            (Some(build), reason) => Some(Pin {
                build: BuildId::from_uuid(build),
                reason: reason.clone().unwrap_or_default(),
            }),
            _ => None,
        },
        last_pull_at: row.last_pull_at,
        push: targets::push_row(conn, row.space, &row.name)
            .await
            .db()?
            .map(|p| p.status())
            .transpose()?,
    })
}

async fn space_row(engine: &Engine, conn: &mut Conn, space: &SpaceName) -> Result<SpaceRow> {
    engine.space(conn, space).await
}

/// `exports.list`.
pub async fn list(engine: &Engine, space: &SpaceName) -> Result<Page<Target>> {
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    let mut items = Vec::new();
    for target in targets::targets(&mut conn, Some(row.id)).await.db()? {
        items.push(answer(&mut conn, space, &target).await?);
    }
    Ok(Page::complete(items))
}

/// One target.
pub async fn get(engine: &Engine, space: &SpaceName, name: &TargetName) -> Result<Target> {
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    let target = targets::target(&mut conn, row.id, name.as_str())
        .await
        .db()?
        .ok_or_else(|| not_found(space, name.as_str()))?;
    answer(&mut conn, space, &target).await
}

/// Words in a settings key that name a secret. A bundle holds no secret.
const SECRET_WORDS: &[&str] = &["secret", "password", "token", "tsig", "private"];

/// A name of a data bag or a data bag item.
pub fn is_data_bag_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The rules of a `chef-data-bag` target: the root is the data bag, each
/// file is a JSON item, and the server pushes the items.
fn check_data_bag(declaration: &TargetDeclaration) -> Result<(), (&'static str, String)> {
    let bag = declaration.root.as_deref().unwrap_or_default();
    if !is_data_bag_name(bag.trim_end_matches('/')) || bag.matches('/').count() != 1 {
        return Err((
            "/root",
            "the root of a data bag target is the data bag name with a trailing /".into(),
        ));
    }
    let path = declaration.path.as_deref().unwrap_or_default();
    if !path.ends_with(".json") || path.contains('/') {
        return Err((
            "/path",
            "the path of a data bag item is <item>.json, for example {host.hostname}.json".into(),
        ));
    }
    if declaration.format == Some(GitFormat::Yaml) {
        return Err(("/format", "a data bag item is JSON".into()));
    }
    if declaration.push.is_none() {
        return Err(("/push", "a data bag target needs push: {to: chef}".into()));
    }
    Ok(())
}

/// A repository path of a forge: `group/name`, with subgroups.
fn is_repository(text: &str) -> bool {
    let parts: Vec<&str> = text.split('/').collect();
    parts.len() >= 2
        && text.len() <= 200
        && parts.iter().all(|p| {
            !p.is_empty()
                && !p.starts_with('.')
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}

/// A branch name without `..`, spaces or a leading `-`.
fn is_branch(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 100
        && !text.contains("..")
        && !text.starts_with(['-', '/'])
        && !text.ends_with(['/', '.'])
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
}

/// The rules of `push`: the kind, the members of the destination, and the
/// URL against the outbound policy and the hosts of the credential.
fn check_push(
    engine: &Engine,
    kind: TargetKind,
    credential: Option<&str>,
    push: &PushSettings,
) -> Result<(), (&'static str, String)> {
    let forge = matches!(push.to, PushTo::Github | PushTo::Gitlab);
    match (kind, push.to) {
        (TargetKind::Git, PushTo::Github | PushTo::Gitlab)
        | (TargetKind::ChefDataBag, PushTo::Chef) => {}
        _ => {
            return Err((
                "/push/to",
                format!("a {kind} target cannot push to {}", push.to),
            ));
        }
    }
    if forge {
        if !push.repository.as_deref().is_some_and(is_repository) {
            return Err(("/push/repository", "a repository is group/name".into()));
        }
        if !is_branch(push.branch()) {
            return Err(("/push/branch", "not a branch name".into()));
        }
        if push.client.is_some() {
            return Err(("/push/client", "only a chef push has a client".into()));
        }
        if let Some(field) = &push.observe
            && field.parse::<bembel_core::id::FieldPath>().is_err()
        {
            return Err(("/push/observe", format!("{field} is not a field path")));
        }
    } else {
        if !push.client.as_deref().is_some_and(is_data_bag_name) {
            return Err(("/push/client", "a chef push needs the client name".into()));
        }
        for (member, set) in [
            ("/push/repository", push.repository.is_some()),
            ("/push/branch", push.branch.is_some()),
            ("/push/observe", push.observe.is_some()),
        ] {
            if set {
                return Err((member, "only a forge push has it".into()));
            }
        }
    }
    let Some(name) = credential else {
        return Err(("/credential", "a push needs a credential".into()));
    };
    let hosts = engine
        .config
        .credentials
        .get(name)
        .map(|c| c.allowed_hosts.clone())
        .unwrap_or_default();
    let url = url::Url::parse(&push.url)
        .map_err(|e| ("/push/url", format!("the URL is not valid: {e}")))?;
    let policy =
        bembel_outbound::policy(&engine.config).map_err(|e| ("/push/url", e.to_string()))?;
    bembel_outbound::check_url(&policy, &url, Some(&hosts)).map_err(|e| {
        (
            "/push/url",
            format!("{e}; see allowed_hosts of the credential {name}"),
        )
    })
}

/// Checks a declaration against the path, the packs, the spaces and the
/// configuration.
pub async fn check(
    engine: &Engine,
    conn: &mut Conn,
    space: &SpaceName,
    name: &TargetName,
    declaration: &TargetDeclaration,
) -> Result<()> {
    let fail =
        |member: &str, message: String| -> Result<()> { Err(Problem::validation(member, message)) };
    if let Some(export) = &declaration.export
        && export != name
    {
        return fail(
            "/export",
            format!("the name {export} is not the name {name} of the path"),
        );
    }
    let kind = declaration.kind;
    if kind.is_query_kind() {
        if let Err((member, message)) = git::check_declaration(declaration) {
            return fail(&format!("/{member}"), message);
        }
        if kind == TargetKind::ChefDataBag {
            check_data_bag(declaration).or_else(|(member, message)| fail(member, message))?;
        }
    } else {
        if engine.packs.export_source(kind.as_str()).is_none() {
            return fail(
                "/kind",
                format!("no pack of the instance serves the kind {kind}"),
            );
        }
        let git_only = [
            ("/query", declaration.query.is_some()),
            ("/format", declaration.format.is_some()),
            ("/root", declaration.root.is_some()),
            ("/path", declaration.path.is_some()),
            ("/max_deletes", declaration.max_deletes.is_some()),
            ("/push", declaration.push.is_some()),
        ];
        if let Some((member, _)) = git_only.iter().find(|(_, set)| *set) {
            return fail(member, format!("only a git target has {}", &member[1..]));
        }
    }
    for (i, other) in declaration.reads.iter().enumerate() {
        if other == space {
            return fail(
                &format!("/reads/{i}"),
                "the target reads its own space always".into(),
            );
        }
        if engine.space(conn, other).await.is_err() {
            return fail(&format!("/reads/{i}"), format!("no space {other}"));
        }
    }
    if let Some(credential) = &declaration.credential {
        let known = engine.config.credentials.get(credential);
        let allowed = known
            .is_some_and(|c| c.spaces.is_empty() || c.spaces.iter().any(|s| s == space.as_str()));
        if !allowed {
            return fail(
                "/credential",
                format!("the configuration has no credential {credential} for {space}"),
            );
        }
    }
    if let Some(push) = &declaration.push {
        check_push(engine, kind, declaration.credential.as_deref(), push)
            .or_else(|(member, message)| fail(member, message))?;
    }
    if kind == TargetKind::Bind
        && let Some(dir) = declaration.settings.get("base_dir")
    {
        let checked = dir
            .as_str()
            .ok_or_else(|| "a base_dir is a string".to_owned())
            .and_then(bind::check_base_dir);
        if let Err(message) = checked {
            return fail("/settings/base_dir", message);
        }
    }
    for key in declaration.settings.keys() {
        let lower = key.to_lowercase();
        if SECRET_WORDS.iter().any(|w| lower.contains(w)) {
            return fail(
                &format!("/settings/{key}"),
                "a bundle holds no secret; keep keys in a local file of the server".into(),
            );
        }
    }
    Ok(())
}

/// `exports.put`: creates or changes a target. A change needs the `ETag`
/// of the target in `If-Match`; a `412` names the current one in
/// `current_etag`. The commit hook of the task gets the target.
pub async fn put(
    engine: &Engine,
    space: &SpaceName,
    name: &TargetName,
    mut declaration: TargetDeclaration,
    if_match: Option<&str>,
) -> Result<Target> {
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    check(engine, &mut conn, space, name, &declaration).await?;
    declaration.export = None;
    let body = serde_json::to_value(&declaration).map_err(Problem::internal)?;
    let kind = declaration.kind.as_str();
    let mut tx = bembel_store::sqlx::Connection::begin(&mut *conn)
        .await
        .db()?;
    let old = targets::target_for_update(&mut tx, row.id, name.as_str())
        .await
        .db()?;
    match &old {
        None => {
            if if_match.is_some_and(|m| m.trim() != "*") {
                return Err(Problem::new(Code::PreconditionFailed)
                    .detail(format!("no export target {name} in {space}")));
            }
            targets::insert_target(&mut tx, row.id, name.as_str(), kind, &body)
                .await
                .db()?;
        }
        Some(old) => {
            let etag = target_etag(old.revision);
            match if_match {
                Some(tag) if tag.trim() == etag || tag.trim() == "*" => {}
                Some(_) => {
                    return Err(Problem::new(Code::PreconditionFailed)
                        .detail(format!("the target changed; its ETag is {etag}"))
                        .with("current_etag", etag));
                }
                None => {
                    return Err(Problem::new(Code::PreconditionFailed)
                        .detail(format!("a change needs If-Match: {etag}"))
                        .with("current_etag", etag));
                }
            }
            if old.body != body {
                targets::update_target(&mut tx, row.id, name.as_str(), kind, &body)
                    .await
                    .db()?;
            }
        }
    }
    let target = targets::target(&mut tx, row.id, name.as_str())
        .await
        .db()?
        .ok_or_else(|| not_found(space, name.as_str()))?;
    let target = answer(&mut tx, space, &target).await?;
    // The commit hook of the task stores the answer of the call.
    bembel_engine::write::before_commit(&mut tx, &target).await?;
    tx.commit().await.db()?;
    Ok(target)
}

/// `exports.delete`.
pub async fn delete(engine: &Engine, space: &SpaceName, name: &TargetName) -> Result<()> {
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    if targets::delete_target(&mut conn, row.id, name.as_str())
        .await
        .db()?
    {
        Ok(())
    } else {
        Err(not_found(space, name.as_str()))
    }
}

fn build_answer(row: BuildRow, deployments: Vec<Deployment>) -> Result<Build> {
    let manifest: Option<Manifest> = row
        .manifest
        .map(serde_json::from_value)
        .transpose()
        .map_err(Problem::internal)?;
    let report: BuildReport = serde_json::from_value(row.report).unwrap_or_default();
    Ok(Build {
        id: BuildId::from_uuid(row.id),
        target: row.target.parse().map_err(Problem::internal)?,
        generation: row.generation,
        snapshot: serde_json::from_value(row.snapshot).unwrap_or_default(),
        state: row.state.parse().map_err(Problem::internal)?,
        manifest,
        report,
        created_at: row.created_at,
        deployments,
    })
}

/// `exports.builds`: newest first. The page token is the generation of
/// the last build of the page before.
pub async fn builds(
    engine: &Engine,
    space: &SpaceName,
    name: &TargetName,
    page: &PageParams,
) -> Result<Page<Build>> {
    let size = page.size()?;
    let below = match &page.page_token {
        None => None,
        Some(token) => Some(
            token
                .parse::<i64>()
                .map_err(|_| Problem::invalid_request("page_token: not a token of this list"))?,
        ),
    };
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    targets::target(&mut conn, row.id, name.as_str())
        .await
        .db()?
        .ok_or_else(|| not_found(space, name.as_str()))?;
    let mut rows = targets::builds(&mut conn, row.id, name.as_str(), below, i64::from(size) + 1)
        .await
        .db()?;
    let more = rows.len() > size as usize;
    rows.truncate(size as usize);
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let mut deployments: BTreeMap<Uuid, Vec<Deployment>> = BTreeMap::new();
    for report in targets::reports(&mut conn, &ids).await.db()? {
        let kind = report
            .puller_kind
            .as_deref()
            .and_then(|k| k.parse().ok())
            .unwrap_or(SubjectKind::Service);
        deployments
            .entry(report.build)
            .or_default()
            .push(Deployment {
                puller: SubjectId::new(kind, bembel_core::id::from_uuid(report.puller)),
                result: report.result.parse().map_err(Problem::internal)?,
                detail: serde_json::from_value(report.detail).unwrap_or_default(),
                at: report.at,
            });
    }
    let next = more
        .then(|| rows.last().map(|r| r.generation.to_string()))
        .flatten();
    let mut items = Vec::new();
    for row in rows {
        let deployed = deployments.remove(&row.id).unwrap_or_default();
        items.push(build_answer(row, deployed)?);
    }
    Ok(Page {
        items,
        next_page_token: next,
        count: None,
    })
}

/// The answer of `exports.bundle`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleAnswer {
    NotModified { etag: String },
    Envelope { etag: String, bytes: Vec<u8> },
}

/// Refuses a puller service whose grant does not name the target.
pub async fn check_puller(
    conn: &mut Conn,
    actor: &Actor,
    space: i16,
    name: &TargetName,
) -> Result<()> {
    if actor.kind() != SubjectKind::Service {
        return Ok(());
    }
    match targets::puller_targets(conn, actor.subject.uuid(), space)
        .await
        .db()?
    {
        Some(names) if !names.is_empty() && !names.iter().any(|n| n == name.as_str()) => {
            Err(Problem::new(Code::PermissionDenied)
                .detail(format!("the puller grant does not name the target {name}")))
        }
        _ => Ok(()),
    }
}

/// `exports.bundle`: the envelope of the current build, or `304` when
/// `If-None-Match` names it. The pull notes the generation and the served
/// serials of the puller.
pub async fn bundle(
    engine: &Engine,
    actor: &Actor,
    space: &SpaceName,
    name: &TargetName,
    query: &BundleQuery,
    if_none_match: Option<&str>,
) -> Result<BundleAnswer> {
    let served = query.serials()?;
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    targets::target(&mut conn, row.id, name.as_str())
        .await
        .db()?
        .ok_or_else(|| not_found(space, name.as_str()))?;
    check_puller(&mut conn, actor, row.id, name).await?;
    targets::record_pull(&mut conn, row.id, name.as_str(), query.generation)
        .await
        .db()?;
    if !served.is_empty() {
        targets::see_serials(&mut conn, row.id, name.as_str(), &served)
            .await
            .db()?;
    }
    let build = targets::current_build(&mut conn, row.id, name.as_str())
        .await
        .db()?
        .ok_or_else(|| Problem::not_found(format!("the target {name} has no build yet")))?;
    let id = BuildId::from_uuid(build.id);
    let etag = bundle::etag(&id);
    if if_none_match
        .is_some_and(|tags| tags.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
    {
        return Ok(BundleAnswer::NotModified { etag });
    }
    let manifest: Manifest = build
        .manifest
        .map(serde_json::from_value)
        .transpose()
        .map_err(Problem::internal)?
        .ok_or_else(|| Problem::internal("a built build has no manifest"))?;
    let sealed = Sealed {
        manifest,
        tar: build.bundle.unwrap_or_default(),
        signature: build.signature.unwrap_or_default(),
    };
    let bytes = bundle::envelope(&sealed).map_err(Problem::internal)?;
    Ok(BundleAnswer::Envelope { etag, bytes })
}

/// `exports.report`: stores the report, the served serials, and the event
/// `export.deployed`.
pub async fn report(
    engine: &Engine,
    actor: &Actor,
    space: &SpaceName,
    name: &TargetName,
    body: ReportBody,
) -> Result<()> {
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    targets::target(&mut conn, row.id, name.as_str())
        .await
        .db()?
        .ok_or_else(|| not_found(space, name.as_str()))?;
    check_puller(&mut conn, actor, row.id, name).await?;
    let build = targets::build(&mut conn, row.id, name.as_str(), body.build.uuid())
        .await
        .db()?
        .ok_or_else(|| {
            Problem::validation("/build", format!("no build {} of {name}", body.build))
        })?;
    drop(conn);
    let detail = serde_json::to_value(&body.detail).map_err(Problem::internal)?;
    let (engine, actor, space, name) = (engine.clone(), actor.clone(), space.clone(), name.clone());
    let served: BTreeMap<String, u32> = body.detail.serials.clone();
    async move {
        engine
            .write(&actor, &space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    targets::insert_report(
                        cx.conn,
                        cx.space.id,
                        name.as_str(),
                        build.id,
                        cx.actor.subject.uuid(),
                        body.result.as_str(),
                        &detail,
                    )
                    .await
                    .db()?;
                    if !served.is_empty() {
                        targets::see_serials(cx.conn, cx.space.id, name.as_str(), &served)
                            .await
                            .db()?;
                    }
                    let payload = json!({
                        "target": name, "build": body.build, "generation": build.generation,
                        "result": body.result, "puller": cx.actor.subject,
                        "step": body.detail.step,
                    });
                    cx.emit(EventType::ExportDeployed, None, None, payload)
                        .await?;
                    Ok(())
                })
            })
            .await
    }
    .await
}

/// `exports.pin`: a new build with the content of an older build and
/// higher serials. The target stays on it until `exports.unpin`. The
/// commit hook of the task gets the target in the transaction of the
/// build.
pub async fn pin(
    engine: &Engine,
    rows: &dyn QueryRows,
    signer: &Arc<Signer>,
    space: &SpaceName,
    name: &TargetName,
    body: PinBody,
) -> Result<Target> {
    if body.reason.trim().is_empty() {
        return Err(Problem::validation("/reason", "a pin needs a reason"));
    }
    let mode = Mode::Pin {
        build: body.build,
        reason: body.reason,
    };
    let outcome: BuildOutcome = build::run(engine, rows, signer, space, name, mode).await?;
    if outcome.state != Some(BuildState::Built) {
        let message = outcome
            .report
            .errors
            .first()
            .map_or("the pin build fails".to_owned(), |e| {
                format!("{}: {}", e.code, e.message)
            });
        return Err(Problem::validation("/build", message));
    }
    get(engine, space, name).await
}

/// `exports.unpin`.
pub async fn unpin(engine: &Engine, space: &SpaceName, name: &TargetName) -> Result<Target> {
    let mut conn = engine.pool.acquire().await.db()?;
    let row = space_row(engine, &mut conn, space).await?;
    targets::target(&mut conn, row.id, name.as_str())
        .await
        .db()?
        .ok_or_else(|| not_found(space, name.as_str()))?;
    targets::set_pin(&mut conn, row.id, name.as_str(), None)
        .await
        .db()?;
    drop(conn);
    get(engine, space, name).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use ed25519_dalek::pkcs8::EncodePrivateKey as _;

    fn pem(seed: u8) -> String {
        SigningKey::from_bytes(&[seed; 32])
            .to_pkcs8_pem(Default::default())
            .unwrap()
            .to_string()
    }

    #[test]
    fn a_changed_key_file_gives_a_new_signer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ed25519.pem");
        let mut config = Config::default();
        config.exports.signing_key_file = path.display().to_string();
        config.exports.key_id = "export-1".into();

        std::fs::write(&path, pem(1)).unwrap();
        let first = signer(&config).unwrap();
        assert!(Arc::ptr_eq(&first, &signer(&config).unwrap()));

        std::fs::write(&path, pem(2)).unwrap();
        let second = signer(&config).unwrap();
        assert_ne!(first.verifying_key(), second.verifying_key());
        assert_eq!(
            second.verifying_key(),
            SigningKey::from_bytes(&[2; 32]).verifying_key()
        );

        // A bad file fails the build; the key does not fall back.
        std::fs::write(&path, "nonsense").unwrap();
        assert!(signer(&config).is_err());
    }
}
