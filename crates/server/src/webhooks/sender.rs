//! The webhook sender. See `design/contract#webhooks` and
//! `design/operations#scaling-and-workers`.
//!
//! - One unit of work is one space of one webhook. The sender locks its
//!   cursor row with `FOR UPDATE SKIP LOCKED` while it delivers, so one
//!   event of a space goes at a time and in `seq` order.
//! - One delivery is one event with 9 attempts: now, then after 5 s,
//!   30 s, 2 min, 10 min, 30 min, 2 h, 6 h and 24 h. Success is a `2xx`
//!   within 10 s. The cursor moves only after a success.
//! - When the last attempt fails, the delivery is dead, the webhook goes
//!   to `disabled`, and the space gets the event `webhook.disabled`. No
//!   event is skipped: enabling resumes at the dead delivery.
//! - Each write checks the lease of the worker before its commit.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bembel_core::access::{AuthKind, Origin, Scope};
use bembel_core::dto::commands::EventsQuery;
use bembel_core::dto::webhooks::WebhookBranches;
use bembel_core::event::EventType;
use bembel_core::id::{DeliveryId, WebhookId};
use bembel_core::time::SignedDuration;
use bembel_core::{Actor, BranchSel, Problem, Result, SpaceName, Timestamp};
use bembel_outbound::{Limits, Outbound, Request};
use bembel_store::{DbResultExt, Tx};
use futures::StreamExt;
use http::Method;
use serde_json::json;
use sqlx::FromRow;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{HookRow, hook, sealer, sign};
use crate::state::AppState;
use crate::workers::Worker;

/// The attempts of one delivery.
pub const ATTEMPTS: i16 = 9;
/// The wait after failed attempt 1 to 8.
pub const DELAYS: [i64; 8] = [5, 30, 120, 600, 1800, 7200, 21_600, 86_400];
/// The time limit of one attempt.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The most bytes of an answer that the sender reads.
const MAX_ANSWER: usize = 64 * 1024;
/// The time between two runs.
pub const PERIOD: Duration = Duration::from_secs(5);
/// The most events of one space of one webhook in one run.
const PER_RUN: usize = 100;
/// The units of work at the same time.
const PARALLEL: usize = 4;
/// The longest error text in the delivery log.
const MAX_ERROR: usize = 512;

pub fn workers() -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(Sender::default())]
}

/// The worker. It makes its outbound client from the configuration on
/// first use.
#[derive(Default)]
pub struct Sender {
    client: OnceLock<Outbound>,
}

#[async_trait]
impl Worker for Sender {
    fn name(&self) -> &'static str {
        "webhook-sender"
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

/// What one step did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// An event was delivered or passed; more can follow at once.
    Moved,
    /// An attempt failed; the next one waits.
    Failed,
    /// Nothing to do now, or another replica holds the unit.
    Idle,
    /// The webhook went to `disabled`.
    Disabled,
}

/// One run: each enabled webhook and each of its spaces, then the due
/// manual deliveries. It returns the count of attempts and passes.
pub async fn run(state: &AppState, client: &Outbound, stop: &CancellationToken) -> Result<usize> {
    let units: Vec<(Uuid, i16)> = sqlx::query_as(
        "SELECT ws.webhook, ws.space FROM webhook_space ws JOIN webhook w ON w.id = ws.webhook \
         WHERE w.enabled ORDER BY ws.webhook, ws.space",
    )
    .fetch_all(state.pool())
    .await
    .db()?;
    let counts: Vec<Result<usize>> = futures::stream::iter(units)
        .map(|(webhook, space)| async move {
            let mut moved = 0;
            while moved < PER_RUN && !stop.is_cancelled() {
                match step(state, client, webhook, space).await? {
                    Step::Moved => moved += 1,
                    Step::Failed => return Ok(moved + 1),
                    Step::Idle | Step::Disabled => break,
                }
            }
            Ok(moved)
        })
        .buffer_unordered(PARALLEL)
        .collect()
        .await;
    let mut total = 0;
    for count in counts {
        match count {
            Ok(n) => total += n,
            Err(problem) => {
                tracing::warn!(%problem, "a webhook delivery step fails");
            }
        }
    }
    total += manual(state, client, stop).await?;
    Ok(total)
}

/// The actor of a delivery: the owner of the webhook with the scope
/// `read` only.
fn owner_actor(state: &AppState, row: &HookRow) -> Result<Actor> {
    let call_id = bembel_core::CallId::from(state.engine.ids.ulid()).to_string();
    Ok(Actor {
        subject: row.owner_id()?,
        acts_for: None,
        auth: AuthKind::System,
        origin: Origin::System,
        scopes: [Scope::Read].into_iter().collect(),
        spaces: None,
        record: None,
        call_id,
    })
}

