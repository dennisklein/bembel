//! The check of the `access` rule of a registry entry for one call.
//! See `design/access#evaluation`.
//!
//! | Case | Answer |
//! |---|---|
//! | The actor cannot read the space or the object | `404 not-found` |
//! | The actor can read it but lacks the permission | `403 permission.denied` |
//! | An agent or a service calls a join operation | `403 join.approver-kind` |

use async_trait::async_trait;
use bembel_contract::ops::access::RECORD_BOUND;
use bembel_contract::{Access, From, Operation};
use bembel_core::id::{BranchId, GrantId, TokenId};
use bembel_core::{
    Actor, Code, Permission, Problem, Result, SpaceName, SubjectKind, ThingId, Ulid,
};
use bembel_store::DbResultExt;
use futures::future::BoxFuture;
use serde_json::Value;

use crate::security::{Authorizer, CallInfo};
use crate::state::AppState;

/// True when the access rule of the entry needs `join.approve`.
pub fn needs_join_approve(access: &bembel_contract::Access) -> bool {
    use bembel_contract::Access as A;
    match access {
        A::Space(p, _) | A::EachSpace(p, _) | A::Filter(p) => *p == Permission::JoinApprove,
        A::AnyOf(list) => list.iter().all(needs_join_approve),
        A::Own(_) | A::PerCommand => false,
    }
}

/// The stored object that the access rule of an entry reads its space
/// from, for example `grant`. `None` when no part of the rule names one.
pub fn object_of(access: &Access) -> Option<&'static str> {
    match access {
        Access::Space(_, From::Object(object)) => Some(object),
        Access::AnyOf(list) => list.iter().find_map(object_of),
        _ => None,
    }
}

/// The space of a stored object that a path parameter of the call names.
/// `None`: the object has no space, for example a landscape grant. The
/// audit log reads it before the handler can remove the object.
pub async fn object_space(
    state: &AppState,
    actor: &Actor,
    call: &CallInfo<'_>,
    object: &str,
) -> Result<Option<SpaceName>> {
    let mut check = Check {
        state,
        actor,
        call,
        conn: None,
    };
    check.object_space(object).await
}

/// The authorizer of the binary.
#[derive(Debug, Default, Clone, Copy)]
pub struct Rules;

#[async_trait]
impl Authorizer for Rules {
    async fn authorize(
        &self,
        state: &AppState,
        actor: &Actor,
        operation: &Operation,
        call: &CallInfo<'_>,
    ) -> Result<()> {
        if actor.kind() == SubjectKind::System {
            return Ok(());
        }
        if actor.record.is_some() && !RECORD_BOUND.contains(&operation.name) {
            return Err(Problem::new(Code::PermissionDenied)
                .detail("a record-bound token calls only its own node operations"));
        }
        if needs_join_approve(&operation.access) && actor.kind() != SubjectKind::Person {
            return Err(Problem::new(Code::JoinApproverKind));
        }
        if actor.is_agent() && !operation.agents {
            return Err(Problem::new(Code::PermissionDenied)
                .detail(format!("{} is not open to agents", operation.name)));
        }
        let mut check = Check {
            state,
            actor,
            call,
            conn: None,
        };
        check.rule(&operation.access).await
    }
}

/// One access check, with a connection that it opens on first need.
struct Check<'a> {
    state: &'a AppState,
    actor: &'a Actor,
    call: &'a CallInfo<'a>,
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
}

fn no_space(name: &str) -> Problem {
    Problem::not_found(format!("no space {name}"))
}

/// The rank of a refusal: `403` tells more than `404`.
fn rank(problem: &Problem) -> u8 {
    match problem.status {
        403 => 2,
        404 => 1,
        _ => 0,
    }
}

impl<'a> Check<'a> {
    async fn conn(&mut self) -> Result<&mut bembel_store::Conn> {
        if self.conn.is_none() {
            self.conn = Some(self.state.pool().acquire().await.db()?);
        }
        Ok(self.conn.as_deref_mut().expect("the connection is open"))
    }

