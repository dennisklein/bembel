//! Requests to the engineers: a wish with a case, votes and a state. See
//! `design/contract#operations`.
//!
//! Each change runs in one transaction. The commit hook of the task gets
//! the request before the commit; see `design/contract#idempotency`.

use bembel_core::dto::read::{NewRequest, Request, RequestListQuery, RequestUpdate, RequestVote};
use bembel_core::event::EventType;
use bembel_core::id::RequestId;
use bembel_core::{
    Actor, BranchSel, Page, Permission, Problem, Result, SpaceName, SubjectId, SubjectKind,
    Timestamp,
};
use bembel_store::landscape;
use bembel_store::{Conn, DbResultExt};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::engine::Engine;
use crate::query::PageToken;
use crate::write::before_commit;

/// The longest title of a request.
const TITLE_CHARS: usize = 200;

/// The longest wish, case or note.
const TEXT_CHARS: usize = 10_000;

/// The space whose events carry request changes, when it exists.
const LANDSCAPE_SPACE: &str = "landscape";

#[derive(Debug, Clone, FromRow)]
struct RequestRow {
    id: Uuid,
    author: Uuid,
    author_kind: String,
    title: String,
    wish: String,
    case: String,
    state: String,
    note: Option<String>,
    votes: i64,
    created_at: Timestamp,
    updated_at: Timestamp,
}

macro_rules! request_select {
    ($tail:literal) => {
        concat!(
            "SELECT r.id, r.author, coalesce(s.kind, 'person') AS author_kind, r.title, r.wish, ",
            "r.\"case\" AS case, r.state, r.note, ",
            "(SELECT count(*) FROM request_vote v WHERE v.request = r.id) AS votes, ",
            "r.created_at, r.updated_at FROM request r LEFT JOIN subject s ON s.id = r.author ",
            $tail
        )
    };
}

const BY_ID: &str = request_select!("WHERE r.id = $1");

const PAGE: &str = request_select!(
    "WHERE ($1::text IS NULL OR r.state = $1) AND r.id > $2 ORDER BY r.id LIMIT $3"
);

