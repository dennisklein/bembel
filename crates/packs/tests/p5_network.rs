//! Database tests of the Network pack: the projection of prefixes,
//! addresses and ranges, the pools, `kea-id`, holds and the findings.

mod p5_common;

use bembel_core::command::{PoolSize, Strategy};
use bembel_core::id::{FieldPath, ThingId, WordName};
use bembel_core::{BranchSel, Code, Problem};
use bembel_engine::Pack;
use bembel_engine::pack::{HoldChange, PoolRequest};
use bembel_packs::Network;
use bembel_packs::network::findings::{NO_REVERSE_ZONE, NO_ZONE, PTR_TAKEN, RECORD_INVALID};
use bembel_store::MIGRATOR;
use p5_common::{Fixture, create, hold, hold_row, remove, ulid_of, update};
use serde_json::{Value, json};
use sqlx::PgPool;

fn code(result: Result<impl std::fmt::Debug, Problem>) -> Code {
    result.expect_err("a problem").code
}

/// A VRF, an `is-pool` container 192.0.2.0/24 and a subnet
/// 192.0.2.0/26 in it, on main.
async fn base(fx: &Fixture) -> (ThingId, ThingId, ThingId) {
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            let vrf = create(cx, "network/vrf", json!({"network/vrf.name": "global"})).await?;
            let container = create(
                cx,
                "network/prefix",
                json!({
                    "network/prefix.vrf": vrf.to_string(),
                    "network/prefix.cidr": "192.0.2.0/24",
                    "network/prefix.role": "container",
                    "network/prefix.is-pool": true,
                }),
            )
            .await?;
            let subnet = create(
                cx,
                "network/prefix",
                json!({
                    "network/prefix.vrf": vrf.to_string(),
                    "network/prefix.cidr": "192.0.2.0/26",
                    "network/prefix.role": "subnet",
                }),
            )
            .await?;
            Ok((vrf, container, subnet))
        })
    })
    .await
    .unwrap()
}

fn prefix(vrf: &ThingId, cidr: &str, role: &str) -> Value {
    json!({
        "network/prefix.vrf": vrf.to_string(),
        "network/prefix.cidr": cidr,
        "network/prefix.role": role,
    })
}

fn address(vrf: &ThingId, ip: &str) -> Value {
    json!({"network/address.vrf": vrf.to_string(), "network/address.ip": ip})
}

