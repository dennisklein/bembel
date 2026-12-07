//! Two servers on one database: each has its own engine and its own pool,
//! as two replicas have. Calls go through the router; a header names the
//! actor. See `design/testing#concurrency-tests`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use bembel_contract::{Operation, Registry};
use bembel_core::event::EventType;
use bembel_core::{Actor, BranchSel, Code, Config, Problem, SpaceName, SubjectKind};
use bembel_engine::{AllowAll as EngineAllowAll, Engine, PackRegistry, word_commands};
use bembel_server::probes::Readiness;
use bembel_server::security::{AllowAll, NoAudit, Refusal};
use bembel_server::{AppState, Authenticator, NoUi, router};
use bembel_testkit::{db, fixtures};
use http::request::Parts;
use http::{HeaderMap, HeaderName, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;
use uuid::Uuid;

/// The spaces of the lab. Each has the words below.
pub const SPACES: [&str; 2] = ["lab", "net"];

/// The header that names the actor of a test call.
pub const ACTOR: HeaderName = HeaderName::from_static("x-test-actor");

/// A kind with free fields and a landscape key.
const ITEM: &str = "
word: kind
name: lab/item
description: An item.
keys: [serial]
fields:
  serial: {type: string, key: serial}
  a: {type: string}
  b: {type: string}
";

/// A kind with a pool of rack units.
const RACK: &str = "
word: kind
name: lab/rack
description: A rack.
fields:
  height: {type: integer}
pools:
  front: {min: 1, max: height}
";

/// A kind whose position comes from the pool of its rack.
const DEVICE: &str = "
word: kind
name: lab/device
description: A device.
fields:
  name: {type: string, required: true}
  rack: {type: ref, target: lab/rack}
  position: {type: integer, pool: 'rack#front'}
";

/// The number of rounds of each scenario: `BEMBEL_CONCURRENCY_ROUNDS`,
/// default 3. The tier job of the nightly workflow raises it.
pub fn rounds() -> usize {
    std::env::var("BEMBEL_CONCURRENCY_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3)
}

/// Finds the actor by the header `x-test-actor`; the default is `ada`.
struct ByHeader(BTreeMap<String, Actor>);

#[async_trait]
impl Authenticator for ByHeader {
    async fn authenticate(
        &self,
        parts: &Parts,
        _: &Operation,
        call_id: &str,
    ) -> Result<Actor, Refusal> {
        let who = parts
            .headers
            .get(&ACTOR)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("ada");
        let actor = self
            .0
            .get(who)
            .ok_or_else(|| Problem::new(Code::AuthRequired))?;
        Ok(Actor {
            call_id: call_id.to_owned(),
            ..actor.clone()
        })
    }
}

/// The answer of one call.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: StatusCode,
    pub body: Value,
    pub headers: HeaderMap,
}

impl Reply {
    pub fn ok(&self) -> bool {
        self.status.is_success()
    }

    /// The problem code, or "".
    pub fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or("")
    }

    /// Asserts a success and gives the body.
    #[track_caller]
    pub fn expect_ok(&self) -> &Value {
        assert!(self.ok(), "{} {}", self.status, self.body);
        &self.body
    }

    /// Asserts a problem answer with one of `codes`: never a server
    /// error, always `application/problem+json` with the status in the
    /// body.
    #[track_caller]
    pub fn expect_problem(&self, codes: &[&str]) {
        assert!(
            !self.status.is_server_error() && !self.ok(),
            "{} {}",
            self.status,
            self.body
        );
        let media = self
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert_eq!(media, "application/problem+json", "{}", self.body);
        assert_eq!(self.body["status"], self.status.as_u16(), "{}", self.body);
        assert!(
            codes.contains(&self.code()),
            "{} {}",
            self.status,
            self.body
        );
    }
}

/// Two servers on one database, three actors and the spaces of
/// [`SPACES`].
#[derive(Clone)]
pub struct Lab {
    pub servers: Vec<AppState>,
    /// A pool for checks and seeds.
    pub pool: PgPool,
    /// The actor of the seeds.
    seeder: Actor,
}

/// Runs a scenario on a runtime with 4 threads, so that the two servers
/// really run at the same time. A panic of the scenario fails the test.
pub async fn run<F, Fut>(options: PgConnectOptions, config: Config, scenario: F)
where
    F: FnOnce(Lab) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    let outcome = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async move {
            let lab = Lab::new(options, config).await;
            scenario(lab.clone()).await;
            for server in &lab.servers {
                server.pool().close().await;
            }
            lab.pool.close().await;
        });
    })
    .await;
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
}

