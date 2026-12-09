//! The handlers of `bembel_contract::ops::exports`.

use axum::extract::FromRequest as _;
use bembel_adapters::build::{self as export_build, Mode};
use bembel_adapters::command_file::{self, CommandFile};
use bembel_adapters::exports::{self, BundleAnswer};
use bembel_adapters::query::StoredQuery;
use bembel_adapters::{bundle, imports};
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::exports::{
    BuildsQuery, BundleQuery, ControllerStatus, OperationAnswer, OperationState, PinBody,
    ReportBody, Target, TargetDeclaration, TargetPath,
};
use bembel_core::id::OperationId;
use bembel_core::{Problem, Result};
use bembel_engine::Engine;
use bembel_store::{DbResultExt, Tx};
use http::header::{ETAG, LOCATION};
use serde_json::Value;

use crate::api::operations::{self, Progress};
use crate::call::{Answer, Call, Route, route};

pub fn routes() -> Vec<Route> {
    vec![
        route("exports.list", list),
        route("exports.put", put),
        route("exports.delete", delete),
        route("exports.build", build),
        route("exports.builds", builds),
        route("exports.bundle", bundle_get),
        route("exports.report", report),
        route("exports.status", status),
        route("exports.pin", pin),
        route("exports.unpin", unpin),
        route("imports.create", import),
    ]
}

async fn list(call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    Answer::json(&exports::list(&call.state.engine, &path.space).await?)
}

/// The answer of a target, with its `ETag`.
fn target_answer(target: &Target) -> Result<Answer> {
    let etag = exports::target_etag(target.revision);
    Ok(Answer::json(target)?.with_header(ETAG, &etag))
}

async fn put(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let declaration: TargetDeclaration = call.json()?;
    let if_match = call.header("if-match");
    // A new target answers `200` too, as `screens.put` and `queries.put` do.
    let work = exports::put(
        &call.state.engine,
        &path.space,
        &path.target,
        declaration,
        if_match,
    );
    call.write(work, target_answer).await
}

async fn delete(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    exports::delete(&call.state.engine, &path.space, &path.target).await?;
    Ok(Answer::no_content())
}

/// Writes a new operation of the actor in a transaction. The caller
/// commits it with the answer, then starts the work.
async fn start(
    engine: &Engine,
    owner: uuid::Uuid,
    name: &str,
    space: &bembel_core::SpaceName,
) -> Result<(Tx<'static>, OperationAnswer)> {
    let mut tx = engine.pool.begin().await.db()?;
    let space_row = engine.space(&mut tx, space).await?;
    let id = OperationId::from(engine.ids.ulid());
    operations::insert(&mut tx, id, owner, name, Some(space_row.id)).await?;
    let op = OperationAnswer {
        id,
        state: OperationState::Pending,
        progress: Value::Object(Default::default()),
        result: None,
        problem: None,
    };
    Ok((tx, op))
}

/// `202` with the `Location` of the operation.
fn accepted(op: &OperationAnswer) -> Result<Answer> {
    Ok(Answer::json_status(202, op)?.with_header(LOCATION, &format!("/v1/operations/{}", op.id)))
}

/// Runs the work of an operation in the background and stores its end.
fn spawn_operation<F, Fut>(engine: Engine, id: OperationId, work: F)
where
    F: FnOnce(Engine) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value>> + Send,
{
    tokio::spawn(async move {
        let progress = Progress::new(engine.pool.clone(), id);
        let outcome = work(engine).await;
        if let Err(problem) = progress.finish(&outcome).await {
            tracing::warn!(%problem, %id, "the end of an operation is not stored");
        }
    });
}

async fn build(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let engine = call.state.engine.clone();
    exports::get(&engine, &path.space, &path.target).await?;
    let signer = exports::signer(&engine.config)?;
    let (tx, op) = start(
        &engine,
        call.actor.subject.uuid(),
        "exports.build",
        &path.space,
    )
    .await?;
    let answer = call.commit(tx, accepted(&op)?).await?;
    let TargetPath { space, target } = path;
    spawn_operation(engine, op.id, move |engine| async move {
        let outcome = export_build::run(
            &engine,
            &StoredQuery,
            &signer,
            &space,
            &target,
            Mode::Manual,
        )
        .await;
        crate::metrics::observe_build(&space, target.as_str(), &outcome);
        serde_json::to_value(outcome?).map_err(Problem::internal)
    });
    Ok(answer)
}

