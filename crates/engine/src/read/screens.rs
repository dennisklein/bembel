//! Screens: personal screens and team defaults. See `design/screens`.
//!
//! A screen belongs to a person. `screens.share` copies it as the default
//! of a team. The first change of a member makes a personal copy with
//! `copied_from` and `copied_revision`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::dto::read::{Panel, Reach, Screen, ScreenDecl};
use bembel_core::id::{ScreenId, WordRef, is_short_name};
use bembel_core::{Actor, Code, Problem, Result, SubjectId, SubjectKind};
use bembel_rules::{CheckEnv, Usage};
use bembel_store::landscape;
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::engine::Engine;
use crate::query::resolve_path;
use crate::query::saved::check_if_match;
use crate::write::before_commit;

/// The view types of the engine. Packs add more.
pub const BASE_VIEW_TYPES: [&str; 4] = ["table", "form", "card", "tree"];

/// The theme tokens that `colour` and `style` may use.
pub const THEME_TOKENS: [&str; 10] = [
    "ok", "info", "warning", "stop", "muted", "accent", "added", "changed", "removed", "conflict",
];

/// The style properties of the allow list.
const STYLE_PROPERTIES: [&str; 8] = [
    "colour",
    "font-size",
    "font-weight",
    "gap",
    "order",
    "flex-direction",
    "hide",
    "background",
];

/// Style text that is never allowed.
const STYLE_REFUSED: [&str; 5] = ["url(", "@import", "@font-face", "content", "fixed"];

#[derive(Debug, Clone, FromRow)]
struct ScreenRow {
    id: Uuid,
    owner: Uuid,
    owner_kind: String,
    team: Option<String>,
    name: String,
    body: Value,
    revision: i32,
    copied_from: Option<Uuid>,
    copied_revision: Option<i32>,
}

macro_rules! screen_select {
    ($tail:literal) => {
        concat!(
            "SELECT sc.id, sc.owner, sc.owner_kind, tm.handle AS team, sc.name, sc.body, ",
            "sc.revision, sc.copied_from, sc.copied_revision FROM screen sc ",
            "LEFT JOIN team tm ON tm.id = sc.owner AND sc.owner_kind = 'team' ",
            $tail
        )
    };
}

const OWN: &str = screen_select!(
    "WHERE sc.owner = $1 AND sc.owner_kind = 'person' AND ($2::text IS NULL OR sc.name = $2) \
     ORDER BY sc.name"
);

const TEAM_DEFAULTS: &str = screen_select!(
    "WHERE sc.owner_kind = 'team' AND sc.owner IN \
     (SELECT team FROM subject_team WHERE subject = $1) AND ($2::text IS NULL OR sc.name = $2) \
     ORDER BY sc.name, tm.handle"
);

const BY_ID: &str = screen_select!("WHERE sc.id = $1");

impl ScreenRow {
    fn to_screen(&self) -> Result<Screen> {
        let fault = |what: &str| Problem::internal(format!("screen {}: bad {what}", self.name));
        let person = self.owner_kind == "person";
        Ok(Screen {
            id: ScreenId::from_uuid(self.id),
            name: self.name.clone(),
            owner: person.then(|| {
                SubjectId::new(SubjectKind::Person, bembel_core::id::from_uuid(self.owner))
            }),
            team: self.team.clone(),
            reach: if person { Reach::Me } else { Reach::Team },
            revision: u32::try_from(self.revision).map_err(|_| fault("revision"))?,
            copied_from: self.copied_from.map(ScreenId::from_uuid),
            copied_revision: self
                .copied_revision
                .map(|r| u32::try_from(r).map_err(|_| fault("copied_revision")))
                .transpose()?,
            declaration: serde_json::from_value(self.body.clone()).map_err(|_| fault("body"))?,
        })
    }
}