/// The configuration of the servers: no rate limits, because each test
/// sends many calls of one subject.
pub fn config() -> Config {
    let mut config = Config::default();
    config.limits.calls_per_second = 0;
    config.limits.commands_per_second = 0;
    config
}

async fn pool(options: &PgConnectOptions, size: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(size)
        .connect_with(options.clone())
        .await
        .expect("pool")
}

impl Lab {
    async fn new(options: PgConnectOptions, config: Config) -> Self {
        let check = pool(&options, 3).await;
        let mut conn = check.acquire().await.unwrap();
        let mut actors = BTreeMap::new();
        for handle in ["ada", "bob"] {
            let id = db::subject(&mut conn, SubjectKind::Person, handle, None).await;
            actors.insert(handle.to_owned(), db::session(id));
        }
        let id = db::subject(&mut conn, SubjectKind::Service, "importer", None).await;
        actors.insert("importer".to_owned(), db::session(id));
        let auth = Arc::new(ByHeader(actors.clone()));
        let config = Arc::new(config);
        let mut servers = Vec::new();
        for _ in 0..2 {
            let engine = Engine::new(
                pool(&options, 6).await,
                (*config).clone(),
                PackRegistry::default(),
            )
            .with_access(Arc::new(EngineAllowAll));
            servers.push(AppState {
                engine,
                registry: Arc::new(Registry::standard()),
                auth: auth.clone(),
                authz: Arc::new(AllowAll),
                audit: Arc::new(NoAudit),
                ui: Arc::new(NoUi),
                ready: Arc::new(Readiness::default()),
            });
        }
        let lab = Self {
            servers,
            pool: check,
            seeder: actors["ada"].clone(),
        };
        for name in SPACES {
            let team = db::team(&mut conn, &format!("team-{name}")).await;
            let space = db::space(&mut conn, name, &team, &[]).await;
            sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
                .bind(space.id)
                .bind(json!({"direct_main": [
                    {"service": "importer", "kinds": ["lab/item", "lab/rack", "lab/device"]}
                ]}))
                .execute(&mut *conn)
                .await
                .unwrap();
            lab.put_words(name, &[ITEM, RACK, DEVICE]).await;
        }
        drop(conn);
        lab
    }

