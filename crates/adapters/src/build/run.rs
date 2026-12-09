//! The database steps of a build: snapshot, model, previous build, files,
//! bundle, rows and event.

use std::collections::BTreeMap;
use std::sync::Arc;

use bembel_core::dto::exports::{
    BuildError, BuildOutcome, BuildReport, BuildState, Manifest, TargetDeclaration, TargetKind,
    TargetName,
};
use bembel_core::event::EventType;
use bembel_core::id::{BuildId, ChangeSetId, ThingId};
use bembel_core::{BranchSel, Code, Problem, Result, SpaceName};
use bembel_engine::export::{ExportModel, ExportRequest};
use bembel_engine::{Engine, tasks};
use bembel_store::{DbResultExt, state};
use serde_json::{Value, json};

use super::{Content, Context, Rendered, render, repin};
use crate::bundle::{self, Files, Signer, Unsealed};
use crate::query::{QueryRows, builder_actor};
use crate::targets::{self, BuildRow, TargetRow};

/// Why a build runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// The builder: only a target with trigger `join` whose spaces changed
    /// since its last build.
    Auto,
    /// `exports.build`: build now.
    Manual,
    /// `exports.pin`: the content of an older build with higher serials.
    Pin { build: BuildId, reason: String },
}

fn nothing(report: BuildReport) -> BuildOutcome {
    BuildOutcome {
        build: None,
        state: None,
        report,
    }
}

fn declaration_of(row: &TargetRow) -> Result<TargetDeclaration> {
    serde_json::from_value(row.body.clone())
        .map_err(|e| Problem::internal(format!("export target {}: {e}", row.name)))
}

/// The files and the git paths of a stored build.
fn files_of(row: &BuildRow) -> Result<(Files, BTreeMap<String, String>)> {
    let files = match &row.bundle {
        Some(bytes) => bundle::untar(bytes).map_err(Problem::internal)?,
        None => Files::new(),
    };
    let paths = serde_json::from_value(row.paths.clone()).unwrap_or_default();
    Ok((files, paths))
}

