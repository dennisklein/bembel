//! The role table of `design/access` through the real access evaluation:
//! grants in the database, tokens and sessions, the registry check and the
//! engine check. Also the access rules of change sets and holds.

mod p6_common;

use bembel_core::access::{AuthKind, TokenKind};
use bembel_core::event::EventType;
use bembel_core::{
    Actor, BranchId, BranchSel, CommandBatch, Origin, Scope, SpaceName, SubjectId, SubjectKind,
};
use bembel_engine::word_commands;
use bembel_server::auth::session::Kind;
use bembel_store::sqlx::{self, PgPool};
use bembel_testkit::{db, fixtures};
use chrono::TimeDelta;
use http::StatusCode;
use p6_common::*;
use serde_json::{Value, json};

const ITEM: &str = "
word: kind
name: infra/item
description: An item.
fields:
  name: {type: string}
";

const RACK: &str = "
word: kind
name: infra/rack
description: A rack with a front of height units.
fields:
  height: {type: integer}
pools:
  front: {min: 1, max: height}
";

/// The service scopes that a service token can have.
const SERVICE_SCOPES: &[&str] = &["read", "write", "observe", "main", "pull", "enroll"];

/// The landscape of these tests: the team `infra` owns `cfg`; `alice` is
/// in `infra`. `cfg` has the kinds `infra/item` and `infra/rack`.
struct World {
    state: bembel_server::AppState,
    alice: SubjectId,
    cfg: i16,
    net: i16,
}

async fn world(pool: PgPool) -> World {
    let state = state(pool, config(None));
    let mut conn = conn(&state).await;
    let infra = db::team(&mut conn, "infra").await;
    let cfg = db::space(&mut conn, "cfg", &infra, &[]).await.id;
    let net = db::space(&mut conn, "net", &infra, &[]).await.id;
    let alice = person(&mut conn, "alice").await;
    db::join_team(&mut conn, alice, &infra).await;
    let space: SpaceName = "cfg".parse().unwrap();
    state
        .engine
        .write(&db::session(alice), &space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                for yaml in [ITEM, RACK] {
                    let name = fixtures::declaration(yaml).name().clone();
                    let seq = cx
                        .emit(EventType::WordChanged, None, Some(&name), json!({}))
                        .await?;
                    word_commands::put_word(cx, fixtures::word(yaml, seq)).await?;
                }
                Ok(())
            })
        })
        .await
        .expect("words");
    World {
        state,
        alice,
        cfg,
        net,
    }
}

/// Names the services in the direct-main policy of `cfg`.
async fn direct_main(w: &World, services: &[&str]) {
    let entries: Vec<Value> = services
        .iter()
        .map(|s| json!({"service": s, "kinds": ["infra/item", "infra/rack"]}))
        .collect();
    let mut c = conn(&w.state).await;
    sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
        .bind(w.cfg)
        .bind(json!({"direct_main": entries}))
        .execute(&mut *c)
        .await
        .expect("settings");
}

