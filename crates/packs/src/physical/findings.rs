//! The findings of the Physical pack: `physical/rack-power`.
//! See `design/primitives#physical-pack`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::id::{Ulid, to_uuid};
use bembel_core::record::{Finding, Level};
use bembel_core::{Result, ThingId};
use bembel_engine::WriteCx;
use bembel_store::DbResultExt;
use serde_json::json;
use uuid::Uuid;

use crate::overlay::{self, Scope, Seen, get_quantity, get_ref, get_str};

/// The sum of device power in a rack, estimates included, is above the
/// power capacity of the rack. Level `warning`.
pub const RACK_POWER: &str = "physical/rack-power";

/// The power of a device in W: its own value, else the value of its type.
pub fn device_power(device: &Seen, types: &BTreeMap<Uuid, Seen>) -> Option<f64> {
    get_quantity(&device.values, "physical/device.power", "W").or_else(|| {
        let kind = get_ref(&device.values, "physical/device.type")?;
        get_quantity(
            &types.get(&kind.uuid())?.values,
            "physical/device-type.power",
            "W",
        )
    })
}

/// The finding of one rack, or `None` when the rack passes.
pub fn rack_power(
    rack: &Seen,
    devices: &[Seen],
    types: &BTreeMap<Uuid, Seen>,
) -> Option<(f64, f64)> {
    let capacity = get_quantity(&rack.values, "physical/rack.power-capacity", "W")?;
    let sum: f64 = devices
        .iter()
        .filter(|d| d.state.as_deref() != Some("removed"))
        .filter_map(|d| device_power(d, types))
        .sum();
    (sum > capacity).then_some((sum, capacity))
}

/// The findings of the racks among the things and of the racks of the
/// devices among them.
pub async fn findings(cx: &mut WriteCx<'_>, things: &[Ulid]) -> Result<Vec<Finding>> {
    let sc = Scope::of(cx);
    let input: Vec<Uuid> = things.iter().copied().map(to_uuid).collect();
    let mut racks: BTreeSet<Uuid> = BTreeSet::new();
    for (thing, kind) in overlay::kinds(cx.conn, &input).await? {
        match kind.as_str() {
            "physical/rack" => {
                racks.insert(thing);
            }
            "physical/device" => {
                if let Some(record) = overlay::record(cx.conn, &sc, thing).await?
                    && let Some(rack) = get_ref(&record.values, "physical/device.rack")
                {
                    racks.insert(rack.uuid());
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for rack in racks {
        let Some(record) = overlay::record(cx.conn, &sc, rack).await? else {
            continue;
        };
        let id = rack_id(cx, rack).await?;
        let devices = overlay::records_with(
            cx.conn,
            &sc,
            &json!({"physical/device.rack": id.to_string()}),
        )
        .await?;
        let mut types = BTreeMap::new();
        for device in &devices {
            if let Some(kind) = get_ref(&device.values, "physical/device.type")
                && !types.contains_key(&kind.uuid())
                && let Some(seen) = overlay::record(cx.conn, &sc, kind.uuid()).await?
            {
                types.insert(kind.uuid(), seen);
            }
        }
        if let Some((sum, capacity)) = rack_power(&record, &devices, &types) {
            let name = get_str(&record.values, "physical/rack.name").unwrap_or("?");
            out.push(Finding {
                thing: id,
                rule: RACK_POWER.into(),
                level: Level::Warning,
                message: format!(
                    "The devices in rack {name} take {sum} W; the power capacity is {capacity} W."
                ),
                first_seq: cx.lock.head(),
            });
        }
    }
    Ok(out)
}

/// The racks that changed devices were in before the change. A device
/// that moves or goes away can bring its old rack under its capacity.
pub async fn affected(cx: &mut WriteCx<'_>, changed: &[Ulid]) -> Result<Vec<Ulid>> {
    let Some(seq) = overlay::seq_before(cx) else {
        return Ok(Vec::new());
    };
    let sc = Scope::of(cx);
    let input: Vec<Uuid> = changed.iter().copied().map(to_uuid).collect();
    let devices: Vec<Uuid> = overlay::kinds(cx.conn, &input)
        .await?
        .into_iter()
        .filter(|(_, kind)| kind == "physical/device")
        .map(|(thing, _)| thing)
        .collect();
    let mut racks = BTreeSet::new();
    for (_, values) in overlay::values_at(cx.conn, &sc, &devices, seq).await? {
        if let Some(rack) = get_ref(&values, "physical/device.rack") {
            racks.insert(rack.ulid);
        }
    }
    Ok(racks.into_iter().collect())
}

async fn rack_id(cx: &mut WriteCx<'_>, rack: Uuid) -> Result<ThingId> {
    let row = bembel_store::state::thing(cx.conn, rack)
        .await
        .db()?
        .ok_or_else(|| bembel_core::Problem::internal(format!("no thing {rack}")))?;
    row.id_text
        .parse()
        .map_err(|_| bembel_core::Problem::internal(format!("thing {rack}: bad id")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::Values;

    fn seen(values: serde_json::Value, state: Option<&str>) -> Seen {
        Seen {
            thing: Uuid::new_v4(),
            values: serde_json::from_value::<Values>(values).unwrap(),
            state: state.map(str::to_owned),
        }
    }

    #[test]
    fn rack_power_sums_devices_and_types() {
        let kind_id: ThingId = "dc1/phy:device-type/01JF3Y4K2M7N8P9Q0R1S2T3V4W"
            .parse()
            .unwrap();
        let kind = seen(
            json!({"physical/device-type.power": {"value": "800", "unit": "W"}}),
            None,
        );
        let types = BTreeMap::from([(kind_id.uuid(), kind)]);
        let rack = seen(
            json!({"physical/rack.power-capacity": {"value": "2", "unit": "kW"}}),
            None,
        );
        let own = seen(
            json!({"physical/device.power": {"value": "1.0", "unit": "kW"}}),
            Some("active"),
        );
        let typed = seen(
            json!({"physical/device.type": kind_id.to_string()}),
            Some("planned"),
        );
        let gone = seen(
            json!({"physical/device.power": {"value": "5", "unit": "kW"}}),
            Some("removed"),
        );
        assert_eq!(
            rack_power(&rack, &[own.clone(), typed.clone(), gone], &types),
            None
        );
        let more = seen(
            json!({"physical/device.power": {"value": "300", "unit": "W"}}),
            None,
        );
        assert_eq!(
            rack_power(&rack, &[own, typed, more], &types),
            Some((2100.0, 2000.0))
        );
        let open = seen(json!({}), None);
        assert_eq!(rack_power(&open, &[], &types), None);
    }
}
