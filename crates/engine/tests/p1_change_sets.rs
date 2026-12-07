//! Change sets across spaces against the database.

mod p1_support;

use bembel_core::BranchSel;
use bembel_core::branch::{BranchState, ChangeSetState, HoldState};
use bembel_core::dto::branches::{
    BranchCreate, ChangeSetAddSpace, ChangeSetCreate, ChangeSetsQuery, Reason,
};
use bembel_store::MIGRATOR;
use p1_support::Fx;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_state_derives_from_the_branches(pool: PgPool) {
    let cfg = Fx::new(pool.clone(), "cfg").await;
    let net = Fx::new(pool.clone(), "net").await;
    let ada = &cfg.ada;
    let set = cfg
        .engine
        .change_set_create(
            ada,
            ChangeSetCreate {
                title: "Rack 12".into(),
                external_ref: Some("https://example.org/issues/12".into()),
                spaces: vec![cfg.name.clone(), net.name.clone()],
                branches: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(set.state, ChangeSetState::Open);
    assert_eq!(set.branches.len(), 2);
    assert!(set.branches.iter().all(|b| b.change_set == Some(set.id)));

    let in_cfg = set.branches.iter().find(|b| b.space == cfg.name).unwrap();
    cfg.create_on(in_cfg, "test/item", json!({"test/item.a": "x"}))
        .await;
    cfg.review_and_join(in_cfg).await;
    let got = cfg.engine.change_set_get(ada, &set.id).await.unwrap();
    assert_eq!(got.state, ChangeSetState::Joining);

    let in_net = set.branches.iter().find(|b| b.space == net.name).unwrap();
    net.engine
        .branch_close(ada, &net.name, &BranchSel::Id(in_net.id), Reason::default())
        .await
        .unwrap();
    let got = cfg.engine.change_set_get(ada, &set.id).await.unwrap();
    assert_eq!(got.state, ChangeSetState::Joined);

    // A joined set takes no new space.
    let dns = Fx::new(pool.clone(), "dns").await;
    let refused = cfg
        .engine
        .change_set_add_space(
            ada,
            &set.id,
            ChangeSetAddSpace {
                space: dns.name.clone(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code.status(), 422);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn stop_closes_the_branches_and_releases_the_holds(pool: PgPool) {
    let cfg = Fx::new(pool.clone(), "cfg").await;
    let net = Fx::new(pool.clone(), "net").await;
    let dns = Fx::new(pool.clone(), "dns").await;
    let ada = &cfg.ada;
    let open = net
        .engine
        .branch_create(
            ada,
            &net.name,
            BranchCreate {
                name: "net/prep".into(),
                visibility: None,
                change_set: None,
            },
        )
        .await
        .unwrap();
    let set = cfg
        .engine
        .change_set_create(
            ada,
            ChangeSetCreate {
                title: "Rack 14".into(),
                external_ref: None,
                spaces: vec![cfg.name.clone()],
                branches: vec![open.id],
            },
        )
        .await
        .unwrap();
    assert_eq!(set.branches.len(), 2);

    // One branch for each space.
    let twice = cfg
        .engine
        .change_set_add_space(
            ada,
            &set.id,
            ChangeSetAddSpace {
                space: net.name.clone(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(twice.code.status(), 422);
    let added = cfg
        .engine
        .change_set_add_space(
            ada,
            &set.id,
            ChangeSetAddSpace {
                space: dns.name.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(added.change_set, Some(set.id));
    let set = cfg.engine.change_set_get(ada, &set.id).await.unwrap();
    assert_eq!(set.branches.len(), 3);

    // A hold of the set in a space, with its pool thing and its span.
    let hold = Uuid::new_v4();
    let pool_thing = Uuid::new_v4();
    let pool_id = net
        .engine
        .thing_id(
            &net.name,
            &"config/host".parse().unwrap(),
            bembel_core::id::from_uuid(pool_thing),
        )
        .unwrap();
    sqlx::query(
        "INSERT INTO thing (ulid, id_text, home_space, kind, state) \
         VALUES ($1, $2, $3, 'config/host', 'active')",
    )
    .bind(pool_thing)
    .bind(pool_id.to_string())
    .bind(net.space.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO hold_span (hold, span) VALUES ($1, $2)")
        .bind(hold)
        .bind(json!({"from": 10, "to": 19}))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO hold (id, space, pool, change_set, created_by, expires_at, state) \
         VALUES ($1, $2, $3, $4, $5, now() + interval '1 day', 'active')",
    )
    .bind(hold)
    .bind(net.space.id)
    .bind(pool_thing)
    .bind(set.id.uuid())
    .bind(ada.subject.uuid())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pool_span (space, branch, on_main, pool, span, hold) \
         VALUES ($1, $2, true, $3, int8range(10, 20), $4)",
    )
    .bind(net.space.id)
    .bind(net.main)
    .bind(pool_thing)
    .bind(hold)
    .execute(&pool)
    .await
    .unwrap();
    let got = cfg.engine.change_set_get(ada, &set.id).await.unwrap();
    assert_eq!(got.holds.len(), 1);
    assert_eq!(got.holds[0].state, HoldState::Active);
    assert_eq!(got.holds[0].span, json!({"from": 10, "to": 19}));

    let stopped = cfg
        .engine
        .change_set_stop(
            ada,
            &set.id,
            Reason {
                reason: Some("cancelled".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(stopped.state, ChangeSetState::Stopped);
    assert!(stopped.stopped_at.is_some());
    assert!(
        stopped
            .branches
            .iter()
            .all(|b| b.state == BranchState::Closed)
    );
    assert_eq!(stopped.holds[0].state, HoldState::Released);
    let (spans,): (i64,) = sqlx::query_as("SELECT count(*) FROM pool_span WHERE hold = $1")
        .bind(hold)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(spans, 0);
    let (gap_free,): (bool,) = sqlx::query_as(
        "SELECT bool_and(n = last_seq) FROM (SELECT s.last_seq, \
         (SELECT count(*) FROM event e WHERE e.space = s.id) AS n FROM space s) t",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(gap_free);

    let page = cfg
        .engine
        .change_set_list(ada, ChangeSetsQuery::default())
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let none = cfg
        .engine
        .change_set_list(
            ada,
            ChangeSetsQuery {
                state: Some(ChangeSetState::Open),
                ..ChangeSetsQuery::default()
            },
        )
        .await
        .unwrap();
    assert!(none.items.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn branches_list_hides_private_branches(pool: PgPool) {
    let cfg = Fx::new(pool.clone(), "cfg").await;
    let mut conn = cfg.conn().await;
    let bob = p1_support::person(&mut conn, "bob").await;
    let private = cfg
        .engine
        .branch_create(
            &cfg.ada,
            &cfg.name,
            BranchCreate {
                name: "ada/draft".into(),
                visibility: Some(bembel_core::branch::Visibility::Private),
                change_set: None,
            },
        )
        .await
        .unwrap();
    cfg.branch("ada/open").await;
    let query = bembel_core::dto::branches::BranchesQuery::default();
    let mine = cfg
        .engine
        .branch_list(&cfg.ada, &cfg.name, query.clone())
        .await
        .unwrap();
    assert_eq!(mine.items.len(), 3);
    let theirs = cfg
        .engine
        .branch_list(&bob, &cfg.name, query)
        .await
        .unwrap();
    assert_eq!(theirs.items.len(), 2);
    let hidden = cfg
        .engine
        .branch_get(&bob, &cfg.name, &BranchSel::Id(private.id))
        .await
        .unwrap_err();
    assert_eq!(hidden.code.status(), 404);
    // A taken name is refused.
    let taken = cfg
        .engine
        .branch_create(
            &cfg.ada,
            &cfg.name,
            BranchCreate {
                name: "ada/open".into(),
                visibility: None,
                change_set: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(taken.code.status(), 422);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn diff_and_evidence_show_the_branch(pool: PgPool) {
    let cfg = Fx::new(pool.clone(), "cfg").await;
    let x = cfg
        .create_main("test/item", json!({"test/item.a": "x"}))
        .await;
    let branch = cfg.branch("dns/fix-1").await;
    let sel = BranchSel::Id(branch.id);
    cfg.edit(
        &sel,
        &x,
        Some(p1_support::values(json!({"test/item.a": "y"}))),
    )
    .await;
    cfg.create_on(&branch, "test/item", json!({"test/item.b": "z"}))
        .await;
    let diff = cfg
        .engine
        .branch_diff(&cfg.ada, &cfg.name, &sel, Default::default())
        .await
        .unwrap();
    assert_eq!(diff.items.len(), 2);
    let first = serde_json::to_value(&diff.items).unwrap();
    assert!(
        first
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["base"] == json!({"test/item.a": "x"})
                && i["ours"] == json!({"test/item.a": "y"}))
    );
    let page = cfg
        .engine
        .branch_diff(
            &cfg.ada,
            &cfg.name,
            &sel,
            bembel_core::page::PageParams {
                page_size: Some(1),
                page_token: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let next = cfg
        .engine
        .branch_diff(
            &cfg.ada,
            &cfg.name,
            &sel,
            bembel_core::page::PageParams {
                page_size: Some(1),
                page_token: page.next_page_token.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(next.items.len(), 1);
    assert_ne!(next.items, page.items);

    let evidence = cfg
        .engine
        .evidence_add(
            &cfg.ada,
            &cfg.name,
            &sel,
            bembel_core::dto::branches::EvidenceAdd {
                title: "Check run".into(),
                media: "text/uri-list".into(),
                body: "https://example.org/runs/1".into(),
            },
        )
        .await
        .unwrap();
    let bad = cfg
        .engine
        .evidence_add(
            &cfg.ada,
            &cfg.name,
            &sel,
            bembel_core::dto::branches::EvidenceAdd {
                title: "Bad".into(),
                media: "image/png".into(),
                body: String::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(bad.code.status(), 422);
    let list = cfg
        .engine
        .evidence_list(&cfg.ada, &cfg.name, &sel, Default::default())
        .await
        .unwrap();
    assert_eq!(list.items, vec![evidence]);
}
