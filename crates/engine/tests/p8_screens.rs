//! Screens, saved queries and requests.

mod p8_seed;

use std::sync::Arc;

use bembel_core::Code;
use bembel_core::access::SubjectKind;
use bembel_core::dto::read::{
    NewRequest, QueryDecl, QueryGetQuery, QueryListQuery, QueryRun, Reach, RequestListQuery,
    RequestState, RequestUpdate, RequestVote, ScreenDecl,
};
use bembel_engine::DenyAll;
use bembel_testkit::db;
use bembel_testkit::fixtures::{GROUP, HOST, ROLE};
use p8_seed::{Seed, name, seed};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn setup(s: &Seed) {
    s.space("cfg").await;
    s.words("cfg", &[HOST, GROUP, ROLE]).await;
    for n in 0..3 {
        s.create(
            "cfg",
            "config/host",
            json!({"config/host.fqdn": format!("cn-{n}.example.org")}),
        )
        .await;
    }
}

fn screen(panel: Value) -> ScreenDecl {
    serde_json::from_value(json!({
        "screen": "row-b", "title": "Row B",
        "params": {"row": {"type": "string"}},
        "panels": [panel, {"id": "inspector", "view": "form", "of": "selection(hosts)"}],
        "links": [{"from": "hosts", "selection": "inspector"}]
    }))
    .unwrap()
}