/// Checks a style map: allowed properties with theme tokens or plain
/// numbers and words; no refused text.
fn check_style(pointer: &str, style: &BTreeMap<String, BTreeMap<String, Value>>) -> Result<()> {
    for (part, props) in style {
        if !part
            .split('.')
            .all(|segment| is_short_name(segment) || segment == "self")
        {
            return Err(Problem::validation(
                format!("{pointer}/{part}"),
                "style addresses named parts only",
            ));
        }
        for (prop, value) in props {
            let at = format!("{pointer}/{part}/{prop}");
            if !STYLE_PROPERTIES.contains(&prop.as_str()) {
                return Err(Problem::validation(
                    at,
                    format!("the style {prop} is not allowed"),
                ));
            }
            let text = match value {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => return Err(Problem::validation(at, "a style value is one word")),
            };
            let lower = text.to_lowercase();
            if STYLE_REFUSED.iter().any(|r| lower.contains(r)) {
                return Err(Problem::validation(
                    at,
                    format!("the style value {text} is refused"),
                ));
            }
            let token_only = matches!(prop.as_str(), "colour" | "background");
            if token_only && !THEME_TOKENS.contains(&text.as_str()) {
                return Err(Problem::validation(at, "colours are theme tokens"));
            }
            if prop == "font-size" && value.as_f64().is_some_and(|n| n < 1.0) {
                return Err(Problem::validation(
                    at,
                    "the font size is at least the base size",
                ));
            }
        }
    }
    Ok(())
}

/// The panel id of `selection(<id>)`.
fn selection_of(of: &str) -> Option<&str> {
    of.strip_prefix("selection(")?.strip_suffix(')')
}

impl Engine {
    /// Checks a screen declaration panel by panel, in the space of each
    /// `of`: the view type, the kind, the CEL texts, `colour` and `style`.
    pub async fn check_screen(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        decl: &ScreenDecl,
    ) -> Result<()> {
        let mut rx = self.read_cx(conn, actor, None, Default::default()).await?;
        let mut kinds: BTreeMap<&str, WordRef> = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for (index, panel) in decl.panels.iter().enumerate() {
            let at = |part: &str| format!("/panels/{index}{part}");
            if !is_short_name(&panel.id) || !ids.insert(panel.id.as_str()) {
                return Err(Problem::validation(
                    at("/id"),
                    "panel ids are unique short names",
                ));
            }
            let of: WordRef = match selection_of(&panel.of) {
                Some(id) => kinds.get(id).cloned().ok_or_else(|| {
                    Problem::validation(at("/of"), format!("no earlier panel {id}"))
                })?,
                None => panel.of.parse().map_err(|_| {
                    Problem::validation(at("/of"), "of is space:team/kind@release or selection(id)")
                })?,
            };
            let space = of
                .space
                .clone()
                .ok_or_else(|| Problem::validation(at("/of"), "of names the space of the kind"))?;
            let view = self
                .view(conn, &mut rx, &space)
                .await
                .ok()
                .flatten()
                .ok_or_else(|| {
                    Problem::validation(at("/of"), format!("no readable space {space}"))
                })?;
            if !self.view_type_known(&view.row.packs, &panel.view) {
                return Err(Problem::validation(
                    at("/view"),
                    format!("no view type {}", panel.view),
                ));
            }
            self.kind_of(conn, &mut rx, &view, &of)
                .await
                .map_err(|e| e.with("pointer", at("/of")))?;
            self.check_panel_cel(&view.words, actor, &of, decl, panel, &at)?;
            if let Some(colour) = &panel.colour
                && let Some(bad) = colour
                    .map
                    .values()
                    .find(|t| !THEME_TOKENS.contains(&t.as_str()))
            {
                return Err(Problem::validation(
                    at("/colour/map"),
                    format!("{bad} is no theme token"),
                ));
            }
            check_style(&at("/style"), &panel.style)?;
            kinds.insert(panel.id.as_str(), of);
        }
        for (index, link) in decl.links.iter().enumerate() {
            if !ids.contains(link.from.as_str()) {
                return Err(Problem::validation(
                    format!("/links/{index}/from"),
                    format!("no panel {}", link.from),
                ));
            }
        }
        Ok(())
    }

    /// True for a view type of the engine or of a pack of the space.
    fn view_type_known(&self, packs: &[String], name: &str) -> bool {
        BASE_VIEW_TYPES.contains(&name)
            || self
                .packs
                .of_space(packs)
                .any(|p| p.view_types().contains(&name))
    }

