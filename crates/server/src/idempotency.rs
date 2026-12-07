//! Idempotency keys. See `design/contract#idempotency`.
//!
//! The dispatch claims a key in a short transaction before the handler
//! runs. Each write stores the answer in its own transaction, so a retry
//! after a crash replays the answer and never runs the write again:
//!
//! - A handler that writes through the engine uses [`Call::write`]: the
//!   [`AnswerHook`] stores the answer in the write transaction of the
//!   engine.
//! - A handler with its own transaction ends it with [`Call::commit`].
//!
//! Reads store the answer after the handler, in their own short
//! transaction. A claim whose call ended without an answer (a stopped
//! replica, a lost connection) is taken over after the time limit of the
//! operation.
//!
//! [`Call::write`]: crate::call::Call::write
//! [`Call::commit`]: crate::call::Call::commit

use std::any::Any;
use std::time::Duration;

use bembel_contract::{Body, Header, Idempotency, Operation};
use bembel_core::dto::contract::canonical;
use bembel_core::{Actor, Code, Problem, Result};
use bembel_engine::CommitHook;
use bembel_store::{Conn, DbResultExt, Pool, Tx, sqlx};
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::call::Answer;
use crate::state::AppState;

/// How long a key lives.
pub const KEY_LIFE: Duration = Duration::from_secs(24 * 3600);
/// How long a retry waits for the first call.
pub const WAIT: Duration = Duration::from_secs(5);
/// The poll interval of a waiting retry.
const POLL: Duration = Duration::from_millis(100);
/// A claim without an answer is stale this long after the time limit of
/// its operation.
const GRACE: Duration = Duration::from_secs(30);
/// Rows of one sweep step.
const SWEEP_BATCH: i64 = 500;

/// The header of a replayed answer.
pub const IDEMPOTENT_REPLAYED: HeaderName = HeaderName::from_static("idempotent-replayed");

/// The key of a call. A missing key of an operation with
/// `idempotency: required` gives `400`; a call with `dry_run: true` needs
/// no key and stores nothing.
pub fn key_of(
    operation: &Operation,
    headers: &HeaderMap,
    body: Option<&Value>,
) -> Result<Option<String>> {
    if operation.idempotency == Idempotency::None {
        return Ok(None);
    }
    if body.is_some_and(|b| b["dry_run"] == Value::Bool(true)) {
        return Ok(None);
    }
    let Some(value) = headers.get(Header::IdempotencyKey.as_str()) else {
        return match operation.idempotency {
            Idempotency::Required => Err(Problem::invalid_request(
                "the operation needs the header Idempotency-Key",
            )),
            _ => Ok(None),
        };
    };
    let key = value
        .to_str()
        .ok()
        .filter(|k| (8..=255).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| {
            Problem::invalid_request("Idempotency-Key has 8 to 255 visible ASCII characters")
        })?;
    Ok(Some(key.to_owned()))
}

/// The SHA-256 fingerprint of method, path, query and canonical body. A
/// multipart body counts with its parts, without its random boundary, so
/// that a retry of a client with a new boundary fits. A body that the
/// dispatch does not read counts by its type and length.
pub fn fingerprint(
    operation: &Operation,
    path: &str,
    query: Option<&str>,
    headers: &HeaderMap,
    body: Option<&Value>,
    raw: Option<&[u8]>,
) -> Vec<u8> {
    let mut hash = Sha256::new();
    hash.update(operation.method.as_str());
    hash.update(b"\n");
    hash.update(path);
    hash.update(b"\n");
    hash.update(query.unwrap_or(""));
    hash.update(b"\n");
    match (operation.body, body) {
        (Body::Json(_), Some(body)) => hash.update(canonical(body)),
        (Body::Multipart, _) if raw.is_some() => {
            let content_type = headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            hash.update(without_boundary(raw.unwrap_or_default(), content_type));
        }
        (Body::Multipart | Body::Stream(_), _) => {
            for name in [http::header::CONTENT_TYPE, http::header::CONTENT_LENGTH] {
                hash.update(headers.get(&name).map(|v| v.as_bytes()).unwrap_or(b""));
                hash.update(b"\n");
            }
        }
        _ => {}
    }
    hash.finalize().to_vec()
}

