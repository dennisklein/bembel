//! Database tests of the Physical pack: rack unit pools, the resize after
//! a type change, the cable limit, holds, findings and the snapshot data.

mod p5_common;

use bembel_core::command::{PoolSize, Strategy};
use bembel_core::id::{ThingId, WordName};
use bembel_core::{BranchSel, Code, Problem};
use bembel_engine::Pack;
use bembel_engine::pack::{HoldChange, PoolRequest, SnapshotScope};
use bembel_packs::Physical;
use bembel_packs::physical::findings::RACK_POWER;
use bembel_rules::{Snapshot, Value as CelValue};
use bembel_store::MIGRATOR;
use p5_common::{Fixture, create, hold, hold_row, remove, ulid_of, update};
use serde_json::{Value, json};
use sqlx::PgPool;

fn code(result: Result<impl std::fmt::Debug, Problem>) -> Code {
    result.expect_err("a problem").code
}

/// A rack of 10 units and three device types: `big` (2 U, full depth),
/// `half` (1 U, half depth) and `huge` (4 U, full depth, two ports).
struct Lab {
    rack: ThingId,
    big: ThingId,
    half: ThingId,
    huge: ThingId,
}

async fn lab(fx: &Fixture) -> Lab {
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            let rack = create(
                cx,
                "physical/rack",
                json!({
                    "physical/rack.name": "r1",
                    "physical/rack.height": 10,
                    "physical/rack.power-capacity": {"value": "1", "unit": "kW"},
                }),
            )
            .await?;
            let kind = |model: &str, height: i64, full: bool| {
                json!({
                    "physical/device-type.vendor": "acme",
                    "physical/device-type.model": model,
                    "physical/device-type.height": height,
                    "physical/device-type.full-depth": full,
                    "physical/device-type.power": {"value": "600", "unit": "W"},
                })
            };
            let big = create(cx, "physical/device-type", kind("big", 2, true)).await?;
            let half = create(cx, "physical/device-type", kind("half", 1, false)).await?;
            let mut huge = kind("huge", 4, true);
            huge["physical/device-type.ports"] = json!({
                "eth0": {"media": "1000base-t"},
                "eth1": {"media": "10gbase-x-sfpp", "speed": {"value": "10", "unit": "Gbit/s"}},
            });
            let huge = create(cx, "physical/device-type", huge).await?;
            Ok(Lab {
                rack,
                big,
                half,
                huge,
            })
        })
    })
    .await
    .unwrap()
}

fn device(name: &str, kind: &ThingId, rack: &ThingId, position: Value) -> Value {
    json!({
        "physical/device.name": name,
        "physical/device.type": kind.to_string(),
        "physical/device.rack": rack.to_string(),
        "physical/device.position": position,
    })
}

async fn units(fx: &mut Fixture, rack: &ThingId) -> Vec<(String, i64, i64)> {
    sqlx::query_as(
        "SELECT pool_name, lower(span), upper(span) - 1 FROM pool_span \
         WHERE pool = $1 AND NOT deleted AND hold IS NULL ORDER BY pool_name, span",
    )
    .bind(rack.uuid())
    .fetch_all(&mut *fx.conn)
    .await
    .unwrap()
}