fn hosts_panel() -> Value {
    json!({
        "id": "hosts", "view": "table", "of": "cfg:config/host@1",
        "where": "self.host.role == params.row",
        "columns": ["host.fqdn", "size(self.host.fqdn)"], "sort": ["-host.fqdn"],
        "colour": {"value": "self.host.cores > 8", "map": {"true": "warning"}},
        "style": {"row": {"colour": "accent", "font-weight": 600}}
    })
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn screens_with_revisions_and_team_defaults(pool: PgPool) {
    let s = seed(pool).await;
    setup(&s).await;
    let first = s
        .engine
        .screen_put(&s.actor, "row-b", &screen(hosts_panel()), None)
        .await
        .unwrap();
    assert_eq!(
        (first.revision, first.reach, first.owner),
        (1, Reach::Me, Some(s.person))
    );
    let second = s
        .engine
        .screen_put(&s.actor, "row-b", &screen(hosts_panel()), Some("\"1\""))
        .await
        .unwrap();
    assert_eq!((second.id, second.revision), (first.id, 2));
    let stale = s
        .engine
        .screen_put(&s.actor, "row-b", &screen(hosts_panel()), Some("\"1\""))
        .await
        .unwrap_err();
    assert!(stale.is(Code::PreconditionFailed));
    assert_eq!(stale.extra["current_etag"], json!("\"2\""));

    for (change, code) in [
        (json!({"view": "pie"}), Code::ValidationFailed),
        (json!({"of": "config/host"}), Code::ValidationFailed),
        (json!({"of": "cfg:config/rack@1"}), Code::WordUnknown),
        (
            json!({"colour": {"value": "true", "map": {"true": "#f00"}}}),
            Code::ValidationFailed,
        ),
        (
            json!({"style": {"row": {"position": "fixed"}}}),
            Code::ValidationFailed,
        ),
        (json!({"sort": ["host.nothing"]}), Code::ValidationFailed),
    ] {
        let mut panel = hosts_panel();
        for (k, v) in change.as_object().unwrap() {
            panel[k] = v.clone();
        }
        let problem = s
            .engine
            .screen_put(&s.actor, "row-b", &screen(panel), None)
            .await
            .unwrap_err();
        assert!(problem.is(code), "{change}: {problem:?}");
    }
    let problem = s
        .engine
        .screen_put(&s.actor, "row-c", &screen(hosts_panel()), None)
        .await
        .unwrap_err();
    assert!(problem.is(Code::ValidationFailed), "the name of the path");

    // Share to the team; a member reads the default and copies it at the
    // first change.
    let shared = s
        .engine
        .screen_share(&s.actor, "row-b", "infra")
        .await
        .unwrap();
    assert_eq!(
        (shared.reach, shared.team.as_deref(), shared.owner),
        (Reach::Team, Some("infra"), None)
    );
    let bob = s.subject(SubjectKind::Person, "bob", None).await;
    let mut conn = s.pool.acquire().await.unwrap();
    db::join_team(&mut conn, bob.subject, &s.team).await;
    let default = s.engine.screen_get(&bob, "row-b").await.unwrap();
    assert_eq!(default.id, shared.id);
    let copy = s
        .engine
        .screen_put(&bob, "row-b", &screen(hosts_panel()), Some("\"1\""))
        .await
        .unwrap();
    assert_eq!(
        (copy.copied_from, copy.copied_revision),
        (Some(shared.id), Some(1))
    );
    assert_eq!(s.engine.screens_list(&bob).await.unwrap().len(), 2);
    s.engine.screen_delete(&bob, "row-b").await.unwrap();
    assert_eq!(
        s.engine.screen_get(&bob, "row-b").await.unwrap().id,
        shared.id
    );
    assert!(
        s.engine
            .screen_delete(&bob, "row-b")
            .await
            .unwrap_err()
            .is(Code::NotFound)
    );

    let carol = s.subject(SubjectKind::Person, "carol", None).await;
    s.engine
        .screen_put(&carol, "row-b", &screen(hosts_panel()), None)
        .await
        .unwrap();
    let problem = s
        .engine
        .screen_share(&carol, "row-b", "infra")
        .await
        .unwrap_err();
    assert!(problem.is(Code::PermissionDenied));
    let service = s.subject(SubjectKind::Service, "awx", None).await;
    assert!(
        s.engine
            .screens_list(&service)
            .await
            .unwrap_err()
            .is(Code::PermissionDenied)
    );
}

fn query(reach: &str, extra: Value) -> QueryDecl {
    let mut body = json!({"query": "hosts", "reach": reach, "of": "cfg:config/host@1",
                          "params": {"role": {"type": "string", "default": "compute"}},
                          "sort": ["host.fqdn"]});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    serde_json::from_value(body).unwrap()
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn saved_queries_keep_their_revisions(pool: PgPool) {
    let s = seed(pool).await;
    setup(&s).await;
    let one = s
        .engine
        .query_put(&s.actor, "hosts", &query("me", json!({})), None)
        .await
        .unwrap();
    assert_eq!((one.revision, one.space.as_str()), (1, "cfg"));
    let two = s
        .engine
        .query_put(
            &s.actor,
            "hosts",
            &query("me", json!({"fields": ["host.fqdn"]})),
            Some("\"1\""),
        )
        .await
        .unwrap();
    assert_eq!((two.id, two.revision), (one.id, 2));
    let stale = s
        .engine
        .query_put(&s.actor, "hosts", &query("me", json!({})), Some("\"1\""))
        .await
        .unwrap_err();
    assert!(stale.is(Code::PreconditionFailed));
    let old = QueryGetQuery {
        revision: Some(1),
        ..QueryGetQuery::default()
    };
    assert!(
        s.engine
            .query_get(&s.actor, "hosts", &old)
            .await
            .unwrap()
            .declaration
            .fields
            .is_empty()
    );

    let bad_var = query("me", json!({"vars": {"role": "host.role"}}));
    assert!(
        s.engine
            .query_put(&s.actor, "hosts", &bad_var, None)
            .await
            .unwrap_err()
            .is(Code::ValidationFailed)
    );
    let no_team = query("team", json!({}));
    assert!(
        s.engine
            .query_put(&s.actor, "hosts", &no_team, None)
            .await
            .unwrap_err()
            .is(Code::ValidationFailed)
    );
    let agent = s
        .subject(SubjectKind::Agent, "helper", Some(s.person))
        .await;
    let team = query("team", json!({"team": "infra", "query": "fleet"}));
    let problem = s
        .engine
        .query_put(&agent, "fleet", &team, None)
        .await
        .unwrap_err();
    assert!(
        problem.is(Code::PermissionDenied),
        "agents never change team queries"
    );
    let fleet = s
        .engine
        .query_put(&s.actor, "fleet", &team, None)
        .await
        .unwrap();
    assert_eq!(
        (fleet.reach, fleet.team.as_deref()),
        (Reach::Team, Some("infra"))
    );
    // Only a member of the team changes its query.
    let outsider = s.subject(SubjectKind::Person, "bob", None).await;
    let problem = s
        .engine
        .query_put(&outsider, "fleet", &team, Some("\"1\""))
        .await
        .unwrap_err();
    assert!(problem.is(Code::PermissionDenied), "{problem:?}");
    let problem = s
        .engine
        .query_delete(&outsider, "fleet", None)
        .await
        .unwrap_err();
    assert!(problem.is(Code::PermissionDenied), "{problem:?}");
    let mut conn = s.pool.acquire().await.unwrap();
    let ops = db::team(&mut conn, "ops").await;
    db::join_team(&mut conn, s.person, &ops).await;
    let other = query("team", json!({"team": "ops", "query": "fleet"}));
    let problem = s
        .engine
        .query_put(&s.actor, "fleet", &other, None)
        .await
        .unwrap_err();
    assert!(problem.is(Code::KeyTaken));

    let list = s
        .engine
        .queries_list(&s.actor, &QueryListQuery::default())
        .await
        .unwrap();
    let names: Vec<_> = list.iter().map(|q| (q.name.as_str(), q.revision)).collect();
    assert_eq!(names, [("hosts", 2), ("fleet", 1)]);

    let run: QueryRun = serde_json::from_value(json!({"page_size": 2})).unwrap();
    let page = s.engine.queries_run(&s.actor, "hosts", &run).await.unwrap();
    assert_eq!(page.items.len(), 2);
    let fqdn = |r: &bembel_core::Record| r.values[&"config/host.fqdn".parse().unwrap()].clone();
    assert_eq!(fqdn(&page.items[0]), json!("cn-0.example.org"));
    assert_eq!(page.items[0].fields["host.fqdn"], json!("cn-0.example.org"));
    let next = QueryRun {
        page_token: page.next_page_token,
        ..run.clone()
    };
    let page = s
        .engine
        .queries_run(&s.actor, "hosts", &next)
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let bad = QueryRun {
        params: [("nothing".to_owned(), json!(1))].into(),
        ..run
    };
    assert!(
        s.engine
            .queries_run(&s.actor, "hosts", &bad)
            .await
            .unwrap_err()
            .is(Code::ValidationFailed)
    );

    // A delete hides the query; pinned revisions keep working.
    s.engine
        .query_delete(&s.actor, "fleet", None)
        .await
        .unwrap();
    assert!(
        s.engine
            .query_get(&s.actor, "fleet", &QueryGetQuery::default())
            .await
            .unwrap_err()
            .is(Code::NotFound)
    );
    let pinned = QueryGetQuery {
        revision: Some(1),
        ..QueryGetQuery::default()
    };
    assert!(
        s.engine
            .query_get(&s.actor, "fleet", &pinned)
            .await
            .unwrap()
            .deleted
    );
    let mut conn = s.pool.acquire().await.unwrap();
    let space = bembel_store::landscape::space_by_name(&mut conn, "cfg")
        .await
        .unwrap()
        .unwrap();
    assert!(
        s.engine
            .pinned_query(&mut conn, space.id, "fleet", 1)
            .await
            .is_ok()
    );
    let _ = name("cfg");
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn requests_collect_votes(pool: PgPool) {
    let s = seed(pool).await;
    s.space("landscape").await;
    let new = |title: &str| NewRequest {
        title: title.into(),
        wish: "A view of free rack units per row.".into(),
        case: "Planning row B takes a day.".into(),
    };
    let request = s
        .engine
        .request_create(&s.actor, &new("Free units per row"))
        .await
        .unwrap();
    assert_eq!((request.state, request.votes), (RequestState::Open, 0));
    let events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM event WHERE type = 'request.created'")
            .fetch_one(&s.pool)
            .await
            .unwrap();
    assert_eq!(events, 1);
    s.engine
        .request_create(&s.actor, &new("Cable labels"))
        .await
        .unwrap();
    assert!(s.engine.request_create(&s.actor, &new(" ")).await.is_err());

    let vote = RequestVote {
        note: Some("Needed for row C too.".into()),
    };
    assert_eq!(
        s.engine
            .request_vote(&s.actor, request.id, &vote)
            .await
            .unwrap()
            .votes,
        1
    );
    assert_eq!(
        s.engine
            .request_vote(&s.actor, request.id, &vote)
            .await
            .unwrap()
            .votes,
        1
    );
    let bob = s.subject(SubjectKind::Person, "bob", None).await;
    assert_eq!(
        s.engine
            .request_vote(&bob, request.id, &RequestVote::default())
            .await
            .unwrap()
            .votes,
        2
    );

    let first = RequestListQuery {
        state: Some(RequestState::Open),
        page_size: Some(1),
        ..RequestListQuery::default()
    };
    let page = s.engine.requests_list(&s.actor, &first).await.unwrap();
    assert_eq!(page.items.len(), 1);
    let rest = RequestListQuery {
        page_token: page.next_page_token,
        ..first.clone()
    };
    let page = s.engine.requests_list(&s.actor, &rest).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.next_page_token.is_none());

    let update = RequestUpdate {
        state: Some(RequestState::Accepted),
        note: Some("Planned for the next release.".into()),
    };
    let denied = s.engine.clone().with_access(Arc::new(DenyAll));
    assert!(
        denied
            .request_update(&s.actor, request.id, &update)
            .await
            .unwrap_err()
            .is(Code::PermissionDenied)
    );
    let accepted = s
        .engine
        .request_update(&s.actor, request.id, &update)
        .await
        .unwrap();
    assert_eq!(accepted.state, RequestState::Accepted);
    assert_eq!(
        accepted.note.as_deref(),
        Some("Planned for the next release.")
    );
    let open = s.engine.requests_list(&s.actor, &first).await.unwrap();
    assert_eq!(open.items.len(), 1);
}