async fn spans(fx: &mut Fixture, pool: &ThingId) -> Vec<(String, bool)> {
    sqlx::query_as(
        "SELECT (host(lower(span)) || '-' || host(upper(span))), on_main FROM net_span \
         WHERE pool = $1 AND NOT deleted AND hold IS NULL ORDER BY span",
    )
    .bind(pool.uuid())
    .fetch_all(&mut *fx.conn)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_prefix_tree_and_its_pools(pool: PgPool) {
    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, container, subnet) = base(&fx).await;
    // The subnet is a span in the pool of its container.
    assert_eq!(
        spans(&mut fx, &container).await,
        [("192.0.2.0-192.0.2.63".to_owned(), true)]
    );

    // A prefix is unique in its VRF.
    let twice = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(cx, "network/prefix", prefix(&vrf, "192.0.2.0/26", "subnet")).await
            })
        })
        .await;
    assert_eq!(code(twice), Code::PoolOverlap);
    // A subnet has no child prefix.
    let child = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(cx, "network/prefix", prefix(&vrf, "192.0.2.0/28", "subnet")).await
            })
        })
        .await;
    assert_eq!(code(child), Code::ValidationFailed);
    let around = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(cx, "network/prefix", prefix(&vrf, "192.0.2.0/25", "subnet")).await
            })
        })
        .await;
    assert_eq!(code(around), Code::ValidationFailed);
    // Children of a pool container do not overlap.
    let overlap = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "network/prefix",
                    prefix(&vrf, "192.0.2.0/25", "container"),
                )
                .await
            })
        })
        .await;
    assert_eq!(code(overlap), Code::PoolOverlap);

    // A new pool container above the tree takes its direct children into
    // its pool.
    let outer = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let mut wide = prefix(&vrf, "192.0.0.0/22", "container");
                wide["network/prefix.is-pool"] = json!(true);
                create(cx, "network/prefix", wide).await
            })
        })
        .await
        .unwrap();
    assert_eq!(
        spans(&mut fx, &outer).await,
        [("192.0.2.0-192.0.2.255".to_owned(), true)]
    );
    // Another VRF may hold the same CIDR.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            let other = create(cx, "network/vrf", json!({"network/vrf.name": "lab"})).await?;
            create(
                cx,
                "network/prefix",
                prefix(&other, "192.0.2.0/26", "subnet"),
            )
            .await
        })
    })
    .await
    .unwrap();
    // The removal of a container moves its children to the pool of its
    // parent.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async { remove(cx, &container).await })
    })
    .await
    .unwrap();
    assert_eq!(
        spans(&mut fx, &outer).await,
        [("192.0.2.0-192.0.2.63".to_owned(), true)]
    );
    // A subnet with addresses stays.
    let refused = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(cx, "network/address", address(&vrf, "192.0.2.10")).await?;
                remove(cx, &subnet).await
            })
        })
        .await;
    assert_eq!(code(refused), Code::ValidationFailed);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_address_is_unique_in_its_vrf(pool: PgPool) {
    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, subnet) = base(&fx).await;
    let first = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.10")).await })
        })
        .await
        .unwrap();
    let again = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.10")).await })
        })
        .await;
    assert_eq!(code(again), Code::PoolOverlap);
    for (ip, want) in [
        ("192.0.2.0", Code::ValidationFailed),    // network address
        ("192.0.2.63", Code::ValidationFailed),   // broadcast address
        ("192.0.2.100", Code::ValidationFailed),  // in the container only
        ("198.51.100.1", Code::ValidationFailed), // in no prefix
    ] {
        let got = fx
            .write(&BranchSel::Main, |cx| {
                Box::pin(async { create(cx, "network/address", address(&vrf, ip)).await })
            })
            .await;
        assert_eq!(code(got), want, "{ip}");
    }
    // A move frees the old address.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(cx, &first, json!({"network/address.ip": "192.0.2.11"}), &[]).await?;
            create(cx, "network/address", address(&vrf, "192.0.2.10")).await
        })
    })
    .await
    .unwrap();
    assert_eq!(
        spans(&mut fx, &subnet).await,
        [
            ("192.0.2.10-192.0.2.10".to_owned(), true),
            ("192.0.2.11-192.0.2.11".to_owned(), true)
        ]
    );

    // A branch sees main and its own rows.
    let branch = fx.branch("move", None).await;
    let taken = fx
        .write(&branch, |cx| {
            Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.11")).await })
        })
        .await;
    assert_eq!(code(taken), Code::PoolOverlap);
    fx.write(&branch, |cx| {
        Box::pin(async {
            update(cx, &first, json!({"network/address.ip": "192.0.2.12"}), &[]).await?;
            create(cx, "network/address", address(&vrf, "192.0.2.11")).await
        })
    })
    .await
    .unwrap();
    // Main is unchanged; the branch rows hide the main row.
    let rows: Vec<(String, bool, bool)> =
        sqlx::query_as("SELECT host(ip), on_main, deleted FROM net_address ORDER BY on_main, ip")
            .fetch_all(&mut *fx.conn)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [
            ("192.0.2.11".to_owned(), false, false),
            ("192.0.2.12".to_owned(), false, false),
            ("192.0.2.10".to_owned(), true, false),
            ("192.0.2.11".to_owned(), true, false),
        ]
    );
    // The end of the branch removes its rows.
    let main = fx.main_id().await;
    let BranchSel::Id(id) = &branch else {
        unreachable!()
    };
    Network
        .drop_branch(&mut fx.conn, fx.space.id, id.uuid())
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM net_span WHERE branch <> $1")
        .bind(main)
        .fetch_one(&mut *fx.conn)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn ranges_do_not_overlap(pool: PgPool) {
    let fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, subnet) = base(&fx).await;
    let range = |first: &str, last: &str, purpose: &str| {
        json!({
            "network/range.subnet": subnet.to_string(),
            "network/range.first": first,
            "network/range.last": last,
            "network/range.purpose": purpose,
        })
    };
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            create(
                cx,
                "network/range",
                range("192.0.2.40", "192.0.2.62", "dhcp-pool"),
            )
            .await?;
            create(
                cx,
                "network/range",
                range("192.0.2.1", "192.0.2.3", "infrastructure"),
            )
            .await
        })
    })
    .await
    .unwrap();
    let overlap = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "network/range",
                    range("192.0.2.30", "192.0.2.40", "reserved"),
                )
                .await
            })
        })
        .await;
    assert_eq!(code(overlap), Code::PoolOverlap);
    let outside = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "network/range",
                    range("192.0.2.60", "192.0.2.70", "reserved"),
                )
                .await
            })
        })
        .await;
    assert_eq!(code(outside), Code::ValidationFailed);
    // No address in a dhcp-pool range; an infrastructure range is fine.
    let in_pool = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.50")).await })
        })
        .await;
    assert_eq!(code(in_pool), Code::PoolOverlap);
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.2")).await })
    })
    .await
    .unwrap();
}

