//! Search and the registry reads. See `design/data-model#things-and-the-registry`.

use std::collections::{BTreeMap, HashMap};

use bembel_core::dto::read::{SearchHit, SearchMatch, SearchQuery};
use bembel_core::id::{FieldPath, Ulid};
use bembel_core::record::{Thing, ThingState};
use bembel_core::{Actor, Code, Page, PageParams, Problem, Result, SpaceName};
use bembel_rules::WordLookup;
use bembel_store::landscape;
use bembel_store::state::{self, ThingRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::engine::Engine;
use crate::query::PageToken;
use crate::read::branch_readable;
use crate::wordset::WordSet;

/// The longest search text.
const SEARCH_CHARS: usize = 256;

/// Records that one search step reads.
const SEARCH_BATCH: i64 = 200;

#[derive(Debug, Clone, FromRow)]
struct HitRow {
    space: i16,
    thing: Uuid,
    id_text: String,
    kind: String,
    vals: Value,
    keys: Vec<String>,
}

const SEARCH: &str = "SELECT r.space, r.thing, t.id_text, t.kind, r.vals, \
     ARRAY(SELECT k.name || ':' || k.value FROM thing_key k \
           WHERE k.thing = r.thing AND k.active ORDER BY k.name) AS keys \
     FROM record r JOIN branch b ON b.id = r.branch AND b.is_main \
     JOIN thing t ON t.ulid = r.thing \
     WHERE r.space = ANY($1) AND (r.thing, r.space) > ($2, $3) \
     AND (r.vals::text ILIKE $4 ESCAPE '\\' OR t.id_text ILIKE $4 ESCAPE '\\' \
          OR EXISTS (SELECT 1 FROM thing_key k WHERE k.thing = r.thing AND k.active \
                     AND k.value ILIKE $4 ESCAPE '\\')) \
     ORDER BY r.thing, r.space LIMIT $5";

/// Escapes the wildcards of a `LIKE` pattern.
fn like_pattern(text: &str) -> String {
    let mut out = String::from("%");
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// The string leaves of a value, joined for a match.
fn leaves(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Number(n) => out.push(n.to_string()),
        Value::Array(items) => items.iter().for_each(|v| leaves(v, out)),
        Value::Object(map) => map.values().for_each(|v| leaves(v, out)),
        Value::Bool(_) | Value::Null => {}
    }
}

/// The matches of a record: values of fields that are not `sensitive`,
/// the id and the keys.
fn matches_of(words: &WordSet, row: &HitRow, needle: &str) -> Vec<SearchMatch> {
    let hit = |text: &str| text.to_lowercase().contains(needle);
    let mut out = Vec::new();
    if hit(&row.id_text) {
        out.push(SearchMatch {
            field: "id".into(),
            value: row.id_text.clone(),
        });
    }
    for key in &row.keys {
        if let Some((name, value)) = key.split_once(':')
            && hit(value)
        {
            out.push(SearchMatch {
                field: format!("key:{name}"),
                value: value.to_owned(),
            });
        }
    }
    if let Value::Object(map) = &row.vals {
        for (path, value) in map {
            let Ok(field) = path.parse::<FieldPath>() else {
                continue;
            };
            // Search never indexes a sensitive or secret value.
            let def = WordLookup::field(words, &field);
            if def.is_none_or(|d| d.is_redacted_for_agents()) {
                continue;
            }
            let mut texts = Vec::new();
            leaves(value, &mut texts);
            for text in texts.into_iter().filter(|t| hit(t)) {
                out.push(SearchMatch {
                    field: path.clone(),
                    value: text,
                });
            }
        }
    }
    out
}

impl Engine {
    /// The registry row of a thing with its active keys.
    async fn thing_of_row(&self, conn: &mut Conn, row: &ThingRow) -> Result<Thing> {
        let fault = |what: &str| Problem::internal(format!("thing {}: bad {what}", row.ulid));
        let home = landscape::space_by_id(conn, row.home_space)
            .await
            .db()?
            .ok_or_else(|| fault("home"))?;
        let keys: Vec<(String, String)> = sqlx::query_as(
            "SELECT name, value FROM thing_key WHERE thing = $1 AND active ORDER BY name",
        )
        .bind(row.ulid)
        .fetch_all(conn)
        .await
        .db()?;
        Ok(Thing {
            id: row.id_text.parse().map_err(|_| fault("id"))?,
            home_space: home.name.parse().map_err(|_| fault("home"))?,
            kind: row.kind.parse().map_err(|_| fault("kind"))?,
            keys: keys.into_iter().collect::<BTreeMap<_, _>>(),
            state: row.state.parse().map_err(|_| fault("state"))?,
            branch: row.branch.map(bembel_core::BranchId::from_uuid),
            merged_into: None,
            spaces: Vec::new(),
        })
    }

    /// The readable spaces that hold a record of a thing on main: the home
    /// first, then the other spaces by name.
    async fn record_spaces(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        thing: Uuid,
    ) -> Result<Vec<SpaceName>> {
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT s.name FROM record r \
             JOIN branch b ON b.id = r.branch AND b.is_main \
             JOIN space s ON s.id = r.space \
             WHERE r.thing = $1 AND NOT r.deleted \
             ORDER BY r.is_home DESC, s.name",
        )
        .bind(thing)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let mut out = Vec::new();
        for name in names {
            let space: SpaceName = name.parse().map_err(Problem::internal)?;
            if self.can_read(conn, actor, &space).await? {
                out.push(space);
            }
        }
        Ok(out)
    }

    /// True when the actor may see a registry row: the home space is
    /// readable, and a proposed thing is on a readable branch.
    async fn thing_visible(&self, conn: &mut Conn, actor: &Actor, thing: &Thing) -> Result<bool> {
        if !self.can_read(conn, actor, &thing.home_space).await? {
            return Ok(false);
        }
        match (thing.state, thing.branch) {
            (ThingState::Discarded, _) => Ok(false),
            (ThingState::Proposed, Some(branch)) => Ok(state::branch(conn, branch.uuid())
                .await
                .db()?
                .is_some_and(|b| branch_readable(&b, actor))),
            _ => Ok(true),
        }
    }

    /// `things.get`: the registry row of a thing with the spaces that hold
    /// a record of it.
    pub async fn thing_get(&self, actor: &Actor, ulid: Ulid) -> Result<Thing> {
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let row = state::thing(conn, bembel_core::id::to_uuid(ulid))
            .await
            .db()?
            .ok_or_else(|| Problem::not_found(format!("no thing {ulid}")))?;
        let thing = self.thing_of_row(conn, &row).await?;
        if !self.can_read(conn, actor, &thing.home_space).await? {
            return Err(Problem::not_found(format!("no thing {ulid}")));
        }
        if thing.state == ThingState::Discarded {
            return Err(Problem::new(Code::Gone).detail("the thing was discarded"));
        }
        if !self.thing_visible(conn, actor, &thing).await? {
            return Err(Problem::not_found(format!("no thing {ulid}")));
        }
        let spaces = self.record_spaces(conn, actor, row.ulid).await?;
        Ok(Thing { spaces, ..thing })
    }

    /// `things.lookup`: the things with a landscape key. Active keys come
    /// first.
    pub async fn thing_lookup(&self, actor: &Actor, key: &str) -> Result<Vec<Thing>> {
        let (name, value) = key
            .split_once(':')
            .filter(|(n, v)| bembel_core::id::is_short_name(n) && !v.is_empty())
            .ok_or_else(|| Problem::validation("/key", "a key is <name>:<value>"))?;
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let rows: Vec<ThingRow> = sqlx::query_as(
            "SELECT t.ulid, t.id_text, t.home_space, t.kind, t.state, t.branch, t.merged_into \
             FROM thing_key k JOIN thing t ON t.ulid = k.thing \
             WHERE k.name = $1 AND k.value = $2 ORDER BY k.active DESC, t.ulid LIMIT 100",
        )
        .bind(name)
        .bind(value)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let mut out = Vec::new();
        for row in rows {
            let thing = self.thing_of_row(conn, &row).await?;
            if self.thing_visible(conn, actor, &thing).await? {
                let spaces = self.record_spaces(conn, actor, row.ulid).await?;
                out.push(Thing { spaces, ..thing });
            }
        }
        Ok(out)
    }

    /// The thing of an active landscape key, for example `fqdn`.
    pub async fn thing_by_key(
        &self,
        conn: &mut Conn,
        name: &str,
        value: &str,
    ) -> Result<Option<ThingRow>> {
        sqlx::query_as(
            "SELECT t.ulid, t.id_text, t.home_space, t.kind, t.state, t.branch, t.merged_into \
             FROM thing_key k JOIN thing t ON t.ulid = k.thing \
             WHERE k.name = $1 AND k.value = $2 AND k.active",
        )
        .bind(name)
        .bind(value)
        .fetch_optional(conn)
        .await
        .db()
    }

    /// `search.run`: records of main in readable spaces whose values,
    /// ids or keys hold the text. Sensitive fields are not searched.
    pub async fn search(&self, actor: &Actor, query: &SearchQuery) -> Result<Page<SearchHit>> {
        let needle = query.q.trim().to_lowercase();
        if needle.is_empty() || needle.chars().count() > SEARCH_CHARS {
            return Err(Problem::validation("/q", "q has 1 to 256 characters"));
        }
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()?;
        let mut conn = self.pool.acquire().await.db()?;
        let conn: &mut Conn = &mut conn;
        let names: Vec<SpaceName> = match &query.spaces {
            Some(list) => list
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.parse()
                        .map_err(|_| Problem::validation("/spaces", format!("no space {s}")))
                })
                .collect::<Result<_>>()?,
            None => landscape::spaces(conn)
                .await
                .db()?
                .iter()
                .filter_map(|row| row.name.parse().ok())
                .collect(),
        };
        let mut spaces: HashMap<i16, (SpaceName, WordSet)> = HashMap::new();
        for name in names {
            let Some(row) = landscape::space_by_name(conn, name.as_str()).await.db()? else {
                continue;
            };
            if !self.can_read(conn, actor, &name).await? {
                continue;
            }
            let main = state::main_branch(conn, row.id).await.db()?.id;
            let words = WordSet::load(conn, &name, row.id, main, main).await?;
            spaces.insert(row.id, (name, words));
        }
        let filter = json!({"op": "search.run", "q": needle,
            "spaces": query.spaces.clone().unwrap_or_default()});
        let token = PageToken::read(self, query.page_token.as_deref(), &filter)?;
        let (mut after_thing, mut after_space) = match token.as_deref() {
            Some([Value::String(t), Value::Number(s)]) => (
                t.parse::<Uuid>()
                    .map_err(|_| Problem::invalid_request("page_token is not valid"))?,
                s.as_i64()
                    .and_then(|s| i16::try_from(s).ok())
                    .ok_or_else(|| Problem::invalid_request("page_token is not valid"))?,
            ),
            Some(_) => return Err(Problem::invalid_request("page_token is not valid")),
            None => (Uuid::nil(), i16::MIN),
        };
        let ids: Vec<i16> = spaces.keys().copied().collect();
        let pattern = like_pattern(&needle);
        let mut items = Vec::new();
        let mut scanned: u32 = 0;
        let max_scan = self.config.query.max_scan;
        let next = loop {
            let rows: Vec<HitRow> = sqlx::query_as(SEARCH)
                .bind(&ids)
                .bind(after_thing)
                .bind(after_space)
                .bind(&pattern)
                .bind(SEARCH_BATCH)
                .fetch_all(&mut *conn)
                .await
                .db()?;
            let more = rows.len() as i64 >= SEARCH_BATCH;
            for row in &rows {
                scanned += 1;
                (after_thing, after_space) = (row.thing, row.space);
                let Some((space, words)) = spaces.get(&row.space) else {
                    continue;
                };
                let matches = matches_of(words, row, &needle);
                if matches.is_empty() {
                    continue;
                }
                let (Ok(thing), Ok(kind)) = (row.id_text.parse(), row.kind.parse()) else {
                    continue;
                };
                items.push(SearchHit {
                    thing,
                    space: space.clone(),
                    kind,
                    matches,
                });
                if items.len() as u32 >= size {
                    break;
                }
            }
            if items.len() as u32 >= size || (more && scanned >= max_scan) {
                break Some(vec![json!(after_thing), json!(after_space)]);
            }
            if !more {
                break None;
            }
        };
        Ok(Page {
            items,
            next_page_token: next.map(|key| PageToken::write(self, &filter, key)),
            count: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_patterns_escape_wildcards() {
        assert_eq!(like_pattern("cn-0"), "%cn-0%");
        assert_eq!(like_pattern("50%_x\\"), "%50\\%\\_x\\\\%");
    }

    #[test]
    fn leaves_of_nested_values() {
        let mut out = Vec::new();
        leaves(
            &json!({"value": "2.4", "unit": "kW", "n": [1, true]}),
            &mut out,
        );
        out.sort();
        assert_eq!(out, ["1", "2.4", "kW"]);
    }
}