/// A delivery that the sender works on.
#[derive(Debug, Clone, FromRow)]
pub struct Open {
    pub id: Uuid,
    pub seq: i64,
    pub event_type: String,
    pub body: String,
    pub manual: bool,
    pub attempts: i16,
    pub budget_from: i16,
    pub next_at: Timestamp,
}

macro_rules! open_select {
    () => {
        "SELECT id, seq, event_type, body, manual, attempts, budget_from, \
     next_at FROM webhook_delivery"
    };
}

/// One step for one space of one webhook: the attempt of the open
/// delivery, or the next event.
pub async fn step(state: &AppState, client: &Outbound, webhook: Uuid, space: i16) -> Result<Step> {
    let mut tx = state.pool().begin().await.db()?;
    let after: Option<i64> = sqlx::query_scalar(
        "SELECT after FROM webhook_space WHERE webhook = $1 AND space = $2 \
         FOR UPDATE SKIP LOCKED",
    )
    .bind(webhook)
    .bind(space)
    .fetch_optional(&mut *tx)
    .await
    .db()?;
    let Some(after) = after else {
        return Ok(Step::Idle);
    };
    let Some(row) = hook(&mut tx, webhook).await? else {
        return Ok(Step::Idle);
    };
    if !row.enabled {
        return Ok(Step::Idle);
    }
    let now = super::now(&state.engine);
    let open: Option<Open> = sqlx::query_as(concat!(
        open_select!(),
        " WHERE webhook = $1 AND space = $2 AND NOT manual \
         AND state = 'pending' ORDER BY seq LIMIT 1"
    ))
    .bind(webhook)
    .bind(space)
    .fetch_optional(&mut *tx)
    .await
    .db()?;
    let delivery = match open {
        Some(open) if open.next_at > now => return Ok(Step::Idle),
        Some(open) => open,
        None => match next_event(state, &mut tx, &row, space, after).await? {
            Next::Event(open) => open,
            Next::Passed => {
                commit(&mut tx).await?;
                tx.commit().await.db()?;
                return Ok(Step::Idle);
            }
            Next::Unreadable(name) => {
                let reason = format!("the owner cannot read the space {name}");
                disable(&mut tx, row.id, &reason).await?;
                commit(&mut tx).await?;
                tx.commit().await.db()?;
                emit_disabled(state, &name, &row, None, &reason).await;
                return Ok(Step::Disabled);
            }
        },
    };
    let space_name = space_name(&mut tx, space).await?;
    attempt(state, client, tx, &row, &space_name, &delivery).await
}

enum Next {
    Event(Open),
    /// No event to send; the cursor moved to the last event.
    Passed,
    /// The owner cannot read the space.
    Unreadable(SpaceName),
}

async fn space_name(tx: &mut Tx<'_>, space: i16) -> Result<SpaceName> {
    let name: String = sqlx::query_scalar("SELECT name FROM space WHERE id = $1")
        .bind(space)
        .fetch_one(&mut **tx)
        .await
        .db()?;
    name.parse().map_err(Problem::internal)
}

/// Reads the next event of the space for the owner and stores it as a
/// new delivery. With no event, the cursor moves to the last `seq` that
/// the space had before the read: no event up to it is for the webhook.
async fn next_event(
    state: &AppState,
    tx: &mut Tx<'_>,
    row: &HookRow,
    space: i16,
    after: i64,
) -> Result<Next> {
    let (name, last): (String, i64) =
        sqlx::query_as("SELECT name, last_seq FROM space WHERE id = $1")
            .bind(space)
            .fetch_one(&mut **tx)
            .await
            .db()?;
    let name: SpaceName = name.parse().map_err(Problem::internal)?;
    let owner = owner_actor(state, row)?;
    let query = EventsQuery {
        after,
        branch: (row.branch_rule() == WebhookBranches::Main).then_some(BranchSel::Main),
        types: (!row.types.is_empty()).then(|| row.types.join(",")),
        page_size: Some(1),
    };
    let list = match state
        .engine
        .events_for_delivery(&owner, &name, &query)
        .await
    {
        Ok(list) => list,
        Err(problem) if matches!(problem.status, 403 | 404) => {
            return Ok(Next::Unreadable(name));
        }
        // The cursor is in the gap of a restore: no event lies there.
        Err(problem) if problem.status == 410 => {
            move_cursor(tx, row.id, space, last).await?;
            return Ok(Next::Passed);
        }
        Err(problem) => return Err(problem),
    };
    let Some(event) = list.items.into_iter().next() else {
        if last > after {
            move_cursor(tx, row.id, space, last).await?;
        }
        return Ok(Next::Passed);
    };
    let body = serde_json::to_string(&event).map_err(Problem::internal)?;
    let etype = event
        .etype
        .strip_prefix("bembel.")
        .unwrap_or(&event.etype)
        .to_owned();
    let id = DeliveryId::from(state.engine.ids.ulid()).uuid();
    let now = super::now(&state.engine);
    sqlx::query(
        "INSERT INTO webhook_delivery (id, webhook, owner, space, seq, event_type, body, \
         state, next_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8, $8)",
    )
    .bind(id)
    .bind(row.id)
    .bind(row.owner)
    .bind(space)
    .bind(event.bembelseq)
    .bind(&etype)
    .bind(&body)
    .bind(now)
    .execute(&mut **tx)
    .await
    .db()?;
    Ok(Next::Event(Open {
        id,
        seq: event.bembelseq,
        event_type: etype,
        body,
        manual: false,
        attempts: 0,
        budget_from: 0,
        next_at: now,
    }))
}