    /// Checks the CEL texts of a panel: `where`, computed `columns`,
    /// `sort` paths and the `colour` value.
    fn check_panel_cel(
        &self,
        words: &crate::wordset::WordSet,
        actor: &Actor,
        of: &WordRef,
        decl: &ScreenDecl,
        panel: &Panel,
        at: &dyn Fn(&str) -> String,
    ) -> Result<()> {
        let check = |text: &str, usage: Usage, pointer: String| -> Result<()> {
            let env = CheckEnv {
                words,
                on: of,
                usage,
                uses: &panel.uses,
                params: &decl.params,
                agent: actor.is_agent(),
            };
            self.rules
                .check(text, &env)
                .map(|_| ())
                .map_err(|e| Problem::from(e).with("pointer", pointer))
        };
        if let Some(filter) = &panel.filter {
            check(filter, Usage::Filter, at("/where"))?;
        }
        for (i, column) in panel.columns.iter().enumerate() {
            if resolve_path(words, &of.name, &panel.uses, column).is_none() {
                check(column, Usage::Column, at(&format!("/columns/{i}")))?;
            }
        }
        for (i, spec) in panel.sort.iter().enumerate() {
            let text = spec.strip_prefix('-').unwrap_or(spec);
            if resolve_path(words, &of.name, &panel.uses, text).is_none() {
                return Err(Problem::validation(
                    at(&format!("/sort/{i}")),
                    format!("no field {text}"),
                ));
            }
        }
        if let Some(colour) = &panel.colour {
            check(&colour.value, Usage::Column, at("/colour/value"))?;
        }
        Ok(())
    }

    async fn own_screens(
        &self,
        conn: &mut Conn,
        person: SubjectId,
        name: Option<&str>,
    ) -> Result<Vec<ScreenRow>> {
        sqlx::query_as(OWN)
            .bind(person.uuid())
            .bind(name)
            .fetch_all(conn)
            .await
            .db()
    }

    async fn team_screens(
        &self,
        conn: &mut Conn,
        person: SubjectId,
        name: Option<&str>,
    ) -> Result<Vec<ScreenRow>> {
        sqlx::query_as(TEAM_DEFAULTS)
            .bind(person.uuid())
            .bind(name)
            .fetch_all(conn)
            .await
            .db()
    }

    /// `screens.list`: own screens and the team defaults of the teams of
    /// the person.
    pub async fn screens_list(&self, actor: &Actor) -> Result<Vec<Screen>> {
        let person = Self::owner_person(actor)?;
        let mut conn = self.pool.acquire().await.db()?;
        let mut rows = self.own_screens(&mut conn, person, None).await?;
        rows.extend(self.team_screens(&mut conn, person, None).await?);
        rows.iter().map(ScreenRow::to_screen).collect()
    }

