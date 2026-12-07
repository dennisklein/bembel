//! The CEL functions of the Physical pack and their snapshot data: the
//! taken units of each rack. See `reference/cel#physical-pack`.

use std::collections::HashMap;
use std::sync::Arc;

use bembel_core::id::{Ulid, from_uuid, to_uuid};
use bembel_core::{Result, ThingId};
use bembel_engine::pack::SnapshotScope;
use bembel_rules::{FunctionDef, Snapshot, Value};
use bembel_store::state;
use bembel_store::{Conn, DbResultExt};
use uuid::Uuid;

use super::FACES;
use crate::int_pool;
use crate::overlay::{self, Scope, get_i64};
use crate::spans::{self, Interval};

/// The name of the snapshot data of the pack.
pub const DATA: &str = "physical";

/// The units of one rack as one run sees them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rack {
    pub height: i64,
    /// Taken spans by face. Holds of other branches and change sets count.
    pub taken: HashMap<String, Vec<Interval>>,
}

impl Rack {
    fn free(&self, face: &str) -> Vec<Interval> {
        let taken = self.taken.get(face).cloned().unwrap_or_default();
        spans::free(&[(1, self.height.max(0) as u128)], &taken)
    }
}

/// The snapshot data of the pack: the racks of the run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Racks(pub HashMap<Ulid, Rack>);

fn rack<'a>(
    args: &[Value],
    snapshot: &'a Snapshot,
    name: &str,
) -> Result<(&'a Rack, String), String> {
    let thing = match args.first() {
        Some(Value::Record(record)) => record.id.ulid,
        Some(Value::String(text)) => {
            text.parse::<ThingId>()
                .map_err(|_| format!("{name}: {text:?} is not a thing id"))?
                .ulid
        }
        _ => return Err(format!("{name}: argument 1 is not a rack")),
    };
    let face = match args.get(1) {
        Some(Value::String(face)) if FACES.contains(&face.as_str()) => face.clone(),
        _ => return Err(format!("{name}: argument 2 is 'front' or 'rear'")),
    };
    let racks = snapshot
        .pack_data::<Racks>(DATA)
        .ok_or_else(|| format!("{name}: the snapshot holds no rack units"))?;
    let rack = racks
        .0
        .get(&thing)
        .ok_or_else(|| format!("{name}: the rack {thing} is not in the snapshot"))?;
    Ok((rack, face))
}

fn free_units(args: &[Value], snapshot: &Snapshot) -> Result<Value, String> {
    let (rack, face) = rack(args, snapshot, "freeUnits")?;
    Ok(Value::Int(spans::count(&rack.free(&face)) as i64))
}

fn largest_free_block(args: &[Value], snapshot: &Snapshot) -> Result<Value, String> {
    let (rack, face) = rack(args, snapshot, "largestFreeBlock")?;
    Ok(Value::Int(spans::largest(&rack.free(&face)) as i64))
}

/// The functions, for the allow list of the checker.
pub fn all() -> Vec<FunctionDef> {
    vec![
        FunctionDef::new("freeUnits", (2, 2), 1, free_units),
        FunctionDef::new("largestFreeBlock", (2, 2), 1, largest_free_block),
    ]
}

