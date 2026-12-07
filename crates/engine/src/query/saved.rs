//! Saved queries: named query declarations with revisions. See
//! `design/screens#saved-queries`.
//!
//! A personal query belongs to a person; a team query to a team and a
//! space. Each put adds a revision with the same id. A delete marks all
//! revisions; pinned consumers keep working.

use std::collections::BTreeMap;

use bembel_core::dto::read::{
    ContextParams, QueryDecl, QueryGetQuery, QueryListQuery, QueryRun, Reach, RecordPage,
    SavedQuery,
};
use bembel_core::field::FieldDef;
use bembel_core::id::{FieldPath, QueryId, is_short_name};
use bembel_core::record::Record;
use bembel_core::{
    Actor, Code, PageParams, Permission, Problem, Result, SpaceName, SubjectId, SubjectKind,
    Timestamp,
};
use bembel_rules::WordLookup;
use bembel_store::landscape;
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::engine::Engine;
use crate::query::{Columns, PageToken, PlanInput};
use crate::read::ReadCx;
use crate::write::before_commit;

/// The entity tag of a revision: `"<revision>"`.
pub fn etag(revision: u32) -> String {
    format!("\"{revision}\"")
}

/// Checks `If-Match` against the current revision. No header passes; `*`
/// needs an object. A mismatch gives `412` with `current_etag`.
pub fn check_if_match(if_match: Option<&str>, current: Option<u32>) -> Result<()> {
    let Some(tag) = if_match.map(str::trim) else {
        return Ok(());
    };
    let pass = match current {
        Some(_) if tag == "*" => true,
        Some(rev) => tag.trim_start_matches("W/") == etag(rev),
        None => false,
    };
    if pass {
        return Ok(());
    }
    let problem = Problem::new(Code::PreconditionFailed).detail("the object changed");
    Err(match current {
        Some(rev) => problem.with("current_etag", etag(rev)),
        None => problem.detail("the object does not exist"),
    })
}

