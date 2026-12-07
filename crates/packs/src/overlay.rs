//! Reads and writes that both packs share: the scope of a transaction,
//! record values as a branch sees them, and the access to single fields.
//!
//! Pack tables follow the overlay model: main rows have `on_main = true`;
//! branch rows hold only changes and name the main row by its key. A branch
//! sees its own rows, and the main rows that no branch row of the same key
//! hides. See `design/primitives#packs`.

use bembel_core::id::{FieldPath, ThingId};
use bembel_core::{Problem, Result, Values};
use bembel_engine::WriteCx;
use bembel_engine::pack::RecordState;
use bembel_store::state::{self, RecordRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use uuid::Uuid;

/// What a pack read needs to know of the transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub space: i16,
    pub branch: Uuid,
    pub main: Uuid,
    /// The change set of the branch. Its holds are holds of the branch.
    pub change_set: Option<Uuid>,
}

impl Scope {
    pub fn of(cx: &WriteCx<'_>) -> Self {
        Self {
            space: cx.space.id,
            branch: cx.branch.id,
            main: cx.main,
            change_set: cx.branch.change_set,
        }
    }

    pub fn on_main(&self) -> bool {
        self.branch == self.main
    }
}

/// True when the transaction is a join: it writes main and runs no
/// command. A join writes results that the branch checked; the pack then
/// leaves out the checks that depend on the order of the writes.
pub fn is_join(cx: &WriteCx<'_>) -> bool {
    cx.on_main() && cx.command.is_none()
}

/// A field path of a pack word. The names are fixed in code.
pub fn path(text: &str) -> FieldPath {
    text.parse()
        .unwrap_or_else(|_| unreachable!("bad field path {text}"))
}

pub fn get<'a>(values: &'a Values, field: &str) -> Option<&'a Value> {
    values.get(&path(field))
}

pub fn get_str<'a>(values: &'a Values, field: &str) -> Option<&'a str> {
    get(values, field).and_then(Value::as_str)
}

pub fn get_i64(values: &Values, field: &str) -> Option<i64> {
    get(values, field).and_then(Value::as_i64)
}

pub fn get_bool(values: &Values, field: &str) -> Option<bool> {
    get(values, field).and_then(Value::as_bool)
}

/// The strings of a `set` value.
pub fn get_set(values: &Values, field: &str) -> Vec<String> {
    get(values, field)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The thing of a `ref` value.
pub fn get_ref(values: &Values, field: &str) -> Option<ThingId> {
    get_str(values, field).and_then(|text| text.parse().ok())
}

/// A quantity value in a unit, for example a power in W.
pub fn get_quantity(values: &Values, field: &str, unit: &str) -> Option<f64> {
    let object = get(values, field)?.as_object()?;
    let value: f64 = object.get("value")?.as_str()?.parse().ok()?;
    let from = object.get("unit")?.as_str()?;
    bembel_core::units::convert(value, from, unit)
}

/// The values of a record state, or `None` when the record goes away.
pub fn values_of(state: Option<&RecordState>) -> Option<&Values> {
    state.map(|s| &s.values)
}

fn parse_values(row: &RecordRow) -> Result<Values> {
    serde_json::from_value(row.vals.clone())
        .map_err(|_| Problem::internal(format!("record {}: bad values", row.thing)))
}

/// A record as a branch sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub thing: Uuid,
    pub values: Values,
    pub state: Option<String>,
}

/// The record of a thing as the branch sees it, or `None` when the branch
/// sees no record.
pub async fn record(conn: &mut Conn, scope: &Scope, thing: Uuid) -> Result<Option<Seen>> {
    let row = state::record_on_branch(conn, scope.space, scope.branch, scope.main, thing)
        .await
        .db()?;
    match row {
        Some(row) if !row.deleted => Ok(Some(Seen {
            thing,
            values: parse_values(&row)?,
            state: row.lc_state.clone(),
        })),
        _ => Ok(None),
    }
}

/// The records that the branch sees whose values contain `probe`, for
/// example `{"physical/device.rack": "<id>"}`.
pub async fn records_with(conn: &mut Conn, scope: &Scope, probe: &Value) -> Result<Vec<Seen>> {
    let rows: Vec<(Uuid, Value, Option<String>)> = sqlx::query_as(
        "SELECT r.thing, r.vals, r.lc_state FROM record r \
         WHERE r.space = $1 AND NOT r.deleted AND r.vals @> $4 \
         AND (r.branch = $2 OR (r.branch = $3 AND NOT EXISTS ( \
           SELECT 1 FROM record o WHERE o.space = $1 AND o.branch = $2 AND o.thing = r.thing))) \
         ORDER BY r.thing",
    )
    .bind(scope.space)
    .bind(scope.branch)
    .bind(scope.main)
    .bind(probe)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|(thing, vals, state)| {
            let values = serde_json::from_value(vals)
                .map_err(|_| Problem::internal(format!("record {thing}: bad values")))?;
            Ok(Seen {
                thing,
                values,
                state,
            })
        })
        .collect()
}