fn request<'a>(
    pool: &'a ThingId,
    kind: &'a WordName,
    size: Option<&'a PoolSize>,
    span: Option<&'a Value>,
    strategy: Strategy,
) -> PoolRequest<'a> {
    PoolRequest {
        pool,
        pool_kind: kind,
        name: "",
        size,
        span,
        strategy,
        hold: None,
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn pools_choose_spans_with_the_skip_rules(pool: PgPool) {
    let fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, container, subnet) = base(&fx).await;
    let kind: WordName = "network/prefix".parse().unwrap();
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            create(
                cx,
                "network/range",
                json!({
                    "network/range.subnet": subnet.to_string(),
                    "network/range.first": "192.0.2.1",
                    "network/range.last": "192.0.2.4",
                    "network/range.purpose": "reserved",
                }),
            )
            .await?;
            create(
                cx,
                "network/range",
                json!({
                    "network/range.subnet": subnet.to_string(),
                    "network/range.first": "192.0.2.50",
                    "network/range.last": "192.0.2.62",
                    "network/range.purpose": "dhcp-pool",
                }),
            )
            .await?;
            create(cx, "network/address", address(&vrf, "192.0.2.5")).await
        })
    })
    .await
    .unwrap();

    let chosen = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let mut out = Vec::new();
                for strategy in [Strategy::First, Strategy::Last, Strategy::BestFit] {
                    let got = Network
                        .choose_span(cx, &request(&subnet, &kind, None, None, strategy))
                        .await?;
                    out.push(got.unwrap());
                }
                let four = PoolSize::Count(4);
                out.push(
                    Network
                        .choose_span(
                            cx,
                            &request(&subnet, &kind, Some(&four), None, Strategy::BestFit),
                        )
                        .await?
                        .unwrap(),
                );
                // `exact` may take a reserved range.
                let reserved = json!("192.0.2.2");
                out.push(
                    Network
                        .choose_span(
                            cx,
                            &request(&subnet, &kind, None, Some(&reserved), Strategy::Exact),
                        )
                        .await?
                        .unwrap(),
                );
                let slash26 = PoolSize::Text("/26".into());
                out.push(
                    Network
                        .choose_span(
                            cx,
                            &request(&container, &kind, Some(&slash26), None, Strategy::First),
                        )
                        .await?
                        .unwrap(),
                );
                out.push(
                    Network
                        .choose_span(
                            cx,
                            &request(&container, &kind, Some(&slash26), None, Strategy::Last),
                        )
                        .await?
                        .unwrap(),
                );
                Ok(out)
            })
        })
        .await
        .unwrap();
    assert_eq!(
        chosen,
        [
            json!("192.0.2.6"),
            json!("192.0.2.49"),
            json!("192.0.2.6"),
            json!("192.0.2.6-192.0.2.9"),
            json!("192.0.2.2"),
            json!("192.0.2.64/26"),
            json!("192.0.2.192/26"),
        ]
    );
    // `exact` never takes a dhcp-pool range, nor a taken address.
    for span in ["192.0.2.55", "192.0.2.5"] {
        let span = json!(span);
        let got = fx
            .write(&BranchSel::Main, |cx| {
                Box::pin(async {
                    Network
                        .choose_span(
                            cx,
                            &request(&subnet, &kind, None, Some(&span), Strategy::Exact),
                        )
                        .await
                })
            })
            .await;
        assert_eq!(code(got), Code::PoolOverlap);
    }
    let too_many = PoolSize::Count(60);
    let got = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                Network
                    .choose_span(
                        cx,
                        &request(&subnet, &kind, Some(&too_many), None, Strategy::First),
                    )
                    .await
            })
        })
        .await;
    let problem = got.unwrap_err();
    assert_eq!(problem.code, Code::PoolExhausted);
    assert_eq!(problem.extra["free"], "44");
    let bad = PoolSize::Text("/24".into());
    let got = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                Network
                    .choose_span(
                        cx,
                        &request(&container, &kind, Some(&bad), None, Strategy::First),
                    )
                    .await
            })
        })
        .await;
    assert_eq!(code(got), Code::ValidationFailed);
    // A container that is not a pool gives no span.
    let plain = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "network/prefix",
                    prefix(&vrf, "198.51.100.0/24", "container"),
                )
                .await
            })
        })
        .await
        .unwrap();
    let slash26 = PoolSize::Text("/26".into());
    let got = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                Network
                    .choose_span(
                        cx,
                        &request(&plain, &kind, Some(&slash26), None, Strategy::First),
                    )
                    .await
            })
        })
        .await;
    assert_eq!(code(got), Code::ValidationFailed);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn holds_reserve_spans_for_their_branch(pool: PgPool) {
    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, subnet) = base(&fx).await;
    let kind: WordName = "network/prefix".parse().unwrap();
    let mine = fx.branch("mine", None).await;
    let other = fx.branch("other", None).await;
    let BranchSel::Id(mine_id) = mine else {
        unreachable!()
    };
    let author = fx.actor.subject.uuid();
    let hold_id = hold_row(
        &mut fx.conn,
        fx.space.id,
        &subnet,
        "",
        Some(mine_id.uuid()),
        None,
        author,
    )
    .await;
    let held = hold(hold_id, &fx.name, &subnet, "", json!("192.0.2.1"));
    fx.write(&mine, |cx| {
        Box::pin(async {
            let change = HoldChange {
                hold: &held,
                pool: &subnet,
                pool_kind: &kind,
                ended: false,
            };
            assert!(Network.project_hold(cx, &change).await?);
            Ok(())
        })
    })
    .await
    .unwrap();
    // The other branch skips the hold; the branch of the hold takes it.
    let first = fx
        .write(&other, |cx| {
            Box::pin(async {
                Network
                    .choose_span(cx, &request(&subnet, &kind, None, None, Strategy::First))
                    .await
            })
        })
        .await
        .unwrap();
    assert_eq!(first, Some(json!("192.0.2.2")));
    let taken = fx
        .write(&other, |cx| {
            Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.1")).await })
        })
        .await;
    assert_eq!(code(taken), Code::PoolOverlap);
    fx.write(&mine, |cx| {
        Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.1")).await })
    })
    .await
    .unwrap();
    // The end of the hold frees the span.
    fx.write(&mine, |cx| {
        Box::pin(async {
            let change = HoldChange {
                hold: &held,
                pool: &subnet,
                pool_kind: &kind,
                ended: true,
            };
            Network.project_hold(cx, &change).await
        })
    })
    .await
    .unwrap();
    fx.write(&other, |cx| {
        Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.1")).await })
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_join_cuts_the_change_set_hold(pool: PgPool) {
    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, subnet) = base(&fx).await;
    let kind: WordName = "network/prefix".parse().unwrap();
    let cs = uuid::Uuid::new_v4();
    let set_branch = fx.branch("in-set", Some(cs)).await;
    let author = fx.actor.subject.uuid();
    let hold_id = hold_row(
        &mut fx.conn,
        fx.space.id,
        &subnet,
        "",
        None,
        Some(cs),
        author,
    )
    .await;
    let held = hold(
        hold_id,
        &fx.name,
        &subnet,
        "",
        json!("192.0.2.16-192.0.2.31"),
    );
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            let change = HoldChange {
                hold: &held,
                pool: &subnet,
                pool_kind: &kind,
                ended: false,
            };
            Network.project_hold(cx, &change).await
        })
    })
    .await
    .unwrap();
    // A branch of the set takes a span inside the hold.
    let inside = fx
        .write(&set_branch, |cx| {
            Box::pin(async {
                let request = PoolRequest {
                    hold: Some(&held),
                    ..request(&subnet, &kind, None, None, Strategy::Last)
                };
                Network.choose_span(cx, &request).await
            })
        })
        .await
        .unwrap();
    assert_eq!(inside, Some(json!("192.0.2.31")));
    // A command on main may not take it; a join writes it and cuts the
    // hold.
    let command = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.20")).await })
        })
        .await;
    assert_eq!(code(command), Code::PoolOverlap);
    fx.join(|cx| {
        Box::pin(async { create(cx, "network/address", address(&vrf, "192.0.2.20")).await })
    })
    .await
    .unwrap();
    let held: Vec<String> = sqlx::query_scalar(
        "SELECT host(lower(span)) || '-' || host(upper(span)) FROM net_span WHERE hold = $1 \
         ORDER BY span",
    )
    .bind(hold_id)
    .fetch_all(&mut *fx.conn)
    .await
    .unwrap();
    assert_eq!(held, ["192.0.2.16-192.0.2.19", "192.0.2.21-192.0.2.31"]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_pack_sets_kea_id(pool: PgPool) {
    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (_, _, subnet) = base(&fx).await;
    let scope = |extra: Value| {
        let mut v = json!({"network/dhcp-scope.subnet": subnet.to_string()});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        v
    };
    let (a, b) = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let a = create(cx, "network/dhcp-scope", scope(json!({}))).await?;
                let b = create(cx, "network/dhcp-scope", scope(json!({}))).await?;
                Ok((a, b))
            })
        })
        .await
        .unwrap();
    let kea = |values: Option<bembel_core::Values>| {
        values.unwrap()[&"network/dhcp-scope.kea-id".parse().unwrap()].clone()
    };
    let id_a = kea(fx.values(&BranchSel::Main, &a).await);
    let id_b = kea(fx.values(&BranchSel::Main, &b).await);
    assert!(id_a.as_i64().unwrap() >= 1);
    assert_eq!(id_b.as_i64().unwrap(), id_a.as_i64().unwrap() + 1);
    // An update keeps it; a command never sets it.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &a,
                json!({"network/dhcp-scope.servers": ["kea-a"]}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    assert_eq!(kea(fx.values(&BranchSel::Main, &a).await), id_a);
    let set = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { update(cx, &a, json!({"network/dhcp-scope.kea-id": 7}), &[]).await })
        })
        .await;
    assert_eq!(code(set), Code::ValidationFailed);
    let given = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "network/dhcp-scope",
                    scope(json!({"network/dhcp-scope.kea-id": 9})),
                )
                .await
            })
        })
        .await;
    assert_eq!(code(given), Code::ValidationFailed);
    // A scope of a branch takes a new id at once; ids are never reused.
    let branch = fx.branch("scope", None).await;
    let c = fx
        .write(&branch, |cx| {
            Box::pin(async { create(cx, "network/dhcp-scope", scope(json!({}))).await })
        })
        .await
        .unwrap();
    let id_c = kea(fx.values(&branch, &c).await);
    assert_eq!(id_c.as_i64().unwrap(), id_b.as_i64().unwrap() + 1);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn vlans_skip_reserved_vids(pool: PgPool) {
    let fx = Fixture::new(pool, "net", &Network).await;
    let kind: WordName = "network/vlan-domain".parse().unwrap();
    let (domain, chosen) = fx
        .write(&BranchSel::Main, |cx| Box::pin(async {
            let domain = create(
                cx,
                "network/vlan-domain",
                json!({"network/vlan-domain.name": "campus", "network/vlan-domain.reserved": "1-9,4000-4094"}),
            )
            .await?;
            let first = Network
                .choose_span(cx, &request(&domain, &kind, None, None, Strategy::First))
                .await?;
            let last = Network
                .choose_span(cx, &request(&domain, &kind, None, None, Strategy::Last))
                .await?;
            Ok((domain, vec![first.unwrap(), last.unwrap()]))
        }))
        .await
        .unwrap();
    assert_eq!(
        chosen,
        [
            json!({"from": 10, "to": 10}),
            json!({"from": 3999, "to": 3999})
        ]
    );
    let reserved = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "network/vlan",
                    json!({"network/vlan.domain": domain.to_string(), "network/vlan.vid": 4001}),
                )
                .await
            })
        })
        .await;
    assert_eq!(code(reserved), Code::PoolOverlap);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn dns_findings(pool: PgPool) {
    let fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, subnet) = base(&fx).await;
    let (other, a, b, bad, ok, cname) = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                let zone = create(
                cx,
                "network/zone",
                json!({"network/zone.name": "example.org", "network/zone.ns": ["ns1.example.org"]}),
            )
            .await?;
                create(
                    cx,
                    "network/zone",
                    json!({"network/zone.reverse-of": "192.0.2.0/24"}),
                )
                .await?;
                let other_vrf =
                    create(cx, "network/vrf", json!({"network/vrf.name": "lab"})).await?;
                create(
                    cx,
                    "network/prefix",
                    prefix(&other_vrf, "192.0.2.0/26", "subnet"),
                )
                .await?;
                let other = create(
                    cx,
                    "network/prefix",
                    prefix(&vrf, "198.51.100.0/24", "subnet"),
                )
                .await?;
                let mut a = address(&vrf, "192.0.2.10");
                a["network/address.fqdn"] = json!("web.example.org");
                let a = create(cx, "network/address", a).await?;
                let mut b = address(&other_vrf, "192.0.2.10");
                b["network/address.fqdn"] = json!("web.example.net");
                let b = create(cx, "network/address", b).await?;
                let record = |name: &str, rtype: &str, data: &str| {
                    json!({
                        "network/dns-record.zone": zone.to_string(),
                        "network/dns-record.name": name,
                        "network/dns-record.type": rtype,
                        "network/dns-record.data": data,
                    })
                };
                let bad = create(cx, "network/dns-record", record("web", "CNAME", "www")).await?;
                let ok = create(cx, "network/dns-record", record("www", "CNAME", "web")).await?;
                let cname = create(
                    cx,
                    "network/dns-record",
                    record("mail", "MX", "10 mail.example.org."),
                )
                .await?;
                Ok((other, a, b, bad, ok, cname))
            })
        })
        .await
        .unwrap();
    let things: Vec<_> = [&subnet, &other, &a, &b, &bad, &ok, &cname]
        .into_iter()
        .map(ulid_of)
        .collect();
    let findings = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { Network.findings(cx, &things).await })
        })
        .await
        .unwrap();
    let mut got: Vec<(String, String)> = findings
        .iter()
        .map(|f| (f.thing.to_string(), f.rule.clone()))
        .collect();
    got.sort();
    let mut want = vec![
        (other.to_string(), NO_REVERSE_ZONE.to_owned()),
        (b.to_string(), NO_ZONE.to_owned()),
        (a.to_string(), PTR_TAKEN.to_owned()),
        (b.to_string(), PTR_TAKEN.to_owned()),
        (bad.to_string(), RECORD_INVALID.to_owned()),
    ];
    want.sort();
    assert_eq!(got, want);
    let stop = findings.iter().find(|f| f.rule == RECORD_INVALID).unwrap();
    assert!(stop.message.contains("other data"), "{}", stop.message);
}

