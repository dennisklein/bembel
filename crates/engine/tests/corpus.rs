//! The event corpus: a committed event log of each release and the state
//! of main that it gives. See `design/testing#shared-rules`.
//!
//! - `replays_the_corpus_of_each_release`: the replay of today reads the
//!   events of each older release and gives the committed state.
//! - `the_corpus_of_this_release_is_current`: a fixed history over the
//!   real commands. Its log rebuilds the state tables; the corpus of this
//!   release exists. `BEMBEL_CORPUS_WRITE=1` writes the corpus of this
//!   release from the history.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bembel_core::branch::Branch;
use bembel_core::dto::branches::{ApproveRequest, BranchCreate, JoinRequest, ReviewRequest};
use bembel_core::{Actor, BranchSel, CommandBatch, Config, SpaceName, SubjectKind, ThingId};
use bembel_engine::rebuild::{self, Image, Replay};
use bembel_engine::{AllowAll, Engine, PackRegistry};
use bembel_store::MIGRATOR;
use bembel_store::state::EventRow;
use bembel_testkit::{FakeClock, SeededIds, db};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

/// The release line of this build: `major.minor`.
fn release() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.');
    format!("{}.{}", parts.next().unwrap(), parts.next().unwrap())
}

/// One event of the corpus file: the columns that a replay reads.
#[derive(serde::Serialize, serde::Deserialize)]
struct CorpusEvent {
    seq: i64,
    branch: Uuid,
    #[serde(rename = "type")]
    etype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thing: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    word: Option<String>,
    payload: Value,
}

impl CorpusEvent {
    fn of(row: &EventRow) -> Self {
        Self {
            seq: row.seq,
            branch: row.branch,
            etype: row.etype.clone(),
            thing: row.thing,
            word: row.word.clone(),
            payload: row.payload.clone(),
        }
    }

    fn row(self) -> EventRow {
        EventRow {
            space: 1,
            seq: self.seq,
            branch: self.branch,
            command: None,
            etype: self.etype,
            thing: self.thing,
            word: self.word,
            payload: self.payload,
            actor: Uuid::nil(),
            acts_for: None,
            origin: "api".into(),
            call_id: None,
            at: "2026-01-01T00:00:00Z".parse().unwrap(),
        }
    }
}

/// The state file of a corpus: the main branch and the state of main.
#[derive(serde::Serialize, serde::Deserialize)]
struct CorpusState {
    main: Uuid,
    state: Image,
}

fn read_corpus(dir: &Path) -> (Vec<EventRow>, CorpusState) {
    let events = std::fs::read_to_string(dir.join("events.jsonl")).unwrap();
    let events = events
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<CorpusEvent>(l).unwrap().row())
        .collect();
    let state = std::fs::read_to_string(dir.join("state.json")).unwrap();
    (events, serde_json::from_str(&state).unwrap())
}

#[test]
fn replays_the_corpus_of_each_release() {
    let mut releases = 0;
    for entry in std::fs::read_dir(corpus_dir()).unwrap() {
        let dir = entry.unwrap().path();
        let (events, expected) = read_corpus(&dir);
        let mut replay = Replay::new(expected.main);
        for event in &events {
            replay.apply(event);
        }
        assert!(replay.faults().is_empty(), "{dir:?}: {:?}", replay.faults());
        let differences = rebuild::compare(replay.image(), &expected.state);
        assert!(differences.is_empty(), "{dir:?}: {differences:#?}");
        releases += 1;
    }
    assert!(releases > 0);
}

const RACK: &str = "
word: kind
name: lab/rack
description: A rack with a front of height units.
fields:
  name: {type: string, required: true}
  height: {type: integer, min: 1}
pools:
  front: {min: 1, max: height}
";

const DEVICE: &str = "
word: kind
name: lab/device
description: A device in a rack.
keys: [serial]
fields:
  name: {type: string, required: true}
  serial: {type: string, key: serial}
  rack: {type: ref, target: lab/rack}
  position: {type: integer, pool: 'rack#front'}
  cores: {type: integer, min: 1}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
";

const DEVICE_WITH_ROLE: &str = "
word: kind
name: lab/device
description: A device in a rack.
keys: [serial]
fields:
  name: {type: string, required: true}
  serial: {type: string, key: serial}
  rack: {type: ref, target: lab/rack}
  position: {type: integer, pool: 'rack#front'}
  cores: {type: integer, min: 1}
  role: {type: string}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
";

