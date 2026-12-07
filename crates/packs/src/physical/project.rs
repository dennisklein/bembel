//! The projection of Physical records to the rack unit pools, with the
//! checks of each command. See `design/primitives#physical-pack`.

use bembel_core::dto::packs::{Face, PortTemplate, Units};
use bembel_core::event::EventType;
use bembel_core::id::WordName;
use bembel_core::{Code, Problem, Result, Values};
use bembel_engine::pack::{RecordChange, RecordState};
use bembel_engine::{WriteCx, project as engine_project};
use bembel_store::DbResultExt;
use bembel_store::state::{self, RecordRow, ThingRow};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::FACES;
use super::units::{self, pool_name};
use crate::int_pool;
use crate::overlay::{
    self, Scope, Seen, get, get_bool, get_i64, get_ref, get_str, invalid, is_join,
};

pub async fn project(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    match change.kind.name.name.as_str() {
        "rack" => rack(cx, change).await,
        "device" => device(cx, change).await,
        "port" => port(cx, change).await,
        "cable" => cable(cx, change).await,
        _ => Ok(()),
    }
}

async fn rack(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    if is_join(cx) {
        return Ok(());
    }
    let sc = Scope::of(cx);
    let id = change.id.uuid();
    let mut used = Vec::new();
    for face in FACES {
        used.extend(
            int_pool::all_spans(cx.conn, &sc, id, face)
                .await?
                .into_iter()
                .filter(|s| s.holder.is_some()),
        );
    }
    let Some(values) = overlay::values_of(change.after) else {
        if !used.is_empty() {
            return Err(Problem::new(Code::ValidationFailed)
                .detail("devices take units of the rack; move them first"));
        }
        return Ok(());
    };
    if let Some(height) = get_i64(values, "physical/rack.height")
        && let Some(top) = used.iter().map(|s| s.hi).max()
        && top > height
    {
        return Err(invalid(
            "physical/rack.height",
            format!("a device takes the unit {top}; the rack needs a height of {top} or more"),
        ));
    }
    Ok(())
}

/// The values of a device with those that come from its type.
struct Device {
    height: Option<i64>,
    /// `None`: unknown. An unknown depth counts as full depth.
    full_depth: Option<bool>,
    mount: String,
    position: Option<Units>,
    face: Option<Face>,
    rack: Option<Uuid>,
}

async fn device_of(cx: &mut WriteCx<'_>, sc: &Scope, values: &Values) -> Result<Device> {
    let kind = match get_ref(values, "physical/device.type") {
        Some(t) => overlay::record(cx.conn, sc, t.uuid()).await?,
        None => None,
    };
    let from_type = |field: &str| kind.as_ref().and_then(|t| get(&t.values, field)).cloned();
    let position = get(values, "physical/device.position")
        .map(units::parse)
        .transpose()
        .map_err(|e| invalid("physical/device.position", e))?;
    let face = get_str(values, "physical/device.face").and_then(units::face_of);
    Ok(Device {
        height: get_i64(values, "physical/device.height")
            .or_else(|| from_type("physical/device-type.height").and_then(|v| v.as_i64())),
        full_depth: get_bool(values, "physical/device.full-depth")
            .or_else(|| from_type("physical/device-type.full-depth").and_then(|v| v.as_bool())),
        mount: get_str(values, "physical/device.mount")
            .unwrap_or(if position.is_some() { "rack" } else { "none" })
            .to_owned(),
        position,
        face,
        rack: get_ref(values, "physical/device.rack").map(|r| r.uuid()),
    })
}

/// The faces whose pools a device takes.
fn faces_of(device: &Device, position: &Units) -> Result<Vec<Face>> {
    if let (Some(a), Some(b)) = (position.face, device.face)
        && a != b
    {
        return Err(invalid(
            "physical/device.position",
            format!("the position is on the {a} face; the device faces {b}"),
        ));
    }
    if device.full_depth != Some(false) {
        return Ok(vec![Face::Front, Face::Rear]);
    }
    Ok(vec![position.face.or(device.face).unwrap_or(Face::Front)])
}

/// Checks that a span of a device fits its rack: inside the height and
/// free in each face.
async fn check_fit(
    cx: &mut WriteCx<'_>,
    sc: &Scope,
    rack: Uuid,
    device: Uuid,
    faces: &[Face],
    position: &Units,
) -> Result<()> {
    for face in faces {
        let name = pool_name(*face);
        if is_join(cx) {
            int_pool::cut_change_set_holds(cx, rack, name, (position.from, position.to)).await?;
        }
        if int_pool::overlapping(
            cx.conn,
            sc,
            rack,
            name,
            (position.from, position.to),
            device,
        )
        .await?
        .is_some()
        {
            return Err(int_pool::overlap(name, position.from, position.to));
        }
    }
    Ok(())
}

