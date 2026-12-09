//! Teams and spaces: the rows that every other part needs first.
//! See `design/data-model#landscape-and-spaces`.

use bembel_core::id::SpaceName;
use bembel_core::space::{Space, SpaceKind, SpaceSettings};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::pool::Conn;

/// A row of `team`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct TeamRow {
    pub id: Uuid,
    pub handle: String,
    pub oidc_group: String,
    pub title: String,
}

/// Creates a team and its subject of kind `team`, with the same id. Each
/// person whose last groups claim holds the OIDC group of the team joins it
/// at once. The caller tells the replicas that access changed.
pub async fn create_team(conn: &mut Conn, team: &TeamRow) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO subject (id, kind, handle) VALUES ($1, 'team', $2)")
        .bind(team.id)
        .bind(&team.handle)
        .execute(&mut *conn)
        .await?;
    sqlx::query("INSERT INTO team (id, handle, oidc_group, title) VALUES ($1, $2, $3, $4)")
        .bind(team.id)
        .bind(&team.handle)
        .bind(&team.oidc_group)
        .bind(&team.title)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO subject_team (subject, team) \
         SELECT id, $1 FROM subject \
         WHERE kind = 'person' AND NOT disabled AND $2 = ANY (oidc_groups)",
    )
    .bind(team.id)
    .bind(&team.oidc_group)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub async fn team_by_handle(conn: &mut Conn, handle: &str) -> Result<Option<TeamRow>, sqlx::Error> {
    sqlx::query_as("SELECT id, handle, oidc_group, title FROM team WHERE handle = $1")
        .bind(handle)
        .fetch_optional(conn)
        .await
}

/// A row of `space`, with the handle of its owner team.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SpaceRow {
    pub id: i16,
    pub name: String,
    pub title: String,
    pub kind: String,
    pub owner_team: Uuid,
    pub owner_handle: String,
    pub packs: Vec<String>,
    pub settings: Value,
    pub last_seq: i64,
    pub words_version: i64,
}

impl SpaceRow {
    /// The contract form. Stored names and settings are valid; a bad row is
    /// a fault.
    pub fn to_space(&self) -> Result<Space, String> {
        Ok(Space {
            name: self.name.parse::<SpaceName>().map_err(|e| e.to_string())?,
            title: self.title.clone(),
            kind: self.kind.parse::<SpaceKind>().map_err(|e| e.to_string())?,
            owner_team: self.owner_handle.clone(),
            packs: self.packs.clone(),
            settings: serde_json::from_value::<SpaceSettings>(self.settings.clone())
                .map_err(|e| e.to_string())?,
            words_version: self.words_version,
            last_seq: self.last_seq,
        })
    }
}

/// The select of a [`SpaceRow`], with a tail.
macro_rules! select_space {
    ($tail:literal) => {
        concat!(
            "SELECT s.id, s.name, s.title, s.kind, s.owner_team, t.handle AS owner_handle, ",
            "s.packs, s.settings, s.last_seq, s.words_version ",
            "FROM space s JOIN team t ON t.id = s.owner_team ",
            $tail
        )
    };
}

pub async fn space_by_name(conn: &mut Conn, name: &str) -> Result<Option<SpaceRow>, sqlx::Error> {
    sqlx::query_as(select_space!("WHERE s.name = $1"))
        .bind(name)
        .fetch_optional(conn)
        .await
}

pub async fn space_by_id(conn: &mut Conn, id: i16) -> Result<Option<SpaceRow>, sqlx::Error> {
    sqlx::query_as(select_space!("WHERE s.id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// All spaces, in name order.
pub async fn spaces(conn: &mut Conn) -> Result<Vec<SpaceRow>, sqlx::Error> {
    sqlx::query_as(select_space!("ORDER BY s.name"))
        .fetch_all(conn)
        .await
}

/// The input of [`create_space`].
#[derive(Debug, Clone)]
pub struct NewSpace<'a> {
    pub name: &'a SpaceName,
    pub title: &'a str,
    pub kind: SpaceKind,
    pub owner_team: Uuid,
    pub packs: &'a [String],
    pub settings: &'a SpaceSettings,
    /// The id of the main branch. The server makes it.
    pub main_branch: Uuid,
}

/// Creates a space with its event partition and its main branch.
pub async fn create_space(conn: &mut Conn, new: &NewSpace<'_>) -> Result<i16, sqlx::Error> {
    let settings = serde_json::to_value(new.settings).unwrap_or_default();
    let id: i16 = sqlx::query_scalar(
        "INSERT INTO space (name, title, kind, owner_team, packs, settings) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(new.name.as_str())
    .bind(new.title)
    .bind(new.kind.as_str())
    .bind(new.owner_team)
    .bind(new.packs)
    .bind(settings)
    .fetch_one(&mut *conn)
    .await?;
    crate::partitions::event_partition(conn, id).await?;
    sqlx::query(
        "INSERT INTO branch (id, space, name, is_main, state, opened_seq) \
         VALUES ($1, $2, 'main', true, 'open', 0)",
    )
    .bind(new.main_branch)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    Ok(id)
}