impl RequestRow {
    fn to_request(&self) -> Result<Request> {
        let fault = |what: &str| Problem::internal(format!("request {}: bad {what}", self.id));
        let kind: SubjectKind = self.author_kind.parse().map_err(|_| fault("author"))?;
        Ok(Request {
            id: RequestId::from_uuid(self.id),
            author: SubjectId::new(kind, bembel_core::id::from_uuid(self.author)),
            title: self.title.clone(),
            wish: self.wish.clone(),
            case: self.case.clone(),
            state: self.state.parse().map_err(|_| fault("state"))?,
            note: self.note.clone(),
            votes: u64::try_from(self.votes).unwrap_or_default(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

fn check_text(pointer: &str, text: &str, max: usize) -> Result<()> {
    if text.trim().is_empty() || text.chars().count() > max {
        return Err(Problem::validation(
            pointer,
            format!("1 to {max} characters"),
        ));
    }
    Ok(())
}

impl Engine {
    async fn request_row(&self, conn: &mut Conn, id: RequestId) -> Result<RequestRow> {
        sqlx::query_as(BY_ID)
            .bind(id.uuid())
            .fetch_optional(conn)
            .await
            .db()?
            .ok_or_else(|| Problem::not_found(format!("no request {id}")))
    }

    /// `requests.create`: a new request in state `open`. The row and its
    /// event in the space `landscape`, when that space exists, go in one
    /// transaction; the commit hook of the task gets the request.
    pub async fn request_create(&self, actor: &Actor, new: &NewRequest) -> Result<Request> {
        check_text("/title", &new.title, TITLE_CHARS)?;
        check_text("/wish", &new.wish, TEXT_CHARS)?;
        check_text("/case", &new.case, TEXT_CHARS)?;
        let id = RequestId(self.ids.ulid());
        let now = self.clock.now();
        let author = actor.person().unwrap_or(actor.subject).uuid();
        let space: SpaceName = LANDSCAPE_SPACE.parse().map_err(Problem::internal)?;
        let exists = {
            let mut conn = self.pool.acquire().await.db()?;
            landscape::space_by_name(&mut conn, LANDSCAPE_SPACE)
                .await
                .db()?
                .is_some()
        };
        if exists {
            return self
                .write(actor, &space, &BranchSel::Main, false, |cx| {
                    Box::pin(async {
                        let request = self.insert_request(cx.conn, id, author, new, now).await?;
                        let payload = json!({
                            "request": request.id, "title": request.title, "state": request.state,
                        });
                        cx.emit(EventType::RequestCreated, None, None, payload)
                            .await?;
                        Ok(request)
                    })
                })
                .await;
        }
        let mut tx = self.pool.begin().await.db()?;
        let request = self.insert_request(&mut tx, id, author, new, now).await?;
        before_commit(&mut tx, &request).await?;
        tx.commit().await.db()?;
        Ok(request)
    }

    /// Writes the row of a new request and reads it back.
    async fn insert_request(
        &self,
        conn: &mut Conn,
        id: RequestId,
        author: Uuid,
        new: &NewRequest,
        now: Timestamp,
    ) -> Result<Request> {
        sqlx::query(
            "INSERT INTO request (id, author, title, wish, \"case\", created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $6)",
        )
        .bind(id.uuid())
        .bind(author)
        .bind(new.title.trim())
        .bind(&new.wish)
        .bind(&new.case)
        .bind(now)
        .execute(&mut *conn)
        .await
        .db()?;
        self.request_row(conn, id).await?.to_request()
    }

    /// `requests.list`: requests in id order, optionally of one state.
    pub async fn requests_list(
        &self,
        _actor: &Actor,
        query: &RequestListQuery,
    ) -> Result<Page<Request>> {
        let size = bembel_core::dto::read::page_size(query.page_size)?;
        let filter = json!({"op": "requests.list", "state": query.state});
        let after = match PageToken::read(self, query.page_token.as_deref(), &filter)?.as_deref() {
            Some([serde_json::Value::String(id)]) => id
                .parse::<Uuid>()
                .map_err(|_| Problem::invalid_request("page_token is not valid"))?,
            Some(_) => return Err(Problem::invalid_request("page_token is not valid")),
            None => Uuid::nil(),
        };
        let mut conn = self.pool.acquire().await.db()?;
        let rows: Vec<RequestRow> = sqlx::query_as(PAGE)
            .bind(query.state.map(|s| s.to_string()))
            .bind(after)
            .bind(i64::from(size) + 1)
            .fetch_all(&mut *conn)
            .await
            .db()?;
        let more = rows.len() > size as usize;
        let items = rows
            .iter()
            .take(size as usize)
            .map(RequestRow::to_request)
            .collect::<Result<Vec<_>>>()?;
        let next = more
            .then(|| rows.get(size as usize - 1))
            .flatten()
            .map(|r| PageToken::write(self, &filter, vec![json!(r.id)]));
        Ok(Page {
            items,
            next_page_token: next,
            count: None,
        })
    }

    /// `requests.vote`: one vote of the person; a second vote changes the
    /// note.
    pub async fn request_vote(
        &self,
        actor: &Actor,
        id: RequestId,
        vote: &RequestVote,
    ) -> Result<Request> {
        let person = Self::owner_person(actor)?;
        if let Some(note) = &vote.note {
            check_text("/note", note, TEXT_CHARS)?;
        }
        let mut tx = self.pool.begin().await.db()?;
        self.request_row(&mut tx, id).await?;
        sqlx::query(
            "INSERT INTO request_vote (request, subject, note, at) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (request, subject) DO UPDATE SET note = EXCLUDED.note, at = EXCLUDED.at",
        )
        .bind(id.uuid())
        .bind(person.uuid())
        .bind(&vote.note)
        .bind(self.clock.now())
        .execute(&mut *tx)
        .await
        .db()?;
        let request = self.request_row(&mut tx, id).await?.to_request()?;
        before_commit(&mut tx, &request).await?;
        tx.commit().await.db()?;
        Ok(request)
    }

    /// `requests.update`: the state and the note. It needs
    /// `landscape.admin`.
    pub async fn request_update(
        &self,
        actor: &Actor,
        id: RequestId,
        update: &RequestUpdate,
    ) -> Result<Request> {
        if let Some(note) = &update.note {
            check_text("/note", note, TEXT_CHARS)?;
        }
        let mut tx = self.pool.begin().await.db()?;
        if !self
            .access
            .can(&mut tx, actor, None, Permission::LandscapeAdmin)
            .await?
        {
            return Err(Problem::denied(Permission::LandscapeAdmin));
        }
        let before = self.request_row(&mut tx, id).await?;
        let state = update
            .state
            .map(|s| s.to_string())
            .unwrap_or(before.state.clone());
        sqlx::query("UPDATE request SET state = $2, note = coalesce($3, note), updated_at = $4 WHERE id = $1")
            .bind(id.uuid())
            .bind(&state)
            .bind(&update.note)
            .bind(self.clock.now())
            .execute(&mut *tx)
            .await
            .db()?;
        let request = self.request_row(&mut tx, id).await?.to_request()?;
        before_commit(&mut tx, &request).await?;
        tx.commit().await.db()?;
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_have_bounds() {
        assert!(check_text("/title", "More racks", TITLE_CHARS).is_ok());
        assert!(check_text("/title", "  ", TITLE_CHARS).is_err());
        assert!(check_text("/title", &"x".repeat(201), TITLE_CHARS).is_err());
    }
}
