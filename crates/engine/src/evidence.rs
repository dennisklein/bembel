//! Evidence of a branch: a file or a link that the review shows. See
//! `design/branch-and-join#branches`.

use bembel_core::branch::{EVIDENCE_MEDIA, Evidence};
use bembel_core::dto::branches::EvidenceAdd;
use bembel_core::id::{BranchId, EvidenceId, SpaceName, from_uuid, to_uuid};
use bembel_core::page::{Page, PageParams};
use bembel_core::{
    Actor, BranchSel, Code, Permission, Problem, Result, SubjectId, SubjectKind, Timestamp,
};
use bembel_store::DbResultExt;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::branches::{agent_owns, not_main, state_of, wrong_state};
use crate::engine::Engine;
use crate::query::PageToken;
use crate::write::before_commit;

/// The largest body of one piece of evidence.
pub const MAX_BODY: usize = 1 << 20;

#[derive(Debug, Clone, FromRow)]
struct EvidenceRow {
    id: Uuid,
    branch: Uuid,
    title: String,
    media: String,
    body: Vec<u8>,
    author: Uuid,
    author_kind: Option<String>,
    at: Timestamp,
}

impl EvidenceRow {
    fn answer(&self) -> Result<Evidence> {
        let kind = match &self.author_kind {
            Some(kind) => kind.parse().map_err(Problem::internal)?,
            None => SubjectKind::Person,
        };
        Ok(Evidence {
            id: EvidenceId::from_uuid(self.id),
            branch: BranchId::from_uuid(self.branch),
            title: self.title.clone(),
            media: self.media.clone(),
            body: String::from_utf8_lossy(&self.body).into_owned(),
            author: SubjectId::new(kind, from_uuid(self.author)),
            at: self.at,
        })
    }
}

macro_rules! select_evidence {
    ($tail:literal) => {
        concat!(
            "SELECT e.id, e.branch, e.title, e.media, e.body, e.author, s.kind AS author_kind, e.at ",
            "FROM evidence e LEFT JOIN subject s ON s.id = e.author ",
            $tail
        )
    };
}

/// Checks the body of `branches.evidence-add`.
fn check(input: &EvidenceAdd) -> Result<()> {
    if input.title.trim().is_empty() || input.title.chars().count() > 200 {
        return Err(Problem::validation(
            "/title",
            "a title has 1 to 200 characters",
        ));
    }
    if !EVIDENCE_MEDIA.contains(&input.media.as_str()) {
        return Err(Problem::validation(
            "/media",
            format!("the media is one of {}", EVIDENCE_MEDIA.join(", ")),
        ));
    }
    if input.body.len() > MAX_BODY {
        return Err(Problem::new(Code::PayloadTooLarge).detail("evidence has at most 1 MiB"));
    }
    if input.media == "application/json"
        && serde_json::from_str::<serde_json::Value>(&input.body).is_err()
    {
        return Err(Problem::validation("/body", "the body is not JSON"));
    }
    Ok(())
}

impl Engine {
    /// `branches.evidence-add`: adds a file or a link to a branch that is
    /// not joined or closed.
    pub async fn evidence_add(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: EvidenceAdd,
    ) -> Result<Evidence> {
        self.require(actor, Some(space), Permission::BranchWrite)
            .await?;
        check(&input)?;
        let mut tx = self.pool.begin().await.db()?;
        let (_, full) = self.read_branch(&mut tx, actor, space, branch).await?;
        not_main(&full.row, "evidence")?;
        agent_owns(actor, &full.row, Permission::BranchWrite)?;
        if state_of(&full.row)?.is_final() {
            return Err(wrong_state(&full.row, "it takes no evidence"));
        }
        let id = to_uuid(self.ids.ulid());
        let row: EvidenceRow = sqlx::query_as(concat!(
            "WITH e AS (INSERT INTO evidence (id, branch, title, media, body, author, at) ",
            "VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING *) ",
            "SELECT e.id, e.branch, e.title, e.media, e.body, e.author, s.kind AS author_kind, e.at ",
            "FROM e LEFT JOIN subject s ON s.id = e.author"
        ))
        .bind(id)
        .bind(full.row.id)
        .bind(&input.title)
        .bind(&input.media)
        .bind(input.body.as_bytes())
        .bind(actor.subject.uuid())
        .bind(self.clock.now())
        .fetch_one(&mut *tx)
        .await
        .db()?;
        let evidence = row.answer()?;
        before_commit(&mut tx, &evidence).await?;
        tx.commit().await.db()?;
        Ok(evidence)
    }

    /// `branches.evidence-list`: the evidence of a branch, oldest first.
    pub async fn evidence_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        page: PageParams,
    ) -> Result<Page<Evidence>> {
        self.require(actor, Some(space), Permission::SpaceRead)
            .await?;
        let size = page.size()?;
        let mut conn = self.pool.acquire().await.db()?;
        let (_, full) = self.read_branch(&mut conn, actor, space, branch).await?;
        let filter = json!({"op": "branches.evidence-list", "space": space,
                            "branch": BranchId::from_uuid(full.row.id)});
        let after = match PageToken::read_text(self, page.page_token.as_deref(), &filter)? {
            None => None,
            Some(token) => Some(
                token
                    .parse::<EvidenceId>()
                    .map_err(|_| Problem::invalid_request("page_token is not valid"))?
                    .uuid(),
            ),
        };
        let rows: Vec<EvidenceRow> = sqlx::query_as(select_evidence!(
            "WHERE e.branch = $1 AND ($2::uuid IS NULL OR e.id > $2) ORDER BY e.id LIMIT $3"
        ))
        .bind(full.row.id)
        .bind(after)
        .bind(i64::from(size))
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let next_page_token = (rows.len() == size as usize)
            .then(|| rows.last())
            .flatten()
            .map(|r| {
                let key = EvidenceId::from_uuid(r.id).to_string();
                PageToken::write(self, &filter, vec![json!(key)])
            });
        Ok(Page {
            items: rows
                .iter()
                .map(EvidenceRow::answer)
                .collect::<Result<_>>()?,
            next_page_token,
            count: None,
        })
    }
}