async fn device(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let sc = Scope::of(cx);
    let id = change.id.uuid();
    let Some(values) = overlay::values_of(change.after) else {
        return int_pool::remove_spans_of(cx, id, &FACES).await;
    };
    let mut device = device_of(cx, &sc, values).await?;
    let type_changed = change.before.is_some_and(|before| {
        get(&before.values, "physical/device.type") != get(values, "physical/device.type")
    });
    if type_changed && !is_join(cx) {
        resize(cx, &sc, change, &mut device).await?;
        add_ports(cx, &sc, change, values).await?;
    }
    if device.mount != "rack" {
        if device.position.is_some() && !is_join(cx) {
            return Err(invalid(
                "physical/device.position",
                format!("a device with the mount {} takes no units", device.mount),
            ));
        }
        return int_pool::remove_spans_of(cx, id, &FACES).await;
    }
    let Some(position) = device.position else {
        return int_pool::remove_spans_of(cx, id, &FACES).await;
    };
    let Some(rack) = device.rack else {
        if is_join(cx) {
            return int_pool::remove_spans_of(cx, id, &FACES).await;
        }
        return Err(invalid("physical/device.rack", "a position needs a rack"));
    };
    if !is_join(cx) {
        let rack_height = overlay::record(cx.conn, &sc, rack)
            .await?
            .and_then(|r| get_i64(&r.values, "physical/rack.height"));
        if let Some(top) = rack_height
            && position.to > top
        {
            return Err(invalid(
                "physical/device.position",
                format!(
                    "the units {} to {} lie outside the rack of height {top}",
                    position.from, position.to
                ),
            ));
        }
        if let Some(height) = device.height
            && position.height() != height
        {
            return Err(invalid(
                "physical/device.position",
                format!(
                    "the position has {} units; the device has the height {height}",
                    position.height()
                ),
            ));
        }
    }
    let faces = faces_of(&device, &position)?;
    check_fit(cx, &sc, rack, id, &faces, &position).await?;
    int_pool::remove_spans_of(cx, id, &FACES).await?;
    for face in faces {
        int_pool::put_span(cx, rack, pool_name(face), (position.from, position.to), id).await?;
    }
    Ok(())
}

/// After a type change, keeps the lowest unit and resizes the position to
/// the height of the new type. It writes the new position into the record.
async fn resize(
    cx: &mut WriteCx<'_>,
    sc: &Scope,
    change: &RecordChange<'_>,
    device: &mut Device,
) -> Result<()> {
    let (Some(position), Some(height), Some(rack)) = (device.position, device.height, device.rack)
    else {
        return Ok(());
    };
    if device.mount != "rack" || height == position.height() {
        return Ok(());
    }
    let resized = Units {
        from: position.from,
        to: position.from + height - 1,
        face: position.face,
    };
    if height < 1 {
        return Err(invalid(
            "physical/device.type",
            "the new type has no rack units; set the mount first",
        ));
    }
    let rack_height = overlay::record(cx.conn, sc, rack)
        .await?
        .and_then(|r| get_i64(&r.values, "physical/rack.height"));
    if rack_height.is_some_and(|top| resized.to > top) || resized.to > units::MAX_UNIT {
        return Err(int_pool::overlap(
            pool_name(resized.face.unwrap_or(Face::Front)),
            resized.from,
            resized.to,
        )
        .detail("the device of the new type does not fit in the rack"));
    }
    let faces = faces_of(device, &resized)?;
    check_fit(cx, sc, rack, change.id.uuid(), &faces, &resized).await?;
    let field = overlay::path("physical/device.position");
    let value = units::to_value(&resized);
    overlay::rewrite(cx, change.id.uuid(), |v| {
        v.insert(field, value);
    })
    .await?;
    device.position = Some(resized);
    Ok(())
}

