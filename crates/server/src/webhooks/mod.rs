//! Webhooks: subscriptions of a subject to the events of spaces, and the
//! sender that delivers each event to a receiver. See `design/contract#webhooks`.
//!
//! - A webhook has an owner. Each delivery reads the event with the read
//!   rights of the owner, and with `[redacted]` for the values of
//!   `sensitive` and `secret-ref` fields.
//! - The secret is sealed with the key of `webhooks.secret_key_file`. An
//!   answer shows it only once.
//! - A change of the URL by another subject makes that subject the owner.
//!   Open deliveries then go away, and the sender reads their events again
//!   with the rights of the new owner.

pub mod sender;
pub mod sign;

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::access::{SubjectId, SubjectKind};
use bembel_core::config::read_secret;
use bembel_core::dto::webhooks::{
    Attempt, CreatedWebhook, Delivery, DeliveryState, NewWebhook, RotatedSecret, SignatureScheme,
    Webhook, WebhookBranches, WebhookPatch,
};
use bembel_core::event::EventType;
use bembel_core::id::{DeliveryId, EventId, WebhookId, from_uuid};
use bembel_core::page::{Page, PageParams};
use bembel_core::time::days;
use bembel_core::{Actor, Code, Config, Permission, Problem, Result, SpaceName, Timestamp};
use bembel_store::{Conn, DbResultExt};
use sqlx::FromRow;
use url::Url;
use uuid::Uuid;

use crate::auth::secret::Sealer;
use crate::state::AppState;

/// The most spaces of one webhook.
pub const MAX_SPACES: usize = 20;
/// The most type filters of one webhook.
pub const MAX_TYPES: usize = 50;
/// The longest URL.
pub const MAX_URL: usize = 2048;
/// How long a delivery also signs with the secret before a rotation.
pub const OLD_SECRET_LIFE: bembel_core::time::SignedDuration = days(1);

/// The time of the engine clock, to the microsecond: the database keeps
/// no finer time, so an answer shows what a later read shows.
pub(crate) fn now(engine: &bembel_engine::Engine) -> Timestamp {
    let micros = engine.clock.now().to_jiff().as_microsecond();
    jiff::Timestamp::from_microsecond(micros)
        .map(Timestamp::from)
        .unwrap_or_else(|_| engine.clock.now())
}

/// The sealer of the webhook secrets. It reads the key file at each use.
pub fn sealer(config: &Config) -> Result<Sealer> {
    let path = &config.webhooks.secret_key_file;
    let unavailable =
        |detail: &str| Problem::new(Code::ServerUnavailable).detail(detail.to_owned());
    if path.is_empty() {
        return Err(unavailable(
            "webhooks need the key file of webhooks.secret_key_file",
        ));
    }
    match read_secret(path) {
        Ok(text) if !text.is_empty() => Ok(Sealer::new(text.as_bytes())),
        _ => Err(unavailable(
            "the key file of webhooks.secret_key_file cannot be read",
        )),
    }
}

/// The sealing purpose of the secret of one webhook: a sealed secret of
/// one webhook does not open for another.
fn purpose(id: Uuid) -> String {
    format!("webhook-secret:{id}")
}

/// One webhook row with the names of its spaces.
#[derive(Debug, Clone, FromRow)]
pub struct HookRow {
    pub id: Uuid,
    pub owner: Uuid,
    pub owner_kind: String,
    pub url: String,
    pub types: Vec<String>,
    pub branches: String,
    pub signature: String,
    pub secret: Vec<u8>,
    pub old_secret: Option<Vec<u8>>,
    pub old_secret_until: Option<Timestamp>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub spaces: Vec<String>,
}

macro_rules! hook_select {
    () => {
        "SELECT w.id, w.owner, s.kind AS owner_kind, w.url, w.types, \
     w.branches, w.signature, w.secret, w.old_secret, w.old_secret_until, w.enabled, \
     w.disabled_reason, w.created_at, w.updated_at, \
     ARRAY(SELECT sp.name FROM webhook_space ws JOIN space sp ON sp.id = ws.space \
           WHERE ws.webhook = w.id ORDER BY sp.name) AS spaces \
     FROM webhook w JOIN subject s ON s.id = w.owner"
    };
}