/// A multipart body with each delimiter `--<boundary>` as `--boundary`.
fn without_boundary(raw: &[u8], content_type: &str) -> Vec<u8> {
    let boundary = content_type.split(';').find_map(|param| {
        let (name, value) = param.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("boundary")
            .then(|| value.trim().trim_matches('"'))
    });
    let Some(boundary) = boundary.filter(|b| !b.is_empty()) else {
        return raw.to_vec();
    };
    let delimiter = format!("--{boundary}");
    let delimiter = delimiter.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while !rest.is_empty() {
        if rest.starts_with(delimiter) {
            out.extend_from_slice(b"--boundary");
            rest = &rest[delimiter.len()..];
        } else {
            out.push(rest[0]);
            rest = &rest[1..];
        }
    }
    out
}

/// What the dispatch does with a keyed call.
pub enum Begin {
    /// Run the handler, then [`Claim::finish`].
    Run(Claim),
    /// Give the stored answer of the first call.
    Replay(Answer),
}

/// A claimed key. A claim that is dropped without `finish` removes its row.
pub struct Claim {
    pool: Pool,
    key: KeyRef,
    open: bool,
}

/// The row of a claimed key. `claimed_at` tells this claim from a later
/// claim of the same key.
#[derive(Debug, Clone)]
pub struct KeyRef {
    subject: Uuid,
    key: String,
    claimed_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct KeyRow {
    fingerprint: Vec<u8>,
    status: Option<i32>,
    answer: Option<Value>,
    created_at: chrono::DateTime<chrono::Utc>,
    expired: bool,
    stale: bool,
}

/// Claims the key, or finds the answer of an earlier call with it.
pub async fn begin(
    state: &AppState,
    actor: &Actor,
    operation: &Operation,
    key: &str,
    fingerprint: &[u8],
) -> Result<Begin> {
    let pool = state.pool();
    let subject = actor.subject.uuid();
    let stale_after = operation.timeout + GRACE;
    let claim = |claimed_at| Claim {
        pool: pool.clone(),
        key: KeyRef {
            subject,
            key: key.to_owned(),
            claimed_at,
        },
        open: true,
    };
    for _ in 0..3 {
        let inserted: Option<DateTime<Utc>> = sqlx::query_scalar(concat!(
            "INSERT INTO idempotency_key (subject, key, fingerprint) VALUES ($1, $2, $3) ",
            "ON CONFLICT (subject, key) DO NOTHING RETURNING created_at"
        ))
        .bind(subject)
        .bind(key)
        .bind(fingerprint)
        .fetch_optional(pool)
        .await
        .db()?;
        if let Some(claimed_at) = inserted {
            return Ok(Begin::Run(claim(claimed_at)));
        }
        let Some(row) = read(pool, subject, key, stale_after).await? else {
            continue;
        };
        if row.expired {
            sqlx::query(
                "DELETE FROM idempotency_key WHERE subject = $1 AND key = $2 AND created_at = $3",
            )
            .bind(subject)
            .bind(key)
            .bind(row.created_at)
            .execute(pool)
            .await
            .db()?;
            continue;
        }
        if row.fingerprint != fingerprint {
            return Err(Problem::new(Code::IdempotencyMismatch)
                .detail("the key was used with another method, path or body"));
        }
        if let (Some(status), Some(answer)) = (row.status, &row.answer) {
            return replay(status, answer).map(Begin::Replay);
        }
        if row.stale {
            let taken: Option<DateTime<Utc>> = sqlx::query_scalar(concat!(
                "UPDATE idempotency_key SET created_at = now() ",
                "WHERE subject = $1 AND key = $2 AND status IS NULL AND created_at = $3 ",
                "RETURNING created_at"
            ))
            .bind(subject)
            .bind(key)
            .bind(row.created_at)
            .fetch_optional(pool)
            .await
            .db()?;
            if let Some(claimed_at) = taken {
                return Ok(Begin::Run(claim(claimed_at)));
            }
            continue;
        }
        // The first call still runs: wait for its answer.
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            tokio::time::sleep(POLL).await;
            match read(pool, subject, key, stale_after).await? {
                None => break,
                Some(row) => {
                    if let (Some(status), Some(answer)) = (row.status, &row.answer) {
                        return replay(status, answer).map(Begin::Replay);
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Problem::new(Code::IdempotencyInProgress)
                    .detail("the first call with this key still runs")
                    .with("retry_after", 1));
            }
        }
    }
    Err(Problem::new(Code::IdempotencyInProgress)
        .detail("the key changes too often")
        .with("retry_after", 1))
}

async fn read(pool: &Pool, subject: Uuid, key: &str, stale: Duration) -> Result<Option<KeyRow>> {
    sqlx::query_as(concat!(
        "SELECT fingerprint, status, answer, created_at, ",
        "created_at < now() - make_interval(secs => $3) AS expired, ",
        "(status IS NULL AND created_at < now() - make_interval(secs => $4)) AS stale ",
        "FROM idempotency_key WHERE subject = $1 AND key = $2"
    ))
    .bind(subject)
    .bind(key)
    .bind(KEY_LIFE.as_secs_f64())
    .bind(stale.as_secs_f64())
    .fetch_optional(pool)
    .await
    .db()
}

/// The answer of a stored row.
fn replay(status: i32, stored: &Value) -> Result<Answer> {
    let status = u16::try_from(status).map_err(Problem::internal)?;
    if stored["kind"] == "empty" {
        return Ok(Answer::Empty(status));
    }
    let mut headers = Vec::new();
    for pair in stored["headers"].as_array().into_iter().flatten() {
        if let (Some(name), Some(value)) = (pair[0].as_str(), pair[1].as_str())
            && let (Ok(name), Ok(value)) =
                (HeaderName::try_from(name), HeaderValue::from_str(value))
        {
            headers.push((name, value));
        }
    }
    Ok(Answer::Json {
        status,
        body: stored["body"].clone(),
        headers,
    })
}

/// The stored form of a success answer. A byte answer is not stored.
fn stored(answer: &Answer) -> Option<(u16, Value)> {
    match answer {
        Answer::Json {
            status,
            body,
            headers,
        } => {
            let headers: Vec<Value> = headers
                .iter()
                .filter_map(|(n, v)| Some(json!([n.as_str(), v.to_str().ok()?])))
                .collect();
            Some((
                *status,
                json!({"kind": "json", "body": body, "headers": headers}),
            ))
        }
        Answer::Empty(status) => Some((*status, json!({"kind": "empty"}))),
        Answer::Bytes { .. } => None,
    }
    .filter(|(status, _)| (200..300).contains(status))
}

/// Stores the answer of a keyed call in the write transaction of the
/// engine. `shape` makes the answer from the value of the write; the
/// handler makes its answer with the same function. A write whose value
/// has another type stores nothing.
pub struct AnswerHook<T> {
    key: KeyRef,
    shape: fn(&T) -> Result<Answer>,
}

impl<T> AnswerHook<T> {
    pub fn new(key: KeyRef, shape: fn(&T) -> Result<Answer>) -> Self {
        Self { key, shape }
    }
}

impl<T: Any + Send + Sync> CommitHook for AnswerHook<T> {
    fn before_commit<'a>(
        &'a self,
        conn: &'a mut Conn,
        value: &'a (dyn Any + Send + Sync),
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Some(value) = value.downcast_ref::<T>() else {
                return Ok(());
            };
            store(conn, &self.key, &(self.shape)(value)?).await
        })
    }
}

