//! The audit log. See `design/access#audit-log`.
//!
//! - `audit`: each command batch, join, review, grant, token, agent,
//!   setting and export build.
//! - `audit_access`: logins, logouts, denied calls of authenticated
//!   subjects and `audit.list` calls.
//!
//! A `401` answer counts in a metric, not in a table. Reads of records,
//! words or screens give no row.

use std::sync::Arc;

use async_trait::async_trait;
use bembel_contract::{Access, From};
use bembel_core::SpaceName;
use bembel_core::dto::access::AuditTable;
use bembel_engine::Engine;
use bembel_store::Conn;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::security::{AuditEntry, AuditLog};
use crate::state::AppState;

/// The audit log of the binary.
pub fn log(_engine: &Engine) -> Arc<dyn AuditLog> {
    Arc::new(DbAudit)
}

/// Writes the rows to the two audit tables.
#[derive(Debug, Default, Clone, Copy)]
pub struct DbAudit;

/// The operations whose calls go to the table `audit`.
pub fn is_audited(operation: &str) -> bool {
    let (group, verb) = operation.split_once('.').unwrap_or((operation, ""));
    match group {
        "commands" | "grants" | "tokens" | "agents" | "teams" | "services" | "subjects" => {
            !matches!(verb, "list" | "get")
        }
        "branches" => matches!(verb, "join" | "approve" | "reject" | "request-review"),
        "spaces" => matches!(verb, "create" | "update"),
        "exports" => matches!(verb, "build" | "put" | "delete" | "pin" | "unpin"),
        "webhooks" => !matches!(verb, "list" | "deliveries"),
        _ => false,
    }
}

/// One row of an audit table.
#[derive(Debug, Clone)]
pub struct Row<'a> {
    pub table: AuditTable,
    pub actor: Uuid,
    pub acts_for: Option<Uuid>,
    pub origin: &'a str,
    pub operation: &'a str,
    pub space: Option<i16>,
    pub target: Option<String>,
    /// `ok`, `denied` or `failed`.
    pub outcome: &'a str,
    pub call_id: &'a str,
    pub detail: Value,
}

macro_rules! insert_sql {
    ($table:literal) => {
        concat!(
            "INSERT INTO ",
            $table,
            " (actor, acts_for, origin, operation, space, target, outcome, call_id, detail) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"
        )
    };
}

async fn insert_once(conn: &mut Conn, row: &Row<'_>) -> Result<(), sqlx::Error> {
    let sql = match row.table {
        AuditTable::Audit => insert_sql!("audit"),
        AuditTable::Access => insert_sql!("audit_access"),
    };
    sqlx::query(sql)
        .bind(row.actor)
        .bind(row.acts_for)
        .bind(row.origin)
        .bind(row.operation)
        .bind(row.space)
        .bind(&row.target)
        .bind(row.outcome)
        .bind(row.call_id)
        .bind(&row.detail)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Writes one row. A missing monthly partition is made and the insert runs
/// again.
pub async fn insert(conn: &mut Conn, row: &Row<'_>) -> Result<(), sqlx::Error> {
    match insert_once(conn, row).await {
        // check_violation: no partition holds the row.
        Err(error)
            if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("23514") =>
        {
            bembel_store::partitions::ensure(conn).await?;
            insert_once(conn, row).await
        }
        other => other,
    }
}

/// Writes one row in an open transaction. A failed statement ends a
/// transaction, so the partitions come first.
pub async fn insert_tx(conn: &mut Conn, row: &Row<'_>) -> Result<(), sqlx::Error> {
    bembel_store::partitions::ensure(conn).await?;
    insert_once(conn, row).await
}

/// Writes a row and logs a failure. A write error never fails the call.
pub async fn write(state: &AppState, row: &Row<'_>) {
    let result = async {
        let mut conn = state.pool().acquire().await?;
        insert(&mut conn, row).await
    }
    .await;
    if let Err(error) = result {
        tracing::error!(%error, operation = row.operation, "an audit row is lost");
    }
}

/// A row of `audit_access` from the login paths.
#[derive(Debug, Clone)]
pub struct AccessRow<'a> {
    pub actor: Uuid,
    pub origin: &'a str,
    /// `auth.login` or `auth.logout`.
    pub operation: &'a str,
    pub outcome: &'a str,
    pub detail: Value,
}

/// Writes a login or logout row with a new call id.
pub async fn access_row(state: &AppState, row: &AccessRow<'_>) {
    let call_id = bembel_core::CallId::from(state.engine.ids.ulid()).to_string();
    write(
        state,
        &Row {
            table: AuditTable::Access,
            actor: row.actor,
            acts_for: None,
            origin: row.origin,
            operation: row.operation,
            space: None,
            target: None,
            outcome: row.outcome,
            call_id: &call_id,
            detail: row.detail.clone(),
        },
    )
    .await;
}