/// Runs a batch on main as a service with a direct-main policy for
/// addresses.
async fn on_main(
    fx: &Fixture,
    service: &bembel_core::access::Actor,
    commands: Value,
) -> bembel_core::Result<bembel_core::CommandResult> {
    let batch: bembel_core::CommandBatch =
        serde_json::from_value(json!({"commands": commands})).unwrap();
    fx.engine
        .submit(service, &fx.name, &BranchSel::Main, batch)
        .await
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_released_address_stays_deprecated_for_its_grace(pool: PgPool) {
    use bembel_core::Clock;
    use bembel_core::access::SubjectKind;

    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, subnet) = base(&fx).await;
    let service = {
        let id =
            bembel_testkit::db::subject(&mut fx.conn, SubjectKind::Service, "ipam", None).await;
        sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
            .bind(fx.space.id)
            .bind(json!({"direct_main": [{"service": "ipam", "kinds": ["network/address"]}]}))
            .execute(&mut *fx.conn)
            .await
            .unwrap();
        bembel_testkit::db::session(id)
    };
    let made = on_main(
        &fx,
        &service,
        json!([
            {"op": "record.create", "kind": "network/address",
             "set": {"network/address.vrf": vrf.to_string()}},
            {"op": "pool.allocate", "pool": subnet.to_string(), "holder": "$0", "size": 1}
        ]),
    )
    .await
    .unwrap();
    let addr: ThingId = made.events[0].subject.as_deref().unwrap().parse().unwrap();
    let ip = made.events[1].data["span"].clone();
    assert_eq!(ip, json!("192.0.2.1"));

    // A release without `grace` takes the default of the pack: P7D.
    let released = on_main(
        &fx,
        &service,
        json!([{"op": "pool.release", "pool": subnet.to_string(), "holder": addr.to_string()}]),
    )
    .await
    .unwrap();
    assert_eq!(
        released.events[0].data["set"],
        json!({"network/address.status": "deprecated"})
    );
    let values = fx.values(&BranchSel::Main, &addr).await.unwrap();
    assert_eq!(
        values[&"network/address.ip".parse::<FieldPath>().unwrap()],
        ip
    );
    assert_eq!(
        values[&"network/address.status".parse::<FieldPath>().unwrap()],
        "deprecated"
    );
    let status: String =
        sqlx::query_scalar("SELECT status FROM net_address WHERE thing = $1 AND on_main")
            .bind(addr.uuid())
            .fetch_one(&mut *fx.conn)
            .await
            .unwrap();
    assert_eq!(status, "deprecated");
    let (expires, holder): (bembel_core::Timestamp, Option<uuid::Uuid>) =
        sqlx::query_as("SELECT expires_at, holder FROM hold WHERE state = 'active' AND pool = $1")
            .bind(subnet.uuid())
            .fetch_one(&mut *fx.conn)
            .await
            .unwrap();
    assert_eq!(expires, fx.clock.now() + chrono::TimeDelta::days(7));
    assert_eq!(holder, Some(addr.uuid()));
    // The address keeps its span: the pool gives the next one.
    let next = on_main(
        &fx,
        &service,
        json!([
            {"op": "record.create", "kind": "network/address",
             "set": {"network/address.vrf": vrf.to_string()}},
            {"op": "pool.allocate", "pool": subnet.to_string(), "holder": "$0", "size": 1}
        ]),
    )
    .await
    .unwrap();
    assert_eq!(next.events[1].data["span"], json!("192.0.2.2"));
    let twice = on_main(
        &fx,
        &service,
        json!([{"op": "pool.release", "pool": subnet.to_string(), "holder": addr.to_string()}]),
    )
    .await;
    assert_eq!(code(twice), Code::ValidationFailed);

    // After the grace the reaper retires the address and frees its span.
    fx.clock.advance(chrono::TimeDelta::days(6));
    assert_eq!(fx.engine.expire_holds().await.unwrap(), 0);
    fx.clock.advance(chrono::TimeDelta::days(2));
    assert_eq!(fx.engine.expire_holds().await.unwrap(), 1);
    let state: String = sqlx::query_scalar("SELECT state FROM thing WHERE ulid = $1")
        .bind(addr.uuid())
        .fetch_one(&mut *fx.conn)
        .await
        .unwrap();
    assert_eq!(state, "retired");
    assert!(fx.values(&BranchSel::Main, &addr).await.is_none());
    let again = on_main(
        &fx,
        &service,
        json!([
            {"op": "record.create", "kind": "network/address",
             "set": {"network/address.vrf": vrf.to_string()}},
            {"op": "pool.allocate", "pool": subnet.to_string(), "holder": "$0", "size": 1}
        ]),
    )
    .await
    .unwrap();
    assert_eq!(again.events[1].data["span"], ip);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn an_address_in_use_again_outlives_its_grace(pool: PgPool) {
    use bembel_core::access::SubjectKind;

    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, subnet) = base(&fx).await;
    let service = {
        let id =
            bembel_testkit::db::subject(&mut fx.conn, SubjectKind::Service, "ipam", None).await;
        sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
            .bind(fx.space.id)
            .bind(json!({"direct_main": [{"service": "ipam", "kinds": ["network/address"]}]}))
            .execute(&mut *fx.conn)
            .await
            .unwrap();
        bembel_testkit::db::session(id)
    };
    let made = on_main(
        &fx,
        &service,
        json!([
            {"op": "record.create", "kind": "network/address",
             "set": {"network/address.vrf": vrf.to_string()}},
            {"op": "pool.allocate", "pool": subnet.to_string(), "holder": "$0", "size": 1},
            {"op": "pool.release", "pool": subnet.to_string(), "holder": "$0", "grace": "P1D"}
        ]),
    )
    .await
    .unwrap();
    let addr: ThingId = made.events[0].subject.as_deref().unwrap().parse().unwrap();
    on_main(
        &fx,
        &service,
        json!([{"op": "record.update", "thing": addr.to_string(),
                "set": {"network/address.status": "allocated"}}]),
    )
    .await
    .unwrap();
    fx.clock.advance(chrono::TimeDelta::days(2));
    assert_eq!(fx.engine.expire_holds().await.unwrap(), 1);
    let values = fx.values(&BranchSel::Main, &addr).await.unwrap();
    assert_eq!(
        values[&"network/address.status".parse::<FieldPath>().unwrap()],
        "allocated"
    );
}