    /// Puts words on main of a space.
    pub async fn put_words(&self, space: &str, yamls: &[&str]) {
        let space: SpaceName = space.parse().unwrap();
        self.servers[0]
            .engine
            .write(&self.seeder, &space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    for yaml in yamls {
                        let word = fixtures::declaration(yaml).name().clone();
                        let seq = cx
                            .emit(EventType::WordChanged, None, Some(&word), json!({}))
                            .await?;
                        word_commands::put_word(cx, fixtures::word(yaml, seq)).await?;
                    }
                    Ok(())
                })
            })
            .await
            .unwrap();
    }

    /// Lets the service `importer` write records of more kinds on main of
    /// a space.
    pub async fn allow_main(&self, space: &str, kinds: &[&str]) {
        sqlx::query(
            "UPDATE space SET settings = jsonb_set(settings, '{direct_main,0,kinds}', \
             (settings #> '{direct_main,0,kinds}') || $2) WHERE name = $1",
        )
        .bind(space)
        .bind(json!(kinds))
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Sends one call to a server as `who`. A body gets a new
    /// idempotency key.
    pub async fn call(
        &self,
        server: usize,
        who: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Reply {
        let key = body.as_ref().map(|_| format!("key-{}", Uuid::new_v4()));
        self.call_keyed(server, who, method, path, key.as_deref(), body)
            .await
    }

    /// Sends one call with the given idempotency key.
    pub async fn call_keyed(
        &self,
        server: usize,
        who: &str,
        method: &str,
        path: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> Reply {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(&ACTOR, who);
        if let Some(key) = key {
            request = request.header("idempotency-key", key);
        }
        if body.is_some() {
            request = request.header("content-type", "application/json");
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let state = self.servers[server % self.servers.len()].clone();
        let response = router(state)
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply {
            status,
            body,
            headers,
        }
    }

    /// Runs a command batch on main as the service `importer`.
    pub async fn on_main(&self, server: usize, space: &str, commands: Value) -> Reply {
        let path = format!("/v1/spaces/{space}/branches/main/commands");
        self.call(
            server,
            "importer",
            "POST",
            &path,
            Some(json!({ "commands": commands })),
        )
        .await
    }

    /// A new record on main; gives its thing id.
    pub async fn create_main(&self, space: &str, kind: &str, set: Value) -> String {
        let reply = self
            .on_main(
                0,
                space,
                json!([{"op": "record.create", "kind": kind, "set": set}]),
            )
            .await;
        reply.expect_ok()["events"][0]["subject"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// A new branch of `ada`; gives its id.
    pub async fn branch(&self, space: &str, name: &str, change_set: Option<&str>) -> String {
        let mut body = json!({ "name": name });
        if let Some(cs) = change_set {
            body["change_set"] = json!(cs);
        }
        let path = format!("/v1/spaces/{space}/branches");
        let reply = self.call(0, "ada", "POST", &path, Some(body)).await;
        reply.expect_ok()["id"].as_str().unwrap().to_owned()
    }

    /// Runs a command batch on a branch as `ada`.
    pub async fn commands(
        &self,
        server: usize,
        space: &str,
        branch: &str,
        commands: Value,
    ) -> Reply {
        let path = format!("/v1/spaces/{space}/branches/{branch}/commands");
        self.call(
            server,
            "ada",
            "POST",
            &path,
            Some(json!({ "commands": commands })),
        )
        .await
    }

    /// Sets fields of a record on a branch.
    pub async fn update(&self, space: &str, branch: &str, thing: &str, set: Value) {
        let commands = json!([{"op": "record.update", "thing": thing, "set": set}]);
        self.commands(0, space, branch, commands).await.expect_ok();
    }

    /// The forecast of a branch.
    pub async fn forecast(&self, server: usize, space: &str, branch: &str) -> Reply {
        let path = format!("/v1/spaces/{space}/branches/{branch}/forecast");
        self.call(server, "ada", "POST", &path, None).await
    }

    /// The hash of a clean forecast.
    #[track_caller]
    pub fn clean_hash(forecast: &Reply) -> String {
        let body = forecast.expect_ok();
        assert_eq!(body["result"]["conflicts"], json!([]), "{body}");
        body["hash"].as_str().unwrap().to_owned()
    }

    /// Joins a branch as `ada` under the policy `owner`.
    pub async fn join(&self, server: usize, space: &str, branch: &str, hash: &str) -> Reply {
        let path = format!("/v1/spaces/{space}/branches/{branch}/join");
        let body = json!({ "forecast_hash": hash });
        self.call(server, "ada", "POST", &path, Some(body)).await
    }

    /// The state of a branch.
    pub async fn branch_state(&self, space: &str, branch: &str) -> String {
        let path = format!("/v1/spaces/{space}/branches/{branch}");
        let reply = self.call(0, "ada", "GET", &path, None).await;
        reply.expect_ok()["state"].as_str().unwrap().to_owned()
    }

    /// The values of a record on main; `Null` without a record.
    pub async fn main_values(&self, thing: &str) -> Value {
        sqlx::query_scalar(
            "SELECT r.vals FROM record r JOIN thing t ON t.ulid = r.thing \
             JOIN branch b ON b.id = r.branch AND b.is_main WHERE t.id_text = $1",
        )
        .bind(thing)
        .fetch_optional(&self.pool)
        .await
        .unwrap()
        .unwrap_or(Value::Null)
    }

    /// The state of a thing in the registry.
    pub async fn thing_state(&self, thing: &str) -> String {
        sqlx::query_scalar("SELECT state FROM thing WHERE id_text = $1")
            .bind(thing)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Checks the event log of a space: `seq` runs from 1 without a gap to
    /// `last_seq`, and the events of each join are one run without events
    /// of other branches.
    pub async fn check_log(&self, space: &str) {
        let (count, max, last): (i64, Option<i64>, i64) = sqlx::query_as(
            "SELECT count(e.seq), max(e.seq), s.last_seq FROM space s \
             LEFT JOIN event e ON e.space = s.id WHERE s.name = $1 GROUP BY s.last_seq",
        )
        .bind(space)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        assert_eq!(max.unwrap_or(0), last, "{space}: last_seq");
        assert_eq!(count, last, "{space}: a gap in the event log");
        let joins: Vec<(Value,)> = sqlx::query_as(
            "SELECT e.payload FROM event e JOIN space s ON s.id = e.space \
             WHERE s.name = $1 AND e.type = 'branch.joined'",
        )
        .bind(space)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        for (payload,) in joins {
            let first = payload["first_seq"].as_i64().unwrap();
            let last = payload["last_seq"].as_i64().unwrap();
            let (other,): (i64,) = sqlx::query_as(
                "SELECT count(*) FROM event e JOIN space s ON s.id = e.space \
                 JOIN branch b ON b.id = e.branch \
                 WHERE s.name = $1 AND e.seq BETWEEN $2 AND $3 AND e.command IS NOT NULL",
            )
            .bind(space)
            .bind(first)
            .bind(last)
            .fetch_one(&self.pool)
            .await
            .unwrap();
            assert_eq!(other, 0, "{space}: a command inside the join {payload}");
        }
    }
}