impl HookRow {
    pub fn owner_id(&self) -> Result<SubjectId> {
        let kind: SubjectKind = self.owner_kind.parse().map_err(Problem::internal)?;
        Ok(SubjectId::new(kind, from_uuid(self.owner)))
    }

    pub fn scheme(&self) -> SignatureScheme {
        self.signature.parse().unwrap_or_default()
    }

    pub fn branch_rule(&self) -> WebhookBranches {
        self.branches.parse().unwrap_or_default()
    }

    pub fn space_names(&self) -> Result<Vec<SpaceName>> {
        self.spaces
            .iter()
            .map(|s| s.parse().map_err(Problem::internal))
            .collect()
    }

    /// The answer form, without the secret.
    pub fn answer(&self, now: Timestamp) -> Result<Webhook> {
        Ok(Webhook {
            id: WebhookId::from_uuid(self.id),
            owner: self.owner_id()?,
            url: self.url.clone(),
            spaces: self.space_names()?,
            types: self.types.clone(),
            branches: self.branch_rule(),
            signature: self.scheme(),
            enabled: self.enabled,
            disabled_reason: self.disabled_reason.clone(),
            old_secret_until: self.old_secret_until.filter(|until| *until > now),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }

    /// The secrets that sign a delivery: the current one, then the one
    /// before the last rotation while it is valid. `None`: the current
    /// secret does not open with the key.
    pub fn secrets(&self, sealer: &Sealer, now: Timestamp) -> Option<Vec<String>> {
        let open = |sealed: &[u8]| {
            sealer
                .open(&purpose(self.id), sealed)
                .and_then(|plain| String::from_utf8(plain).ok())
        };
        let mut out = vec![open(&self.secret)?];
        if let (Some(old), Some(until)) = (&self.old_secret, self.old_secret_until)
            && until > now
            && let Some(old) = open(old)
        {
            out.push(old);
        }
        Some(out)
    }
}

/// One webhook, or `None`.
pub async fn hook(conn: &mut Conn, id: Uuid) -> Result<Option<HookRow>> {
    sqlx::query_as(concat!(hook_select!(), " WHERE w.id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await
        .db()
}

/// One webhook with a row lock, or `None`.
async fn hook_for_update(conn: &mut Conn, id: Uuid) -> Result<Option<HookRow>> {
    sqlx::query_as(concat!(hook_select!(), " WHERE w.id = $1 FOR UPDATE OF w"))
        .bind(id)
        .fetch_optional(conn)
        .await
        .db()
}

/// Checks the URL of a receiver: `https`, no user info, a host, and no
/// address of the deny list as an IP literal. The sender checks the
/// addresses of a name at each attempt.
pub fn check_url(config: &Config, text: &str) -> Result<()> {
    let bad = |message: String| Err(Problem::validation("/url", message));
    if text.len() > MAX_URL {
        return bad(format!("a URL has at most {MAX_URL} characters"));
    }
    let url = match Url::parse(text) {
        Ok(url) => url,
        Err(error) => return bad(format!("the URL is not valid: {error}")),
    };
    let policy = bembel_outbound::policy(config).map_err(Problem::internal)?;
    match bembel_outbound::check_url(&policy, &url, None) {
        Ok(()) => Ok(()),
        Err(error) => bad(error.to_string()),
    }
}

/// Checks the type filters: event types without the prefix `bembel.`, or
/// a prefix with a trailing `*` that matches a type.
pub fn check_types(types: &[String]) -> Result<()> {
    if types.len() > MAX_TYPES {
        return Err(Problem::validation(
            "/types",
            format!("at most {MAX_TYPES} types"),
        ));
    }
    for (i, item) in types.iter().enumerate() {
        let known = match item.strip_suffix('*') {
            Some(_) => EventType::ALL.iter().any(|t| t.matches(item)),
            None => item.parse::<EventType>().is_ok(),
        };
        if !known {
            return Err(Problem::validation(
                format!("/types/{i}"),
                format!("{item:?} names no event type"),
            ));
        }
    }
    Ok(())
}

/// Passes when the actor has `space.admin` in each space of the webhook.
/// Else `404` when the actor reads none of them, and `403` when it reads
/// one.
pub async fn check_admin(
    state: &AppState,
    conn: &mut Conn,
    actor: &Actor,
    row: &HookRow,
) -> Result<()> {
    let access = state.engine.access.clone();
    let mut reads = false;
    let mut admin = true;
    for space in row.space_names()? {
        if access
            .can(conn, actor, Some(&space), Permission::SpaceAdmin)
            .await?
        {
            reads = true;
            continue;
        }
        admin = false;
        reads |= access
            .can(conn, actor, Some(&space), Permission::SpaceRead)
            .await?;
    }
    match (admin, reads) {
        (true, _) => Ok(()),
        (false, true) => Err(Problem::denied(Permission::SpaceAdmin)),
        (false, false) => Err(not_found(row.id)),
    }
}

fn not_found(id: Uuid) -> Problem {
    Problem::not_found(format!("no webhook {}", WebhookId::from_uuid(id)))
}

/// The webhook of a path for an admin of all its spaces, with a row lock
/// when `lock` is true.
pub async fn admin_hook(
    state: &AppState,
    conn: &mut Conn,
    actor: &Actor,
    id: WebhookId,
    lock: bool,
) -> Result<HookRow> {
    let row = if lock {
        hook_for_update(conn, id.uuid()).await?
    } else {
        hook(conn, id.uuid()).await?
    };
    let row = row.ok_or_else(|| not_found(id.uuid()))?;
    check_admin(state, conn, actor, &row).await?;
    Ok(row)
}

/// `webhooks.list`: the webhooks whose spaces all give the actor
/// `space.admin`, optionally only those of one space.
pub async fn list(
    state: &AppState,
    actor: &Actor,
    space: Option<&SpaceName>,
) -> Result<Page<Webhook>> {
    let mut conn = state.pool().acquire().await.db()?;
    let rows: Vec<HookRow> = match space {
        Some(space) => sqlx::query_as(concat!(
            hook_select!(),
            " WHERE EXISTS (SELECT 1 FROM webhook_space ws JOIN space sp \
             ON sp.id = ws.space WHERE ws.webhook = w.id AND sp.name = $1) ORDER BY w.id"
        ))
        .bind(space.as_str())
        .fetch_all(&mut *conn)
        .await
        .db()?,
        None => sqlx::query_as(concat!(hook_select!(), " ORDER BY w.id"))
            .fetch_all(&mut *conn)
            .await
            .db()?,
    };
    let access = state.engine.access.clone();
    let mut admin: BTreeMap<String, bool> = BTreeMap::new();
    let now = now(&state.engine);
    let mut items = Vec::new();
    for row in rows {
        let mut all = true;
        for name in row.space_names()? {
            let allowed = match admin.get(name.as_str()) {
                Some(allowed) => *allowed,
                None => {
                    let allowed = access
                        .can(&mut conn, actor, Some(&name), Permission::SpaceAdmin)
                        .await?;
                    admin.insert(name.as_str().to_owned(), allowed);
                    allowed
                }
            };
            all &= allowed;
        }
        if all {
            items.push(row.answer(now)?);
        }
    }
    Ok(Page::complete(items))
}

/// `webhooks.create`: the access check gave `space.admin` in each space.
/// The cursor of each space starts at its last event: a new webhook
/// sends only new events.
pub async fn create(state: &AppState, actor: &Actor, body: NewWebhook) -> Result<CreatedWebhook> {
    check_url(state.config(), &body.url)?;
    check_types(&body.types)?;
    let spaces: BTreeSet<&SpaceName> = body.spaces.iter().collect();
    if spaces.is_empty() || spaces.len() > MAX_SPACES || spaces.len() != body.spaces.len() {
        return Err(Problem::validation(
            "/spaces",
            format!("1 to {MAX_SPACES} spaces, each one time"),
        ));
    }
    if !matches!(actor.kind(), SubjectKind::Person | SubjectKind::Service) {
        return Err(Problem::new(Code::PermissionDenied)
            .detail("only a person or a service owns a webhook"));
    }
    let sealer = sealer(state.config())?;
    let engine = &state.engine;
    let id = WebhookId::from(engine.ids.ulid());
    let secret = sign::new_secret();
    let sealed = sealer.seal(&purpose(id.uuid()), secret.as_bytes());
    let now = now(engine);
    let mut tx = state.pool().begin().await.db()?;
    sqlx::query(
        "INSERT INTO webhook (id, owner, url, types, branches, signature, secret, \
         created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
    )
    .bind(id.uuid())
    .bind(actor.subject.uuid())
    .bind(&body.url)
    .bind(&body.types)
    .bind(body.branches.as_str())
    .bind(body.signature.as_str())
    .bind(&sealed)
    .bind(now)
    .execute(&mut *tx)
    .await
    .db()?;
    for space in &body.spaces {
        let row = engine.space(&mut tx, space).await?;
        sqlx::query("INSERT INTO webhook_space (webhook, space, after) VALUES ($1, $2, $3)")
            .bind(id.uuid())
            .bind(row.id)
            .bind(row.last_seq)
            .execute(&mut *tx)
            .await
            .db()?;
    }
    let row = hook(&mut tx, id.uuid())
        .await?
        .ok_or_else(|| Problem::internal("the new webhook is gone"))?;
    tx.commit().await.db()?;
    Ok(CreatedWebhook {
        webhook: row.answer(now)?,
        secret,
    })
}

/// `webhooks.update` in the transaction of the caller.
pub async fn update(
    state: &AppState,
    conn: &mut Conn,
    actor: &Actor,
    id: WebhookId,
    patch: WebhookPatch,
) -> Result<Webhook> {
    let row = admin_hook(state, conn, actor, id, true).await?;
    let now = now(&state.engine);
    if let Some(url) = &patch.url {
        check_url(state.config(), url)?;
    }
    if let Some(types) = &patch.types {
        check_types(types)?;
    }
    let new_owner =
        patch.url.as_ref().is_some_and(|url| *url != row.url) && actor.subject.uuid() != row.owner;
    if new_owner {
        if !matches!(actor.kind(), SubjectKind::Person | SubjectKind::Service) {
            return Err(Problem::new(Code::PermissionDenied)
                .detail("only a person or a service owns a webhook"));
        }
        // The events of open deliveries were read with the rights of the
        // old owner. The sender reads them again for the new owner.
        sqlx::query("DELETE FROM webhook_delivery WHERE webhook = $1 AND state <> 'delivered'")
            .bind(row.id)
            .execute(&mut *conn)
            .await
            .db()?;
    }
    sqlx::query(
        "UPDATE webhook SET url = COALESCE($2, url), types = COALESCE($3, types), \
         owner = CASE WHEN $4 THEN $5 ELSE owner END, updated_at = $6 WHERE id = $1",
    )
    .bind(row.id)
    .bind(&patch.url)
    .bind(&patch.types)
    .bind(new_owner)
    .bind(actor.subject.uuid())
    .bind(now)
    .execute(&mut *conn)
    .await
    .db()?;
    match patch.enabled {
        Some(true) if !row.enabled => {
            sqlx::query("UPDATE webhook SET enabled = true, disabled_reason = NULL WHERE id = $1")
                .bind(row.id)
                .execute(&mut *conn)
                .await
                .db()?;
            // Resume at the failed event, with a new set of attempts.
            sqlx::query(
                "UPDATE webhook_delivery SET state = 'pending', budget_from = attempts, \
                 next_at = $2, done_at = NULL \
                 WHERE webhook = $1 AND state = 'dead' AND NOT manual",
            )
            .bind(row.id)
            .bind(now)
            .execute(&mut *conn)
            .await
            .db()?;
        }
        Some(false) if row.enabled => {
            sqlx::query("UPDATE webhook SET enabled = false, disabled_reason = NULL WHERE id = $1")
                .bind(row.id)
                .execute(&mut *conn)
                .await
                .db()?;
        }
        _ => {}
    }
    let row = hook(conn, row.id).await?.ok_or_else(|| not_found(row.id))?;
    row.answer(now)
}

/// `webhooks.delete`.
pub async fn delete(state: &AppState, actor: &Actor, id: WebhookId) -> Result<()> {
    let mut tx = state.pool().begin().await.db()?;
    let row = admin_hook(state, &mut tx, actor, id, true).await?;
    sqlx::query("DELETE FROM webhook WHERE id = $1")
        .bind(row.id)
        .execute(&mut *tx)
        .await
        .db()?;
    tx.commit().await.db()
}

/// `webhooks.rotate-secret`: a new secret. Deliveries also sign with the
/// old one for one day, so the receiver can change at its own time.
pub async fn rotate(state: &AppState, actor: &Actor, id: WebhookId) -> Result<RotatedSecret> {
    let sealer = sealer(state.config())?;
    let mut tx = state.pool().begin().await.db()?;
    let row = admin_hook(state, &mut tx, actor, id, true).await?;
    let now = now(&state.engine);
    let until = now + OLD_SECRET_LIFE;
    // A secret that the key no longer opens does not sign again.
    let old = sealer
        .open(&purpose(row.id), &row.secret)
        .map(|_| row.secret.clone());
    let secret = sign::new_secret();
    let sealed = sealer.seal(&purpose(row.id), secret.as_bytes());
    sqlx::query(
        "UPDATE webhook SET secret = $2, old_secret = $3, old_secret_until = $4, \
         updated_at = $5 WHERE id = $1",
    )
    .bind(row.id)
    .bind(&sealed)
    .bind(&old)
    .bind(old.as_ref().map(|_| until))
    .bind(now)
    .execute(&mut *tx)
    .await
    .db()?;
    tx.commit().await.db()?;
    Ok(RotatedSecret {
        secret,
        old_secret_until: until,
    })
}

#[derive(Debug, Clone, FromRow)]
struct DeliveryRow {
    id: Uuid,
    owner: Uuid,
    space_name: String,
    seq: i64,
    event_type: String,
    manual: bool,
    state: String,
    next_at: Timestamp,
    created_at: Timestamp,
    done_at: Option<Timestamp>,
}

macro_rules! delivery_select {
    () => {
        "SELECT d.id, d.owner, sp.name AS space_name, d.seq, \
     d.event_type, d.manual, d.state, d.next_at, d.created_at, d.done_at \
     FROM webhook_delivery d JOIN space sp ON sp.id = d.space"
    };
}

#[derive(Debug, Clone, FromRow)]
struct AttemptRow {
    delivery: Uuid,
    n: i16,
    at: Timestamp,
    status: Option<i16>,
    error: Option<String>,
    duration_ms: i32,
}

async fn delivery_answers(
    conn: &mut Conn,
    instance: &str,
    rows: Vec<DeliveryRow>,
) -> Result<Vec<Delivery>> {
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let attempts: Vec<AttemptRow> = sqlx::query_as(
        "SELECT delivery, n, at, status, error, duration_ms FROM webhook_attempt \
         WHERE delivery = ANY($1) ORDER BY delivery, n",
    )
    .bind(&ids)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|row| {
            let state: DeliveryState = row.state.parse().map_err(Problem::internal)?;
            Ok(Delivery {
                id: DeliveryId::from_uuid(row.id),
                event: EventId {
                    instance: instance.to_owned(),
                    space: row.space_name.parse().map_err(Problem::internal)?,
                    seq: row.seq,
                },
                etype: row.event_type,
                state,
                manual: row.manual,
                attempts: attempts
                    .iter()
                    .filter(|a| a.delivery == row.id)
                    .map(|a| Attempt {
                        n: a.n.max(0) as u16,
                        at: a.at,
                        status: a.status.map(|s| s.max(0) as u16),
                        error: a.error.clone(),
                        duration_ms: a.duration_ms.max(0) as u32,
                    })
                    .collect(),
                next_at: (state == DeliveryState::Pending).then_some(row.next_at),
                created_at: row.created_at,
                done_at: row.done_at,
            })
        })
        .collect()
}

/// `webhooks.deliveries`: newest first. The page token is the id of the
/// last delivery of the page before.
pub async fn deliveries(
    state: &AppState,
    actor: &Actor,
    id: WebhookId,
    page: &PageParams,
) -> Result<Page<Delivery>> {
    let size = page.size()?;
    let before: Option<Uuid> = match &page.page_token {
        Some(token) => Some(
            token
                .parse::<DeliveryId>()
                .map_err(|_| Problem::invalid_request("bad page_token"))?
                .uuid(),
        ),
        None => None,
    };
    let mut conn = state.pool().acquire().await.db()?;
    let hook = admin_hook(state, &mut conn, actor, id, false).await?;
    let mut rows: Vec<DeliveryRow> = sqlx::query_as(concat!(
        delivery_select!(),
        " WHERE d.webhook = $1 AND ($2::uuid IS NULL OR d.id < $2) \
         ORDER BY d.id DESC LIMIT $3"
    ))
    .bind(hook.id)
    .bind(before)
    .bind(i64::from(size) + 1)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let more = rows.len() > size as usize;
    rows.truncate(size as usize);
    let next = more
        .then(|| rows.last().map(|r| DeliveryId::from_uuid(r.id).to_string()))
        .flatten();
    let items = delivery_answers(&mut conn, state.engine.instance(), rows).await?;
    Ok(Page {
        items,
        next_page_token: next,
        count: None,
    })
}

/// `webhooks.redeliver` in the transaction of the caller: a new manual
/// delivery of the same event with the same body. It needs the owner of
/// the first delivery, because the body holds what that owner reads.
pub async fn redeliver(
    state: &AppState,
    conn: &mut Conn,
    actor: &Actor,
    id: WebhookId,
    delivery: DeliveryId,
) -> Result<Delivery> {
    let hook = admin_hook(state, conn, actor, id, true).await?;
    let gone = || Problem::not_found(format!("no delivery {delivery}"));
    let old: DeliveryRow = sqlx::query_as(concat!(
        delivery_select!(),
        " WHERE d.id = $1 AND d.webhook = $2"
    ))
    .bind(delivery.uuid())
    .bind(hook.id)
    .fetch_optional(&mut *conn)
    .await
    .db()?
    .ok_or_else(gone)?;
    if old.owner != hook.owner {
        return Err(Problem::validation(
            "",
            "the delivery holds what another owner reads; it is not sent again",
        ));
    }
    let new_id = DeliveryId::from(state.engine.ids.ulid());
    let now = now(&state.engine);
    sqlx::query(
        "INSERT INTO webhook_delivery (id, webhook, owner, space, seq, event_type, body, \
         manual, state, next_at, created_at) \
         SELECT $1, webhook, owner, space, seq, event_type, body, true, 'pending', $2, $2 \
         FROM webhook_delivery WHERE id = $3",
    )
    .bind(new_id.uuid())
    .bind(now)
    .bind(old.id)
    .execute(&mut *conn)
    .await
    .db()?;
    let row: DeliveryRow = sqlx::query_as(concat!(delivery_select!(), " WHERE d.id = $1"))
        .bind(new_id.uuid())
        .fetch_one(&mut *conn)
        .await
        .db()?;
    let mut items = delivery_answers(conn, state.engine.instance(), vec![row]).await?;
    items.pop().ok_or_else(gone)
}

/// Removes deliveries that ended longer than `webhooks.delivery_retention`
/// ago. It keeps the failed delivery that a disabled webhook waits on.
pub async fn sweep(state: &AppState) -> Result<()> {
    let retention = state.config().webhooks.delivery_retention;
    loop {
        let removed = sqlx::query(
            "DELETE FROM webhook_delivery WHERE id IN (SELECT d.id FROM webhook_delivery d \
             WHERE d.done_at < now() - make_interval(secs => $1) \
             AND NOT (d.state = 'dead' AND NOT d.manual) LIMIT 500 FOR UPDATE SKIP LOCKED)",
        )
        .bind(retention.as_secs_f64())
        .execute(state.pool())
        .await
        .db()?
        .rows_affected();
        if removed < 500 {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_filters_name_event_types() {
        assert!(check_types(&["branch.joined".into(), "record.*".into()]).is_ok());
        assert!(check_types(&[]).is_ok());
        let problem = check_types(&["branch.merged".into()]).unwrap_err();
        assert_eq!(problem.status, 422);
        assert!(check_types(&["nothing.*".into()]).is_err());
        assert!(check_types(&vec!["record.*".to_owned(); 51]).is_err());
    }

    #[test]
    fn receiver_urls_are_https_without_denied_literals() {
        let config = Config::default();
        assert!(check_url(&config, "https://eda.example.org:5000/endpoint").is_ok());
        for bad in [
            "http://eda.example.org/",
            "https://user:pw@eda.example.org/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://169.254.169.254/",
            "https://10.0.0.5/",
            "not a url",
        ] {
            let problem = check_url(&config, bad).expect_err(bad);
            assert_eq!(problem.status, 422, "{bad}");
        }
        let mut config = Config::default();
        config.outbound.allow_private = vec!["10.0.0.0/8".into()];
        assert!(check_url(&config, "https://10.0.0.5/").is_ok());
    }
}