/// A branch of `alice` in `cfg` with `space` visibility.
async fn open_branch(w: &World, name: &str) -> String {
    let alice = session(&w.state, w.alice, Kind::Cli).await;
    let reply = post(
        &w.state,
        "/v1/spaces/cfg/branches",
        &alice,
        json!({"name": name}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().to_owned()
}

fn create_item() -> Value {
    json!({"commands": [{"op": "record.create", "kind": "infra/item",
                         "set": {"infra/item.name": "a"}}]})
}

/// Who holds a role.
#[derive(Debug, Clone, Copy)]
enum Holder {
    /// A person with a CLI session: all scopes.
    Person,
    /// A service with a token of these scopes, named in the direct-main
    /// policy or not.
    Service(&'static [&'static str], bool),
    /// An agent of a person, with a token of `read` and `write`.
    Agent,
}

/// One row: the holder, its role (`None`: no grant; `admin` is a landscape
/// grant), and the status on a branch of another person and on main.
struct Row {
    label: &'static str,
    holder: Holder,
    role: Option<&'static str>,
    branch: u16,
    main: u16,
}

const fn row(
    label: &'static str,
    holder: Holder,
    role: Option<&'static str>,
    branch: u16,
    main: u16,
) -> Row {
    Row {
        label,
        holder,
        role,
        branch,
        main,
    }
}

/// The role table of `design/access#roles` for `commands.submit`. A branch
/// needs `branch.write`; main needs `main.write`, which only `writer` gives
/// and only to a service in the direct-main policy.
const TABLE: &[Row] = &[
    row("viewer", Holder::Person, Some("viewer"), 403, 403),
    row("editor", Holder::Person, Some("editor"), 200, 403),
    row("owner", Holder::Person, Some("owner"), 200, 403),
    row("admin", Holder::Person, Some("admin"), 200, 403),
    // Service roles have no effect for a person.
    row(
        "person-observer",
        Holder::Person,
        Some("observer"),
        404,
        404,
    ),
    row("person-writer", Holder::Person, Some("writer"), 404, 404),
    row("person-puller", Holder::Person, Some("puller"), 404, 404),
    row(
        "person-enroller",
        Holder::Person,
        Some("enroller"),
        404,
        404,
    ),
    row("person-none", Holder::Person, None, 404, 404),
    row(
        "svc-viewer",
        Holder::Service(SERVICE_SCOPES, true),
        Some("viewer"),
        403,
        403,
    ),
    row(
        "svc-editor",
        Holder::Service(SERVICE_SCOPES, true),
        Some("editor"),
        200,
        403,
    ),
    row(
        "svc-owner",
        Holder::Service(SERVICE_SCOPES, true),
        Some("owner"),
        200,
        403,
    ),
    row(
        "svc-observer",
        Holder::Service(SERVICE_SCOPES, true),
        Some("observer"),
        403,
        403,
    ),
    row(
        "svc-writer",
        Holder::Service(SERVICE_SCOPES, true),
        Some("writer"),
        403,
        200,
    ),
    row(
        "svc-puller",
        Holder::Service(SERVICE_SCOPES, true),
        Some("puller"),
        404,
        404,
    ),
    row(
        "svc-enroller",
        Holder::Service(SERVICE_SCOPES, true),
        Some("enroller"),
        404,
        404,
    ),
    // The scope `main` and the direct-main policy limit a writer.
    row(
        "svc-writer-no-main-scope",
        Holder::Service(&["read", "write", "observe"], true),
        Some("writer"),
        403,
        403,
    ),
    row(
        "svc-writer-no-policy",
        Holder::Service(SERVICE_SCOPES, false),
        Some("writer"),
        403,
        403,
    ),
    // An agent of an owner: never on main, only on its own branches.
    row("agent-of-owner", Holder::Agent, Some("owner"), 403, 403),
];

/// The status and the code of an answer of the engine.
fn status_of<T>(result: &bembel_core::Result<T>) -> (u16, String) {
    match result {
        Ok(_) => (200, String::new()),
        Err(problem) => (problem.status, problem.code.as_str().to_owned()),
    }
}

fn expected_code(status: u16) -> &'static str {
    match status {
        403 => "permission.denied",
        404 => "not-found",
        _ => "",
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn the_role_table_for_commands_on_main_and_a_branch(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let policy: Vec<&str> = TABLE
        .iter()
        .filter(|r| matches!(r.holder, Holder::Service(_, true)))
        .map(|r| r.label)
        .collect();
    direct_main(&w, &policy).await;
    let branch = open_branch(&w, "alice/work").await;
    let space: SpaceName = "cfg".parse().unwrap();
    let on_branch = BranchSel::Id(branch.parse::<BranchId>().unwrap());

    for row in TABLE {
        let mut c = conn(s).await;
        // The cred for the router and the actor for the engine.
        let (cred, actor) = match row.holder {
            Holder::Person => {
                let id = person(&mut c, row.label).await;
                if let Some(role) = row.role {
                    let place = (role != "admin").then_some(w.cfg);
                    db::grant(&mut c, id, role, place).await;
                }
                (session(s, id, Kind::Cli).await, db::session(id))
            }
            Holder::Service(scopes, _) => {
                let id = service(&mut c, row.label, w.cfg).await;
                if let Some(role) = row.role {
                    db::grant(&mut c, id, role, Some(w.cfg)).await;
                }
                let (token, _) = mint(
                    &mut c,
                    id,
                    TokenKind::Service,
                    scopes,
                    None,
                    TimeDelta::days(1),
                )
                .await;
                let actor = Actor {
                    auth: AuthKind::Token(TokenKind::Service),
                    origin: Origin::Cli,
                    scopes: scopes.iter().map(|t| t.parse::<Scope>().unwrap()).collect(),
                    ..db::session(id)
                };
                (Cred::Bearer(token), actor)
            }
            Holder::Agent => {
                let owner = person(&mut c, &format!("{}-person", row.label)).await;
                if let Some(role) = row.role {
                    db::grant(&mut c, owner, role, Some(w.cfg)).await;
                }
                let handle = format!("{}/helper", row.label);
                let id = db::subject(&mut c, SubjectKind::Agent, &handle, Some(owner)).await;
                let scopes = ["read", "write"];
                let (token, _) = mint(
                    &mut c,
                    id,
                    TokenKind::Agent,
                    &scopes,
                    None,
                    TimeDelta::days(1),
                )
                .await;
                let actor = Actor {
                    acts_for: Some(owner),
                    auth: AuthKind::Token(TokenKind::Agent),
                    origin: Origin::Mcp,
                    scopes: [Scope::Read, Scope::Write].into(),
                    ..db::session(id)
                };
                (Cred::Bearer(token), actor)
            }
        };
        drop(c);

        for (where_, sel, path, want) in [
            (
                "branch",
                &on_branch,
                format!("/v1/spaces/cfg/branches/{branch}/commands"),
                row.branch,
            ),
            (
                "main",
                &BranchSel::Main,
                "/v1/spaces/cfg/branches/main/commands".to_owned(),
                row.main,
            ),
        ] {
            // The engine alone, as a dry run: it must agree with the table.
            let mut batch: CommandBatch = serde_json::from_value(create_item()).unwrap();
            batch.dry_run = true;
            let (status, code) = status_of(&s.engine.submit(&actor, &space, sel, batch).await);
            assert_eq!(
                (status, code.as_str()),
                (want, expected_code(want)),
                "engine: {} on {where_}",
                row.label
            );
            // The router: the registry check, then the engine.
            let reply = post(s, &path, &cred, create_item()).await;
            assert_eq!(
                (reply.status.as_u16(), reply.code()),
                (want, expected_code(want)),
                "router: {} on {where_}: {:?}",
                row.label,
                reply.body
            );
            if want == 403 {
                assert!(
                    reply.body["required_permission"].is_string(),
                    "{}: {:?}",
                    row.label,
                    reply.body
                );
            }
        }
    }
    // The writes that passed are on main and on the branch.
    let mut c = conn(s).await;
    let (on_main,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM record r JOIN branch b ON b.id = r.branch \
         WHERE b.space = $1 AND b.is_main",
    )
    .bind(w.cfg)
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(
        on_main,
        TABLE.iter().filter(|r| r.main == 200).count() as i64
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_writer_service_writes_main_with_its_token(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    direct_main(&w, &["dcim-sync"]).await;
    let mut c = conn(s).await;
    let id = service(&mut c, "dcim-sync", w.cfg).await;
    db::grant(&mut c, id, "writer", Some(w.cfg)).await;
    let (token, _) = mint(
        &mut c,
        id,
        TokenKind::Service,
        &["read", "main"],
        None,
        TimeDelta::days(1),
    )
    .await;
    let bearer = Cred::Bearer(token);
    let reply = post(
        s,
        "/v1/spaces/cfg/branches/main/commands",
        &bearer,
        create_item(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["events"][0]["bembelbranch"], "main");
    // A kind that the policy does not name is refused.
    direct_main(&w, &[]).await;
    let reply = post(
        s,
        "/v1/spaces/cfg/branches/main/commands",
        &bearer,
        create_item(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    assert_eq!(reply.body["required_permission"], "main.write");
}

/// A rack on main, written by a writer service.
async fn rack_on_main(w: &World) -> String {
    direct_main(w, &["rack-sync"]).await;
    let mut c = conn(&w.state).await;
    let id = service(&mut c, "rack-sync", w.cfg).await;
    db::grant(&mut c, id, "writer", Some(w.cfg)).await;
    let (token, _) = mint(
        &mut c,
        id,
        TokenKind::Service,
        &["read", "main"],
        None,
        TimeDelta::days(1),
    )
    .await;
    let reply = post(
        &w.state,
        "/v1/spaces/cfg/branches/main/commands",
        &Cred::Bearer(token),
        json!({"commands": [{"op": "record.create", "kind": "infra/rack",
                             "set": {"infra/rack.height": 42}}]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    reply.body["events"][0]["subject"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A personal token of a person.
async fn personal(
    c: &mut bembel_store::Conn,
    person: SubjectId,
    scopes: &[&str],
    spaces: Option<&[i16]>,
) -> Cred {
    let kind = TokenKind::Personal;
    let (token, _) = mint(c, person, kind, scopes, spaces, TimeDelta::days(1)).await;
    Cred::Bearer(token)
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn holds_follow_the_scopes_and_spaces_of_a_token(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let rack = rack_on_main(&w).await;
    let mut c = conn(s).await;
    let bob = person(&mut c, "bob").await;
    db::grant(&mut c, bob, "editor", Some(w.cfg)).await;
    let carol = person(&mut c, "carol").await;
    db::grant(&mut c, carol, "editor", Some(w.cfg)).await;
    let bob_session = session(s, bob, Kind::Cli).await;
    let set = post(
        s,
        "/v1/change-sets",
        &bob_session,
        json!({"title": "Rack 12", "spaces": ["cfg"]}),
    )
    .await;
    assert_eq!(set.status, StatusCode::CREATED, "{:?}", set.body);
    let set = set.body["id"].as_str().unwrap().to_owned();
    let hold =
        |size: u32| json!({"pool": format!("{rack}#front"), "size": size, "change_set": set});

    // A token of the author with the scope `read` writes no hold.
    let read = personal(&mut c, bob, &["read"], None).await;
    let reply = post(s, "/v1/spaces/cfg/holds", &read, hold(2)).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    assert_eq!(reply.body["required_permission"], "branch.write");
    // A token for another space writes no hold in `cfg`.
    let other = personal(&mut c, bob, &["read", "write"], Some(&[w.net])).await;
    let reply = post(s, "/v1/spaces/cfg/holds", &other, hold(2)).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    // A write token for `cfg` does.
    let write = personal(&mut c, bob, &["read", "write"], Some(&[w.cfg])).await;
    let reply = post(s, "/v1/spaces/cfg/holds", &write, hold(2)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let id = reply.body["id"].as_str().unwrap().to_owned();

    let later = (chrono::Utc::now() + TimeDelta::days(3)).to_rfc3339();
    let extend = format!("/v1/spaces/cfg/holds/{id}/extend");
    let reply = post(s, &extend, &read, json!({"expires_at": later})).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    // Another editor is no owner of the set; a space admin is.
    let carol = session(s, carol, Kind::Cli).await;
    let reply = post(s, &extend, &carol, json!({"expires_at": later})).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    assert_eq!(reply.body["required_permission"], "space.admin");
    let alice = session(s, w.alice, Kind::Cli).await;
    let reply = post(s, &extend, &alice, json!({"expires_at": later})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let release = format!("/v1/spaces/cfg/holds/{id}/release");
    let reply = post(s, &release, &read, json!({})).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    let reply = post(s, &release, &write, json!({})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["state"], "released");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_change_set_takes_only_own_branches(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let bob = person(&mut c, "bob").await;
    db::grant(&mut c, bob, "editor", Some(w.cfg)).await;
    let carol = person(&mut c, "carol").await;
    db::grant(&mut c, carol, "editor", Some(w.cfg)).await;
    let bob = session(s, bob, Kind::Cli).await;
    let carol = session(s, carol, Kind::Cli).await;
    let branch_of = |cred: Cred, name: &'static str| async move {
        let reply = post(s, "/v1/spaces/cfg/branches", &cred, json!({"name": name})).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
        reply.body["id"].as_str().unwrap().to_owned()
    };
    let carols = branch_of(carol.clone(), "carol/work").await;
    let bobs = branch_of(bob.clone(), "bob/work").await;

    // A stop of the set would close the branch of carol: bob may not take it.
    let set = |branch: &str| json!({"title": "Rack 12", "spaces": [], "branches": [branch]});
    let reply = post(s, "/v1/change-sets", &bob, set(&carols)).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    assert_eq!(reply.body["required_permission"], "space.admin");
    let reply = get(s, &format!("/v1/spaces/cfg/branches/{carols}"), &carol).await;
    assert_eq!(reply.body["change_set"], Value::Null, "{:?}", reply.body);

    // bob takes his own branch; a space admin takes any.
    let reply = post(s, "/v1/change-sets", &bob, set(&bobs)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let alice = session(s, w.alice, Kind::Cli).await;
    let reply = post(s, "/v1/change-sets", &alice, set(&carols)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
}