async fn move_cursor(tx: &mut Tx<'_>, webhook: Uuid, space: i16, to: i64) -> Result<()> {
    sqlx::query(
        "UPDATE webhook_space SET after = GREATEST(after, $3) WHERE webhook = $1 AND space = $2",
    )
    .bind(webhook)
    .bind(space)
    .bind(to)
    .execute(&mut **tx)
    .await
    .db()
    .map(|_| ())
}

async fn disable(tx: &mut Tx<'_>, webhook: Uuid, reason: &str) -> Result<()> {
    sqlx::query("UPDATE webhook SET enabled = false, disabled_reason = $2 WHERE id = $1")
        .bind(webhook)
        .bind(reason)
        .execute(&mut **tx)
        .await
        .db()
        .map(|_| ())
}

/// The lease check of the worker before a commit.
async fn commit(tx: &mut Tx<'_>) -> Result<()> {
    bembel_engine::write::before_commit(tx, &()).await
}

/// One attempt of a delivery, in the transaction that locks its unit.
async fn attempt(
    state: &AppState,
    client: &Outbound,
    mut tx: Tx<'_>,
    row: &HookRow,
    space: &SpaceName,
    delivery: &Open,
) -> Result<Step> {
    let now = super::now(&state.engine);
    let sealer = sealer(state.config())?;
    let Some(secrets) = row.secrets(&sealer, now) else {
        let reason = "the secret does not open with the key of webhooks.secret_key_file; \
                      rotate the secret";
        if delivery.manual {
            finish(&mut tx, delivery.id, "dead", now).await?;
        } else {
            disable(&mut tx, row.id, reason).await?;
        }
        commit(&mut tx).await?;
        tx.commit().await.db()?;
        if !delivery.manual {
            emit_disabled(state, space, row, Some(delivery), reason).await;
        }
        return Ok(Step::Disabled);
    };
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let event_id = format!("{}/{space}/{}", state.engine.instance(), delivery.seq);
    let url = row.url.parse().map_err(Problem::internal)?;
    let mut request = Request::new(Method::POST, url).json(delivery.body.clone().into_bytes());
    for (name, value) in sign::headers(
        row.scheme(),
        &secrets,
        &event_id,
        now.as_second(),
        delivery.body.as_bytes(),
    ) {
        request = request.header(name, &value);
    }
    let started = Instant::now();
    let answer = client
        .send(request, Limits::new("webhook", TIMEOUT, MAX_ANSWER))
        .await;
    let duration = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
    let (status, error) = match &answer {
        Ok(answer) if answer.is_success() => (Some(answer.status), None),
        Ok(answer) => (Some(answer.status), Some(format!("HTTP {}", answer.status))),
        Err(error) => (None, Some(error.to_string())),
    };
    let n = delivery.attempts + 1;
    let error = error.map(|mut e| {
        if e.len() > MAX_ERROR {
            let mut cut = MAX_ERROR;
            while !e.is_char_boundary(cut) {
                cut -= 1;
            }
            e.truncate(cut);
        }
        e
    });
    sqlx::query(
        "INSERT INTO webhook_attempt (delivery, n, at, status, error, duration_ms) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(delivery.id)
    .bind(n)
    .bind(now)
    .bind(status.map(|s| s as i16))
    .bind(&error)
    .bind(duration)
    .execute(&mut *tx)
    .await
    .db()?;
    if error.is_none() {
        sqlx::query(
            "UPDATE webhook_delivery SET state = 'delivered', attempts = $2, done_at = $3 \
             WHERE id = $1",
        )
        .bind(delivery.id)
        .bind(n)
        .bind(now)
        .execute(&mut *tx)
        .await
        .db()?;
        if !delivery.manual {
            sqlx::query(
                "UPDATE webhook_space SET after = GREATEST(after, $3) \
                 WHERE webhook = $1 AND space = (SELECT space FROM webhook_delivery \
                 WHERE id = $2)",
            )
            .bind(row.id)
            .bind(delivery.id)
            .bind(delivery.seq)
            .execute(&mut *tx)
            .await
            .db()?;
        }
        commit(&mut tx).await?;
        tx.commit().await.db()?;
        crate::metrics::observe_delivery("delivered");
        return Ok(Step::Moved);
    }
    let used = n - delivery.budget_from;
    if used >= ATTEMPTS {
        sqlx::query("UPDATE webhook_delivery SET attempts = $2 WHERE id = $1")
            .bind(delivery.id)
            .bind(n)
            .execute(&mut *tx)
            .await
            .db()?;
        finish(&mut tx, delivery.id, "dead", now).await?;
        let reason = format!(
            "{} attempts to deliver the event {event_id} failed",
            ATTEMPTS
        );
        if !delivery.manual {
            disable(&mut tx, row.id, &reason).await?;
        }
        commit(&mut tx).await?;
        tx.commit().await.db()?;
        crate::metrics::observe_delivery("dead");
        if delivery.manual {
            return Ok(Step::Failed);
        }
        emit_disabled(state, space, row, Some(delivery), &reason).await;
        return Ok(Step::Disabled);
    }
    let wait = DELAYS[(used - 1).clamp(0, 7) as usize];
    let next = now + SignedDuration::from_secs(wait);
    sqlx::query("UPDATE webhook_delivery SET attempts = $2, next_at = $3 WHERE id = $1")
        .bind(delivery.id)
        .bind(n)
        .bind(next)
        .execute(&mut *tx)
        .await
        .db()?;
    commit(&mut tx).await?;
    tx.commit().await.db()?;
    crate::metrics::observe_delivery("failed");
    Ok(Step::Failed)
}

async fn finish(tx: &mut Tx<'_>, delivery: Uuid, state: &str, now: Timestamp) -> Result<()> {
    sqlx::query("UPDATE webhook_delivery SET state = $2, done_at = $3 WHERE id = $1")
        .bind(delivery)
        .bind(state)
        .bind(now)
        .execute(&mut **tx)
        .await
        .db()
        .map(|_| ())
}

/// The event `webhook.disabled` on main of the space. The owner reads it
/// in the event log. A failure only gives a log line: the webhook is
/// disabled already.
async fn emit_disabled(
    state: &AppState,
    space: &SpaceName,
    row: &HookRow,
    delivery: Option<&Open>,
    reason: &str,
) {
    let actor = Actor::system(
        state.engine.ids.ulid(),
        bembel_core::CallId::from(state.engine.ids.ulid()).to_string(),
    );
    let owner = row.owner_id().ok();
    let payload = json!({
        "webhook": WebhookId::from_uuid(row.id),
        "owner": owner,
        "delivery": delivery.map(|d| DeliveryId::from_uuid(d.id)),
        "seq": delivery.map(|d| d.seq),
        "reason": reason,
    });
    let written = state
        .engine
        .write(&actor, space, &BranchSel::Main, false, |cx| {
            let payload = payload.clone();
            Box::pin(async move {
                cx.emit(EventType::WebhookDisabled, None, None, payload)
                    .await?;
                Ok(())
            })
        })
        .await;
    if let Err(problem) = written {
        tracing::warn!(%problem, webhook = %WebhookId::from_uuid(row.id), "the event webhook.disabled is not written");
    }
}

/// The due manual deliveries of enabled webhooks, each under a row lock.
async fn manual(state: &AppState, client: &Outbound, stop: &CancellationToken) -> Result<usize> {
    let mut count = 0;
    while !stop.is_cancelled() && count < PER_RUN {
        let mut tx = state.pool().begin().await.db()?;
        let now = super::now(&state.engine);
        let found: Option<(Uuid, Uuid, i16)> = sqlx::query_as(
            "SELECT d.id, d.webhook, d.space FROM webhook_delivery d \
             JOIN webhook w ON w.id = d.webhook \
             WHERE d.manual AND d.state = 'pending' AND d.next_at <= $1 AND w.enabled \
             AND d.owner = w.owner ORDER BY d.next_at LIMIT 1 FOR UPDATE OF d SKIP LOCKED",
        )
        .bind(now)
        .fetch_optional(&mut *tx)
        .await
        .db()?;
        let Some((id, webhook, space)) = found else {
            return Ok(count);
        };
        let delivery: Open = sqlx::query_as(concat!(open_select!(), " WHERE id = $1"))
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .db()?;
        let Some(row) = hook(&mut tx, webhook).await? else {
            return Ok(count);
        };
        let space_name = space_name(&mut tx, space).await?;
        attempt(state, client, tx, &row, &space_name, &delivery).await?;
        count += 1;
    }
    Ok(count)
}