/// Runs one build of a target. The answer names the new build; `None`
/// when nothing changed.
pub async fn run(
    engine: &Engine,
    rows: &dyn QueryRows,
    signer: &Arc<Signer>,
    space: &SpaceName,
    target: &TargetName,
    mode: Mode,
) -> Result<BuildOutcome> {
    let mut conn = engine.pool.acquire().await.db()?;
    let space_row = engine.space(&mut conn, space).await?;
    let row = targets::target(&mut conn, space_row.id, target.as_str())
        .await
        .db()?
        .ok_or_else(|| Problem::not_found(format!("no export target {target} in {space}")))?;
    let declaration = declaration_of(&row)?;
    let pinned = row.pinned_build.is_some();
    match &mode {
        Mode::Auto
            if pinned || declaration.trigger == bembel_core::dto::exports::Trigger::Manual =>
        {
            return Ok(nothing(BuildReport::default()));
        }
        Mode::Manual if pinned => {
            let mut report = BuildReport::default();
            report.errors.push(BuildError {
                code: "export.pinned".into(),
                message: "the target is pinned; unpin it to build".into(),
            });
            return Ok(nothing(report));
        }
        _ => {}
    }

    // The snapshot: the last data `seq` of main of each space.
    let mut snapshot = BTreeMap::new();
    for name in std::iter::once(space).chain(declaration.reads.iter()) {
        let other = engine.space(&mut conn, name).await?;
        let main = state::main_branch(&mut conn, other.id).await.db()?;
        let seq = targets::data_seq(&mut conn, other.id, main.id).await.db()?;
        snapshot.insert(name.to_string(), seq);
    }
    let snapshot_value = serde_json::to_value(&snapshot).map_err(Problem::internal)?;
    if mode == Mode::Auto && row.built_seq == snapshot_value {
        return Ok(nothing(BuildReport::default()));
    }
    let seq = snapshot[space.as_str()];

    let current = targets::current_build(&mut conn, space_row.id, target.as_str())
        .await
        .db()?;
    let (previous, previous_paths) = match &current {
        Some(build) => files_of(build)?,
        None => (Files::new(), BTreeMap::new()),
    };
    let serials = targets::serials(&mut conn, space_row.id, target.as_str())
        .await
        .db()?;
    let today = jiff::tz::TimeZone::UTC
        .to_datetime(engine.clock.now().to_jiff())
        .date();

    let rendered = match &mode {
        Mode::Pin { build, .. } => {
            let old = targets::build(&mut conn, space_row.id, target.as_str(), build.uuid())
                .await
                .db()?
                .filter(|b| b.state == BuildState::Built.as_str())
                .ok_or_else(|| Problem::validation("/build", format!("no built build {build}")))?;
            let (files, paths) = files_of(&old)?;
            repin(&files, &serials, today).map(|mut r| {
                r.paths = paths;
                r.report.pinned_from = Some(*build);
                r
            })
        }
        _ => {
            drop(conn);
            let content =
                match content(engine, rows, space, &space_row, target, &declaration, seq).await {
                    Ok(content) => content,
                    Err(problem) if problem.status < 500 => {
                        let error = BuildError {
                            code: format!("export.{}", problem.code),
                            message: problem.detail.unwrap_or(problem.title),
                        };
                        return fail(engine, space, target, &snapshot_value, error).await;
                    }
                    Err(problem) => return Err(problem),
                };
            let cx = Context {
                target,
                declaration: &declaration,
                today,
                previous: &previous,
                previous_paths: &previous_paths,
                serials: &serials,
            };
            render(&cx, &content)
        }
    };
    let rendered = match rendered {
        Ok(rendered) => rendered,
        Err(error) => return fail(engine, space, target, &snapshot_value, error).await,
    };

    let is_pin = matches!(mode, Mode::Pin { .. });
    if !is_pin && current.is_some() && rendered.files == previous {
        // Same content: no new bundle.
        let mut conn = engine.pool.acquire().await.db()?;
        targets::set_built(
            &mut conn,
            space_row.id,
            target.as_str(),
            &snapshot_value,
            None,
        )
        .await
        .db()?;
        return Ok(nothing(rendered.report));
    }

    let after = current
        .as_ref()
        .and_then(|b| b.snapshot.get(space.as_str())?.as_i64())
        .unwrap_or(0);
    let change_sets = if declaration.kind.is_query_kind() {
        let mut conn = engine.pool.acquire().await.db()?;
        targets::joined_change_sets(&mut conn, space_row.id, after, seq)
            .await
            .db()?
            .into_iter()
            .map(ChangeSetId::from_uuid)
            .collect()
    } else {
        Vec::new()
    };
    let pin = match &mode {
        Mode::Pin { build, reason } => Some((*build, reason.clone())),
        _ => None,
    };
    store(
        engine,
        signer,
        Store {
            space: space.clone(),
            target: target.clone(),
            kind: declaration.kind,
            snapshot,
            rendered,
            root: declaration.root.clone(),
            change_sets,
            pin,
        },
    )
    .await
}

/// Refuses the rows of a `chef-data-bag` target with a value that the
/// server keeps from agents (`sensitive`, `secret-ref`) or with a computed
/// column: a data bag item leaves the instance and holds no secret.
async fn plain_fields_only(
    engine: &Engine,
    space: &SpaceName,
    space_row: &bembel_store::landscape::SpaceRow,
    rows: &[crate::git::GitRow],
) -> Result<()> {
    let mut conn = engine.pool.acquire().await.db()?;
    let main = state::main_branch(&mut conn, space_row.id).await.db()?.id;
    let words = bembel_engine::WordSet::load(&mut conn, space, space_row.id, main, main).await?;
    match refused_field(rows, &words) {
        Some(message) => Err(Problem::validation("/query", message)),
        None => Ok(()),
    }
}

/// Why a data bag cannot take the rows: a computed column, or a field
/// that is `sensitive` or a `secret-ref`.
pub(crate) fn refused_field(
    rows: &[crate::git::GitRow],
    words: &bembel_engine::WordSet,
) -> Option<String> {
    use bembel_core::field::FieldDef;
    use bembel_rules::WordLookup;
    for row in rows {
        if let Some(column) = row.columns.keys().next() {
            return Some(format!(
                "a data bag item takes plain fields only, not the computed column {column}"
            ));
        }
        for path in row.values.keys() {
            if WordLookup::field(words, path).is_some_and(FieldDef::is_redacted_for_agents) {
                return Some(format!(
                    "{path} is sensitive or a secret reference; a data bag holds neither"
                ));
            }
        }
    }
    None
}