const LINK: &str = "
word: kind
name: lab/link
description: A link between two devices.
fields:
  a: {type: ref, target: lab/device, end: a}
  b: {type: ref, target: lab/device, end: b}
";

const BIG: &str = "
word: rule
name: lab/big
description: A device has at most 64 cores.
on: lab/device
check: '!has(self.device.cores) || self.device.cores <= 64'
level: warning
message: 'Device {device.name} is big.'
";

struct History {
    engine: Engine,
    person: Actor,
    service: Actor,
    space: SpaceName,
    opened: u32,
}

impl History {
    async fn new(pool: &PgPool) -> (Self, i16, Uuid) {
        let mut conn = pool.acquire().await.unwrap();
        let team = db::team(&mut conn, "lab").await;
        let row = db::space(&mut conn, "lab", &team, &[]).await;
        let person = db::session(db::subject(&mut conn, SubjectKind::Person, "ada", None).await);
        let service = db::session(db::subject(&mut conn, SubjectKind::Service, "feed", None).await);
        let kinds = ["lab/rack", "lab/device", "lab/link"];
        let settings = json!({"direct_main": [{"service": "feed", "kinds": kinds}]});
        sqlx::query("UPDATE space SET settings = $2 WHERE id = $1")
            .bind(row.id)
            .bind(settings)
            .execute(&mut *conn)
            .await
            .unwrap();
        let main = bembel_store::state::main_branch(&mut conn, row.id)
            .await
            .unwrap()
            .id;
        let engine = Engine::new(pool.clone(), Config::default(), PackRegistry::default())
            .with_access(Arc::new(AllowAll))
            .with_clock(Arc::new(FakeClock::default()))
            .with_ids(Arc::new(SeededIds::new(5)));
        let history = Self {
            engine,
            person,
            service,
            space: "lab".parse().unwrap(),
            opened: 0,
        };
        (history, row.id, main)
    }

    async fn branch(&mut self) -> Branch {
        self.opened += 1;
        let create = BranchCreate {
            name: format!("b{}", self.opened),
            visibility: None,
            change_set: None,
        };
        self.engine
            .branch_create(&self.person, &self.space, create)
            .await
            .unwrap()
    }

    async fn submit(&self, actor: &Actor, on: BranchSel, commands: Value) -> Vec<ThingId> {
        let batch: CommandBatch = serde_json::from_value(json!({"commands": commands})).unwrap();
        let result = self
            .engine
            .submit(actor, &self.space, &on, batch)
            .await
            .unwrap();
        result
            .events
            .iter()
            .filter(|e| e.etype == "bembel.record.created")
            .filter_map(|e| e.subject.as_ref()?.parse().ok())
            .collect()
    }

    async fn on_main(&self, commands: Value) -> Vec<ThingId> {
        self.submit(&self.service, BranchSel::Main, commands).await
    }

    async fn on(&self, branch: &Branch, commands: Value) -> Vec<ThingId> {
        self.submit(&self.person, BranchSel::Id(branch.id), commands)
            .await
    }

    async fn join(&self, branch: &Branch) {
        let sel = BranchSel::Id(branch.id);
        let (engine, person, space) = (&self.engine, &self.person, &self.space);
        engine
            .request_review(person, space, &sel, ReviewRequest::default())
            .await
            .unwrap();
        let forecast = engine.forecast(person, space, &sel).await.unwrap();
        assert!(forecast.is_clean(), "{:?}", forecast.result.conflicts);
        let accept = forecast
            .result
            .findings
            .new
            .iter()
            .filter(|f| f.level == bembel_core::record::Level::Warning)
            .map(|f| f.key())
            .collect();
        let approve = ApproveRequest {
            forecast_hash: forecast.hash.clone(),
            accept,
            note: None,
        };
        engine.approve(person, space, &sel, approve).await.unwrap();
        let join = JoinRequest {
            forecast_hash: forecast.hash,
        };
        engine.join(person, space, &sel, join).await.unwrap();
    }
}

fn word(yaml: &str) -> Value {
    let declaration: Value = bembel_core::yaml::from_str(yaml).unwrap();
    json!({"op": "word.put", "declaration": declaration})
}