/// The records of a kind that the branch sees, in thing order.
pub async fn records_of_kind(conn: &mut Conn, scope: &Scope, kind: &str) -> Result<Vec<Seen>> {
    let rows: Vec<(Uuid, Value, Option<String>)> = sqlx::query_as(
        "SELECT r.thing, r.vals, r.lc_state FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND NOT r.deleted AND t.kind = $4 \
         AND (r.branch = $2 OR (r.branch = $3 AND NOT EXISTS ( \
           SELECT 1 FROM record o WHERE o.space = $1 AND o.branch = $2 AND o.thing = r.thing))) \
         ORDER BY r.thing",
    )
    .bind(scope.space)
    .bind(scope.branch)
    .bind(scope.main)
    .bind(kind)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|(thing, vals, state)| {
            let values = serde_json::from_value(vals)
                .map_err(|_| Problem::internal(format!("record {thing}: bad values")))?;
            Ok(Seen {
                thing,
                values,
                state,
            })
        })
        .collect()
}

/// The values of things as the branch saw them at `seq`, from the
/// history: the row of the branch, else the row of main. A thing without
/// a live record at `seq` has none.
pub async fn values_at(
    conn: &mut Conn,
    scope: &Scope,
    things: &[Uuid],
    seq: i64,
) -> Result<Vec<(Uuid, Values)>> {
    if things.is_empty() || seq < 1 {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, Value, bool)> = sqlx::query_as(
        "SELECT DISTINCT ON (thing) thing, vals, deleted FROM record_history \
         WHERE space = $1 AND branch IN ($2, $3) AND thing = ANY($4) AND seqs @> $5::bigint \
         ORDER BY thing, (branch = $2) DESC",
    )
    .bind(scope.space)
    .bind(scope.branch)
    .bind(scope.main)
    .bind(things)
    .bind(seq)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .filter(|(_, _, deleted)| !deleted)
        .map(|(thing, vals, _)| {
            let values = serde_json::from_value(vals)
                .map_err(|_| Problem::internal(format!("record {thing}: bad values")))?;
            Ok((thing, values))
        })
        .collect()
}

/// The seq before the first event of the transaction: the state before
/// its changes. `None` before the first event.
pub fn seq_before(cx: &WriteCx<'_>) -> Option<i64> {
    cx.events.first().map(|e| e.seq - 1)
}

/// The kinds of things, by thing.
pub async fn kinds(conn: &mut Conn, things: &[Uuid]) -> Result<Vec<(Uuid, String)>> {
    sqlx::query_as("SELECT ulid, kind FROM thing WHERE ulid = ANY($1) ORDER BY ulid")
        .bind(things)
        .fetch_all(conn)
        .await
        .db()
}

/// Changes the values of a record that the transaction just wrote, at the
/// same `seq`. A pack uses it for the values that it sets itself, for
/// example `kea-id`. The history keeps one row for the `seq`.
pub async fn rewrite(
    cx: &mut WriteCx<'_>,
    thing: Uuid,
    change: impl FnOnce(&mut Values),
) -> Result<()> {
    let Some(mut row) = state::record(cx.conn, cx.space.id, cx.branch.id, thing)
        .await
        .db()?
    else {
        return Err(Problem::internal(format!("record {thing} is not written")));
    };
    let mut values = parse_values(&row)?;
    let old = values.clone();
    change(&mut values);
    if values == old {
        return Ok(());
    }
    row.vals = serde_json::to_value(&values).map_err(Problem::internal)?;
    state::put_record(cx.conn, &row).await.db()?;
    Ok(())
}

/// A problem with a JSON pointer to a field of the record.
pub fn invalid(field: &str, message: impl Into<String>) -> Problem {
    Problem::validation(
        format!(
            "/set/{}",
            bembel_core::value::escape_pointer(&path(field).to_string())
        ),
        message,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn field_access() {
        let values: Values = serde_json::from_value(json!({
            "physical/device.power": {"value": "1.5", "unit": "kW"},
            "physical/device.name": "gpu-017",
            "network/zone.views": ["internal", "external"],
        }))
        .unwrap();
        assert_eq!(
            get_quantity(&values, "physical/device.power", "W"),
            Some(1500.0)
        );
        assert_eq!(get_str(&values, "physical/device.name"), Some("gpu-017"));
        assert_eq!(
            get_set(&values, "network/zone.views"),
            ["internal", "external"]
        );
        assert!(get_ref(&values, "physical/device.name").is_none());
        let problem = invalid("physical/device.position", "outside the rack");
        assert_eq!(
            problem.extra["errors"][0]["pointer"],
            "/set/physical~1device.position"
        );
    }
}