/// Stores a success answer for a claimed key on the connection of the
/// write transaction of the call. A claim that another call took over
/// gives `409 idempotency.in-progress`: the write rolls back.
pub async fn store(conn: &mut Conn, key: &KeyRef, answer: &Answer) -> Result<()> {
    let Some((status, answer)) = stored(answer) else {
        return Ok(());
    };
    let kept: Option<i32> = sqlx::query_scalar(concat!(
        "UPDATE idempotency_key SET status = $4, answer = $5 ",
        "WHERE subject = $1 AND key = $2 AND created_at = $3 RETURNING 1"
    ))
    .bind(key.subject)
    .bind(&key.key)
    .bind(key.claimed_at)
    .bind(i32::from(status))
    .bind(answer)
    .fetch_optional(conn)
    .await
    .db()?;
    match kept {
        Some(_) => Ok(()),
        None => Err(Problem::new(Code::IdempotencyInProgress)
            .detail("another call holds the key")
            .with("retry_after", 1)),
    }
}

/// Stores the answer of a claimed key in a write transaction and commits
/// it. Without a key it only commits.
pub async fn commit(mut tx: Tx<'_>, key: Option<&KeyRef>, answer: Answer) -> Result<Answer> {
    if let Some(key) = key {
        store(&mut tx, key, &answer).await?;
    }
    tx.commit().await.db()?;
    Ok(answer)
}

