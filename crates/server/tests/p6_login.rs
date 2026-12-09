//! Login round trips against the fake issuer: the browser flow with PKCE
//! and the device grant. See `design/access#login`.

mod p6_common;

use bembel_core::SubjectKind;
use bembel_server::AppState;
use bembel_store::sqlx::{self, PgPool};
use bembel_testkit::db;
use bembel_testkit::oidc::{FakeIssuer, FakeUser};
use http::{Method, Request, StatusCode, header};
use p6_common::*;
use serde_json::{Value, json};

async fn setup(pool: PgPool) -> (FakeIssuer, AppState) {
    let issuer = FakeIssuer::start().await;
    issuer.set_user(FakeUser::new("sub-alice", "alice", &["/bembel-infra"]));
    let state = state(pool, config(Some(issuer.url())));
    let mut conn = conn(&state).await;
    let infra = db::team(&mut conn, "infra").await;
    db::space(&mut conn, "cfg", &infra, &[]).await;
    (issuer, state)
}

/// The value of a cookie in a `Set-Cookie` header of the reply.
fn set_cookie(reply: &Reply, name: &str) -> Option<String> {
    reply
        .headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| v.strip_prefix(&format!("{name}=")))
        .map(|v| v.split(';').next().unwrap_or_default().to_owned())
}