/// Reads the content of the target at the snapshot.
async fn content(
    engine: &Engine,
    rows: &dyn QueryRows,
    space: &SpaceName,
    space_row: &bembel_store::landscape::SpaceRow,
    target: &TargetName,
    declaration: &TargetDeclaration,
    seq: i64,
) -> Result<Content> {
    if declaration.kind.is_query_kind() {
        let rows = rows.rows(engine, space, declaration, seq).await?;
        if declaration.kind == TargetKind::ChefDataBag {
            plain_fields_only(engine, space, space_row, &rows).await?;
        }
        return Ok(Content::Git(rows));
    }
    let kind = declaration.kind.as_str();
    let source = engine.packs.export_source(kind).ok_or_else(|| {
        Problem::validation("/kind", format!("no pack serves the target kind {kind}"))
    })?;
    let settings = Value::Object(declaration.settings.clone());
    let request = ExportRequest {
        space: space_row.id,
        seq,
        target_kind: kind,
        target: target.as_str(),
        settings: &settings,
    };
    let mut conn = engine.pool.acquire().await.db()?;
    Ok(match source.model(&mut conn, &request).await? {
        ExportModel::Dns(model) => Content::Dns(model),
        ExportModel::Dhcp(model) => Content::Dhcp(model),
    })
}

/// Stores a failed build and its event.
async fn fail(
    engine: &Engine,
    space: &SpaceName,
    target: &TargetName,
    snapshot: &Value,
    error: BuildError,
) -> Result<BuildOutcome> {
    let id = BuildId::from(engine.ids.ulid());
    let report = BuildReport {
        errors: vec![error],
        ..BuildReport::default()
    };
    let report_value = serde_json::to_value(&report).map_err(Problem::internal)?;
    let errors = report.errors.clone();
    let (engine, space, target, snapshot) = (
        engine.clone(),
        space.clone(),
        target.clone(),
        snapshot.clone(),
    );
    async move {
        let actor = builder_actor();
        engine
            .write(&actor, &space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    let row = targets::target_for_update(cx.conn, cx.space.id, target.as_str())
                        .await
                        .db()?
                        .ok_or_else(|| Problem::not_found(format!("no export target {target}")))?;
                    let generation = row.generation + 1;
                    targets::insert_build(
                        cx.conn,
                        &BuildRow {
                            id: id.uuid(),
                            space: cx.space.id,
                            target: target.to_string(),
                            generation,
                            snapshot: snapshot.clone(),
                            state: BuildState::Failed.to_string(),
                            manifest: None,
                            signature: None,
                            bundle: None,
                            report: report_value.clone(),
                            paths: json!({}),
                            created_at: cx.now(),
                        },
                    )
                    .await
                    .db()?;
                    targets::set_built(
                        cx.conn,
                        cx.space.id,
                        target.as_str(),
                        &snapshot,
                        Some(generation),
                    )
                    .await
                    .db()?;
                    let payload = json!({
                        "target": target, "build": id, "generation": generation,
                        "errors": errors,
                    });
                    cx.emit(EventType::ExportFailed, None, None, payload)
                        .await?;
                    Ok(())
                })
            })
            .await
    }
    .await?;
    Ok(BuildOutcome {
        build: Some(id),
        state: Some(BuildState::Failed),
        report,
    })
}

struct Store {
    space: SpaceName,
    target: TargetName,
    kind: TargetKind,
    snapshot: BTreeMap<String, i64>,
    rendered: Rendered,
    root: Option<String>,
    change_sets: Vec<ChangeSetId>,
    pin: Option<(BuildId, String)>,
}

