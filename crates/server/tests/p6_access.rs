//! The access operations, the authenticators and the authorizer against
//! the database. See `design/access`.

mod p6_common;

use bembel_contract::{Auth, Body, Method as M};
use bembel_core::access::TokenKind;
use bembel_core::config::{SubjectMap, TrustedIssuer};
use bembel_core::time::{SignedDuration, days};
use bembel_core::{SubjectId, SubjectKind, Timestamp};
use bembel_server::auth::session::Kind;
use bembel_store::sqlx::{self, PgPool};
use bembel_testkit::db;
use bembel_testkit::oidc::FakeIssuer;
use http::{Method, StatusCode};
use p6_common::*;
use serde_json::{Value, json};

const ULID: &str = "01JF5D2K8M7N6P5Q4R3S2T1V0W";

/// The path of a registry route with a value for each parameter.
fn fill(route: &str) -> String {
    let mut out = String::from("/v1");
    for part in route.split('/').filter(|p| !p.is_empty()) {
        out.push('/');
        if part.starts_with('{') {
            let name = part.trim_matches(|c| matches!(c, '{' | '}' | '*'));
            out.push_str(if name == "space" { "cfg" } else { ULID });
        } else {
            out.push_str(part);
        }
    }
    out
}

fn method(m: M) -> Method {
    match m {
        M::Get => Method::GET,
        M::Post => Method::POST,
        M::Put => Method::PUT,
        M::Patch => Method::PATCH,
        M::Delete => Method::DELETE,
    }
}

/// The landscape of most tests: the team `infra` owns `cfg` and `net` and
/// has `admin` on the landscape. `alice` is in `infra`; `bob` has no
/// grant.
struct World {
    state: bembel_server::AppState,
    alice: SubjectId,
    bob: SubjectId,
    cfg: i16,
    net: i16,
}