/// The parameter values of a run: the given values, then the defaults.
/// A required parameter without a value gives `422`.
pub fn with_defaults(
    defs: &BTreeMap<String, FieldDef>,
    values: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Value>> {
    let mut out = values.clone();
    for (name, def) in defs {
        if out.contains_key(name) {
            continue;
        }
        match &def.default {
            Some(value) => {
                out.insert(name.clone(), value.clone());
            }
            None if def.required => {
                return Err(Problem::validation(
                    format!("/params/{name}"),
                    "the parameter is required",
                ));
            }
            None => {}
        }
    }
    Ok(out)
}

/// Records that one step of an export reads.
const EXPORT_PAGE: u32 = 1000;

/// The result of a pinned query for an export.
#[derive(Debug, Clone)]
pub struct QueryRows {
    /// The records in id order. `fields` of each holds the columns.
    pub records: Vec<Record>,
    /// The specs of `fields` that name a plain field, with the field.
    pub paths: Vec<(String, FieldPath)>,
    /// The specs of `fields` that compute a value.
    pub computed: Vec<String>,
}

#[derive(Debug, Clone, FromRow)]
struct QueryRow {
    id: Uuid,
    owner: Uuid,
    owner_kind: String,
    space_name: String,
    team: Option<String>,
    name: String,
    revision: i32,
    body: Value,
    deleted: bool,
    created_at: Timestamp,
}

macro_rules! query_select {
    ($tail:literal) => {
        concat!(
            "SELECT q.id, q.owner, q.owner_kind, s.name AS space_name, tm.handle AS team, ",
            "q.name, q.revision, q.body, q.deleted, q.created_at FROM saved_query q ",
            "JOIN space s ON s.id = q.space LEFT JOIN team tm ON tm.id = q.owner ",
            "AND q.owner_kind = 'team' ",
            $tail
        )
    };
}

/// The newest revision of each query of a person.
const OWN_LATEST: &str = query_select!(
    "WHERE q.owner = $1 AND q.owner_kind = 'person' AND ($2::text IS NULL OR q.name = $2) \
     AND q.revision = (SELECT max(revision) FROM saved_query x WHERE x.space = q.space \
     AND x.owner = q.owner AND x.name = q.name) ORDER BY q.name, s.name"
);

/// The newest revision of each team query.
const TEAM_LATEST: &str = query_select!(
    "WHERE q.owner_kind = 'team' AND ($1::text IS NULL OR q.name = $1) \
     AND ($2::text IS NULL OR s.name = $2) \
     AND q.revision = (SELECT max(revision) FROM saved_query x WHERE x.space = q.space \
     AND x.owner = q.owner AND x.name = q.name) ORDER BY q.name, s.name"
);

/// One revision of a query by its id.
const BY_ID_REVISION: &str = query_select!("WHERE q.id = $1 AND q.revision = $2");

/// One revision of a team query by space, name and revision.
const PINNED: &str = query_select!(
    "WHERE q.owner_kind = 'team' AND q.space = $1 AND q.name = $2 AND q.revision = $3"
);

impl QueryRow {
    fn to_saved(&self) -> Result<SavedQuery> {
        let fault = |what: &str| Problem::internal(format!("query {}: bad {what}", self.name));
        let person = self.owner_kind == "person";
        Ok(SavedQuery {
            id: QueryId::from_uuid(self.id),
            name: self.name.clone(),
            owner: person.then(|| {
                SubjectId::new(SubjectKind::Person, bembel_core::id::from_uuid(self.owner))
            }),
            team: self.team.clone(),
            reach: if person { Reach::Me } else { Reach::Team },
            space: self.space_name.parse().map_err(|_| fault("space"))?,
            revision: u32::try_from(self.revision).map_err(|_| fault("revision"))?,
            deleted: self.deleted,
            created_at: self.created_at,
            declaration: serde_json::from_value(self.body.clone()).map_err(|_| fault("body"))?,
        })
    }
}

/// Splits a pin `name@revision`. A name without a revision gives `422`.
pub fn parse_pin(text: &str) -> Result<(&str, u32)> {
    let unpinned = || Problem::validation("/query", "name a pinned query: name@revision");
    let (name, revision) = text.split_once('@').ok_or_else(unpinned)?;
    let revision: u32 = revision.parse().map_err(|_| unpinned())?;
    if !is_short_name(name) || revision == 0 {
        return Err(unpinned());
    }
    Ok((name, revision))
}

impl Engine {
    /// The person of a call that owns personal objects. A service has
    /// none.
    pub fn owner_person(actor: &Actor) -> Result<SubjectId> {
        actor.person().ok_or_else(|| {
            Problem::new(Code::PermissionDenied).detail("only a person owns screens and queries")
        })
    }

    /// The team queries of a name that the actor can read, newest
    /// revisions.
    async fn team_queries(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        name: Option<&str>,
        space: Option<&SpaceName>,
    ) -> Result<Vec<QueryRow>> {
        let rows: Vec<QueryRow> = sqlx::query_as(TEAM_LATEST)
            .bind(name)
            .bind(space.map(SpaceName::as_str))
            .fetch_all(&mut *conn)
            .await
            .db()?;
        let mut out = Vec::new();
        for row in rows {
            let Ok(space) = row.space_name.parse::<SpaceName>() else {
                continue;
            };
            if self.can_read(conn, actor, &space).await? {
                out.push(row);
            }
        }
        Ok(out)
    }

    /// The query of a name for the actor: an own query, else a team query
    /// of a readable space. `revision` picks an older revision.
    async fn find_query(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        name: &str,
        query: &QueryGetQuery,
    ) -> Result<QueryRow> {
        let not_found = || Problem::not_found(format!("no query {name}"));
        let mut found: Option<QueryRow> = None;
        if let Some(person) = actor.person() {
            let own: Vec<QueryRow> = sqlx::query_as(OWN_LATEST)
                .bind(person.uuid())
                .bind(name)
                .fetch_all(&mut *conn)
                .await
                .db()?;
            found = own.into_iter().find(|r| {
                query
                    .space
                    .as_ref()
                    .is_none_or(|s| s.as_str() == r.space_name)
            });
        }
        if found.is_none() {
            found = self
                .team_queries(conn, actor, Some(name), query.space.as_ref())
                .await?
                .into_iter()
                .next();
        }
        let latest = found.ok_or_else(not_found)?;
        match query.revision {
            None if latest.deleted => Err(not_found()),
            None => Ok(latest),
            Some(rev) if rev as i32 == latest.revision => Ok(latest),
            Some(rev) => sqlx::query_as(BY_ID_REVISION)
                .bind(latest.id)
                .bind(i32::try_from(rev).map_err(|_| not_found())?)
                .fetch_optional(conn)
                .await
                .db()?
                .ok_or_else(|| Problem::not_found(format!("no revision {rev} of query {name}"))),
        }
    }

    /// Refuses a change of a team query: agents never change one; a
    /// person needs `branch.write` in its space.
    async fn check_team_change(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
    ) -> Result<()> {
        if actor.is_agent() {
            return Err(
                Problem::new(Code::PermissionDenied).detail("agents never change team queries")
            );
        }
        if !self
            .access
            .can(conn, actor, Some(space), Permission::BranchWrite)
            .await?
        {
            return Err(Problem::denied(Permission::BranchWrite));
        }
        Ok(())
    }

    /// Refuses a change of a team query by a person outside its team.
    async fn check_team_member(conn: &mut Conn, actor: &Actor, team: Uuid) -> Result<()> {
        let person = Self::owner_person(actor)?;
        let member: Option<bool> =
            sqlx::query_scalar("SELECT true FROM subject_team WHERE subject = $1 AND team = $2")
                .bind(person.uuid())
                .bind(team)
                .fetch_optional(&mut *conn)
                .await
                .db()?;
        match member {
            Some(_) => Ok(()),
            None => Err(Problem::new(Code::PermissionDenied)
                .detail("only a member of the team changes a team query")),
        }
    }

    /// `queries.list`: own queries and the team queries of readable
    /// spaces, newest revisions, without deleted ones.
    pub async fn queries_list(
        &self,
        actor: &Actor,
        query: &QueryListQuery,
    ) -> Result<Vec<SavedQuery>> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let mut rows: Vec<QueryRow> = match actor.person() {
            Some(person) => sqlx::query_as(OWN_LATEST)
                .bind(person.uuid())
                .bind(None::<String>)
                .fetch_all(&mut *conn)
                .await
                .db()?,
            None => Vec::new(),
        };
        rows.retain(|r| {
            query
                .space
                .as_ref()
                .is_none_or(|s| s.as_str() == r.space_name)
        });
        rows.extend(
            self.team_queries(conn, actor, None, query.space.as_ref())
                .await?,
        );
        rows.into_iter()
            .filter(|r| !r.deleted)
            .map(|r| r.to_saved())
            .collect()
    }

    /// `queries.get`: one query; `revision` picks an older revision.
    pub async fn query_get(
        &self,
        actor: &Actor,
        name: &str,
        query: &QueryGetQuery,
    ) -> Result<SavedQuery> {
        let mut conn = self.pool.acquire().await.db()?;
        self.find_query(&mut conn, actor, name, query)
            .await?
            .to_saved()
    }

    /// The pinned revision of a team query of a space, for consumers such
    /// as the Ansible inventory. A deleted query still answers.
    pub async fn pinned_query(
        &self,
        conn: &mut Conn,
        space: i16,
        name: &str,
        revision: u32,
    ) -> Result<SavedQuery> {
        let row: Option<QueryRow> = sqlx::query_as(PINNED)
            .bind(space)
            .bind(name)
            .bind(i32::try_from(revision).map_err(Problem::internal)?)
            .fetch_optional(conn)
            .await
            .db()?;
        row.ok_or_else(|| Problem::not_found(format!("no team query {name}@{revision}")))?
            .to_saved()
    }

    /// The result of a pinned team query on main at `seq`, as `actor`
    /// reads it: all pages, with the columns of `fields`. Sensitive values
    /// stay out. The export of a git target uses it.
    pub async fn pinned_query_rows(
        &self,
        actor: &Actor,
        space: &SpaceName,
        pin: &str,
        seq: i64,
    ) -> Result<QueryRows> {
        let (name, revision) = parse_pin(pin)?;
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let context = ContextParams {
            context: None,
            as_of: None,
            as_of_seq: Some(seq),
        };
        let mut rx = self.read_cx(conn, actor, Some(space), context).await?;
        let view = self.call_view(conn, &mut rx, space).await?;
        let saved = self.pinned_query(conn, view.id(), name, revision).await?;
        let decl = &saved.declaration;
        let params = with_defaults(&decl.params, &BTreeMap::new())?;
        let input = PlanInput {
            of: &decl.of,
            filter: decl.filter.as_deref(),
            params: &params,
            param_defs: Some(&decl.params),
            fields: &decl.fields,
            sort: &[],
        };
        let plan = self.plan(conn, &mut rx, view, &input).await?;
        let mut records = Vec::new();
        let mut after: Option<Vec<Value>> = None;
        loop {
            let page = self
                .run_plan(conn, &mut rx, &plan, after.as_deref(), EXPORT_PAGE)
                .await?;
            records.extend(page.records);
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        self.finish_records(conn, &mut rx, &plan, &mut records)
            .await?;
        let words = &plan.view.words;
        for record in &mut records {
            record
                .values
                .retain(|path, _| words.field(path).is_none_or(|f| !f.sensitive));
        }
        Ok(QueryRows {
            records,
            paths: plan.columns.paths(),
            computed: plan.columns.computed(),
        })
    }

    /// Checks a declaration: the plan step in main of its space and the
    /// names and expressions of `vars`.
    async fn check_query_decl(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceName,
        decl: &QueryDecl,
    ) -> Result<()> {
        for name in decl.vars.keys() {
            let rest = name.strip_prefix("bembel_").unwrap_or_default();
            let valid = !rest.is_empty()
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !valid {
                return Err(Problem::validation(
                    format!("/vars/{name}"),
                    "a variable name is bembel_ and [a-z0-9_]",
                ));
            }
        }
        let mut rx: ReadCx<'_> = self
            .read_cx(conn, actor, Some(space), Default::default())
            .await?;
        let view = self.call_view(conn, &mut rx, space).await?;
        let params = with_defaults(&decl.params, &BTreeMap::new()).unwrap_or_default();
        let input = PlanInput {
            of: &decl.of,
            filter: decl.filter.as_deref(),
            params: &params,
            param_defs: Some(&decl.params),
            fields: &decl.fields,
            sort: &decl.sort,
        };
        let plan = self.plan(conn, &mut rx, view.clone(), &input).await?;
        let specs: Vec<String> = decl.vars.values().cloned().collect();
        Columns::resolve(
            self,
            conn,
            &mut rx,
            &view,
            &plan.of,
            &specs,
            &decl.params,
            "/vars",
        )
        .await?;
        Ok(())
    }

    /// `queries.put`: a new revision of a query. `If-Match` holds the
    /// entity tag of the current revision.
    pub async fn query_put(
        &self,
        actor: &Actor,
        name: &str,
        decl: &QueryDecl,
        if_match: Option<&str>,
    ) -> Result<SavedQuery> {
        if decl.query != name || !is_short_name(name) {
            return Err(Problem::validation(
                "/query",
                "the query name is a short name and equals the name of the path",
            ));
        }
        let space = decl
            .space
            .clone()
            .or_else(|| decl.of.space.clone())
            .ok_or_else(|| Problem::validation("/space", "name the space of the query"))?;
        let mut tx = self.pool.begin().await.db()?;
        let conn: &mut Conn = &mut tx;
        self.require_read(conn, actor, &space).await?;
        let space_row = self.space(conn, &space).await?;
        let (owner, owner_kind) = match decl.reach {
            Reach::Me => (Self::owner_person(actor)?.uuid(), "person"),
            Reach::Team => {
                self.check_team_change(conn, actor, &space).await?;
                let handle = decl
                    .team
                    .as_deref()
                    .ok_or_else(|| Problem::validation("/team", "a team query names its team"))?;
                let team = landscape::team_by_handle(conn, handle)
                    .await
                    .db()?
                    .ok_or_else(|| Problem::validation("/team", format!("no team {handle}")))?;
                Self::check_team_member(conn, actor, team.id).await?;
                (team.id, "team")
            }
        };
        self.check_query_decl(conn, actor, &space, decl).await?;
        // The lock keeps two puts of one name apart.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('saved_query:' || $1 || ':' || $2))")
            .bind(space_row.id.to_string())
            .bind(name)
            .execute(&mut *conn)
            .await
            .db()?;
        let current: Option<(Uuid, i32)> = sqlx::query_as(
            "SELECT id, revision FROM saved_query WHERE space = $1 AND owner = $2 AND name = $3 \
             ORDER BY revision DESC LIMIT 1",
        )
        .bind(space_row.id)
        .bind(owner)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        check_if_match(if_match, current.map(|(_, rev)| rev as u32))?;
        if owner_kind == "team" {
            let taken: Option<bool> = sqlx::query_scalar(
                "SELECT true FROM saved_query WHERE space = $1 AND name = $2 \
                 AND owner_kind = 'team' AND owner <> $3 AND NOT deleted LIMIT 1",
            )
            .bind(space_row.id)
            .bind(name)
            .bind(owner)
            .fetch_optional(&mut *conn)
            .await
            .db()?;
            if taken.is_some() {
                return Err(Problem::new(Code::KeyTaken)
                    .detail(format!("another team has the query {name} in {space}")));
            }
        }
        let (id, revision) = match current {
            Some((id, rev)) => (id, rev + 1),
            None => (QueryId(self.ids.ulid()).uuid(), 1),
        };
        let mut body = serde_json::to_value(decl).map_err(Problem::internal)?;
        body["space"] = json!(space);
        sqlx::query(
            "INSERT INTO saved_query (id, owner, owner_kind, space, name, revision, body) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(owner)
        .bind(owner_kind)
        .bind(space_row.id)
        .bind(name)
        .bind(revision)
        .bind(&body)
        .execute(&mut *conn)
        .await
        .db()?;
        let row: QueryRow = sqlx::query_as(BY_ID_REVISION)
            .bind(id)
            .bind(revision)
            .fetch_one(&mut *conn)
            .await
            .db()?;
        let saved = row.to_saved()?;
        before_commit(&mut tx, &saved).await?;
        tx.commit().await.db()?;
        Ok(saved)
    }

    /// `queries.delete`: marks all revisions of a query deleted. Pins keep
    /// working.
    pub async fn query_delete(
        &self,
        actor: &Actor,
        name: &str,
        space: Option<&SpaceName>,
    ) -> Result<()> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let get = QueryGetQuery {
            revision: None,
            space: space.cloned(),
        };
        let row = self.find_query(conn, actor, name, &get).await?;
        if row.owner_kind == "team" {
            let space: SpaceName = row.space_name.parse().map_err(Problem::internal)?;
            self.check_team_change(conn, actor, &space).await?;
            Self::check_team_member(conn, actor, row.owner).await?;
        }
        sqlx::query("UPDATE saved_query SET deleted = true WHERE id = $1")
            .bind(row.id)
            .execute(conn)
            .await
            .db()?;
        Ok(())
    }

    /// `queries.run`: runs a saved query in a context, with parameters.
    pub async fn queries_run(
        &self,
        actor: &Actor,
        name: &str,
        run: &QueryRun,
    ) -> Result<RecordPage> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let get = QueryGetQuery {
            revision: run.revision,
            space: run.space.clone(),
        };
        let row = self.find_query(conn, actor, name, &get).await?;
        let saved = row.to_saved()?;
        let decl = &saved.declaration;
        let params = with_defaults(&decl.params, &run.params)?;
        let size = PageParams {
            page_size: run.page_size,
            page_token: None,
        }
        .size()?;
        let mut rx = self
            .read_cx(conn, actor, Some(&saved.space), run.context_params())
            .await?;
        let view = self.call_view(conn, &mut rx, &saved.space).await?;
        let input = PlanInput {
            of: &decl.of,
            filter: decl.filter.as_deref(),
            params: &params,
            param_defs: Some(&decl.params),
            fields: &decl.fields,
            sort: &decl.sort,
        };
        let plan = self.plan(conn, &mut rx, view, &input).await?;
        let filter = json!({"op": "queries.run", "id": saved.id, "revision": saved.revision,
            "params": params, "context": run.context, "as_of": run.as_of,
            "as_of_seq": run.as_of_seq});
        let after = PageToken::read(self, run.page_token.as_deref(), &filter)?;
        let mut result = self
            .run_plan(conn, &mut rx, &plan, after.as_deref(), size)
            .await?;
        let count = match run.count {
            Some(mode) => Some(self.query_count(conn, &plan, mode, &result).await?),
            None => None,
        };
        self.finish_records(conn, &mut rx, &plan, &mut result.records)
            .await?;
        Ok(RecordPage {
            next_page_token: result.next.map(|key| PageToken::write(self, &filter, key)),
            items: result.records,
            count,
            as_of_seq: rx.as_of_seqs(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::field::FieldType;

    #[test]
    fn pins_need_a_revision() {
        assert_eq!(parse_pin("ansible-hosts@7").unwrap(), ("ansible-hosts", 7));
        for bad in [
            "ansible-hosts",
            "ansible-hosts@",
            "ansible-hosts@0",
            "Bad@1",
            "x@y",
        ] {
            assert!(parse_pin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn if_match_compares_revisions() {
        assert!(check_if_match(None, Some(3)).is_ok());
        assert!(check_if_match(Some("\"3\""), Some(3)).is_ok());
        assert!(check_if_match(Some("W/\"3\""), Some(3)).is_ok());
        assert!(check_if_match(Some("*"), Some(1)).is_ok());
        let problem = check_if_match(Some("\"2\""), Some(3)).unwrap_err();
        assert!(problem.is(Code::PreconditionFailed));
        assert!(check_if_match(Some("*"), None).is_err());
    }

    #[test]
    fn defaults_fill_missing_parameters() {
        let mut defs = BTreeMap::new();
        defs.insert(
            "row".to_owned(),
            FieldDef {
                default: Some(json!("B")),
                ..FieldDef::of(FieldType::String)
            },
        );
        let out = with_defaults(&defs, &BTreeMap::new()).unwrap();
        assert_eq!(out["row"], json!("B"));
        defs.insert(
            "site".to_owned(),
            FieldDef {
                required: true,
                ..FieldDef::of(FieldType::String)
            },
        );
        assert!(with_defaults(&defs, &BTreeMap::new()).is_err());
    }
}