    fn rule<'b>(&'b mut self, access: &'b Access) -> BoxFuture<'b, Result<()>> {
        Box::pin(async move {
            match access {
                Access::Space(permission, from) => {
                    let space = self.space_of(from).await?;
                    let result = self.need(space.as_ref(), *permission).await;
                    match (result, from) {
                        // The space of a stored object stays hidden: the
                        // answer is the one of an unknown object.
                        (Err(problem), From::Object(object)) if problem.status == 404 => {
                            Err(Problem::not_found(format!("no {object}")))
                        }
                        (result, _) => result,
                    }
                }
                Access::EachSpace(permission, pointer) => {
                    for space in self.body_spaces(pointer)? {
                        self.need(Some(&space), *permission).await?;
                    }
                    Ok(())
                }
                // The handler drops what the actor may not see, or keeps to
                // the own objects of the actor.
                Access::Filter(_) | Access::Own(_) => Ok(()),
                Access::AnyOf(list) => {
                    let mut refusal: Option<Problem> = None;
                    for access in list.iter() {
                        match self.rule(access).await {
                            Ok(()) => return Ok(()),
                            Err(problem) if problem.status >= 500 => return Err(problem),
                            Err(problem) => {
                                if refusal.as_ref().is_none_or(|r| rank(&problem) > rank(r)) {
                                    refusal = Some(problem);
                                }
                            }
                        }
                    }
                    Err(refusal.unwrap_or_else(|| Problem::new(Code::PermissionDenied)))
                }
                Access::PerCommand => {
                    let space = self.path_space()?;
                    let on_main = self.call.path_param("branch") == Some("main");
                    let permission = if on_main {
                        Permission::MainWrite
                    } else {
                        Permission::BranchWrite
                    };
                    self.need(Some(&space), permission).await?;
                    if has_word_ops(self.call.body) {
                        self.need(Some(&space), Permission::WordWrite).await?;
                    }
                    Ok(())
                }
            }
        })
    }

    /// Passes when the actor has the permission. Else `404` when it cannot
    /// read the space, and `403` when it can.
    async fn need(&mut self, space: Option<&SpaceName>, permission: Permission) -> Result<()> {
        let (state, actor) = (self.state, self.actor);
        let access = state.engine.access.clone();
        let conn = self.conn().await?;
        if access.can(conn, actor, space, permission).await? {
            if permission == Permission::ExportPull
                && let (Some(space), Some(target)) = (space, self.call.path_param("target"))
            {
                let now = state.engine.clock.now();
                let conn = self.conn().await?;
                if !super::pull_target_allowed(conn, actor, space, target, now).await? {
                    return Err(Problem::denied(permission).detail(format!(
                        "the puller grant does not name the target {target}"
                    )));
                }
            }
            return Ok(());
        }
        match space {
            Some(space)
                if !access
                    .can(conn, actor, Some(space), Permission::SpaceRead)
                    .await? =>
            {
                Err(no_space(space.as_str()))
            }
            _ => Err(Problem::denied(permission)),
        }
    }

    fn path_space(&self) -> Result<SpaceName> {
        let text = self
            .call
            .path_param("space")
            .ok_or_else(|| Problem::internal("the access rule needs the path parameter space"))?;
        text.parse().map_err(|_| no_space(text))
    }

    fn parse_space(text: &str) -> Result<SpaceName> {
        text.parse().map_err(|_| no_space(text))
    }