/// After a type change, creates the ports of the type when the device has
/// none.
async fn add_ports(
    cx: &mut WriteCx<'_>,
    sc: &Scope,
    change: &RecordChange<'_>,
    values: &Values,
) -> Result<()> {
    let Some(kind_ref) = get_ref(values, "physical/device.type") else {
        return Ok(());
    };
    let Some(kind) = overlay::record(cx.conn, sc, kind_ref.uuid()).await? else {
        return Ok(());
    };
    let Some(ports) = get(&kind.values, "physical/device-type.ports").and_then(Value::as_object)
    else {
        return Ok(());
    };
    let device = change.id.to_string();
    let existing =
        overlay::records_with(cx.conn, sc, &json!({"physical/port.device": device})).await?;
    if !existing.is_empty() {
        return Ok(());
    }
    let port_name: WordName = "physical/port"
        .parse()
        .unwrap_or_else(|_| unreachable!("word name"));
    let Some(port_kind) = cx.words.get(&port_name).cloned() else {
        return Ok(());
    };
    for (name, template) in ports {
        let template: PortTemplate = serde_json::from_value(template.clone()).unwrap_or_default();
        let mut set = Map::new();
        set.insert("physical/port.device".into(), json!(device));
        set.insert("physical/port.name".into(), json!(name));
        if let Some(media) = template.media {
            set.insert("physical/port.media".into(), json!(media));
        }
        if let Some(speed) = template.speed {
            set.insert("physical/port.speed".into(), speed);
        }
        let values: Values =
            serde_json::from_value(Value::Object(set.clone())).map_err(Problem::internal)?;
        let ulid = cx.engine.ids.ulid();
        let id = cx.engine.thing_id(&cx.space_name, &port_name, ulid)?;
        let on_main = cx.on_main();
        state::insert_thing(
            cx.conn,
            &ThingRow {
                ulid: id.uuid(),
                id_text: id.to_string(),
                home_space: cx.space.id,
                kind: port_name.to_string(),
                state: if on_main { "active" } else { "proposed" }.into(),
                branch: (!on_main).then_some(cx.branch.id),
                merged_into: None,
            },
        )
        .await
        .db()?;
        let seq = cx
            .emit(
                EventType::RecordCreated,
                Some(&id),
                None,
                json!({"kind": port_name.to_string(), "set": set}),
            )
            .await?;
        let after = RecordState {
            values,
            ..RecordState::default()
        };
        let row = RecordRow {
            space: cx.space.id,
            branch: cx.branch.id,
            thing: id.uuid(),
            is_home: true,
            vals: Value::Object(set),
            estimates: Vec::new(),
            sketch: false,
            lc_state: None,
            deleted: false,
            base: None,
            base_seq: None,
            seq,
        };
        let created = RecordChange {
            id: &id,
            kind: &port_kind,
            before: None,
            after: Some(&after),
        };
        engine_project::put_record(cx, &created, &row).await?;
    }
    Ok(())
}

async fn port(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    if is_join(cx) {
        return Ok(());
    }
    let Some(values) = overlay::values_of(change.after) else {
        return Ok(());
    };
    let Some(rear) = get_ref(values, "physical/port.rear") else {
        return Ok(());
    };
    if rear == *change.id {
        return Err(invalid(
            "physical/port.rear",
            "a port is not its own rear port",
        ));
    }
    let sc = Scope::of(cx);
    let rear_device = overlay::record(cx.conn, &sc, rear.uuid())
        .await?
        .and_then(|r| get_str(&r.values, "physical/port.device").map(str::to_owned));
    let device = get_str(values, "physical/port.device");
    if rear_device.is_some() && rear_device.as_deref() != device {
        return Err(invalid(
            "physical/port.rear",
            "the rear port is a port of another device",
        ));
    }
    Ok(())
}

/// A port takes at most one cable: the end limit `max: 1`.
async fn cable(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    if is_join(cx) {
        return Ok(());
    }
    let Some(values) = overlay::values_of(change.after) else {
        return Ok(());
    };
    let a = get_str(values, "physical/cable.a");
    let b = get_str(values, "physical/cable.b");
    if a.is_some() && a == b {
        return Err(invalid(
            "physical/cable.b",
            "the two ends of a cable are one port",
        ));
    }
    let sc = Scope::of(cx);
    let me = change.id.uuid();
    for port in [a, b].into_iter().flatten() {
        let mut others: Vec<Seen> = Vec::new();
        for end in ["physical/cable.a", "physical/cable.b"] {
            others.extend(overlay::records_with(cx.conn, &sc, &json!({end: port})).await?);
        }
        if let Some(other) = others.iter().find(|o| o.thing != me) {
            let edge = state::thing(cx.conn, other.thing)
                .await
                .db()?
                .map_or_else(|| other.thing.to_string(), |t| t.id_text);
            return Err(Problem::new(Code::GraphEndFull)
                .detail(format!("the port {port} has a cable"))
                .with("endpoint", port)
                .with("edge", edge));
        }
    }
    Ok(())
}