fn rows(list: &[(&str, i64, i64)]) -> Vec<(String, i64, i64)> {
    list.iter()
        .map(|(n, a, b)| ((*n).to_owned(), *a, *b))
        .collect()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn devices_take_rack_units(pool: PgPool) {
    let mut fx = Fixture::new(pool, "phy", &Physical).await;
    let lab = lab(&fx).await;
    let full = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let full = create(
                    cx,
                    "physical/device",
                    device("a", &lab.big, &lab.rack, json!({"from": 1, "to": 2})),
                )
                .await?;
                create(
                    cx,
                    "physical/device",
                    device(
                        "b",
                        &lab.half,
                        &lab.rack,
                        json!({"from": 3, "to": 3, "face": "rear"}),
                    ),
                )
                .await?;
                create(
                    cx,
                    "physical/device",
                    device("c", &lab.half, &lab.rack, json!({"from": 3, "to": 3})),
                )
                .await?;
                Ok(full)
            })
        })
        .await
        .unwrap();
    assert_eq!(
        units(&mut fx, &lab.rack).await,
        rows(&[
            ("front", 1, 2),
            ("front", 3, 3),
            ("rear", 1, 2),
            ("rear", 3, 3)
        ])
    );
    // A full-depth device takes both faces.
    let rear = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "physical/device",
                    device(
                        "d",
                        &lab.half,
                        &lab.rack,
                        json!({"from": 2, "to": 2, "face": "rear"}),
                    ),
                )
                .await
            })
        })
        .await;
    assert_eq!(code(rear), Code::PoolOverlap);
    for position in [
        json!({"from": 10, "to": 11}), // outside the rack
        json!({"from": 5, "to": 7}),   // not the height of the type
    ] {
        let got = fx
            .write(&BranchSel::Main, |cx| {
                Box::pin(async {
                    create(
                        cx,
                        "physical/device",
                        device("e", &lab.big, &lab.rack, position.clone()),
                    )
                    .await
                })
            })
            .await;
        assert_eq!(code(got), Code::ValidationFailed, "{position}");
    }
    let zero_u = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let mut v = device("f", &lab.half, &lab.rack, json!({"from": 6, "to": 6}));
                v["physical/device.mount"] = json!("zero-u");
                create(cx, "physical/device", v).await
            })
        })
        .await;
    assert_eq!(code(zero_u), Code::ValidationFailed);
    // The rack keeps the units of its devices.
    let low = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { update(cx, &lab.rack, json!({"physical/rack.height": 2}), &[]).await })
        })
        .await;
    assert_eq!(code(low), Code::ValidationFailed);
    let gone = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { remove(cx, &lab.rack).await })
        })
        .await;
    assert_eq!(code(gone), Code::ValidationFailed);
    // A move frees the old units; a removal frees all.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &full,
                json!({"physical/device.position": {"from": 8, "to": 9}}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    assert_eq!(
        units(&mut fx, &lab.rack).await,
        rows(&[
            ("front", 3, 3),
            ("front", 8, 9),
            ("rear", 3, 3),
            ("rear", 8, 9)
        ])
    );
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async { remove(cx, &full).await })
    })
    .await
    .unwrap();
    assert_eq!(
        units(&mut fx, &lab.rack).await,
        rows(&[("front", 3, 3), ("rear", 3, 3)])
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_type_change_resizes_the_device(pool: PgPool) {
    let mut fx = Fixture::new(pool, "phy", &Physical).await;
    let lab = lab(&fx).await;
    let (server, _) = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let server = create(
                    cx,
                    "physical/device",
                    device("s", &lab.big, &lab.rack, json!({"from": 4, "to": 5})),
                )
                .await?;
                let other = create(
                    cx,
                    "physical/device",
                    device("o", &lab.half, &lab.rack, json!({"from": 9, "to": 9})),
                )
                .await?;
                Ok((server, other))
            })
        })
        .await
        .unwrap();
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &server,
                json!({"physical/device.type": lab.huge.to_string()}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    let values = fx.values(&BranchSel::Main, &server).await.unwrap();
    assert_eq!(
        values[&"physical/device.position".parse().unwrap()],
        json!({"from": 4, "to": 7})
    );
    assert_eq!(
        units(&mut fx, &lab.rack).await,
        rows(&[("front", 4, 7), ("front", 9, 9), ("rear", 4, 7)])
    );
    // The ports of the new type come with it.
    let ports: Vec<(String, Value)> = sqlx::query_as(
        "SELECT vals->>'physical/port.name', vals FROM record \
         WHERE vals @> $1 AND NOT deleted ORDER BY 1",
    )
    .bind(json!({"physical/port.device": server.to_string()}))
    .fetch_all(&mut *fx.conn)
    .await
    .unwrap();
    assert_eq!(ports.len(), 2);
    assert_eq!(ports[0].0, "eth0");
    assert_eq!(ports[1].1["physical/port.media"], "10gbase-x-sfpp");
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM event WHERE type = 'record.created' AND payload->>'kind' = 'physical/port'",
    )
    .fetch_one(&mut *fx.conn)
    .await
    .unwrap();
    assert_eq!(events, 2);

    // A type that does not fit is refused: 4 + 6 - 1 = 9 is taken.
    let giant = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let giant = create(
                    cx,
                    "physical/device-type",
                    json!({
                        "physical/device-type.vendor": "acme",
                        "physical/device-type.model": "giant",
                        "physical/device-type.height": 6,
                        "physical/device-type.full-depth": true,
                    }),
                )
                .await?;
                Ok(giant)
            })
        })
        .await
        .unwrap();
    let refused = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                update(
                    cx,
                    &server,
                    json!({"physical/device.type": giant.to_string()}),
                    &[],
                )
                .await
            })
        })
        .await;
    assert_eq!(code(refused), Code::PoolOverlap);
    // Back to a small type: the ports stay and no new ports come.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &server,
                json!({"physical/device.type": lab.half.to_string()}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    assert_eq!(
        units(&mut fx, &lab.rack).await,
        rows(&[("front", 4, 4), ("front", 9, 9)])
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_port_takes_one_cable(pool: PgPool) {
    let mut fx = Fixture::new(pool, "phy", &Physical).await;
    let (p1, p2, p3, other) = fx
        .write(&BranchSel::Main, |cx| Box::pin(async {
            let a = create(cx, "physical/device", json!({"physical/device.name": "a"})).await?;
            let b = create(cx, "physical/device", json!({"physical/device.name": "b"})).await?;
            let port = |device: &ThingId, name: &str| {
                json!({"physical/port.device": device.to_string(), "physical/port.name": name})
            };
            let p1 = create(cx, "physical/port", port(&a, "p1")).await?;
            let p2 = create(cx, "physical/port", port(&b, "p2")).await?;
            let p3 = create(cx, "physical/port", port(&b, "p3")).await?;
            let other = create(cx, "physical/port", port(&a, "p4")).await?;
            Ok((p1, p2, p3, other))
        }))
        .await
        .unwrap();
    let cable = |a: &ThingId, b: &ThingId| json!({"physical/cable.a": a.to_string(), "physical/cable.b": b.to_string()});
    let first = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "physical/cable", cable(&p1, &p2)).await })
        })
        .await
        .unwrap();
    for (a, b) in [(&p1, &p3), (&p3, &p2), (&p2, &p3)] {
        let full = fx
            .write(&BranchSel::Main, |cx| {
                Box::pin(async { create(cx, "physical/cable", cable(a, b)).await })
            })
            .await;
        let problem = full.unwrap_err();
        assert_eq!(problem.code, Code::GraphEndFull);
        assert_eq!(problem.extra["edge"], first.to_string());
    }
    let looped = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "physical/cable", cable(&p3, &p3)).await })
        })
        .await;
    assert_eq!(code(looped), Code::ValidationFailed);
    // An update of the cable itself passes.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async { update(cx, &first, json!({"physical/cable.label": "x1"}), &[]).await })
    })
    .await
    .unwrap();
    // A branch removes the cable and uses the port; main is unchanged.
    let branch = fx.branch("recable", None).await;
    fx.write(&branch, |cx| {
        Box::pin(async {
            remove(cx, &first).await?;
            create(cx, "physical/cable", cable(&p1, &p3)).await
        })
    })
    .await
    .unwrap();
    let main = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "physical/cable", cable(&p1, &p3)).await })
        })
        .await;
    assert_eq!(code(main), Code::GraphEndFull);
    // A rear port is a port of the same device.
    let rear = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                update(
                    cx,
                    &p2,
                    json!({"physical/port.rear": other.to_string()}),
                    &[],
                )
                .await
            })
        })
        .await;
    assert_eq!(code(rear), Code::ValidationFailed);
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(cx, &p2, json!({"physical/port.rear": p3.to_string()}), &[]).await
        })
    })
    .await
    .unwrap();
}

