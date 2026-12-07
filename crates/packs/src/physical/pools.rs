//! The rack unit pools `front` and `rear` of a rack.
//! See `design/primitives#physical-pack`.

use bembel_core::command::{PoolSize, Strategy};
use bembel_core::dto::packs::Units;
use bembel_core::id::PoolRef;
use bembel_core::{Code, Problem, Result};
use bembel_engine::WriteCx;
use bembel_engine::pack::{HoldChange, PoolRequest};
use serde_json::Value;
use uuid::Uuid;

use super::FACES;
use super::units;
use crate::int_pool;
use crate::overlay::{self, Scope, get_i64};
use crate::spans::{self, Interval};

fn is_rack(team: &str, name: &str) -> bool {
    team == "physical" && name == "rack"
}

async fn height(cx: &mut WriteCx<'_>, sc: &Scope, rack: Uuid) -> Result<i64> {
    overlay::record(cx.conn, sc, rack)
        .await?
        .and_then(|r| get_i64(&r.values, "physical/rack.height"))
        .ok_or_else(|| Problem::validation("/pool", "the rack has no height"))
}

/// Chooses a span of a rack unit pool. A device of unknown depth takes
/// both faces, so the choice counts the units of both faces as taken.
pub async fn choose(cx: &mut WriteCx<'_>, request: &PoolRequest<'_>) -> Result<Option<Value>> {
    if !is_rack(&request.pool_kind.team, &request.pool_kind.name) {
        return Ok(None);
    }
    let face = units::face_of(request.name)
        .ok_or_else(|| Problem::validation("/pool", "a rack has the pools front and rear"))?;
    let sc = Scope::of(cx);
    let rack = request.pool.uuid();
    let top = height(cx, &sc, rack).await?;
    let mut domain: Vec<Interval> = vec![(1, top as u128)];
    if let Some(hold) = request.hold {
        let held: Vec<Interval> = int_pool::all_spans(cx.conn, &sc, rack, request.name)
            .await?
            .into_iter()
            .filter(|s| s.hold == Some(hold.id.uuid()))
            .map(|s| (s.lo as u128, s.hi as u128))
            .collect();
        let outside = spans::free(&domain, &held);
        domain = spans::free(&domain, &outside);
    }
    let mut taken = Vec::new();
    for name in FACES {
        taken.extend(
            int_pool::all_spans(cx.conn, &sc, rack, name)
                .await?
                .into_iter()
                .filter(|s| request.hold.is_none_or(|h| s.hold != Some(h.id.uuid())))
                .map(|s| (s.lo as u128, s.hi as u128)),
        );
    }
    let free = spans::free(&domain, &taken);
    let size = match request.size {
        Some(PoolSize::Count(n)) if *n >= 1 => Some(*n as u128),
        Some(_) => {
            return Err(Problem::validation(
                "/size",
                "the size in a rack pool is the height of the device in units",
            ));
        }
        None => None,
    };
    let span = if request.strategy == Strategy::Exact {
        let value = request
            .span
            .ok_or_else(|| Problem::validation("/span", "exact needs a span {from, to}"))?;
        let units = units::parse(value).map_err(|e| Problem::validation("/span", e))?;
        if units.face.is_some_and(|f| f != face) {
            return Err(Problem::validation(
                "/span",
                "the face of the span is not the face of the pool",
            ));
        }
        let span = (units.from as u128, units.to as u128);
        if size.is_some_and(|s| s != span.1 - span.0 + 1) {
            return Err(Problem::validation(
                "/span",
                "the span does not have the size",
            ));
        }
        if !spans::is_free(&domain, span) {
            return Err(Problem::validation(
                "/span",
                format!(
                    "the units {} to {} lie outside the rack",
                    units.from, units.to
                ),
            ));
        }
        if !spans::is_free(&free, span) {
            return Err(int_pool::overlap(request.name, units.from, units.to));
        }
        span
    } else {
        let size = size.ok_or_else(|| {
            Problem::validation("/size", "the size is the height of the device in units")
        })?;
        spans::choose(&free, size, 1, request.strategy).ok_or_else(|| {
            Problem::new(Code::PoolExhausted)
                .detail("no free span of the requested size")
                .with("free", spans::count(&free).to_string())
        })?
    };
    Ok(Some(units::to_value(&Units {
        from: span.0 as i64,
        to: span.1 as i64,
        face: Some(face),
    })))
}

/// Writes or ends the rows of a hold on a rack pool.
pub async fn project_hold(cx: &mut WriteCx<'_>, change: &HoldChange<'_>) -> Result<bool> {
    if !is_rack(&change.pool_kind.team, &change.pool_kind.name) {
        return Ok(false);
    }
    let hold = change.hold.id.uuid();
    int_pool::remove_hold_spans(cx.conn, cx.space.id, hold).await?;
    if change.ended {
        return Ok(true);
    }
    let name = change
        .hold
        .pool
        .parse::<PoolRef>()
        .map(|p| p.name)
        .unwrap_or_default();
    units::face_of(&name)
        .ok_or_else(|| Problem::validation("/pool", "a rack has the pools front and rear"))?;
    let units = units::parse(&change.hold.span).map_err(|e| Problem::validation("/span", e))?;
    let main = Scope {
        space: cx.space.id,
        branch: cx.main,
        main: cx.main,
        change_set: None,
    };
    let rack = change.pool.uuid();
    let top = height(cx, &main, rack).await?;
    if units.to > top {
        return Err(Problem::validation(
            "/span",
            format!(
                "the units {} to {} lie outside the rack",
                units.from, units.to
            ),
        ));
    }
    if int_pool::overlapping(
        cx.conn,
        &main,
        rack,
        &name,
        (units.from, units.to),
        Uuid::nil(),
    )
    .await?
    .is_some()
    {
        return Err(int_pool::overlap(&name, units.from, units.to));
    }
    int_pool::put_hold_span(cx, rack, &name, (units.from, units.to), hold).await?;
    Ok(true)
}