/// Loads the racks among the things of a run into the snapshot. A second
/// call adds to the data of the first.
pub async fn load(
    conn: &mut Conn,
    scope: &SnapshotScope<'_>,
    snapshot: &mut Snapshot,
) -> Result<()> {
    let things: Vec<Uuid> = scope.things.iter().copied().map(to_uuid).collect();
    let racks: Vec<Uuid> = overlay::kinds(conn, &things)
        .await?
        .into_iter()
        .filter(|(_, kind)| kind == "physical/rack")
        .map(|(thing, _)| thing)
        .collect();
    if racks.is_empty() {
        return Ok(());
    }
    let change_set = state::branch(conn, scope.branch)
        .await
        .db()?
        .and_then(|b| b.change_set);
    let sc = Scope {
        space: scope.space,
        branch: scope.branch,
        main: scope.main,
        change_set,
    };
    let mut data = snapshot
        .pack_data::<Racks>(DATA)
        .cloned()
        .unwrap_or_default();
    for &thing in &racks {
        let height = overlay::record(conn, &sc, thing)
            .await?
            .and_then(|r| get_i64(&r.values, "physical/rack.height"))
            .unwrap_or(0);
        data.0.insert(
            from_uuid(thing),
            Rack {
                height,
                taken: HashMap::new(),
            },
        );
    }
    for span in int_pool::taken_of(conn, &sc, &racks).await? {
        if !FACES.contains(&span.name.as_str()) {
            continue;
        }
        if let Some(rack) = data.0.get_mut(&from_uuid(span.pool)) {
            rack.taken
                .entry(span.name.clone())
                .or_default()
                .push((span.lo as u128, span.hi as u128));
        }
    }
    snapshot.set_pack_data(DATA, data);
    Ok(())
}

/// A record of the snapshot for tests and for callers that build one by
/// hand.
pub fn rack_value(record: Arc<bembel_core::record::Record>) -> Value {
    Value::Record(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::record::Record;

    fn snapshot(id: &ThingId) -> Snapshot {
        let mut taken = HashMap::new();
        taken.insert("front".to_owned(), vec![(1, 4), (10, 12), (40, 42)]);
        taken.insert("rear".to_owned(), vec![(1, 4)]);
        let mut snapshot = Snapshot::new();
        snapshot.set_pack_data(
            DATA,
            Racks(HashMap::from([(id.ulid, Rack { height: 42, taken })])),
        );
        snapshot
    }

    fn call(name: &str, args: &[Value], snapshot: &Snapshot) -> Result<Value, String> {
        let function = all().into_iter().find(|f| f.name == name).unwrap();
        (function.call)(args, snapshot)
    }

    fn id() -> ThingId {
        "dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W".parse().unwrap()
    }

    fn record(id: &ThingId) -> Value {
        rack_value(Arc::new(Record {
            id: id.clone(),
            space: "phy".parse().unwrap(),
            kind: "physical/rack".parse().unwrap(),
            state: None,
            sketch: false,
            seq: 1,
            is_home: true,
            values: Default::default(),
            estimates: Vec::new(),
            observed: Default::default(),
            fields: Default::default(),
            allowed: Vec::new(),
            denied: Vec::new(),
        }))
    }

    #[test]
    fn free_units() {
        let id = id();
        let snapshot = snapshot(&id);
        let front = Value::String("front".into());
        let rear = Value::String("rear".into());
        assert_eq!(
            call("freeUnits", &[record(&id), front.clone()], &snapshot),
            Ok(Value::Int(32))
        );
        assert_eq!(
            call("freeUnits", &[record(&id), rear.clone()], &snapshot),
            Ok(Value::Int(38))
        );
        let text = Value::String(id.to_string());
        assert_eq!(
            call("freeUnits", &[text, rear], &snapshot),
            Ok(Value::Int(38))
        );
        assert!(
            call(
                "freeUnits",
                &[record(&id), Value::String("top".into())],
                &snapshot
            )
            .is_err()
        );
        assert!(call("freeUnits", &[record(&id), front], &Snapshot::new()).is_err());
    }

    #[test]
    fn largest_free_block() {
        let id = id();
        let snapshot = snapshot(&id);
        let front = Value::String("front".into());
        assert_eq!(
            call("largestFreeBlock", &[record(&id), front.clone()], &snapshot),
            Ok(Value::Int(27))
        );
        assert_eq!(
            call(
                "largestFreeBlock",
                &[record(&id), Value::String("rear".into())],
                &snapshot
            ),
            Ok(Value::Int(38))
        );
        let other: ThingId = "dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4X".parse().unwrap();
        assert!(call("largestFreeBlock", &[record(&other), front], &snapshot).is_err());
    }
}