/// The space that the body of a call names: the member that the access
/// rule of the operation reads, a list of exactly one space, the name of a
/// new space, or else the member `space`.
fn body_space<'a>(operation: &str, access: Option<&Access>, body: &'a Value) -> Option<&'a str> {
    fn by_rule<'a>(access: &Access, body: &'a Value) -> Option<&'a str> {
        match access {
            Access::Space(_, From::Body(pointer)) => body.pointer(pointer)?.as_str(),
            Access::EachSpace(_, pointer) => match body.pointer(pointer)?.as_array()?.as_slice() {
                [one] => one.as_str(),
                _ => None,
            },
            Access::AnyOf(rules) => rules.iter().find_map(|rule| by_rule(rule, body)),
            _ => None,
        }
    }
    if operation == "spaces.create" {
        return body.get("name")?.as_str();
    }
    access
        .and_then(|access| by_rule(access, body))
        .or_else(|| body.get("space")?.as_str())
}

/// The value of one query parameter.
fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    serde_urlencoded::from_str::<Vec<(String, String)>>(query.unwrap_or_default())
        .ok()?
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v)
}

#[async_trait]
impl AuditLog for DbAudit {
    async fn record(&self, state: &AppState, entry: &AuditEntry<'_>) {
        let Some(actor) = entry.actor else {
            return;
        };
        let ok = (200..300).contains(&entry.status);
        let (table, outcome) = if entry.status == 403 {
            (AuditTable::Access, "denied")
        } else if entry.operation == "audit.list" && ok {
            (AuditTable::Access, "ok")
        } else if entry.operation == "subjects.forget" && ok {
            // The handler writes the row with the reason, in its transaction.
            return;
        } else if is_audited(entry.operation) && entry.status != 401 {
            (AuditTable::Audit, if ok { "ok" } else { "failed" })
        } else {
            return;
        };
        let mut detail = json!({"status": entry.status});
        if let Some(problem) = entry.problem {
            detail["code"] = json!(problem.code);
        }
        if entry.operation == "audit.list"
            && let Some(reason) = query_param(entry.call.query, "reason")
        {
            detail["reason"] = json!(reason);
        }
        let space_name = entry
            .call
            .path_param("space")
            .or(entry.object_space.map(SpaceName::as_str))
            .or_else(|| {
                let access = state.registry.get(entry.operation).map(|o| &o.access);
                body_space(entry.operation, access, entry.call.body?)
            });
        let target: Vec<&str> = entry
            .call
            .path
            .iter()
            .filter(|(name, _)| name != "space")
            .map(|(_, value)| value.as_str())
            .collect();
        let origin = actor.origin.to_string();
        let mut row = Row {
            table,
            actor: actor.subject.uuid(),
            acts_for: actor.acts_for.map(|s| s.uuid()),
            origin: &origin,
            operation: entry.operation,
            space: None,
            target: (!target.is_empty()).then(|| target.join("/")),
            outcome,
            call_id: entry.call_id,
            detail,
        };
        let result = async {
            let mut conn = state.pool().acquire().await?;
            if let Some(name) = space_name {
                row.space = sqlx::query_scalar("SELECT id FROM space WHERE name = $1")
                    .bind(name)
                    .fetch_optional(&mut *conn)
                    .await?;
            }
            insert(&mut conn, &row).await
        }
        .await;
        if let Err(error) = result {
            tracing::error!(%error, operation = entry.operation, "an audit row is lost");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audited_operations() {
        for name in [
            "commands.submit",
            "branches.join",
            "branches.approve",
            "grants.create",
            "grants.delete",
            "tokens.create",
            "agents.disable",
            "spaces.update",
            "exports.build",
        ] {
            assert!(is_audited(name), "{name}");
        }
        for name in [
            "records.get",
            "grants.list",
            "tokens.list",
            "branches.diff",
            "screens.put",
            "audit.list",
        ] {
            assert!(!is_audited(name), "{name}");
        }
        assert_eq!(
            query_param(Some("a=1&reason=x%20y"), "reason").as_deref(),
            Some("x y")
        );
    }

    #[test]
    fn the_body_names_the_space() {
        let registry = bembel_contract::Registry::standard();
        let space = |operation: &str, body: Value| {
            let access = registry.get(operation).map(|o| &o.access);
            body_space(operation, access, &body).map(str::to_owned)
        };
        let grant = json!({"subject": "x", "role": "viewer", "space": "net"});
        assert_eq!(space("grants.create", grant).as_deref(), Some("net"));
        let token = json!({"kind": "service", "name": "x", "spaces": ["cfg"]});
        assert_eq!(space("tokens.create", token).as_deref(), Some("cfg"));
        let two = json!({"kind": "service", "name": "x", "spaces": ["cfg", "net"]});
        assert_eq!(space("tokens.create", two), None);
        let new = json!({"name": "lab", "owner": "infra"});
        assert_eq!(space("spaces.create", new).as_deref(), Some("lab"));
        assert_eq!(space("teams.create", json!({"name": "infra"})), None);
    }
}