async fn builds(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let query: BuildsQuery = call.query()?;
    Answer::json(
        &exports::builds(&call.state.engine, &path.space, &path.target, &query.page()).await?,
    )
}

async fn bundle_get(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let query: BundleQuery = call.query()?;
    let answer = exports::bundle(
        &call.state.engine,
        &call.actor,
        &path.space,
        &path.target,
        &query,
        call.header("if-none-match"),
    )
    .await?;
    let now = call.state.engine.clock.now();
    crate::metrics::observe_pull(&path.space, path.target.as_str(), now);
    Ok(match answer {
        BundleAnswer::NotModified { .. } => Answer::Empty(304),
        BundleAnswer::Envelope { etag, bytes } => {
            Answer::bytes(bundle::MEDIA_TYPE, bytes).with_header(ETAG, &etag)
        }
    })
}

async fn report(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let body: ReportBody = call.json()?;
    let work = exports::report(
        &call.state.engine,
        &call.actor,
        &path.space,
        &path.target,
        body,
    );
    call.write(work, |_: &()| Ok(Answer::no_content())).await
}

async fn status(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let body: ControllerStatus = call.json()?;
    let answer =
        crate::push::status(&call.state, &call.actor, &path.space, &path.target, body).await?;
    Answer::json(&answer)
}

async fn pin(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let body: PinBody = call.json()?;
    let engine = call.state.engine.clone();
    let signer = exports::signer(&engine.config)?;
    // The build of the pin stores the answer in its transaction.
    let work = exports::pin(
        &engine,
        &StoredQuery,
        &signer,
        &path.space,
        &path.target,
        body,
    );
    call.write(work, target_answer).await
}

async fn unpin(call: Call) -> Result<Answer> {
    let path: TargetPath = call.path()?;
    let target = exports::unpin(&call.state.engine, &path.space, &path.target).await?;
    target_answer(&target)
}

/// The bytes of the part `file` of a multipart body.
async fn file_part(content_type: &str, body: bytes::Bytes) -> Result<bytes::Bytes> {
    let request = http::Request::builder()
        .header(http::header::CONTENT_TYPE, content_type)
        .body(axum::body::Body::from(body))
        .map_err(Problem::internal)?;
    let mut multipart = axum::extract::Multipart::from_request(request, &())
        .await
        .map_err(|e| Problem::invalid_request(format!("multipart: {e}")))?;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| Problem::invalid_request(format!("multipart: {e}")))?
    {
        if field.name() == Some(command_file::PART) {
            return field
                .bytes()
                .await
                .map_err(|e| Problem::invalid_request(format!("multipart: {e}")));
        }
    }
    Err(Problem::validation(
        "/file",
        format!("the body has no part {}", command_file::PART),
    ))
}

async fn import(mut call: Call) -> Result<Answer> {
    let path: SpacePath = call.path()?;
    let engine = call.state.engine.clone();
    let limit = engine.config.limits.import_body_bytes;
    let body = call
        .stream
        .take()
        .ok_or_else(|| Problem::invalid_request("the call has no body"))?;
    let bytes = crate::dispatch::read(body, limit).await?;
    let content_type = call.header("content-type").unwrap_or_default().to_owned();
    let file = CommandFile::parse(&file_part(&content_type, bytes).await?)?;
    if file.space != path.space {
        return Err(Problem::validation(
            "/space",
            format!("the file is for {}, not for {}", file.space, path.space),
        ));
    }
    let (tx, op) = start(
        &engine,
        call.actor.subject.uuid(),
        "imports.create",
        &path.space,
    )
    .await?;
    let answer = call.commit(tx, accepted(&op)?).await?;
    let (actor, space, id) = (call.actor.clone(), path.space, op.id);
    spawn_operation(engine, id, move |engine| async move {
        let pool = engine.pool.clone();
        let progress = move |value: Value| {
            let pool = pool.clone();
            tokio::spawn(async move {
                let _ = Progress::new(pool, id).set(value).await;
            });
        };
        let result = imports::run(&engine, &actor, &space, file, &progress).await?;
        serde_json::to_value(result).map_err(Problem::internal)
    });
    Ok(answer)
}