/// A history with each event type that changes main: words added,
/// changed, published and deprecated; records created, updated, sketched,
/// estimated, allocated, released, stepped and retired, on main and
/// through joins; an edge connected and disconnected.
async fn run_history(history: &mut History) {
    let words = history.branch().await;
    history
        .on(
            &words,
            json!([word(RACK), word(DEVICE), word(LINK), word(BIG)]),
        )
        .await;
    history.join(&words).await;

    let made = history
        .on_main(json!([
            {"op": "record.create", "kind": "lab/rack",
             "set": {"lab/rack.name": "r1", "lab/rack.height": 42}},
            {"op": "record.create", "kind": "lab/device", "sketch": true,
             "estimate": ["lab/device.cores"],
             "set": {"lab/device.name": "d1", "lab/device.rack": "$0", "lab/device.cores": 8}},
            {"op": "record.create", "kind": "lab/device",
             "set": {"lab/device.name": "d2", "lab/device.serial": "S2"}}
        ]))
        .await;
    let (rack, d1, d2) = (
        made[0].to_string(),
        made[1].to_string(),
        made[2].to_string(),
    );
    history
        .on_main(json!([
            {"op": "pool.allocate", "pool": format!("{rack}#front"), "holder": d1, "size": 2},
            {"op": "record.update", "thing": d1, "set": {"lab/device.cores": 96},
             "final": ["lab/device.cores"], "sketch": false},
            {"op": "record.set-state", "thing": d1, "state": "active"},
        ]))
        .await;
    let link = history
        .on_main(json!([{"op": "edge.connect", "kind": "lab/link", "a": d1, "b": d2}]))
        .await;

    let data = history.branch().await;
    let d3 = history
        .on(
            &data,
            json!([
                {"op": "record.create", "kind": "lab/device",
                 "set": {"lab/device.name": "d3", "lab/device.serial": "S3"}},
                {"op": "record.update", "thing": d1, "set": {"lab/device.name": "d1-new"},
                 "unset": ["lab/device.cores"]},
                {"op": "record.set-state", "thing": d2, "state": "retired"},
            ]),
        )
        .await;
    history.join(&data).await;

    let change = history.branch().await;
    history
        .on(
            &change,
            json!([
                word(DEVICE_WITH_ROLE),
                {"op": "word.publish", "name": "lab/device", "published": true},
                {"op": "word.deprecate", "name": "lab/big"},
            ]),
        )
        .await;
    history.join(&change).await;

    let retire = history.branch().await;
    history
        .on(
            &retire,
            json!([
                {"op": "record.retire", "thing": d2},
                {"op": "record.update", "thing": d3[0].to_string(),
                 "set": {"lab/device.role": "web"}},
            ]),
        )
        .await;
    history.join(&retire).await;

    history
        .on_main(json!([
            {"op": "pool.release", "pool": format!("{rack}#front"), "holder": d1},
            {"op": "edge.disconnect", "edge": link[0].to_string()},
        ]))
        .await;

    // A branch that never joins: its events stay off main.
    let open = history.branch().await;
    history
        .on(
            &open,
            json!([{"op": "record.create", "kind": "lab/device",
                    "set": {"lab/device.name": "d4"}}]),
        )
        .await;
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_corpus_of_this_release_is_current(pool: PgPool) {
    let (mut history, space, main) = History::new(&pool).await;
    run_history(&mut history).await;
    let report = history.engine.space_rebuild(&history.space).await.unwrap();
    assert!(report.equal, "{report:#?}");
    assert!(report.records >= 3, "{report:#?}");

    let dir = corpus_dir().join(release());
    if std::env::var("BEMBEL_CORPUS_WRITE").is_ok_and(|v| v == "1") {
        let rows: Vec<EventRow> = sqlx::query_as(
            "SELECT space, seq, branch, command, type, thing, word, payload, actor, acts_for, \
             origin, call_id, at FROM event WHERE space = $1 ORDER BY seq",
        )
        .bind(space)
        .fetch_all(&pool)
        .await
        .unwrap();
        let mut lines = String::new();
        for row in &rows {
            lines.push_str(&serde_json::to_string(&CorpusEvent::of(row)).unwrap());
            lines.push('\n');
        }
        let mut conn = pool.acquire().await.unwrap();
        let state = CorpusState {
            main,
            state: rebuild::stored(&mut conn, space, main).await.unwrap(),
        };
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("events.jsonl"), lines).unwrap();
        let mut text = serde_json::to_string_pretty(&state).unwrap();
        text.push('\n');
        std::fs::write(dir.join("state.json"), text).unwrap();
    }
    assert!(
        dir.join("events.jsonl").exists(),
        "no event corpus for release {}: run BEMBEL_CORPUS_WRITE=1 cargo test -p bembel-engine \
         --test corpus",
        release()
    );
}