impl Claim {
    /// The row of the claim, for an [`AnswerHook`].
    pub fn key(&self) -> KeyRef {
        self.key.clone()
    }

    /// Stores a success answer, or removes the claim after a failure. A
    /// failed call stores nothing. An answer that the engine stored in its
    /// write transaction stays.
    pub async fn finish(mut self, result: &Result<Answer>) {
        self.open = false;
        let keep = match result {
            Ok(answer) => stored(answer),
            Err(_) => None,
        };
        let (subject, key) = (self.key.subject, &self.key.key);
        let outcome = match keep {
            Some((status, answer)) => sqlx::query(concat!(
                "UPDATE idempotency_key SET status = $3, answer = $4 ",
                "WHERE subject = $1 AND key = $2 AND status IS NULL"
            ))
            .bind(subject)
            .bind(key)
            .bind(i32::from(status))
            .bind(answer)
            .execute(&self.pool)
            .await
            .map(|_| ()),
            None => remove(&self.pool, subject, key).await,
        };
        if let Err(error) = outcome {
            tracing::warn!(%error, "the idempotency key is not stored");
        }
    }
}

async fn remove(pool: &Pool, subject: Uuid, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM idempotency_key WHERE subject = $1 AND key = $2 AND status IS NULL")
        .bind(subject)
        .bind(key)
        .execute(pool)
        .await
        .map(|_| ())
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        // The call stopped before its end: give the key free.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let (pool, subject, key) = (self.pool.clone(), self.key.subject, self.key.key.clone());
            runtime.spawn(async move {
                if let Err(error) = remove(&pool, subject, &key).await {
                    tracing::warn!(%error, "the idempotency claim is not removed");
                }
            });
        }
    }
}

/// Removes the keys that are older than 24 h. The reaper calls it.
pub async fn sweep(state: &AppState) -> Result<()> {
    loop {
        let removed = sqlx::query(concat!(
            "DELETE FROM idempotency_key WHERE (subject, key) IN (",
            "SELECT subject, key FROM idempotency_key ",
            "WHERE created_at < now() - make_interval(secs => $1) ",
            "LIMIT $2 FOR UPDATE SKIP LOCKED)"
        ))
        .bind(KEY_LIFE.as_secs_f64())
        .bind(SWEEP_BATCH)
        .execute(state.pool())
        .await
        .db()?
        .rows_affected();
        if removed < SWEEP_BATCH as u64 {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_boundary_keeps_the_fingerprint() {
        let body = |b: &str| {
            format!(
                "--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"net.json\"\r\n\
                 \r\n{{\"space\": \"net\"}}\r\n--{b}--\r\n"
            )
        };
        let first = without_boundary(body("x1").as_bytes(), "multipart/form-data; boundary=x1");
        let retry = without_boundary(
            body("y22").as_bytes(),
            "multipart/form-data; boundary=\"y22\"",
        );
        assert_eq!(first, retry);
        let other = body("x1").replace("net", "phy");
        let other = without_boundary(other.as_bytes(), "multipart/form-data; boundary=x1");
        assert_ne!(first, other);
        // Without a boundary the bytes stay.
        assert_eq!(without_boundary(b"--a", "text/plain"), b"--a");
    }
}