/// The first free /26 of a pool.
async fn first_free(fx: &Fixture, pool: &ThingId) -> Value {
    let kind: WordName = "network/prefix".parse().unwrap();
    let size = PoolSize::Text("/26".into());
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            Network
                .choose_span(
                    cx,
                    &request(pool, &kind, Some(&size), None, Strategy::First),
                )
                .await
        })
    })
    .await
    .unwrap()
    .unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_prefix_that_moves_re_places_its_children(pool: PgPool) {
    let mut fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, container, subnet) = base(&fx).await;
    assert_eq!(
        spans(&mut fx, &container).await,
        [("192.0.2.0-192.0.2.63".to_owned(), true)]
    );
    assert_eq!(first_free(&fx, &container).await, json!("192.0.2.64/26"));

    // Another VRF for the container: the child stays in its own VRF, so
    // it leaves the pool.
    let lab = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { create(cx, "network/vrf", json!({"network/vrf.name": "lab"})).await })
        })
        .await
        .unwrap();
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &container,
                json!({"network/prefix.vrf": lab.to_string()}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    assert!(spans(&mut fx, &container).await.is_empty());
    assert_eq!(first_free(&fx, &container).await, json!("192.0.2.0/26"));

    // Back in the VRF of the child: the pool holds the child again.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &container,
                json!({"network/prefix.vrf": vrf.to_string()}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    assert_eq!(
        spans(&mut fx, &container).await,
        [("192.0.2.0-192.0.2.63".to_owned(), true)]
    );

    // Another CIDR for the container: the child is outside it now.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            update(
                cx,
                &container,
                json!({"network/prefix.cidr": "198.51.100.0/24"}),
                &[],
            )
            .await
        })
    })
    .await
    .unwrap();
    assert!(spans(&mut fx, &container).await.is_empty());
    assert_eq!(first_free(&fx, &container).await, json!("198.51.100.0/26"));
    // The free space of the old range takes a new subnet.
    fx.write(&BranchSel::Main, |cx| {
        Box::pin(async {
            create(
                cx,
                "network/prefix",
                prefix(&vrf, "192.0.2.64/26", "subnet"),
            )
            .await
        })
    })
    .await
    .unwrap();
    // The old child keeps its place in the tree.
    let child: Option<String> = sqlx::query_scalar(
        "SELECT host(lower(span)) FROM net_span WHERE holder = $1 AND NOT deleted",
    )
    .bind(subnet.uuid())
    .fetch_optional(&mut *fx.conn)
    .await
    .unwrap();
    assert_eq!(child, None);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_changed_address_names_its_ptr_partner(pool: PgPool) {
    let fx = Fixture::new(pool, "net", &Network).await;
    let (vrf, _, _) = base(&fx).await;
    let (a, b, c, d) = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                create(
                    cx,
                    "network/zone",
                    json!({"network/zone.reverse-of": "192.0.2.0/24"}),
                )
                .await?;
                let lab = create(cx, "network/vrf", json!({"network/vrf.name": "lab"})).await?;
                create(cx, "network/prefix", prefix(&lab, "192.0.2.0/26", "subnet")).await?;
                let named = |vrf: &ThingId, ip: &str, fqdn: &str| {
                    let mut values = address(vrf, ip);
                    values["network/address.fqdn"] = json!(fqdn);
                    values
                };
                let a = create(
                    cx,
                    "network/address",
                    named(&vrf, "192.0.2.10", "web.example.org"),
                )
                .await?;
                let b = create(
                    cx,
                    "network/address",
                    named(&lab, "192.0.2.10", "web.example.net"),
                )
                .await?;
                let c = create(
                    cx,
                    "network/address",
                    named(&vrf, "192.0.2.20", "db.example.org"),
                )
                .await?;
                let d = create(
                    cx,
                    "network/address",
                    named(&lab, "192.0.2.20", "db.example.net"),
                )
                .await?;
                Ok((a, b, c, d))
            })
        })
        .await
        .unwrap();
    let taken = |findings: &[bembel_core::record::Finding]| {
        let mut out: Vec<String> = findings
            .iter()
            .filter(|f| f.rule == PTR_TAKEN)
            .map(|f| f.thing.to_string())
            .collect();
        out.sort();
        out
    };
    let all: Vec<_> = [&a, &b, &c, &d].into_iter().map(ulid_of).collect();
    let findings = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { Network.findings(cx, &all).await })
        })
        .await
        .unwrap();
    let mut both = vec![a.to_string(), b.to_string(), c.to_string(), d.to_string()];
    both.sort();
    assert_eq!(taken(&findings), both);

    // The removal of an address names the other address with its IP.
    let affected = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                remove(cx, &b).await?;
                Network.affected(cx, &[ulid_of(&b)]).await
            })
        })
        .await
        .unwrap();
    assert_eq!(affected, [ulid_of(&a)]);
    // A new IP names the partner of the old IP.
    let moved = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async {
                update(cx, &d, json!({"network/address.ip": "192.0.2.21"}), &[]).await?;
                Network.affected(cx, &[ulid_of(&d)]).await
            })
        })
        .await
        .unwrap();
    assert_eq!(moved, [ulid_of(&c)]);
    // The stop findings of both partners are gone.
    let findings = fx
        .write(&BranchSel::Main, |cx| {
            Box::pin(async { Network.findings(cx, &[ulid_of(&a), ulid_of(&c)]).await })
        })
        .await
        .unwrap();
    assert_eq!(taken(&findings), Vec::<String>::new());
}