async fn world(pool: PgPool) -> World {
    let state = state(pool, config(None));
    let mut conn = conn(&state).await;
    let infra = db::team(&mut conn, "infra").await;
    let cfg = db::space(&mut conn, "cfg", &infra, &[]).await.id;
    let net = db::space(&mut conn, "net", &infra, &[]).await.id;
    let team = SubjectId::new(SubjectKind::Team, bembel_core::id::from_uuid(infra.id));
    db::grant(&mut conn, team, "admin", None).await;
    let alice = person(&mut conn, "alice").await;
    db::join_team(&mut conn, alice, &infra).await;
    let bob = person(&mut conn, "bob").await;
    World {
        state,
        alice,
        bob,
        cfg,
        net,
    }
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn tokens_kind_life_revocation_and_spaces(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let alice = session(s, w.alice, Kind::Cli).await;

    // Life: at most 90 days for a personal token.
    let too_long = (Timestamp::now() + days(91)).to_string();
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "personal", "name": "laptop", "expires_at": too_long}),
    )
    .await;
    assert_eq!(reply.code(), "validation.failed", "{:?}", reply.body);

    // Kind: a person has no service token of its own; no session scope.
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "service", "name": "x"}),
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        reply.body
    );
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "personal", "name": "x", "scopes": ["admin"]}),
    )
    .await;
    assert_eq!(reply.code(), "validation.failed");

    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "personal", "name": "laptop", "spaces": ["cfg"]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let token = reply.body["token"].as_str().unwrap().to_owned();
    let id = reply.body["id"].as_str().unwrap().to_owned();
    assert!(token.starts_with("bmb_pat_"));
    assert_eq!(reply.body["scopes"], json!(["read"]));
    let end = reply.body["expires_at"].as_str().unwrap();
    let end: Timestamp = end.parse().unwrap();
    let left = (end - Timestamp::now()).as_hours() / 24;
    assert!((89..=90).contains(&left), "{left}");

    // The token: its scopes and its space list.
    let bearer = Cred::Bearer(token.clone());
    let me = get(s, "/v1/me", &bearer).await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    assert_eq!(me.body["subject"]["handle"], "alice");
    assert_eq!(me.body["spaces"], json!(["cfg"]));
    assert_eq!(me.body["auth"], json!({"token": "personal"}));
    let perms = get(s, "/v1/me/permissions?space=cfg", &bearer).await;
    let list = perms.body["permissions"].as_array().unwrap();
    assert!(list.contains(&json!("space.read")), "{list:?}");
    assert!(
        !list.contains(&json!("space.admin")),
        "the scope read cuts it"
    );
    let perms = get(s, "/v1/me/permissions?space=net", &bearer).await;
    assert_eq!(perms.body["permissions"], json!([]));
    // An unlisted space is unreadable: 404.
    let reply = get(s, "/v1/spaces/net/events", &bearer).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{:?}", reply.body);

    // The list of the person shows the token without its secret.
    let list = get(s, "/v1/tokens", &alice).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let items = list.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0].get("token").is_none());

    // Revocation ends the token at once.
    let reply = post(s, &format!("/v1/tokens/{id}/revoke"), &alice, json!({})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert!(reply.body["revoked_at"].is_string());
    let me = get(s, "/v1/me", &bearer).await;
    assert_eq!(
        (me.status, me.code()),
        (StatusCode::UNAUTHORIZED, "auth.invalid-token")
    );

    // An expired token and a person without a recent login.
    let mut c = conn(s).await;
    let (old, _) = mint(
        &mut c,
        w.alice,
        TokenKind::Personal,
        &["read"],
        None,
        SignedDuration::from_secs(-1),
    )
    .await;
    let reply = get(s, "/v1/me", &Cred::Bearer(old)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let (fresh, _) = mint(&mut c, w.bob, TokenKind::Personal, &["read"], None, days(1)).await;
    assert_eq!(
        get(s, "/v1/me", &Cred::Bearer(fresh.clone())).await.status,
        StatusCode::OK
    );
    sqlx::query("UPDATE subject SET last_login = now() - interval '31 days' WHERE id = $1")
        .bind(w.bob.uuid())
        .execute(&mut *c)
        .await
        .unwrap();
    assert_eq!(
        get(s, "/v1/me", &Cred::Bearer(fresh)).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A token of a kind that does not fit the subject.
    let (wrong, _) = mint(
        &mut c,
        w.alice,
        TokenKind::Service,
        &["read"],
        None,
        days(1),
    )
    .await;
    assert_eq!(
        get(s, "/v1/me", &Cred::Bearer(wrong)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(s, "/v1/me", &Cred::Bearer("bmb_pat_unknown".into()))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn service_tokens_rotate_and_enroll(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let alice = session(s, w.alice, Kind::Cli).await;
    let reply = post(
        s,
        "/v1/services",
        &alice,
        json!({"name": "chef", "space": "cfg", "description": "the Chef server"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let service = reply.body["id"].as_str().unwrap().to_owned();
    let again = post(
        s,
        "/v1/services",
        &alice,
        json!({"name": "chef", "space": "cfg"}),
    )
    .await;
    assert_eq!(again.code(), "key.taken");
    let reply = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": service, "role": "enroller", "space": "cfg"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);

    // A service token lives at most 365 days.
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "service", "subject": service, "name": "chef", "scopes": ["read", "write"]}),
    )
    .await;
    // The grants of the service give no read.
    assert_eq!(reply.code(), "validation.failed", "{:?}", reply.body);
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "service", "subject": service, "name": "chef", "scopes": ["enroll"]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let token = reply.body["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("bmb_svc_"));
    let end: Timestamp = reply.body["expires_at"].as_str().unwrap().parse().unwrap();
    let left = (end - Timestamp::now()).as_hours() / 24;
    assert!((364..=365).contains(&left), "{left}");
    let bearer = Cred::Bearer(token);
    let me = get(s, "/v1/me", &bearer).await;
    assert_eq!(me.body["subject"]["kind"], "service", "{:?}", me.body);

    // Enrollment of unknown records skips them.
    let reply = post(
        s,
        "/v1/spaces/cfg/tokens/enroll",
        &bearer,
        json!({"records": [ULID]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(reply.body["items"], json!([]));
    assert_eq!(reply.body["skipped"].as_array().unwrap().len(), 1);
    // A person does not enroll.
    let reply = post(
        s,
        "/v1/spaces/cfg/tokens/enroll",
        &alice,
        json!({"records": [ULID]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    // A host in `maintenance` enrols: its configuration runs go on. A
    // planned host does not.
    let mut c = conn(s).await;
    let main = bembel_store::state::main_branch(&mut c, w.cfg)
        .await
        .unwrap()
        .id;
    let mut hosts = Vec::new();
    for (n, life) in [(11, "maintenance"), (12, "planned")] {
        let id = host(s, ("cfg", w.cfg), n).await;
        let row = bembel_store::state::RecordRow {
            space: w.cfg,
            branch: main,
            thing: id.parse::<bembel_core::ThingId>().unwrap().uuid(),
            is_home: true,
            vals: json!({}),
            estimates: Vec::new(),
            sketch: false,
            lc_state: Some(life.into()),
            deleted: false,
            base: None,
            base_seq: None,
            seq: 1,
        };
        bembel_store::state::put_record(&mut c, &row).await.unwrap();
        hosts.push(id);
    }
    let reply = post(
        s,
        "/v1/spaces/cfg/tokens/enroll",
        &bearer,
        json!({"records": hosts}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let items = reply.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{:?}", reply.body);
    assert_eq!(items[0]["record"], json!(hosts[0]), "{:?}", reply.body);
    assert_eq!(
        reply.body["skipped"],
        json!([{"record": hosts[1], "reason": "the host is not provisioning, active or in maintenance"}])
    );
    drop(c);

    // Rotation: a new token; the old one ends within 7 days.
    let reply = post(s, "/v1/tokens/self/rotate", &bearer, json!({})).await;
    assert_eq!(
        reply.status,
        StatusCode::CREATED.max(reply.status),
        "{:?}",
        reply.body
    );
    assert!(reply.status.is_success(), "{:?}", reply.body);
    let new = reply.body["token"].as_str().unwrap().to_owned();
    assert!(new.starts_with("bmb_svc_"));
    assert!(reply.body["expires_at"].is_string());
    assert_eq!(
        get(s, "/v1/me", &Cred::Bearer(new)).await.status,
        StatusCode::OK
    );
    assert_eq!(get(s, "/v1/me", &bearer).await.status, StatusCode::OK);
    let mut c = conn(s).await;
    let left: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM min(expires_at) - now())::float8 FROM token WHERE revoked_at IS NULL",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert!(left <= 7.0 * 86_400.0 + 5.0, "{left}");
}

/// Puts the record of a host on main with a life-cycle state, in the
/// transaction or on the connection `c`. It revokes no token.
async fn set_life(c: &mut bembel_store::Conn, space: i16, id: &str, life: &str) {
    let main = bembel_store::state::main_branch(c, space).await.unwrap().id;
    let row = bembel_store::state::RecordRow {
        space,
        branch: main,
        thing: id.parse::<bembel_core::ThingId>().unwrap().uuid(),
        is_home: true,
        vals: json!({}),
        estimates: Vec::new(),
        sketch: false,
        lc_state: Some(life.into()),
        deleted: false,
        base: None,
        base_seq: None,
        seq: 1,
    };
    bembel_store::state::put_record(c, &row).await.unwrap();
}

/// Adds a live thing `config/host` in a space, with an `active` record on
/// main, and returns its id.
async fn host(s: &bembel_server::AppState, space: (&str, i16), ulid: u128) -> String {
    let ulid = bembel_core::id::Ulid::from_parts(9, ulid);
    let id = s
        .engine
        .thing_id(
            &space.0.parse().unwrap(),
            &"config/host".parse().unwrap(),
            ulid,
        )
        .unwrap();
    let row = bembel_store::state::ThingRow {
        ulid: id.uuid(),
        id_text: id.to_string(),
        home_space: space.1,
        kind: "config/host".into(),
        state: "active".into(),
        branch: None,
        merged_into: None,
    };
    let mut c = conn(s).await;
    bembel_store::state::insert_thing(&mut c, &row)
        .await
        .unwrap();
    set_life(&mut c, space.1, &id.to_string(), "active").await;
    id.to_string()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn record_bound_tokens_follow_their_record(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let chef = service(&mut c, "chef", w.cfg).await;
    db::grant(&mut c, chef, "viewer", Some(w.cfg)).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let web1 = host(s, ("cfg", w.cfg), 1).await;
    let web2 = host(s, ("cfg", w.cfg), 2).await;
    let switch = host(s, ("net", w.net), 3).await;
    let create = |record: &str| {
        json!({"kind": "service", "subject": chef.to_string(), "name": "node",
               "scopes": ["read"], "spaces": ["cfg"], "record": record})
    };

    // The record of a node token is in the space of its service.
    let reply = post(s, "/v1/tokens", &alice, create(&switch)).await;
    assert_eq!(reply.code(), "validation.failed", "{:?}", reply.body);
    assert_eq!(
        reply.body["errors"][0]["pointer"], "/record",
        "{:?}",
        reply.body
    );
    // The token keeps the real id of the record, whatever space the call
    // names.
    let elsewhere = web1.replace("/cfg:", "/net:");
    let reply = post(s, "/v1/tokens", &alice, create(&elsewhere)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(reply.body["record"], json!(web1), "{:?}", reply.body);
    let node1 = Cred::Bearer(reply.body["token"].as_str().unwrap().to_owned());
    let reply = post(s, "/v1/tokens", &alice, create(&web2)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let node2 = Cred::Bearer(reply.body["token"].as_str().unwrap().to_owned());
    // A live node token authenticates; it calls only its node operations.
    assert_eq!(get(s, "/v1/me", &node1).await.status, StatusCode::FORBIDDEN);
    assert_eq!(get(s, "/v1/me", &node2).await.status, StatusCode::FORBIDDEN);
    // The audit row names the space of the body.
    let space: Option<i16> = sqlx::query_scalar(
        "SELECT space FROM audit WHERE operation = 'tokens.create' AND outcome = 'ok' LIMIT 1",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(space, Some(w.cfg));

    // The write that retires a host revokes its tokens.
    let ulid = |id: &str| id.parse::<bembel_core::ThingId>().unwrap().uuid();
    bembel_store::state::set_thing_state(&mut c, ulid(&web1), "retired")
        .await
        .unwrap();
    let revoked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM token WHERE record = $1 AND revoked_at IS NOT NULL",
    )
    .bind(&web1)
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(revoked, 1);
    assert_eq!(
        get(s, "/v1/me", &node1).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A token of a record that is not live does not authenticate.
    sqlx::query("UPDATE thing SET state = 'retired' WHERE ulid = $1")
        .bind(ulid(&web2))
        .execute(&mut *c)
        .await
        .unwrap();
    assert_eq!(
        get(s, "/v1/me", &node2).await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// A record-bound token works only while its record on main is in state
/// `provisioning`, `active` or `maintenance`. `tokens.create` checks the
/// state too.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn node_tokens_follow_the_state_of_the_record_on_main(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let chef = service(&mut c, "chef", w.cfg).await;
    db::grant(&mut c, chef, "viewer", Some(w.cfg)).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let create = |record: &str| {
        json!({"kind": "service", "subject": chef.to_string(), "name": "node",
               "scopes": ["read"], "spaces": ["cfg"], "record": record})
    };
    let web1 = host(s, ("cfg", w.cfg), 1).await;
    let planned = host(s, ("cfg", w.cfg), 2).await;
    set_life(&mut c, w.cfg, &planned, "planned").await;

    let reply = post(s, "/v1/tokens", &alice, create(&planned)).await;
    assert_eq!(reply.code(), "validation.failed", "{:?}", reply.body);
    assert_eq!(reply.body["errors"][0]["pointer"], "/record");
    let reply = post(s, "/v1/tokens", &alice, create(&web1)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let node = Cred::Bearer(reply.body["token"].as_str().unwrap().to_owned());
    // The token authenticates; it calls only its node operations.
    assert_eq!(get(s, "/v1/me", &node).await.status, StatusCode::FORBIDDEN);
    // A state that a write set without a revoke, for example a retire
    // from before, stops the token at once.
    set_life(&mut c, w.cfg, &web1, "retired").await;
    assert_eq!(
        get(s, "/v1/me", &node).await.status,
        StatusCode::UNAUTHORIZED
    );
    set_life(&mut c, w.cfg, &web1, "maintenance").await;
    assert_eq!(get(s, "/v1/me", &node).await.status, StatusCode::FORBIDDEN);
}

/// `tokens.enroll` and `tokens.rotate` do not race a write that retires
/// the host or revokes the token: they wait for it and then refuse.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn enroll_and_rotate_wait_for_a_retire_or_a_revoke(pool: PgPool) {
    use std::time::Duration;

    let w = world(pool.clone()).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let chef = service(&mut c, "chef", w.cfg).await;
    db::grant(&mut c, chef, "enroller", Some(w.cfg)).await;
    db::grant(&mut c, chef, "viewer", Some(w.cfg)).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "service", "subject": chef.to_string(), "name": "enroller",
               "scopes": ["enroll"]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let enroller = Cred::Bearer(reply.body["token"].as_str().unwrap().to_owned());
    let web1 = host(s, ("cfg", w.cfg), 1).await;
    let web2 = host(s, ("cfg", w.cfg), 2).await;
    let ulid = |id: &str| id.parse::<bembel_core::ThingId>().unwrap().uuid();
    // Runs a call while another transaction holds its rows, then commits
    // that transaction.
    let behind = |path: &'static str, cred: &Cred, body: Value| {
        let (state, cred) = (s.clone(), cred.clone());
        tokio::spawn(async move { post(&state, path, &cred, body).await })
    };
    let wait = || tokio::time::sleep(Duration::from_millis(300));

    // A retire of web1 holds its record while the host enrols.
    let mut retire = pool.begin().await.unwrap();
    set_life(&mut retire, w.cfg, &web1, "retired").await;
    bembel_store::state::revoke_record_tokens(&mut retire, ulid(&web1))
        .await
        .unwrap();
    let enroll = behind(
        "/v1/spaces/cfg/tokens/enroll",
        &enroller,
        json!({"records": [web1]}),
    );
    wait().await;
    retire.commit().await.unwrap();
    let reply = enroll.await.unwrap();
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(reply.body["items"], json!([]), "{:?}", reply.body);
    assert_eq!(reply.body["skipped"][0]["record"], json!(web1));

    // A retire of web2 holds its record and its token while the node
    // rotates.
    let reply = post(
        s,
        "/v1/spaces/cfg/tokens/enroll",
        &enroller,
        json!({"records": [web2]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let node = Cred::Bearer(reply.body["items"][0]["token"].as_str().unwrap().to_owned());
    let mut retire = pool.begin().await.unwrap();
    set_life(&mut retire, w.cfg, &web2, "retired").await;
    bembel_store::state::revoke_record_tokens(&mut retire, ulid(&web2))
        .await
        .unwrap();
    let rotate = behind("/v1/tokens/self/rotate", &node, json!({}));
    wait().await;
    retire.commit().await.unwrap();
    let reply = rotate.await.unwrap();
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{:?}", reply.body);
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM token WHERE record IS NOT NULL AND revoked_at IS NULL",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(live, 0);

    // A revoke holds a personal token while it rotates.
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "personal", "name": "cli", "scopes": ["read"]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let personal = Cred::Bearer(reply.body["token"].as_str().unwrap().to_owned());
    let mut revoke = pool.begin().await.unwrap();
    sqlx::query("UPDATE token SET revoked_at = now() WHERE subject = $1 AND kind = 'personal'")
        .bind(w.alice.uuid())
        .execute(&mut *revoke)
        .await
        .unwrap();
    let rotate = behind("/v1/tokens/self/rotate", &personal, json!({}));
    wait().await;
    revoke.commit().await.unwrap();
    let reply = rotate.await.unwrap();
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{:?}", reply.body);
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM token WHERE subject = $1 AND kind = 'personal' \
         AND revoked_at IS NULL",
    )
    .bind(w.alice.uuid())
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(live, 0);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_get_403_on_each_dagger_entry(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let agent = db::subject(&mut c, SubjectKind::Agent, "alice/helper", Some(w.alice)).await;
    let (token, _) = mint(
        &mut c,
        agent,
        TokenKind::Agent,
        &["read", "write"],
        None,
        days(1),
    )
    .await;
    let bearer = Cred::Bearer(token);
    let me = get(s, "/v1/me", &bearer).await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    assert_eq!(me.body["acts_for"]["handle"], "alice");

    let daggers: Vec<_> = s.registry.iter().filter(|op| !op.agents).collect();
    assert!(daggers.len() >= 10, "{}", daggers.len());
    for op in daggers {
        let body = matches!(op.body, Body::Json(_)).then(|| json!({}));
        let reply = call(s, method(op.method), &fill(op.route), &bearer, body).await;
        assert_eq!(
            reply.status,
            StatusCode::FORBIDDEN,
            "{}: {:?}",
            op.name,
            reply.body
        );
    }
    // The agent itself reads where its person reads.
    let reply = get(s, "/v1/me/permissions?space=cfg", &bearer).await;
    let list = reply.body["permissions"].as_array().unwrap();
    assert!(list.contains(&json!("space.read")));
    assert!(
        !list.contains(&json!("space.admin")),
        "agents never administer"
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn session_only_entries_refuse_tokens(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let all = ["read", "write", "observe", "enroll", "pull"];
    let (personal, _) = mint(&mut c, w.alice, TokenKind::Personal, &all, None, days(1)).await;
    let svc = service(&mut c, "ci", w.cfg).await;
    let (service, _) = mint(&mut c, svc, TokenKind::Service, &["read"], None, days(1)).await;
    let only: Vec<_> = s
        .registry
        .iter()
        .filter(|op| op.auth == Auth::SESSION)
        .collect();
    assert!(only.len() >= 8, "{}", only.len());
    for op in only {
        let body = matches!(op.body, Body::Json(_)).then(|| json!({}));
        for token in [&personal, &service] {
            let reply = call(
                s,
                method(op.method),
                &fill(op.route),
                &Cred::Bearer(token.clone()),
                body.clone(),
            )
            .await;
            assert_eq!(
                reply.status,
                StatusCode::FORBIDDEN,
                "{}: {:?}",
                op.name,
                reply.body
            );
            assert!(
                matches!(reply.code(), "auth.session-required" | "join.approver-kind"),
                "{}: {:?}",
                op.name,
                reply.body
            );
        }
    }
    // The same entry with a session passes.
    let alice = session(s, w.alice, Kind::Cli).await;
    assert_eq!(
        get(s, "/v1/grants?space=cfg", &alice).await.status,
        StatusCode::OK
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn unreadable_space_gives_404(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    db::grant(&mut c, w.bob, "viewer", Some(w.net)).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let alice = session(s, w.alice, Kind::Cli).await;

    // Query, path, body and object: a space that bob cannot read is 404.
    let reply = get(s, "/v1/grants?space=cfg", &bob).await;
    assert_eq!(
        (reply.status, reply.code()),
        (StatusCode::NOT_FOUND, "not-found")
    );
    assert_eq!(
        get(s, "/v1/spaces/cfg/events", &bob).await.status,
        StatusCode::NOT_FOUND
    );
    let reply = post(
        s,
        "/v1/services",
        &bob,
        json!({"name": "x", "space": "cfg"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{:?}", reply.body);
    let grant = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": w.bob.to_string(), "role": "editor", "space": "cfg"}),
    )
    .await;
    assert_eq!(grant.status, StatusCode::CREATED, "{:?}", grant.body);
    let id = grant.body["id"].as_str().unwrap();
    // bob reads cfg now, but does not administer it: 403.
    let reply = call(s, Method::DELETE, &format!("/v1/grants/{id}"), &bob, None).await;
    assert_eq!(
        (reply.status, reply.code()),
        (StatusCode::FORBIDDEN, "permission.denied")
    );
    assert_eq!(reply.body["required_permission"], "space.admin");
    // A space that does not exist is 404 too.
    assert_eq!(
        get(s, "/v1/grants?space=nope", &bob).await.status,
        StatusCode::NOT_FOUND
    );
    // A space that bob reads, without the permission: 403.
    let reply = get(s, "/v1/grants?space=net", &bob).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let reply = call(s, Method::DELETE, &format!("/v1/grants/{id}"), &alice, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{:?}", reply.body);
    // The grant is gone at once: the handler drops the cache.
    assert_eq!(
        get(s, "/v1/spaces/cfg/events", &bob).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_branch_by_id_hides_an_unreadable_space(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    db::grant(&mut c, w.bob, "viewer", Some(w.net)).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let reply = post(
        s,
        "/v1/spaces/cfg/branches",
        &alice,
        json!({"name": "dns/fix-1"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let id = reply.body["id"].as_str().unwrap().to_owned();
    let path = format!("/v1/branches/{id}");

    // alice reads cfg: the answer names the space of the branch.
    let reply = get(s, &path, &alice).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(
        (reply.body["id"].as_str(), reply.body["space"].as_str()),
        (Some(id.as_str()), Some("cfg"))
    );
    assert_eq!(reply.body["name"], "dns/fix-1");

    // bob cannot read cfg: the same 404 as an unknown id, with no space name.
    let hidden = get(s, &path, &bob).await;
    assert_eq!(
        (hidden.status, hidden.code()),
        (StatusCode::NOT_FOUND, "not-found")
    );
    assert!(
        !hidden.body.to_string().contains("cfg"),
        "{:?}",
        hidden.body
    );
    let unknown = get(s, &format!("/v1/branches/br_{ULID}"), &bob).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(hidden.body["detail"], unknown.body["detail"]);
    assert_eq!(
        get(s, "/v1/branches/nope", &alice).await.status,
        StatusCode::NOT_FOUND
    );

    // bob reads net: a branch there answers.
    let reply = post(
        s,
        "/v1/spaces/net/branches",
        &alice,
        json!({"name": "vlan"}),
    )
    .await;
    let net = reply.body["id"].as_str().unwrap().to_owned();
    let reply = get(s, &format!("/v1/branches/{net}"), &bob).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["space"], "net");

    // A private branch stays hidden from another reader of the space.
    let reply = post(
        s,
        "/v1/spaces/net/branches",
        &alice,
        json!({"name": "draft", "visibility": "private"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let private = reply.body["id"].as_str().unwrap().to_owned();
    let reply = get(s, &format!("/v1/branches/{private}"), &bob).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{:?}", reply.body);
    let reply = get(s, &format!("/v1/branches/{private}"), &alice).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
}

/// The reads that take a branch or a context treat a private branch of
/// another author as an unknown branch.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn reads_hide_a_private_branch_of_another_author(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    db::grant(&mut c, w.bob, "viewer", Some(w.net)).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let reply = post(
        s,
        "/v1/spaces/net/branches",
        &alice,
        json!({"name": "draft", "visibility": "private"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let private = reply.body["id"].as_str().unwrap().to_owned();
    let unknown = format!("br_{ULID}");
    let space: bembel_core::SpaceName = "net".parse().unwrap();
    let kind: bembel_core::WordName = "infra/host".parse().unwrap();
    let thing = s
        .engine
        .thing_id(&space, &kind, ULID.parse().unwrap())
        .unwrap()
        .to_string()
        .replace('/', "%2F");
    let paths = |branch: &str| {
        [
            format!("/v1/spaces/net/findings?branch={branch}"),
            format!(
                "/v1/spaces/net/records/{thing}/profiles/infra%2Fready?context=branch:{branch}"
            ),
            format!("/v1/spaces/net/records/{thing}?context=branch:{branch}"),
            format!("/v1/spaces/net/words?context=branch:{branch}"),
            format!("/v1/spaces/net/branches/{branch}/diff"),
            format!("/v1/spaces/net/events?branch={branch}"),
            format!("/v1/branches/{branch}"),
        ]
    };
    for (hidden, absent) in paths(&private).iter().zip(paths(&unknown).iter()) {
        // bob gets the answer of an unknown branch.
        let reply = get(s, hidden, &bob).await;
        let other = get(s, absent, &bob).await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::NOT_FOUND, "not-found"),
            "{hidden}: {:?}",
            reply.body
        );
        assert_eq!(
            other.status,
            StatusCode::NOT_FOUND,
            "{absent}: {:?}",
            other.body
        );
        assert_eq!(
            reply.body["detail"]
                .as_str()
                .map(|d| d.replace(&private, &unknown)),
            other.body["detail"].as_str().map(str::to_owned),
            "{hidden}"
        );
        // alice passes the branch check.
        let reply = get(s, hidden, &alice).await;
        assert!(
            !reply.body["detail"]
                .as_str()
                .is_some_and(|d| d.contains("no branch")),
            "{hidden}: {:?}",
            reply.body
        );
    }
    let reply = get(s, &paths(&private)[0], &alice).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
}

/// A reader of the branch tests: a name for messages, a credential, and
/// whether the rule lets it read the branch.
struct Reader<'a> {
    name: &'a str,
    cred: &'a Cred,
    reads: bool,
}

/// An agent of a person with a token for `read` and `write`.
async fn agent_of(conn: &mut bembel_store::Conn, handle: &str, person: SubjectId) -> Cred {
    let agent = db::subject(conn, SubjectKind::Agent, handle, Some(person)).await;
    let (token, _) = mint(
        conn,
        agent,
        TokenKind::Agent,
        &["read", "write"],
        None,
        days(1),
    )
    .await;
    Cred::Bearer(token)
}

/// Runs a command batch on a branch of `net` and gives the answer.
async fn submit(s: &bembel_server::AppState, branch: &str, cred: &Cred, commands: Value) -> Reply {
    post(
        s,
        &format!("/v1/spaces/net/branches/{branch}/commands"),
        cred,
        json!({ "commands": commands }),
    )
    .await
}

/// A hidden branch gives the answer of an unknown branch: the same status,
/// code and detail, with the other id.
fn same_as_unknown(what: &str, hidden: &Reply, unknown: &Reply, id: &str, other: &str) {
    assert_eq!(
        (hidden.status, hidden.code()),
        (unknown.status, unknown.code()),
        "{what}: {:?} {:?}",
        hidden.body,
        unknown.body
    );
    assert_eq!(
        hidden.body["detail"].as_str().map(|d| d.replace(id, other)),
        unknown.body["detail"].as_str().map(str::to_owned),
        "{what}"
    );
}

/// Checks each read of a branch for each reader: a reader of the rule gets
/// the answer, any other reader the answer of an unknown branch. `thing`
/// is the id of a thing on the branch; `seen` of a thing on a branch that
/// all readers read.
async fn check_reads(
    s: &bembel_server::AppState,
    branch: &str,
    thing: Option<&str>,
    seen: &str,
    readers: &[Reader<'_>],
) {
    let unknown = format!("br_{ULID}");
    let ulid = |id: &str| id.rsplit('/').next().unwrap().to_owned();
    let seen = ulid(seen);
    let paths = |b: &str| {
        let mut paths = vec![
            format!("/v1/spaces/net/branches/{b}"),
            format!("/v1/branches/{b}"),
            format!("/v1/spaces/net/branches/{b}/diff"),
            format!("/v1/spaces/net/findings?branch={b}"),
            format!("/v1/spaces/net/events?branch={b}"),
            format!("/v1/spaces/net/words?context=branch:{b}"),
            format!("/v1/spaces/net/records/{seen}/history?branch={b}"),
        ];
        if let Some(id) = thing {
            let (t, full) = (ulid(id), id.replace('/', "%2F"));
            paths.extend([
                format!("/v1/spaces/net/records/{t}?context=branch:{b}"),
                format!("/v1/spaces/net/records/{t}/history?branch={b}"),
                format!("/v1/spaces/net/records/{full}/profiles/infra%2Fready?context=branch:{b}"),
            ]);
        }
        paths
    };
    let query = |b: &str| json!({"of": "infra/box", "context": format!("branch:{b}")});
    for reader in readers {
        let who = reader.name;
        for (path, absent) in paths(branch).iter().zip(paths(&unknown).iter()) {
            let reply = get(s, path, reader.cred).await;
            if reader.reads {
                assert_eq!(
                    reply.status,
                    StatusCode::OK,
                    "{who} {path}: {:?}",
                    reply.body
                );
            } else {
                let other = get(s, absent, reader.cred).await;
                assert_eq!(reply.status, StatusCode::NOT_FOUND, "{who} {path}");
                same_as_unknown(&format!("{who} {path}"), &reply, &other, branch, &unknown);
            }
        }
        if thing.is_some() {
            let reply = post(
                s,
                "/v1/spaces/net/records/query",
                reader.cred,
                query(branch),
            )
            .await;
            if reader.reads {
                assert_eq!(reply.status, StatusCode::OK, "{who}: {:?}", reply.body);
                assert_eq!(reply.body["items"].as_array().map(Vec::len), Some(1));
            } else {
                let other = post(
                    s,
                    "/v1/spaces/net/records/query",
                    reader.cred,
                    query(&unknown),
                )
                .await;
                assert_eq!(reply.status, StatusCode::NOT_FOUND, "{who} records.query");
                same_as_unknown(
                    &format!("{who} records.query"),
                    &reply,
                    &other,
                    branch,
                    &unknown,
                );
            }
        }
        // The lists show the branch and its events to its readers only.
        let list = get(s, "/v1/spaces/net/branches", reader.cred).await;
        assert_eq!(list.status, StatusCode::OK, "{who}: {:?}", list.body);
        let listed = list.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["id"] == branch);
        assert_eq!(listed, reader.reads, "{who}: branches.list");
        let feed = get(s, "/v1/spaces/net/events", reader.cred).await;
        assert_eq!(feed.status, StatusCode::OK, "{who}: {:?}", feed.body);
        let shown = feed.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["bembelbranch"] == branch);
        assert_eq!(shown, reader.reads, "{who}: events.list");
    }
}

/// One rule decides each read of a private branch: its author and the
/// person it acts for read it, and an agent reads what its person reads.
/// Another person, an agent of another person and a space admin get the
/// answer of an unknown branch, also for a write.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn one_rule_decides_each_read_of_a_private_branch(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    // bob reads net; carol owns net and so holds space.admin there.
    db::grant(&mut c, w.bob, "viewer", Some(w.net)).await;
    let carol = person(&mut c, "carol").await;
    db::grant(&mut c, carol, "owner", Some(w.net)).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let carol = session(s, carol, Kind::Cli).await;
    let helper = agent_of(&mut c, "alice/helper", w.alice).await;
    let second = agent_of(&mut c, "alice/second", w.alice).await;
    let bots = agent_of(&mut c, "bob/helper", w.bob).await;
    let reply = get(s, "/v1/me/permissions?space=net", &carol).await;
    assert!(
        reply.body["permissions"]
            .as_array()
            .unwrap()
            .contains(&json!("space.admin"))
    );

    // A private branch of alice with a word, a profile and a record.
    let open = |cred: &Cred, name: &str| {
        let body = json!({"name": name, "visibility": "private"});
        let cred = cred.clone();
        async move {
            let reply = post(s, "/v1/spaces/net/branches", &cred, body).await;
            assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
            reply.body["id"].as_str().unwrap().to_owned()
        }
    };
    let words = json!([
        {"op": "word.put", "declaration": {"word": "kind", "name": "infra/box",
            "description": "A box.", "fields": {"name": {"type": "string"}}}},
        {"op": "word.put", "declaration": {"word": "profile", "name": "infra/ready",
            "description": "A box that is ready.", "applies_to": ["infra/box"],
            "requires": ["infra/box.name"]}}
    ]);
    let create = json!([{"op": "record.create", "kind": "infra/box",
                         "set": {"infra/box.name": "b-1"}}]);
    let fill = |branch: String| {
        let (alice, words, create) = (alice.clone(), words.clone(), create.clone());
        async move {
            let reply = submit(s, &branch, &alice, words).await;
            assert!(reply.status.is_success(), "{:?}", reply.body);
            let reply = submit(s, &branch, &alice, create).await;
            assert!(reply.status.is_success(), "{:?}", reply.body);
            reply.body["events"][0]["subject"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let mine = open(&alice, "draft").await;
    let thing = fill(mine.clone()).await;
    // A record on a branch that all readers read.
    let reply = post(
        s,
        "/v1/spaces/net/branches",
        &alice,
        json!({"name": "open"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let seen = fill(reply.body["id"].as_str().unwrap().to_owned()).await;

    let readers = |reads: [bool; 6]| {
        let creds = [&alice, &helper, &second, &bob, &bots, &carol];
        let names = [
            "alice",
            "agent of alice",
            "other agent of alice",
            "bob",
            "agent of bob",
            "space admin",
        ];
        (0..6)
            .map(|i| Reader {
                name: names[i],
                cred: creds[i],
                reads: reads[i],
            })
            .collect::<Vec<_>>()
    };
    let rule = [true, true, true, false, false, false];
    check_reads(s, &mine, Some(&thing), &seen, &readers(rule)).await;

    // A private branch of an agent: the agent, its person and another
    // agent of the person read it.
    let theirs = open(&helper, "agent-draft").await;
    check_reads(s, &theirs, None, &seen, &readers(rule)).await;

    // A write on a hidden branch gives the answer of an unknown branch. An
    // agent that reads the branch of its person still writes only on its
    // own branches.
    let unknown = format!("br_{ULID}");
    for (name, cred) in [
        ("bob", &bob),
        ("agent of bob", &bots),
        ("space admin", &carol),
    ] {
        let hidden = submit(s, &mine, cred, create.clone()).await;
        let absent = submit(s, &unknown, cred, create.clone()).await;
        same_as_unknown(
            &format!("{name} commands.submit"),
            &hidden,
            &absent,
            &mine,
            &unknown,
        );
        let close = |b: &str| format!("/v1/spaces/net/branches/{b}/close");
        let hidden = post(s, &close(&theirs), cred, json!({})).await;
        let absent = post(s, &close(&unknown), cred, json!({})).await;
        same_as_unknown(
            &format!("{name} branches.close"),
            &hidden,
            &absent,
            &theirs,
            &unknown,
        );
    }
    let reply = submit(s, &mine, &helper, create.clone()).await;
    assert_eq!(
        (reply.status, reply.code()),
        (StatusCode::FORBIDDEN, "permission.denied"),
        "{:?}",
        reply.body
    );

    // A closed private branch stays hidden, for reads and writes.
    let reply = post(
        s,
        &format!("/v1/spaces/net/branches/{mine}/close"),
        &alice,
        json!({}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    for cred in [&bob, &carol] {
        let hidden = submit(s, &mine, cred, create.clone()).await;
        let absent = submit(s, &unknown, cred, create.clone()).await;
        same_as_unknown(
            "commands.submit after a close",
            &hidden,
            &absent,
            &mine,
            &unknown,
        );
        let hidden = get(s, &format!("/v1/branches/{mine}"), cred).await;
        let absent = get(s, &format!("/v1/branches/{unknown}"), cred).await;
        same_as_unknown(
            "branches.get-by-id after a close",
            &hidden,
            &absent,
            &mine,
            &unknown,
        );
    }
}

/// A statement timeout gives `503 server.unavailable` and a lock timeout
/// gives `409 space.busy`, both with `Retry-After`, never a `500`.
#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn database_timeouts_give_problems_with_retry_after(pool: PgPool) {
    let w = world(pool.clone()).await;
    let alice = session(&w.state, w.alice, Kind::Cli).await;
    // Another transaction holds the row of the space, and with it the
    // sequence lock.
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("UPDATE space SET last_at = last_at WHERE id = $1")
        .bind(w.net)
        .execute(&mut *holder)
        .await
        .unwrap();
    let busy = |state: bembel_server::AppState, name: &'static str| {
        let alice = alice.clone();
        async move {
            let reply = post(
                &state,
                "/v1/spaces/net/branches",
                &alice,
                json!({"name": name}),
            )
            .await;
            let retry = reply.headers.get(http::header::RETRY_AFTER).cloned();
            (reply, retry)
        }
    };

    // The statement timeout ends the wait for the lock first.
    let options = (*pool.connect_options())
        .clone()
        .options([("statement_timeout", "200ms")]);
    let short = PgPool::connect_with(options).await.unwrap();
    let (reply, retry) = busy(state(short.clone(), config(None)), "slow").await;
    assert_eq!(
        (reply.status, reply.code()),
        (StatusCode::SERVICE_UNAVAILABLE, "server.unavailable"),
        "{:?}",
        reply.body
    );
    assert!(retry.is_some(), "{:?}", reply.headers);

    // A short lock wait ends with a lock timeout.
    let mut quick = config(None);
    quick.limits.lock_wait = std::time::Duration::from_millis(100);
    let (reply, retry) = busy(state(pool.clone(), quick), "quick").await;
    assert_eq!(
        (reply.status, reply.code()),
        (StatusCode::CONFLICT, "space.busy"),
        "{:?}",
        reply.body
    );
    assert!(retry.is_some(), "{:?}", reply.headers);

    // After the other transaction ends, the write goes through.
    holder.rollback().await.unwrap();
    let (reply, _) = busy(w.state.clone(), "after").await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    short.close().await;
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn audit_rows_for_allowed_and_refused_calls(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    db::grant(&mut c, w.bob, "viewer", Some(w.net)).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let alice = session(s, w.alice, Kind::Cli).await;

    let ok = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": w.bob.to_string(), "role": "editor", "space": "net"}),
    )
    .await;
    assert_eq!(ok.status, StatusCode::CREATED, "{:?}", ok.body);
    let refused = post(
        s,
        "/v1/grants",
        &bob,
        json!({"subject": w.bob.to_string(), "role": "owner", "space": "net"}),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
    // A bad credential gives no row.
    let reply = get(s, "/v1/me", &Cred::Bearer("bmb_pat_nothing".into())).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    // A read gives no row.
    assert_eq!(
        get(s, "/v1/grants?space=net", &alice).await.status,
        StatusCode::OK
    );

    assert_eq!(audit_rows(&mut c, "audit", "grants.create", "ok").await, 1);
    assert_eq!(
        audit_rows(&mut c, "audit_access", "grants.create", "denied").await,
        1
    );
    let total: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM audit) + (SELECT count(*) FROM audit_access)",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(total, 2);
    let (actor, space, origin, detail): (uuid::Uuid, Option<i16>, String, Value) = sqlx::query_as(
        "SELECT actor, space, origin, detail FROM audit_access WHERE operation = 'grants.create'",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    // The body names the space.
    assert_eq!(
        (actor, space, origin.as_str()),
        (w.bob.uuid(), Some(w.net), "cli")
    );
    assert_eq!(detail["code"], "permission.denied");

    // audit.list needs a reason and leaves a row with it.
    let reply = get(s, "/v1/audit", &alice).await;
    assert!(reply.status.is_client_error(), "{:?}", reply.body);
    let reply = get(s, "/v1/audit?reason=ticket%2042", &alice).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let items = reply.body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["operation"], "grants.create");
    assert_eq!(items[0]["outcome"], "ok");
    let reply = get(s, "/v1/audit?reason=x&table=access", &alice).await;
    let items = reply.body["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["outcome"] == "denied"), "{items:?}");
    let reason: Value = sqlx::query_scalar(
        "SELECT detail FROM audit_access WHERE operation = 'audit.list' ORDER BY id LIMIT 1",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(reason["reason"], "ticket 42");
    // bob may not read the audit log.
    assert_eq!(
        get(s, "/v1/audit?reason=x", &bob).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn authenticator_refusals_leave_audit_rows(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let all = ["read", "write"];
    let (personal, _) = mint(&mut c, w.alice, TokenKind::Personal, &all, None, days(1)).await;
    let agent = db::subject(&mut c, SubjectKind::Agent, "alice/helper", Some(w.alice)).await;
    let (agent, _) = mint(&mut c, agent, TokenKind::Agent, &all, None, days(1)).await;

    // An agent joins: 403 join.approver-kind.
    let path = format!("/v1/spaces/cfg/branches/br_{ULID}/join");
    let reply = post(
        s,
        &path,
        &Cred::Bearer(agent),
        json!({"forecast_hash": "00"}),
    )
    .await;
    assert_eq!(reply.code(), "join.approver-kind", "{:?}", reply.body);
    // A token on a session-only entry: 403 auth.session-required.
    let reply = get(s, "/v1/grants?space=cfg", &Cred::Bearer(personal.clone())).await;
    assert_eq!(reply.code(), "auth.session-required", "{:?}", reply.body);
    // A personal token on /mcp: 403.
    let request = http::Request::post("/mcp")
        .header(http::header::AUTHORIZATION, format!("Bearer {personal}"))
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::ACCEPT, "application/json, text/event-stream")
        .body(axum::body::Body::from(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string(),
        ))
        .unwrap();
    let reply = send(s, request).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    // A browser write without the CSRF value: 403.
    let Cred::Browser { secret, .. } = session(s, w.alice, Kind::Browser).await else {
        unreachable!()
    };
    let reply = post(s, "/v1/agents", &Cred::Cli(secret), json!({"name": "x"})).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);

    let rows: Vec<(String, uuid::Uuid, String, Value)> = sqlx::query_as(
        "SELECT operation, actor, origin, detail FROM audit_access \
         WHERE outcome = 'denied' ORDER BY id",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    let found: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|(op, _, origin, detail)| {
            (
                op.as_str(),
                origin.as_str(),
                detail["code"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("branches.join", "mcp", "join.approver-kind"),
            ("grants.list", "cli", "auth.session-required"),
            ("mcp.connect", "cli", "permission.denied"),
            ("agents.create", "ui", "permission.denied"),
        ]
    );
    // The agent row names the agent; the others name alice.
    assert_ne!(rows[0].1, w.alice.uuid());
    assert!(rows[1..].iter().all(|r| r.1 == w.alice.uuid()));
    // The space of the path goes into the row.
    let space: Option<i16> =
        sqlx::query_scalar("SELECT space FROM audit_access WHERE operation = 'branches.join'")
            .fetch_one(&mut *c)
            .await
            .unwrap();
    assert_eq!(space, Some(w.cfg));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn audit_rows_name_the_space_of_the_object(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    db::grant(&mut c, w.bob, "viewer", Some(w.net)).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let space_of = |table: &'static str, operation: &'static str, outcome: &'static str| {
        let pool = s.pool().clone();
        async move {
            let sql = match table {
                "audit" => {
                    "SELECT space FROM audit WHERE operation = $1 AND outcome = $2 ORDER BY id"
                }
                _ => {
                    "SELECT space FROM audit_access WHERE operation = $1 AND outcome = $2 ORDER BY id"
                }
            };
            sqlx::query_scalar::<_, Option<i16>>(sql)
                .bind(operation)
                .bind(outcome)
                .fetch_all(&pool)
                .await
                .unwrap()
        }
    };

    // grants.delete: refused, then done. The row is gone after the call;
    // the audit rows still name its space.
    let grant = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": w.bob.to_string(), "role": "editor", "space": "net"}),
    )
    .await;
    assert_eq!(grant.status, StatusCode::CREATED, "{:?}", grant.body);
    let path = format!("/v1/grants/{}", grant.body["id"].as_str().unwrap());
    let reply = call(s, Method::DELETE, &path, &bob, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    let reply = call(s, Method::DELETE, &path, &alice, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{:?}", reply.body);
    assert_eq!(
        space_of("audit_access", "grants.delete", "denied").await,
        [Some(w.net)]
    );
    assert_eq!(
        space_of("audit", "grants.delete", "ok").await,
        [Some(w.net)]
    );

    // tokens.revoke: the space of the service of the token.
    let service = post(
        s,
        "/v1/services",
        &alice,
        json!({"name": "chef", "space": "cfg"}),
    )
    .await;
    assert_eq!(service.status, StatusCode::CREATED, "{:?}", service.body);
    let subject = service.body["id"].as_str().unwrap();
    let reply = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": subject, "role": "enroller", "space": "cfg"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let token = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "service", "subject": subject, "name": "chef", "scopes": ["enroll"]}),
    )
    .await;
    assert_eq!(token.status, StatusCode::CREATED, "{:?}", token.body);
    let path = format!("/v1/tokens/{}/revoke", token.body["id"].as_str().unwrap());
    let reply = post(s, &path, &alice, json!({})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(
        space_of("audit", "tokens.revoke", "ok").await,
        [Some(w.cfg)]
    );
    // A personal token has no space.
    let token = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "personal", "name": "cli", "scopes": ["read"]}),
    )
    .await;
    assert_eq!(token.status, StatusCode::CREATED, "{:?}", token.body);
    let path = format!("/v1/tokens/{}/revoke", token.body["id"].as_str().unwrap());
    assert_eq!(
        post(s, &path, &alice, json!({})).await.status,
        StatusCode::OK
    );
    assert_eq!(
        space_of("audit", "tokens.revoke", "ok").await,
        [Some(w.cfg), None]
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn grants_teams_and_permissions(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let alice = session(s, w.alice, Kind::Cli).await;
    let bob = session(s, w.bob, Kind::Cli).await;

    // alice is in the owner team and a landscape admin.
    let me = get(s, "/v1/me", &alice).await;
    assert_eq!(me.body["teams"][0]["handle"], "infra", "{:?}", me.body);
    let perms = get(s, "/v1/me/permissions?space=cfg", &alice).await;
    let list = perms.body["permissions"].as_array().unwrap().clone();
    assert!(list.contains(&json!("space.admin")), "{list:?}");
    let perms = get(s, "/v1/me/permissions", &alice).await;
    assert!(
        perms.body["permissions"]
            .as_array()
            .unwrap()
            .contains(&json!("landscape.admin"))
    );

    // A landscape viewer reads each space.
    let reply = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": w.bob.to_string(), "role": "viewer"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    for space in ["cfg", "net"] {
        let perms = get(s, &format!("/v1/me/permissions?space={space}"), &bob).await;
        assert!(
            perms.body["permissions"]
                .as_array()
                .unwrap()
                .contains(&json!("space.read"))
        );
    }
    // A role that the landscape does not take.
    let reply = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": w.bob.to_string(), "role": "editor"}),
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        reply.body
    );
    // The same grant twice.
    let reply = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": w.bob.to_string(), "role": "viewer"}),
    )
    .await;
    assert_eq!(reply.code(), "key.taken");

    // A space admin without landscape.admin gives no landscape grant.
    let carol = person(&mut c, "carol").await;
    db::grant(&mut c, carol, "owner", Some(w.cfg)).await;
    let carol_s = session(s, carol, Kind::Cli).await;
    let reply = post(
        s,
        "/v1/grants",
        &carol_s,
        json!({"subject": w.bob.to_string(), "role": "editor", "space": "cfg"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let reply = post(
        s,
        "/v1/grants",
        &carol_s,
        json!({"subject": carol.to_string(), "role": "viewer"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    let list = get(s, "/v1/grants?space=cfg", &carol_s).await;
    assert_eq!(
        list.body["items"].as_array().unwrap().len(),
        2,
        "{:?}",
        list.body
    );

    // Teams.
    let reply = post(
        s,
        "/v1/teams",
        &alice,
        json!({"handle": "netops", "oidc_group": "bembel-netops", "title": "Network"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    // The answer has the subject id; a grant takes the id or the handle.
    let netops = reply.body["id"].as_str().unwrap().to_owned();
    assert!(netops.starts_with("team:"), "{netops}");
    for (subject, role) in [(netops.as_str(), "viewer"), ("team:netops", "editor")] {
        let grant = post(
            s,
            "/v1/grants",
            &alice,
            json!({"subject": subject, "role": role, "space": "net"}),
        )
        .await;
        assert_eq!(grant.status, StatusCode::CREATED, "{:?}", grant.body);
        assert_eq!(grant.body["subject"]["id"], netops, "{:?}", grant.body);
    }
    let unknown = post(
        s,
        "/v1/grants",
        &alice,
        json!({"subject": "team:nobody", "role": "viewer", "space": "net"}),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
    let reply = post(
        s,
        "/v1/teams",
        &bob,
        json!({"handle": "other", "oidc_group": "bembel-other", "title": "Other"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    let teams = get(s, "/v1/teams", &alice).await;
    assert_eq!(
        teams.body["items"].as_array().unwrap().len(),
        2,
        "{:?}",
        teams.body
    );

    // An expired grant counts no more.
    sqlx::query("UPDATE grant_row SET expires_at = now() - interval '1 second' WHERE subject = $1 AND space IS NULL")
        .bind(w.bob.uuid())
        .execute(&mut *c)
        .await
        .unwrap();
    bembel_server::access::invalidate();
    let perms = get(s, "/v1/me/permissions?space=net", &bob).await;
    assert_eq!(perms.body["permissions"], json!([]));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn agents_of_a_person(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let alice = session(s, w.alice, Kind::Cli).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let reply = post(s, "/v1/agents", &alice, json!({"name": "helper"})).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(reply.body["handle"], "alice/helper");
    let agent = reply.body["id"].as_str().unwrap().to_owned();
    assert_eq!(
        post(s, "/v1/agents", &alice, json!({"name": "helper"}))
            .await
            .code(),
        "key.taken"
    );
    let list = get(s, "/v1/agents", &alice).await;
    assert_eq!(list.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(get(s, "/v1/agents", &bob).await.body["items"], json!([]));

    // An agent token: 30 days at most, never a session scope.
    let reply = post(
        s,
        "/v1/tokens",
        &alice,
        json!({"kind": "agent", "subject": agent, "name": "mcp", "scopes": ["read"]}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let token = reply.body["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("bmb_agt_"));
    let end: Timestamp = reply.body["expires_at"].as_str().unwrap().parse().unwrap();
    assert!((end - Timestamp::now()).as_hours() / 24 <= 30);
    // bob may not mint a token for the agent of alice.
    let reply = post(
        s,
        "/v1/tokens",
        &bob,
        json!({"kind": "agent", "subject": agent, "name": "x"}),
    )
    .await;
    assert!(
        matches!(reply.status.as_u16(), 403 | 404),
        "{:?}",
        reply.body
    );

    let bearer = Cred::Bearer(token);
    assert_eq!(get(s, "/v1/me", &bearer).await.status, StatusCode::OK);
    // bob does not see the agent; alice disables it.
    let path = format!("/v1/agents/{agent}/disable");
    assert_eq!(
        post(s, &path, &bob, json!({})).await.status,
        StatusCode::NOT_FOUND
    );
    let reply = post(s, &path, &alice, json!({})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["disabled"], true);
    assert_eq!(
        get(s, "/v1/me", &bearer).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn forget_a_person(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let alice = session(s, w.alice, Kind::Cli).await;
    let bob = session(s, w.bob, Kind::Cli).await;
    let mut c = conn(s).await;
    let (token, _) = mint(&mut c, w.bob, TokenKind::Personal, &["read"], None, days(1)).await;
    let path = format!("/v1/subjects/{}/forget", w.bob);
    let reply = post(s, &path, &bob, json!({"reason": "x"})).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    let reply = post(s, &path, &alice, json!({"reason": "request 42"})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let handle = reply.body["handle"].as_str().unwrap();
    assert!(
        handle.starts_with("former-") && handle.len() == 15,
        "{handle}"
    );
    assert_eq!(
        get(s, "/v1/me", &bob).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(s, "/v1/me", &Cred::Bearer(token)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let (issuer, external): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT issuer, external_id FROM subject WHERE id = $1")
            .bind(w.bob.uuid())
            .fetch_one(&mut *c)
            .await
            .unwrap();
    assert_eq!((issuer, external), (None, None));
    let detail: Value = sqlx::query_scalar(
        "SELECT detail FROM audit WHERE operation = 'subjects.forget' AND outcome = 'ok'",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(detail["reason"], "request 42");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn browser_writes_need_csrf_and_origin(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let Cred::Browser { secret, csrf } = session(s, w.alice, Kind::Browser).await else {
        unreachable!()
    };
    let good = Cred::Browser {
        secret: secret.clone(),
        csrf: csrf.clone(),
    };
    let me = get(s, "/v1/me", &Cred::Cli(secret.clone())).await;
    assert_eq!(me.body["csrf"], csrf.as_str(), "{:?}", me.body);
    assert_eq!(me.body["auth"], "browser-session");
    // A read needs neither.
    assert_eq!(
        get(s, "/v1/me", &Cred::Cli(secret.clone())).await.status,
        StatusCode::OK
    );
    let body = json!({"name": "helper"});
    // A write without the CSRF value: 403.
    let reply = post(s, "/v1/agents", &Cred::Cli(secret.clone()), body.clone()).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    let bad = Cred::Browser {
        secret: secret.clone(),
        csrf: "wrong".into(),
    };
    assert_eq!(
        post(s, "/v1/agents", &bad, body.clone()).await.status,
        StatusCode::FORBIDDEN
    );
    // A foreign Origin: 403.
    let request = http::Request::post("/v1/agents")
        .header(http::header::COOKIE, format!("bembel_session={secret}"))
        .header("x-bembel-csrf", &csrf)
        .header(http::header::ORIGIN, "https://evil.example.org")
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    assert_eq!(send(s, request).await.status, StatusCode::FORBIDDEN);
    let reply = post(s, "/v1/agents", &good, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);

    // Bembel-Origin: only a browser session says ui; nobody says chat.
    let request = |origin: &str, cred: &Cred| {
        let mut r = p6_common::request(Method::GET, "/v1/me", cred, None);
        r.headers_mut()
            .insert("bembel-origin", origin.parse().unwrap());
        r
    };
    let cli = session(s, w.alice, Kind::Cli).await;
    assert_eq!(send(s, request("ui", &good)).await.status, StatusCode::OK);
    assert_eq!(
        send(s, request("ui", &cli)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(s, request("chat", &good)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(s, request("adapter:ona", &cli)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(send(s, request("cli", &cli)).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn trusted_issuer_jwt(pool: PgPool) {
    let issuer = FakeIssuer::start().await;
    let mut config = config(None);
    config.auth.trusted_issuers = vec![TrustedIssuer {
        issuer: issuer.url().to_owned(),
        audience: "bembel".into(),
        discovery_url: String::new(),
        subjects: vec![SubjectMap {
            pattern: "system:serviceaccount:ci:[a-z-]+".into(),
            service: "ci-runner".into(),
        }],
    }];
    let s = state(pool, config);
    let mut c = conn(&s).await;
    let infra = db::team(&mut c, "infra").await;
    let cfg = db::space(&mut c, "cfg", &infra, &[]).await.id;
    let svc = service(&mut c, "ci-runner", cfg).await;
    db::grant(&mut c, svc, "writer", Some(cfg)).await;

    let jwt = issuer.workload_jwt("system:serviceaccount:ci:runner", "bembel");
    let me = get(&s, "/v1/me", &Cred::Bearer(jwt)).await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    assert_eq!(me.body["subject"]["handle"], "ci-runner");
    assert_eq!(me.body["auth"], "jwt");
    for jwt in [
        issuer.workload_jwt("system:serviceaccount:ci:runner", "other"),
        issuer.workload_jwt("system:serviceaccount:prod:runner", "bembel"),
        issuer.workload_jwt("xsystem:serviceaccount:ci:runner", "bembel"),
    ] {
        let reply = get(&s, "/v1/me", &Cred::Bearer(jwt)).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{:?}", reply.body);
    }
    issuer.set_now(Timestamp::now().as_second() - 3600);
    let old = issuer.workload_jwt("system:serviceaccount:ci:runner", "bembel");
    assert_eq!(
        get(&s, "/v1/me", &Cred::Bearer(old)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn sweep_removes_ended_rows(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let mut c = conn(s).await;
    let _live = session(s, w.alice, Kind::Cli).await;
    let _ended = session(s, w.bob, Kind::Cli).await;
    sqlx::query("UPDATE session SET idle_end = now() - interval '1 second' WHERE subject = $1")
        .bind(w.bob.uuid())
        .execute(&mut *c)
        .await
        .unwrap();
    mint(
        &mut c,
        w.alice,
        TokenKind::Personal,
        &["read"],
        None,
        days(1),
    )
    .await;
    mint(
        &mut c,
        w.alice,
        TokenKind::Personal,
        &["read"],
        None,
        days(-1),
    )
    .await;
    let (_, revoked) = mint(
        &mut c,
        w.alice,
        TokenKind::Personal,
        &["read"],
        None,
        days(1),
    )
    .await;
    sqlx::query("UPDATE token SET revoked_at = now() - interval '8 days' WHERE id = $1")
        .bind(revoked)
        .execute(&mut *c)
        .await
        .unwrap();
    bembel_server::auth::sweep(s).await.unwrap();
    let counts: (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM session), (SELECT count(*) FROM token)")
            .fetch_one(&mut *c)
            .await
            .unwrap();
    assert_eq!(counts, (1, 1));
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn access_writes_store_the_answer_in_the_write(pool: PgPool) {
    let w = world(pool).await;
    let s = &w.state;
    let alice = session(s, w.alice, Kind::Cli).await;
    let mut c = conn(s).await;
    db::answer_in_write(&mut c, &["team", "grant_row", "subject", "token"]).await;
    let created = |reply: &Reply| {
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
        reply.body["id"].as_str().unwrap().to_owned()
    };

    // A retry with the same key replays the stored answer.
    let team = json!({"handle": "netops", "oidc_group": "bembel-netops", "title": "Network"});
    let first = request(Method::POST, "/v1/teams", &alice, Some(&team));
    let key = first.headers()["idempotency-key"].clone();
    let first = send(s, first).await;
    created(&first);
    let mut again = request(Method::POST, "/v1/teams", &alice, Some(&team));
    again.headers_mut().insert("idempotency-key", key);
    let again = send(s, again).await;
    assert_eq!((again.status, &again.body), (first.status, &first.body));
    assert_eq!(again.headers["idempotent-replayed"], "true");

    let service = post(
        s,
        "/v1/services",
        &alice,
        json!({"name": "chef", "space": "cfg"}),
    )
    .await;
    let service = created(&service);
    let grant = json!({"subject": service, "role": "viewer", "space": "cfg"});
    created(&post(s, "/v1/grants", &alice, grant).await);
    let agent = created(&post(s, "/v1/agents", &alice, json!({"name": "helper"})).await);
    let token = json!({"kind": "personal", "name": "laptop", "scopes": ["read"]});
    let token = created(&post(s, "/v1/tokens", &alice, token).await);
    let reply = post(s, &format!("/v1/tokens/{token}/revoke"), &alice, json!({})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let reply = post(s, &format!("/v1/agents/{agent}/disable"), &alice, json!({})).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let forget = json!({"reason": "request 42"});
    let reply = post(s, &format!("/v1/subjects/{}/forget", w.bob), &alice, forget).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
}