    /// The space of a call. `None` is the landscape.
    async fn space_of(&mut self, from: &From) -> Result<Option<SpaceName>> {
        match from {
            From::Path => self.path_space().map(Some),
            From::Landscape => Ok(None),
            From::Query(name) => {
                let pairs: Vec<(String, String)> =
                    serde_urlencoded::from_str(self.call.query.unwrap_or_default())
                        .map_err(|e| Problem::invalid_request(format!("query: {e}")))?;
                match pairs.iter().find(|(n, _)| n == name) {
                    Some((_, value)) if !value.is_empty() => Self::parse_space(value).map(Some),
                    _ => Ok(None),
                }
            }
            From::Body(pointer) => match self.call.body.and_then(|b| b.pointer(pointer)) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(text)) => Self::parse_space(text).map(Some),
                Some(_) => Err(Problem::validation(*pointer, "a space name is a string")),
            },
            From::Object(object) => self.object_space(object).await,
        }
    }

    /// The space of a stored object that a path parameter names.
    async fn object_space(&mut self, object: &str) -> Result<Option<SpaceName>> {
        let param = |name: &str| {
            self.call
                .path_param(name)
                .map(str::to_owned)
                .ok_or_else(|| Problem::internal(format!("no path parameter {name}")))
        };
        let gone = || Problem::not_found(format!("no {object}"));
        let name: Option<String> = match object {
            "record" => {
                return Ok(self.actor.record.as_ref().map(|r| r.space.clone()));
            }
            "thing" => {
                let text = param("thing")?;
                let ulid = text
                    .parse::<ThingId>()
                    .map(|t| t.ulid)
                    .or_else(|_| Ulid::from_string(&text))
                    .map_err(|_| gone())?;
                let uuid = bembel_core::id::to_uuid(ulid);
                let conn = self.conn().await?;
                let row: Option<String> = sqlx::query_scalar(
                    "SELECT s.name FROM thing t JOIN space s ON s.id = t.home_space \
                     WHERE t.ulid = $1",
                )
                .bind(uuid)
                .fetch_optional(conn)
                .await
                .db()?;
                Some(row.ok_or_else(gone)?)
            }
            "branch" => {
                let id: BranchId = param("branch")?.parse().map_err(|_| gone())?;
                let conn = self.conn().await?;
                let row: Option<String> = sqlx::query_scalar(
                    "SELECT s.name FROM branch b JOIN space s ON s.id = b.space WHERE b.id = $1",
                )
                .bind(id.uuid())
                .fetch_optional(conn)
                .await
                .db()?;
                Some(row.ok_or_else(gone)?)
            }
            "grant" => {
                let id: GrantId = param("grant")?.parse().map_err(|_| gone())?;
                let conn = self.conn().await?;
                let row: Option<(Option<String>,)> = sqlx::query_as(
                    "SELECT s.name FROM grant_row g LEFT JOIN space s ON s.id = g.space \
                     WHERE g.id = $1",
                )
                .bind(id.uuid())
                .fetch_optional(conn)
                .await
                .db()?;
                row.ok_or_else(gone)?.0
            }
            "token" => {
                let id: TokenId = param("token")?.parse().map_err(|_| gone())?;
                let conn = self.conn().await?;
                let row: Option<(Option<String>,)> = sqlx::query_as(
                    "SELECT s.name FROM token t \
                     LEFT JOIN service v ON v.subject = t.subject \
                     LEFT JOIN space s ON s.id = v.space WHERE t.id = $1",
                )
                .bind(id.uuid())
                .fetch_optional(conn)
                .await
                .db()?;
                row.ok_or_else(gone)?.0
            }
            _ => match self.call.path_param("space") {
                Some(_) => return self.path_space().map(Some),
                None => {
                    return Err(Problem::internal(format!(
                        "the access rule names the object {object}, which has no space"
                    )));
                }
            },
        };
        name.map(|n| Self::parse_space(&n)).transpose()
    }

    /// The space names of a body array: names, or objects with `space`.
    fn body_spaces(&self, pointer: &str) -> Result<Vec<SpaceName>> {
        let Some(value) = self.call.body.and_then(|b| b.pointer(pointer)) else {
            return Ok(Vec::new());
        };
        let Value::Array(items) = value else {
            return match value {
                Value::Null => Ok(Vec::new()),
                _ => Err(Problem::validation(pointer, "a list of spaces")),
            };
        };
        items
            .iter()
            .map(|item| match item {
                Value::String(text) => Self::parse_space(text),
                Value::Object(map) => match map.get("space") {
                    Some(Value::String(text)) => Self::parse_space(text),
                    _ => Err(Problem::validation(pointer, "each item names a space")),
                },
                _ => Err(Problem::validation(pointer, "each item names a space")),
            })
            .collect()
    }
}

/// True when a command batch holds a word op: `word.*`, or
/// `conflict.resolve` of a word.
pub fn has_word_ops(body: Option<&Value>) -> bool {
    body.and_then(|b| b["commands"].as_array())
        .is_some_and(|commands| {
            commands.iter().any(|c| {
                let op = c["op"].as_str().unwrap_or_default();
                op.starts_with("word.") || (op == "conflict.resolve" && !c["word"].is_null())
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn word_ops_need_word_write() {
        let batch = json!({"commands": [{"op": "record.create", "kind": "config/host"}]});
        assert!(!has_word_ops(Some(&batch)));
        let batch = json!({"commands": [{"op": "word.put", "declaration": {}}]});
        assert!(has_word_ops(Some(&batch)));
        let batch = json!({"commands": [{"op": "conflict.resolve", "word": "config/host", "take": "ours"}]});
        assert!(has_word_ops(Some(&batch)));
        assert!(!has_word_ops(None));
    }

    #[test]
    fn objects_of_access_rules() {
        let registry = bembel_contract::Registry::standard();
        let object = |name: &str| object_of(&registry.get(name).unwrap().access);
        assert_eq!(object("grants.delete"), Some("grant"));
        assert_eq!(object("tokens.revoke"), Some("token"));
        assert_eq!(object("things.get"), Some("thing"));
        assert_eq!(object("grants.create"), None);
    }

    #[test]
    fn refusal_rank() {
        assert!(rank(&Problem::denied(Permission::SpaceAdmin)) > rank(&no_space("net")));
    }
}