/// Seals the bundle and stores the build, the serials and the event in
/// one transaction on main.
async fn store(engine: &Engine, signer: &Arc<Signer>, s: Store) -> Result<BuildOutcome> {
    let id = BuildId::from(engine.ids.ulid());
    let snapshot_value = serde_json::to_value(&s.snapshot).map_err(Problem::internal)?;
    let report_value = serde_json::to_value(&s.rendered.report).map_err(Problem::internal)?;
    let paths_value = serde_json::to_value(&s.rendered.paths).map_err(Problem::internal)?;
    let manifest = Manifest {
        format: Manifest::FORMAT,
        kind: s.kind,
        target: s.target.clone(),
        instance: engine.instance().to_owned(),
        space: s.space.clone(),
        build: id,
        generation: 0,
        snapshot: s.snapshot.clone(),
        key_id: String::new(),
        bundle_sha256: String::new(),
        files: BTreeMap::new(),
        serials: s.rendered.manifest_serials(),
        root: s.root.clone().filter(|_| s.kind.is_query_kind()),
        change_sets: s.change_sets.clone(),
    };
    let held: Vec<ThingId> = if s.kind.is_query_kind() {
        s.rendered
            .report
            .held_back
            .iter()
            .filter_map(|h| h.thing.parse().ok())
            .collect()
    } else {
        Vec::new()
    };
    let report = s.rendered.report.clone();
    let target = s.target.clone();
    let (engine, signer) = (engine.clone(), Arc::clone(signer));
    let generation = async move {
        let actor = builder_actor();
        let Store {
            space,
            target,
            kind,
            rendered,
            pin,
            ..
        } = s;
        engine
            .write(&actor, &space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    let row = targets::target_for_update(cx.conn, cx.space.id, target.as_str())
                        .await
                        .db()?
                        .ok_or_else(|| Problem::not_found(format!("no export target {target}")))?;
                    if pin.is_none() && row.pinned_build.is_some() {
                        return Err(Problem::new(Code::SpaceBusy).detail("the target was pinned"));
                    }
                    let generation = row.generation + 1;
                    let mut manifest = manifest.clone();
                    manifest.generation = generation;
                    let sealed = bundle::seal(
                        Unsealed {
                            manifest,
                            files: rendered.files.clone(),
                        },
                        &signer,
                    )
                    .map_err(Problem::internal)?;
                    let manifest_value =
                        serde_json::to_value(&sealed.manifest).map_err(Problem::internal)?;
                    targets::insert_build(
                        cx.conn,
                        &BuildRow {
                            id: id.uuid(),
                            space: cx.space.id,
                            target: target.to_string(),
                            generation,
                            snapshot: snapshot_value.clone(),
                            state: BuildState::Built.to_string(),
                            manifest: Some(manifest_value),
                            signature: Some(sealed.signature),
                            bundle: Some(sealed.tar),
                            report: report_value.clone(),
                            paths: paths_value.clone(),
                            created_at: cx.now(),
                        },
                    )
                    .await
                    .db()?;
                    targets::put_serials(cx.conn, cx.space.id, target.as_str(), &rendered.serials)
                        .await
                        .db()?;
                    targets::set_built(
                        cx.conn,
                        cx.space.id,
                        target.as_str(),
                        &snapshot_value,
                        Some(generation),
                    )
                    .await
                    .db()?;
                    if let Some((build, reason)) = &pin {
                        targets::set_pin(
                            cx.conn,
                            cx.space.id,
                            target.as_str(),
                            Some((build.uuid(), reason.as_str())),
                        )
                        .await
                        .db()?;
                    }
                    for thing in &held {
                        let title = format!("{thing} stays out of the export {target}");
                        let dedupe = format!("export:{target}:{thing}");
                        let task = tasks::NewTask {
                            space: cx.space.id,
                            thing: Some(thing.uuid()),
                            cause: "export.held-back",
                            owner_team: cx.space.owner_team,
                            title: &title,
                            dedupe: &dedupe,
                            due: None,
                        };
                        tasks::open(cx.conn, cx.engine.ids.as_ref(), &task).await?;
                    }
                    let payload = json!({
                        "target": target, "build": id, "generation": generation,
                        "kind": kind,
                    });
                    cx.emit(EventType::ExportBuilt, None, None, payload).await?;
                    if pin.is_some() {
                        // The answer of `exports.pin` goes into this
                        // transaction through the commit hook of the task.
                        let row = targets::target(cx.conn, cx.space.id, target.as_str())
                            .await
                            .db()?
                            .ok_or_else(|| {
                                Problem::not_found(format!("no export target {target}"))
                            })?;
                        let answer = crate::exports::answer(cx.conn, &cx.space_name, &row).await?;
                        bembel_engine::write::before_commit(cx.conn, &answer).await?;
                    }
                    Ok(generation)
                })
            })
            .await
    }
    .await?;
    tracing::info!(%target, build = %id, generation, "export build");
    Ok(BuildOutcome {
        build: Some(id),
        state: Some(BuildState::Built),
        report,
    })
}