fn request<'a>(
    rack: &'a ThingId,
    kind: &'a WordName,
    name: &'a str,
    size: Option<&'a PoolSize>,
    span: Option<&'a Value>,
    strategy: Strategy,
) -> PoolRequest<'a> {
    PoolRequest {
        pool: rack,
        pool_kind: kind,
        name,
        size,
        span,
        strategy,
        hold: None,
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn rack_pools_choose_free_units(pool: PgPool) {
    let mut fx = Fixture::new(pool, "phy", &Physical).await;
    let lab = lab(&fx).await;
    let kind: WordName = "physical/rack".parse().unwrap();
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            create(
                cx,
                "physical/device",
                device("a", &lab.big, &lab.rack, json!({"from": 1, "to": 2})),
            )
            .await?;
            create(
                cx,
                "physical/device",
                device(
                    "b",
                    &lab.half,
                    &lab.rack,
                    json!({"from": 5, "to": 5, "face": "rear"}),
                ),
            )
            .await
        })
    })
    .await
    .unwrap();
    let two = PoolSize::Count(2);
    let three = PoolSize::Count(3);
    let chosen = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let mut out = Vec::new();
                for (size, strategy) in [
                    (&two, Strategy::First),
                    (&two, Strategy::Last),
                    (&two, Strategy::BestFit),
                    (&three, Strategy::BestFit),
                ] {
                    let request = request(&lab.rack, &kind, "front", Some(size), None, strategy);
                    out.push(Physical.choose_span(cx, &request).await?.unwrap());
                }
                Ok(out)
            })
        })
        .await
        .unwrap();
    assert_eq!(
        chosen,
        [
            json!({"from": 3, "to": 4, "face": "front"}),
            json!({"from": 9, "to": 10, "face": "front"}),
            json!({"from": 3, "to": 4, "face": "front"}),
            json!({"from": 6, "to": 8, "face": "front"}),
        ]
    );
    // The rear of unit 5 is taken; the choice counts both faces.
    let cases = [
        (json!({"from": 5, "to": 5}), Code::PoolOverlap),
        (json!({"from": 10, "to": 11}), Code::ValidationFailed),
        (
            json!({"from": 6, "to": 6, "face": "rear"}),
            Code::ValidationFailed,
        ),
    ];
    for (span, want) in cases {
        let got = fx
            .write(&BranchSel::Main, |cx| {
                Box::pin(async {
                    let request = request(
                        &lab.rack,
                        &kind,
                        "front",
                        None,
                        Some(&span),
                        Strategy::Exact,
                    );
                    Physical.choose_span(cx, &request).await
                })
            })
            .await;
        assert_eq!(code(got), want, "{span}");
    }
    let exact = json!({"from": 6, "to": 7});
    let got = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let request = request(
                    &lab.rack,
                    &kind,
                    "rear",
                    None,
                    Some(&exact),
                    Strategy::Exact,
                );
                Physical.choose_span(cx, &request).await
            })
        })
        .await
        .unwrap();
    assert_eq!(got, Some(json!({"from": 6, "to": 7, "face": "rear"})));
    let nine = PoolSize::Count(9);
    let problem = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let request = request(
                    &lab.rack,
                    &kind,
                    "front",
                    Some(&nine),
                    None,
                    Strategy::First,
                );
                Physical.choose_span(cx, &request).await
            })
        })
        .await
        .unwrap_err();
    assert_eq!(problem.code, Code::PoolExhausted);
    assert_eq!(problem.extra["free"], "7");
    let no_size = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let request = request(&lab.rack, &kind, "front", None, None, Strategy::First);
                Physical.choose_span(cx, &request).await
            })
        })
        .await;
    assert_eq!(code(no_size), Code::ValidationFailed);
    // Another kind is not a pool of the pack.
    let site: WordName = "physical/site".parse().unwrap();
    let none = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                Physical
                    .choose_span(
                        cx,
                        &request(&lab.rack, &site, "", Some(&two), None, Strategy::First),
                    )
                    .await
            })
        })
        .await
        .unwrap();
    assert_eq!(none, None);

    // A hold of a branch: other branches skip it; its own branch takes it.
    let mine = fx.branch("mine", None).await;
    let other = fx.branch("other", None).await;
    let BranchSel::Id(mine_id) = mine else {
        unreachable!()
    };
    let author = fx.actor.subject.uuid();
    let hold_id = hold_row(
        &mut fx.conn,
        fx.space.id,
        &lab.rack,
        "front",
        Some(mine_id.uuid()),
        None,
        author,
    )
    .await;
    let held = hold(
        hold_id,
        &fx.name,
        &lab.rack,
        "front",
        json!({"from": 3, "to": 4}),
    );
    fx.write(&mine, |cx| {
        Box::pin(async {
            let change = HoldChange {
                hold: &held,
                pool: &lab.rack,
                pool_kind: &kind,
                ended: false,
            };
            assert!(Physical.project_hold(cx, &change).await?);
            Ok(())
        })
    })
    .await
    .unwrap();
    let first = fx
        .write(&other, |cx| {
            Box::pin(async {
                let request = request(&lab.rack, &kind, "front", Some(&two), None, Strategy::First);
                Physical.choose_span(cx, &request).await
            })
        })
        .await
        .unwrap();
    assert_eq!(first, Some(json!({"from": 6, "to": 7, "face": "front"})));
    let in_hold = fx
        .write(&mine, |cx| {
            Box::pin(async {
                let request = PoolRequest {
                    hold: Some(&held),
                    ..request(&lab.rack, &kind, "front", Some(&two), None, Strategy::Last)
                };
                Physical.choose_span(cx, &request).await
            })
        })
        .await
        .unwrap();
    assert_eq!(in_hold, Some(json!({"from": 3, "to": 4, "face": "front"})));
    let taken = fx
        .write(&other, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "physical/device",
                    device("x", &lab.big, &lab.rack, json!({"from": 3, "to": 4})),
                )
                .await
            })
        })
        .await;
    assert_eq!(code(taken), Code::PoolOverlap);
    fx.write(&mine, |cx| {
        Box::pin(async {
            create(
                cx,
                "physical/device",
                device("x", &lab.big, &lab.rack, json!({"from": 3, "to": 4})),
            )
            .await
        })
    })
    .await
    .unwrap();
    // A hold over taken units is refused.
    let busy = fx
        .write(&other, |cx| {
            Box::pin(async {
                let held = hold(
                    hold_id,
                    &cx.space_name,
                    &lab.rack,
                    "front",
                    json!({"from": 1, "to": 1}),
                );
                let change = HoldChange {
                    hold: &held,
                    pool: &lab.rack,
                    pool_kind: &kind,
                    ended: false,
                };
                Physical.project_hold(cx, &change).await
            })
        })
        .await;
    assert_eq!(code(busy), Code::PoolOverlap);
    // The end of the branch removes its rows.
    let main = fx.main_id().await;
    Physical
        .drop_branch(&mut fx.conn, fx.space.id, mine_id.uuid())
        .await
        .unwrap();
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pool_span WHERE branch <> $1 AND hold IS NULL")
            .bind(main)
            .fetch_one(&mut *fx.conn)
            .await
            .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn rack_power_and_free_units(pool: PgPool) {
    let mut fx = Fixture::new(pool, "phy", &Physical).await;
    let lab = lab(&fx).await;
    let (a, b) = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let a = create(
                    cx,
                    "physical/device",
                    device("a", &lab.big, &lab.rack, json!({"from": 1, "to": 2})),
                )
                .await?;
                let b = create(
                    cx,
                    "physical/device",
                    device(
                        "b",
                        &lab.half,
                        &lab.rack,
                        json!({"from": 5, "to": 5, "face": "rear"}),
                    ),
                )
                .await?;
                Ok((a, b))
            })
        })
        .await
        .unwrap();
    // 2 * 600 W is above 1 kW. A device in the input names its rack.
    let findings = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { Physical.findings(cx, &[ulid_of(&a)]).await })
        })
        .await
        .unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].thing, lab.rack);
    assert_eq!(findings[0].rule, RACK_POWER);
    assert!(
        findings[0].message.contains("1200 W"),
        "{}",
        findings[0].message
    );
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async { remove(cx, &b).await })
    })
    .await
    .unwrap();
    let findings = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { Physical.findings(cx, &[ulid_of(&lab.rack)]).await })
        })
        .await
        .unwrap();
    assert!(findings.is_empty(), "{findings:?}");

    // The snapshot data gives the CEL functions their units.
    let main = fx.main_id().await;
    let things = [ulid_of(&lab.rack), ulid_of(&a)];
    let scope = SnapshotScope {
        space: fx.space.id,
        branch: main,
        main,
        things: &things,
    };
    let mut snapshot = Snapshot::new();
    Physical
        .load_snapshot(&mut fx.conn, &scope, &mut snapshot)
        .await
        .unwrap();
    let functions = Physical.functions();
    let call = |name: &str, face: &str| {
        let function = functions.iter().find(|f| f.name == name).unwrap();
        (function.call)(
            &[
                CelValue::String(lab.rack.to_string()),
                CelValue::String(face.into()),
            ],
            &snapshot,
        )
    };
    assert_eq!(call("freeUnits", "front"), Ok(CelValue::Int(8)));
    assert_eq!(call("freeUnits", "rear"), Ok(CelValue::Int(8)));
    assert_eq!(call("largestFreeBlock", "front"), Ok(CelValue::Int(8)));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_device_that_goes_away_names_its_old_rack(pool: PgPool) {
    let fx = Fixture::new(pool, "phy", &Physical).await;
    let lab = lab(&fx).await;
    let (a, b) = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let a = create(
                    cx,
                    "physical/device",
                    device("a", &lab.big, &lab.rack, json!({"from": 1, "to": 2})),
                )
                .await?;
                let b = create(
                    cx,
                    "physical/device",
                    device("b", &lab.half, &lab.rack, json!({"from": 5, "to": 5})),
                )
                .await?;
                Ok((a, b))
            })
        })
        .await
        .unwrap();
    // The two devices are above the capacity of the rack.
    let findings = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { Physical.findings(cx, &[ulid_of(&a)]).await })
        })
        .await
        .unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].rule, RACK_POWER);

    // The removal of a device names the rack it was in, so that the run
    // checks the rack again.
    let affected = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                remove(cx, &b).await?;
                Physical.affected(cx, &[ulid_of(&b)]).await
            })
        })
        .await
        .unwrap();
    assert_eq!(affected, [ulid_of(&lab.rack)]);
    // The rack is below its capacity again.
    let findings = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { Physical.findings(cx, &affected).await })
        })
        .await
        .unwrap();
    assert!(findings.is_empty(), "{findings:?}");

    // A move to another rack names the old rack as well.
    let other = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "physical/rack",
                    json!({
                        "physical/rack.name": "r2",
                        "physical/rack.height": 10,
                        "physical/rack.power-capacity": {"value": "1", "unit": "kW"},
                    }),
                )
                .await
            })
        })
        .await
        .unwrap();
    let affected = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                update(
                    cx,
                    &a,
                    json!({"physical/device.rack": other.to_string()}),
                    &[],
                )
                .await?;
                Physical.affected(cx, &[ulid_of(&a)]).await
            })
        })
        .await
        .unwrap();
    assert_eq!(affected, [ulid_of(&lab.rack)]);
}