fn location(reply: &Reply) -> String {
    reply.headers[header::LOCATION].to_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn browser_login_round_trip(pool: PgPool) {
    let (issuer, s) = setup(pool).await;

    // 1. The server sends the browser to the provider.
    let start = get(&s, "/auth/login?return_to=/spaces/cfg", &Cred::Anonymous).await;
    assert_eq!(start.status, StatusCode::SEE_OTHER, "{:?}", start.body);
    let authorize = location(&start);
    assert!(authorize.starts_with(&format!("{}/authorize?", issuer.url())));
    assert!(authorize.contains("code_challenge_method=S256"));
    let login_cookie = set_cookie(&start, "bembel_login").expect("login cookie");

    // 2. The provider logs the user in and sends the browser back.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let answer = client.get(&authorize).send().await.unwrap();
    assert!(answer.status().is_redirection());
    let back = answer.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let back = back
        .strip_prefix(PUBLIC_URL)
        .expect("back to the server")
        .to_owned();
    assert!(back.starts_with("/auth/callback?"));

    // A callback without the login cookie, or with another state, fails.
    let reply = get(&s, &back, &Cred::Anonymous).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{:?}", reply.body);
    let forged = Request::get("/auth/callback?code=code-1&state=forged")
        .header(header::COOKIE, format!("bembel_login={login_cookie}"))
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(send(&s, forged).await.status, StatusCode::UNAUTHORIZED);

    // 3. The callback opens the session.
    let request = Request::get(&back)
        .header(header::COOKIE, format!("bembel_login={login_cookie}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let done = send(&s, request).await;
    assert_eq!(done.status, StatusCode::SEE_OTHER, "{:?}", done.body);
    assert_eq!(location(&done), "/spaces/cfg");
    let secret = set_cookie(&done, "bembel_session").expect("session cookie");
    let all: Vec<String> = done
        .headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    let session_header = all
        .iter()
        .find(|v| v.starts_with("bembel_session="))
        .expect("session cookie header");
    for part in ["HttpOnly", "Secure", "SameSite=Lax"] {
        assert!(session_header.contains(part), "{session_header}");
    }

    // 4. The session works; the person has the teams of the groups claim.
    let me = get(&s, "/v1/me", &Cred::Cli(secret.clone())).await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    assert_eq!(me.body["subject"]["handle"], "alice");
    assert_eq!(me.body["auth"], "browser-session");
    assert_eq!(me.body["teams"][0]["handle"], "infra");
    let csrf = me.body["csrf"].as_str().unwrap().to_owned();
    // The session answer has both ends and the idle time; the UI links
    // are empty without settings.
    assert_eq!(me.body["session"]["idle_timeout"], "PT8H", "{:?}", me.body);
    assert!(me.body["session"]["expires_at"].is_string());
    assert!(me.body["session"]["idle_expires_at"].is_string());
    assert_eq!(me.body["ui"]["help_url"], "");
    // The owner team gives owner rights in its space.
    let browser = Cred::Browser {
        secret: secret.clone(),
        csrf,
    };
    let perms = get(&s, "/v1/me/permissions?space=cfg", &browser).await;
    let list = perms.body["permissions"].as_array().unwrap();
    assert!(list.contains(&json!("space.admin")), "{list:?}");
    let mut c = conn(&s).await;
    let (issuer_col, sub, login): (Option<String>, Option<String>, bool) = sqlx::query_as(
        "SELECT issuer, external_id, last_login IS NOT NULL FROM subject WHERE kind = 'person'",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(issuer_col.as_deref(), Some(issuer.url()));
    assert_eq!(sub.as_deref(), Some("sub-alice"));
    assert!(login);

    // 5. Logout: CSRF is needed; the session ends; the answer names the
    // end-session endpoint.
    let reply = call(
        &s,
        Method::POST,
        "/auth/logout",
        &Cred::Cli(secret.clone()),
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    let reply = call(&s, Method::POST, "/auth/logout", &browser, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let end = reply.body["end_session_url"].as_str().unwrap();
    assert!(
        end.starts_with(&format!("{}/logout?", issuer.url())),
        "{end}"
    );
    assert!(end.contains("id_token_hint="));
    let me = get(&s, "/v1/me", &Cred::Cli(secret)).await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);

    assert_eq!(
        audit_rows(&mut c, "audit_access", "auth.login", "ok").await,
        1
    );
    assert_eq!(
        audit_rows(&mut c, "audit_access", "auth.logout", "ok").await,
        1
    );
    // A code works one time only.
    let request = Request::get(&back)
        .header(header::COOKIE, format!("bembel_login={login_cookie}"))
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(send(&s, request).await.status, StatusCode::UNAUTHORIZED);
}

async fn device_poll(s: &AppState, code: &str) -> Reply {
    post(
        s,
        "/auth/login/device/token",
        &Cred::Anonymous,
        json!({"device_code": code}),
    )
    .await
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn device_grant_round_trip(pool: PgPool) {
    let (issuer, s) = setup(pool).await;
    let start = call(
        &s,
        Method::POST,
        "/auth/login/device",
        &Cred::Anonymous,
        None,
    )
    .await;
    assert_eq!(start.status, StatusCode::OK, "{:?}", start.body);
    let code = start.body["device_code"].as_str().unwrap().to_owned();
    let user_code = start.body["user_code"].as_str().unwrap().to_owned();
    assert!(
        start.body["verification_uri"]
            .as_str()
            .unwrap()
            .starts_with(issuer.url())
    );
    assert!(start.body["interval"].as_u64().unwrap() >= 1);

    let reply = device_poll(&s, &code).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["error"], "authorization_pending");
    let reply = device_poll(&s, "forged").await;
    assert_eq!(reply.body["error"], "invalid_grant");

    assert!(issuer.approve(&user_code));
    let reply = device_poll(&s, &code).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["handle"], "alice");
    let secret = reply.body["session"].as_str().unwrap().to_owned();
    assert!(reply.body["csrf"].is_string());

    // A CLI session writes without CSRF and has all scopes.
    let cli = Cred::Cli(secret.clone());
    let me = get(&s, "/v1/me", &cli).await;
    assert_eq!(me.body["auth"], "cli-session", "{:?}", me.body);
    assert!(
        me.body["scopes"]
            .as_array()
            .unwrap()
            .contains(&json!("admin"))
    );
    let reply = post(&s, "/v1/agents", &cli, json!({"name": "helper"})).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    // The device code is used up.
    assert_eq!(device_poll(&s, &code).await.status, StatusCode::BAD_REQUEST);

    let mut c = conn(&s).await;
    let origin: String = sqlx::query_scalar(
        "SELECT origin FROM audit_access WHERE operation = 'auth.login' AND outcome = 'ok'",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(origin, "cli");

    // A CLI logout needs no CSRF.
    let reply = call(&s, Method::POST, "/auth/logout", &cli, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(
        get(&s, "/v1/me", &cli).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_new_team_takes_the_persons_of_its_group_at_once(pool: PgPool) {
    let (issuer, s) = setup(pool).await;
    issuer.auto_approve(true);
    issuer.set_user(FakeUser::new(
        "sub-alice",
        "alice",
        &["/bembel-infra", "/bembel-net"],
    ));
    let start = call(
        &s,
        Method::POST,
        "/auth/login/device",
        &Cred::Anonymous,
        None,
    )
    .await;
    let reply = device_poll(&s, start.body["device_code"].as_str().unwrap()).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let cli = Cred::Cli(reply.body["session"].as_str().unwrap().to_owned());
    let mut c = conn(&s).await;
    sqlx::query(
        "INSERT INTO grant_row (id, subject, role) \
         SELECT gen_random_uuid(), id, 'admin' FROM team WHERE handle = 'infra'",
    )
    .execute(&mut *c)
    .await
    .unwrap();
    // Another person logged in before without the group.
    db::subject(&mut c, SubjectKind::Person, "bob", None).await;

    // The team of a group comes after the login: the session has it at once.
    let reply = post(
        &s,
        "/v1/teams",
        &cli,
        json!({"handle": "net", "oidc_group": "bembel-net", "title": "Network"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    let me = get(&s, "/v1/me", &cli).await;
    let teams: Vec<&str> = me.body["teams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["handle"].as_str().unwrap())
        .collect();
    assert_eq!(teams, ["infra", "net"], "{:?}", me.body);
    let members: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM subject_team st JOIN team t ON t.id = st.team \
         WHERE t.handle = 'net'",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    assert_eq!(members, 1);
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn a_new_login_reads_the_groups_and_the_disabled_flag(pool: PgPool) {
    let (issuer, s) = setup(pool).await;
    issuer.auto_approve(true);
    let login = async |s: &AppState| -> Reply {
        let start = call(
            s,
            Method::POST,
            "/auth/login/device",
            &Cred::Anonymous,
            None,
        )
        .await;
        device_poll(s, start.body["device_code"].as_str().unwrap()).await
    };
    let first = login(&s).await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    let cli = Cred::Cli(first.body["session"].as_str().unwrap().to_owned());
    assert_eq!(
        get(&s, "/v1/me", &cli).await.body["teams"][0]["handle"],
        "infra"
    );

    // The groups claim changes: the next login drops the team.
    issuer.set_user(FakeUser::new("sub-alice", "alice", &[]));
    let second = login(&s).await;
    let cli = Cred::Cli(second.body["session"].as_str().unwrap().to_owned());
    assert_eq!(get(&s, "/v1/me", &cli).await.body["teams"], json!([]));

    // Another person with a taken user name gets a suffix.
    issuer.set_user(FakeUser::new("sub-other", "alice", &[]));
    let other = login(&s).await;
    assert_ne!(other.body["handle"], "alice", "{:?}", other.body);
    assert!(other.body["handle"].as_str().unwrap().starts_with("alice"));

    // A disabled person cannot log in; the refusal leaves a row.
    let mut c = conn(&s).await;
    sqlx::query("UPDATE subject SET disabled = true WHERE external_id = 'sub-alice'")
        .execute(&mut *c)
        .await
        .unwrap();
    issuer.set_user(FakeUser::new("sub-alice", "alice", &[]));
    let refused = login(&s).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
    assert_eq!(
        get(&s, "/v1/me", &cli).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        audit_rows(&mut c, "audit_access", "auth.login", "denied").await,
        1
    );
    let rows: Vec<Value> = sqlx::query_scalar("SELECT detail FROM audit_access ORDER BY id")
        .fetch_all(&mut *c)
        .await
        .unwrap();
    assert_eq!(rows.len(), 4);
}