    /// `screens.get`: the own screen of the name, else a team default.
    pub async fn screen_get(&self, actor: &Actor, name: &str) -> Result<Screen> {
        let person = Self::owner_person(actor)?;
        let mut conn = self.pool.acquire().await.db()?;
        let own = self.own_screens(&mut conn, person, Some(name)).await?;
        let row = match own.into_iter().next() {
            Some(row) => row,
            None => self
                .team_screens(&mut conn, person, Some(name))
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| Problem::not_found(format!("no screen {name}")))?,
        };
        row.to_screen()
    }

    /// `screens.put`: creates or changes the own screen of a name. Without
    /// an own screen and with a team default of the name, the put makes a
    /// personal copy of the default.
    pub async fn screen_put(
        &self,
        actor: &Actor,
        name: &str,
        decl: &ScreenDecl,
        if_match: Option<&str>,
    ) -> Result<Screen> {
        if decl.screen != name || !is_short_name(name) {
            return Err(Problem::validation(
                "/screen",
                "the screen name is a short name and equals the name of the path",
            ));
        }
        let person = Self::owner_person(actor)?;
        let mut tx = self.pool.begin().await.db()?;
        let conn: &mut Conn = &mut tx;
        self.check_screen(conn, actor, decl).await?;
        let mut body = serde_json::to_value(decl).map_err(Problem::internal)?;
        body["reach"] = Value::String("me".into());
        let own: Option<(Uuid, i32)> = sqlx::query_as(
            "SELECT id, revision FROM screen WHERE owner = $1 AND name = $2 FOR UPDATE",
        )
        .bind(person.uuid())
        .bind(name)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        let id = match own {
            Some((id, revision)) => {
                check_if_match(if_match, Some(revision as u32))?;
                sqlx::query("UPDATE screen SET body = $2, revision = revision + 1 WHERE id = $1")
                    .bind(id)
                    .bind(&body)
                    .execute(&mut *conn)
                    .await
                    .db()?;
                id
            }
            None => {
                let default = self
                    .team_screens(conn, person, Some(name))
                    .await?
                    .into_iter()
                    .next();
                check_if_match(if_match, default.as_ref().map(|d| d.revision as u32))?;
                let id = ScreenId(self.ids.ulid()).uuid();
                sqlx::query(
                    "INSERT INTO screen (id, owner, owner_kind, name, body, revision, \
                     copied_from, copied_revision) VALUES ($1, $2, 'person', $3, $4, 1, $5, $6)",
                )
                .bind(id)
                .bind(person.uuid())
                .bind(name)
                .bind(&body)
                .bind(default.as_ref().map(|d| d.id))
                .bind(default.as_ref().map(|d| d.revision))
                .execute(&mut *conn)
                .await
                .db()?;
                id
            }
        };
        let row: ScreenRow = sqlx::query_as(BY_ID)
            .bind(id)
            .fetch_one(&mut *conn)
            .await
            .db()?;
        let screen = row.to_screen()?;
        before_commit(&mut tx, &screen).await?;
        tx.commit().await.db()?;
        Ok(screen)
    }

    /// `screens.delete`: deletes the own screen. For a copy this is the
    /// reset to the team default.
    pub async fn screen_delete(&self, actor: &Actor, name: &str) -> Result<()> {
        let person = Self::owner_person(actor)?;
        let mut conn = self.pool.acquire().await.db()?;
        let done = sqlx::query(
            "DELETE FROM screen WHERE owner = $1 AND owner_kind = 'person' AND name = $2",
        )
        .bind(person.uuid())
        .bind(name)
        .execute(&mut *conn)
        .await
        .db()?;
        if done.rows_affected() == 0 {
            return Err(Problem::not_found(format!("no screen {name}")));
        }
        Ok(())
    }

    /// `screens.share`: copies the own screen as the default of a team of
    /// the person.
    pub async fn screen_share(&self, actor: &Actor, name: &str, team: &str) -> Result<Screen> {
        let person = Self::owner_person(actor)?;
        let mut tx = self.pool.begin().await.db()?;
        let conn: &mut Conn = &mut tx;
        let team_row = landscape::team_by_handle(conn, team)
            .await
            .db()?
            .ok_or_else(|| Problem::validation("/team", format!("no team {team}")))?;
        let member: Option<bool> =
            sqlx::query_scalar("SELECT true FROM subject_team WHERE subject = $1 AND team = $2")
                .bind(person.uuid())
                .bind(team_row.id)
                .fetch_optional(&mut *conn)
                .await
                .db()?;
        if member.is_none() {
            return Err(Problem::new(Code::PermissionDenied)
                .detail(format!("only a member of {team} shares to it")));
        }
        let own = self
            .own_screens(conn, person, Some(name))
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Problem::not_found(format!("no screen {name}")))?;
        let mut body = own.body.clone();
        body["reach"] = Value::String("team".into());
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO screen (id, owner, owner_kind, name, body, revision) \
             VALUES ($1, $2, 'team', $3, $4, 1) ON CONFLICT (owner, name) \
             DO UPDATE SET body = EXCLUDED.body, revision = screen.revision + 1 RETURNING id",
        )
        .bind(ScreenId(self.ids.ulid()).uuid())
        .bind(team_row.id)
        .bind(name)
        .bind(&body)
        .fetch_one(&mut *conn)
        .await
        .db()?;
        let row: ScreenRow = sqlx::query_as(BY_ID)
            .bind(id)
            .fetch_one(&mut *conn)
            .await
            .db()?;
        let screen = row.to_screen()?;
        before_commit(&mut tx, &screen).await?;
        tx.commit().await.db()?;
        Ok(screen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn style(value: Value) -> BTreeMap<String, BTreeMap<String, Value>> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn styles_use_tokens_and_the_allow_list() {
        let ok = style(json!({"rack.frame": {"colour": "warning", "font-weight": 600}}));
        assert!(check_style("/style", &ok).is_ok());
        for bad in [
            json!({"rack.frame": {"colour": "#ff0000"}}),
            json!({"rack.frame": {"position": "fixed"}}),
            json!({"rack.frame": {"order": "url(x)"}}),
            json!({"div > p": {"gap": 2}}),
        ] {
            assert!(check_style("/style", &style(bad.clone())).is_err(), "{bad}");
        }
    }

    #[test]
    fn selections_name_a_panel() {
        assert_eq!(selection_of("selection(hosts)"), Some("hosts"));
        assert_eq!(selection_of("cfg:config/host@1"), None);
    }
}
