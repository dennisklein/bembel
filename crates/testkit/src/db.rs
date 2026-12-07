//! Seeds for database tests. Each function panics on an error: a seed that
//! fails is a broken test.

use bembel_core::access::{Actor, AuthKind, Origin, Scope, SubjectId, SubjectKind};
use bembel_core::id::from_uuid;
use bembel_core::space::{SpaceKind, SpaceSettings};
use bembel_core::{SpaceName, Ulid};
use bembel_store::landscape::{self, NewSpace, SpaceRow, TeamRow};
use bembel_store::{Conn, sqlx};
use uuid::Uuid;

/// Creates a team with the OIDC group `bembel-<handle>`.
pub async fn team(conn: &mut Conn, handle: &str) -> TeamRow {
    let team = TeamRow {
        id: Uuid::new_v4(),
        handle: handle.to_owned(),
        oidc_group: format!("bembel-{handle}"),
        title: handle.to_owned(),
    };
    landscape::create_team(conn, &team).await.expect("team");
    team
}

/// Creates a native space with its main branch and the given packs.
pub async fn space(conn: &mut Conn, name: &str, owner: &TeamRow, packs: &[&str]) -> SpaceRow {
    let name: SpaceName = name.parse().expect("space name");
    let packs: Vec<String> = packs.iter().map(|p| (*p).to_owned()).collect();
    let new = NewSpace {
        name: &name,
        title: name.as_str(),
        kind: SpaceKind::Native,
        owner_team: owner.id,
        packs: &packs,
        settings: &SpaceSettings::default(),
        main_branch: Uuid::new_v4(),
    };
    let id = landscape::create_space(conn, &new).await.expect("space");
    landscape::space_by_id(conn, id)
        .await
        .expect("space row")
        .expect("space exists")
}

/// Creates a person, a service or an agent. An agent needs `acts_for`.
pub async fn subject(
    conn: &mut Conn,
    kind: SubjectKind,
    handle: &str,
    acts_for: Option<SubjectId>,
) -> SubjectId {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO subject (id, kind, handle, acts_for) VALUES ($1, $2, $3, $4)")
        .bind(id)
        .bind(kind.as_str())
        .bind(handle)
        .bind(acts_for.map(|s| s.uuid()))
        .execute(conn)
        .await
        .expect("subject");
    SubjectId::new(kind, from_uuid(id))
}

/// Puts a subject into a team.
pub async fn join_team(conn: &mut Conn, subject: SubjectId, team: &TeamRow) {
    sqlx::query("INSERT INTO subject_team (subject, team) VALUES ($1, $2)")
        .bind(subject.uuid())
        .bind(team.id)
        .execute(conn)
        .await
        .expect("subject_team");
}

/// Gives a subject a role. `space` is `None` for the landscape.
pub async fn grant(conn: &mut Conn, subject: SubjectId, role: &str, space: Option<i16>) {
    sqlx::query("INSERT INTO grant_row (id, subject, role, space) VALUES ($1, $2, $3, $4)")
        .bind(Uuid::new_v4())
        .bind(subject.uuid())
        .bind(role)
        .bind(space)
        .execute(conn)
        .await
        .expect("grant");
}

/// The actor of a browser session of a person, with all scopes.
pub fn session(person: SubjectId) -> Actor {
    Actor {
        subject: person,
        acts_for: None,
        auth: AuthKind::BrowserSession,
        origin: Origin::Ui,
        scopes: Scope::ALL.iter().copied().collect(),
        spaces: None,
        record: None,
        call_id: "call_test".into(),
    }
}

/// The actor of a session of a person that no table holds. For tests
/// without a database.
pub fn loose_session() -> Actor {
    session(SubjectId::new(SubjectKind::Person, Ulid::from_parts(1, 1)))
}

/// Makes each commit that writes to one of `tables` fail while a claimed
/// idempotency key has no answer. A keyed call that stores its answer
/// after the commit of its write fails with `500`; a call that stores it in
/// the write transaction passes. Calls of the test must run one at a time.
pub async fn answer_in_write(conn: &mut Conn, tables: &[&str]) {
    sqlx::query(
        "CREATE OR REPLACE FUNCTION test_answer_in_write() RETURNS trigger AS $$ \
         BEGIN \
           IF EXISTS (SELECT 1 FROM idempotency_key WHERE status IS NULL) THEN \
             RAISE EXCEPTION 'a claimed idempotency key has no answer at the commit'; \
           END IF; \
           RETURN NULL; \
         END $$ LANGUAGE plpgsql",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    for table in tables {
        let sql = format!(
            "CREATE CONSTRAINT TRIGGER test_answer_in_write \
             AFTER INSERT OR UPDATE OR DELETE ON {table} \
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW \
             EXECUTE FUNCTION test_answer_in_write()"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
}
