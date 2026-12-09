//! `spaces.rebuild`: replays the event log of main into empty state and
//! compares the result with the state tables. See
//! `design/data-model#storage`.
//!
//! The event log is the truth; the state tables are a projection. The
//! replay reads no state table. A difference names the table, the key and
//! the column, never a value: a value can be sensitive.

use std::collections::BTreeMap;

use bembel_core::dto::words::{RebuildDifference, RebuildReport};
use bembel_core::{Problem, Result, SpaceName};
use bembel_store::DbResultExt;
use bembel_store::sqlx::{self, Connection};
use bembel_store::state::{self, EventRow, RecordRow, WordRow};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::Engine;

/// The events that one read of the log takes.
const PAGE: i64 = 1000;

/// The differences that a report lists. The count holds all.
pub const MAX_LISTED: usize = 100;

/// The state of one record of main.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordImage {
    pub is_home: bool,
    pub vals: Value,
    pub estimates: Vec<String>,
    pub sketch: bool,
    pub lc_state: Option<String>,
    pub seq: i64,
}

/// The state of one word of main.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WordImage {
    pub wtype: String,
    pub release: i64,
    pub revision: i64,
    pub state: String,
    pub published: bool,
    pub body: Value,
    pub seq: i64,
}

/// The state of main of one space: the rows of `record`, `word` and
/// `word_release`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub records: BTreeMap<Uuid, RecordImage>,
    pub words: BTreeMap<String, WordImage>,
    /// By word name and release. JSON holds them as a list.
    #[serde(with = "release_list")]
    pub releases: BTreeMap<(String, i64), Value>,
}

/// The rows of `word_release` as a JSON list of `{name, release, body}`.
mod release_list {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    #[derive(Serialize, Deserialize)]
    struct Row {
        name: String,
        release: i64,
        body: Value,
    }

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<(String, i64), Value>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let rows: Vec<Row> = map
            .iter()
            .map(|((name, release), body)| Row {
                name: name.clone(),
                release: *release,
                body: body.clone(),
            })
            .collect();
        rows.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(String, i64), Value>, D::Error> {
        let rows = Vec::<Row>::deserialize(deserializer)?;
        Ok(rows
            .into_iter()
            .map(|r| ((r.name, r.release), r.body))
            .collect())
    }
}

/// The fold of the event log of a space into the state of main.
#[derive(Debug, Clone)]
pub struct Replay {
    main: Uuid,
    image: Image,
    /// The last declaration of each word on each branch. A join event of
    /// an old format takes the declaration from here.
    branch_words: BTreeMap<(Uuid, String), Value>,
    events: u64,
    last_seq: i64,
    faults: Vec<RebuildDifference>,
}

fn text(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn texts(payload: &Value, key: &str) -> Vec<String> {
    payload
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn object(payload: &Value, key: &str) -> Option<Map<String, Value>> {
    payload.get(key).and_then(Value::as_object).cloned()
}

fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort();
    items.dedup();
    items
}

impl Replay {
    /// An empty replay of a space whose main branch is `main`.
    pub fn new(main: Uuid) -> Self {
        Self {
            main,
            image: Image::default(),
            branch_words: BTreeMap::new(),
            events: 0,
            last_seq: 0,
            faults: Vec::new(),
        }
    }

    /// The state that the events give.
    pub fn image(&self) -> &Image {
        &self.image
    }

    /// The events that the replay could not apply.
    pub fn faults(&self) -> &[RebuildDifference] {
        &self.faults
    }

    fn fault(&mut self, event: &EventRow, detail: &str) {
        self.faults.push(RebuildDifference {
            table: "event".into(),
            key: event.seq.to_string(),
            column: event.etype.clone(),
            detail: detail.into(),
        });
    }

    /// Applies one event. Events must come in `seq` order.
    pub fn apply(&mut self, event: &EventRow) {
        self.events += 1;
        self.last_seq = event.seq;
        let payload = &event.payload;
        if event.branch != self.main {
            if event.etype == "word.changed"
                && let (Some(word), Some(declaration)) = (&event.word, payload.get("declaration"))
            {
                self.branch_words
                    .insert((event.branch, word.clone()), declaration.clone());
            }
            return;
        }
        match event.etype.as_str() {
            "record.created" | "record.updated" | "record.state-changed"
                if payload.get("join").is_some() =>
            {
                self.joined_record(event);
            }
            "record.created" => self.created(event),
            "record.updated" | "pool.allocated" | "pool.released" => self.patched(event),
            "record.state-changed" => {
                let Some(record) = self.record(event) else {
                    return;
                };
                record.lc_state = text(payload, "to");
                record.seq = event.seq;
            }
            "record.retired" | "record.deleted" => {
                if let Some(thing) = event.thing {
                    self.image.records.remove(&thing);
                }
            }
            "word.changed" | "word.deprecated" | "word.retired" | "word.published" => {
                self.word(event);
            }
            _ => {}
        }
    }

    fn record(&mut self, event: &EventRow) -> Option<&mut RecordImage> {
        let found = event
            .thing
            .is_some_and(|t| self.image.records.contains_key(&t));
        if !found {
            self.fault(event, "the event names no record of main");
            return None;
        }
        event.thing.and_then(|t| self.image.records.get_mut(&t))
    }

    fn created(&mut self, event: &EventRow) {
        let (Some(thing), Some(set)) = (event.thing, object(&event.payload, "set")) else {
            self.fault(event, "the event has no thing or no values");
            return;
        };
        let payload = &event.payload;
        self.image.records.insert(
            thing,
            RecordImage {
                is_home: payload.get("home").and_then(Value::as_bool).unwrap_or(true),
                vals: Value::Object(set),
                estimates: sorted(texts(payload, "estimate")),
                sketch: payload
                    .get("sketch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                lc_state: text(payload, "state"),
                seq: event.seq,
            },
        );
    }

    /// `record.updated`, `pool.allocated` and `pool.released`: the patch
    /// rules of `record.update`.
    fn patched(&mut self, event: &EventRow) {
        let payload = event.payload.clone();
        let Some(record) = self.record(event) else {
            return;
        };
        let set = object(&payload, "set").unwrap_or_default();
        let unset = texts(&payload, "unset");
        let finals = texts(&payload, "final");
        if let Value::Object(vals) = &mut record.vals {
            for (path, value) in &set {
                vals.insert(path.clone(), value.clone());
            }
            for path in &unset {
                vals.remove(path);
            }
        }
        record
            .estimates
            .retain(|p| !finals.contains(p) && !unset.contains(p));
        record.estimates.extend(texts(&payload, "estimate"));
        record.estimates = sorted(std::mem::take(&mut record.estimates));
        if let Some(sketch) = payload.get("sketch").and_then(Value::as_bool) {
            record.sketch = sketch;
        }
        record.seq = event.seq;
    }

    /// A record event of a join: the full state of the record.
    fn joined_record(&mut self, event: &EventRow) {
        let payload = &event.payload;
        let (Some(thing), Some(values)) = (event.thing, object(payload, "values")) else {
            self.fault(event, "the join event has no thing or no values");
            return;
        };
        let known = self.image.records.get(&thing);
        let is_home = payload
            .get("home")
            .and_then(Value::as_bool)
            .or(known.map(|r| r.is_home))
            .unwrap_or(true);
        let (Some(sketch), Some(estimates)) = (
            payload.get("sketch").and_then(Value::as_bool),
            payload.get("estimates").and_then(Value::as_array),
        ) else {
            self.fault(event, "the join event has no sketch or no estimates");
            return;
        };
        let estimates = estimates
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        self.image.records.insert(
            thing,
            RecordImage {
                is_home,
                vals: Value::Object(values),
                estimates: sorted(estimates),
                sketch,
                lc_state: text(payload, "state"),
                seq: event.seq,
            },
        );
    }

    fn word(&mut self, event: &EventRow) {
        let payload = &event.payload;
        let Some(name) = event.word.clone() else {
            self.fault(event, "the event names no word");
            return;
        };
        let joined = payload
            .get("join")
            .and_then(Value::as_str)
            .and_then(|b| b.parse::<bembel_core::BranchId>().ok());
        let declaration = payload.get("declaration").cloned().or_else(|| {
            joined.and_then(|b| self.branch_words.get(&(b.uuid(), name.clone())).cloned())
        });
        let old = self.image.words.get(&name).cloned();
        let mut word = match (declaration, old) {
            (Some(body), old) => WordImage {
                wtype: text(payload, "type")
                    .or_else(|| text(&body, "word"))
                    .or(old.as_ref().map(|w| w.wtype.clone()))
                    .unwrap_or_default(),
                release: old.as_ref().map_or(1, |w| w.release),
                revision: old.as_ref().map_or(1, |w| w.revision),
                state: old.as_ref().map_or("active".into(), |w| w.state.clone()),
                published: body
                    .get("published")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                body,
                seq: event.seq,
            },
            (None, Some(old)) => old,
            (None, None) => {
                self.fault(event, "the event changes a word that main does not hold");
                return;
            }
        };
        if let Some(release) = payload.get("release").and_then(Value::as_i64) {
            word.release = release;
        }
        if let Some(revision) = payload.get("revision").and_then(Value::as_i64) {
            word.revision = revision;
        }
        if let Some(state) = text(payload, "state") {
            word.state = state;
        }
        if let Some(published) = payload.get("published").and_then(Value::as_bool) {
            word.published = published;
        }
        // `word.published` changes the member of the declaration too. The
        // declaration leaves out `published: false`.
        if event.etype == "word.published"
            && let Value::Object(body) = &mut word.body
        {
            if word.published {
                body.insert("published".into(), Value::Bool(true));
            } else {
                body.remove("published");
            }
        }
        // Main holds no drafts: a draft becomes active there.
        if word.state == "draft" {
            word.state = "active".into();
        }
        word.seq = event.seq;
        self.image
            .releases
            .insert((name.clone(), word.release), word.body.clone());
        self.image.words.insert(name, word);
    }
}

/// Lists the differences of two images, keyed by table, key and column.
pub fn compare(replayed: &Image, stored: &Image) -> Vec<RebuildDifference> {
    let mut out = Vec::new();
    let mut diff = |table: &str, key: String, column: &str, detail: &str| {
        out.push(RebuildDifference {
            table: table.into(),
            key,
            column: column.into(),
            detail: detail.into(),
        });
    };
    for (thing, want) in &replayed.records {
        let key = thing.to_string();
        let Some(got) = stored.records.get(thing) else {
            diff(
                "record",
                key,
                "",
                "the log holds the record; the table does not",
            );
            continue;
        };
        let columns = [
            ("is_home", want.is_home != got.is_home),
            ("vals", want.vals != got.vals),
            ("estimates", want.estimates != got.estimates),
            ("sketch", want.sketch != got.sketch),
            ("lc_state", want.lc_state != got.lc_state),
            ("seq", want.seq != got.seq),
        ];
        for (column, differs) in columns {
            if differs {
                diff("record", key.clone(), column, "the values differ");
            }
        }
    }
    for thing in stored.records.keys() {
        if !replayed.records.contains_key(thing) {
            diff(
                "record",
                thing.to_string(),
                "",
                "the table holds the record; the log does not",
            );
        }
    }
    for (name, want) in &replayed.words {
        let Some(got) = stored.words.get(name) else {
            diff(
                "word",
                name.clone(),
                "",
                "the log holds the word; the table does not",
            );
            continue;
        };
        let columns = [
            ("wtype", want.wtype != got.wtype),
            ("release", want.release != got.release),
            ("revision", want.revision != got.revision),
            ("state", want.state != got.state),
            ("published", want.published != got.published),
            ("body", want.body != got.body),
            ("seq", want.seq != got.seq),
        ];
        for (column, differs) in columns {
            if differs {
                diff("word", name.clone(), column, "the values differ");
            }
        }
    }
    for name in stored.words.keys() {
        if !replayed.words.contains_key(name) {
            diff(
                "word",
                name.clone(),
                "",
                "the table holds the word; the log does not",
            );
        }
    }
    for (key, body) in &replayed.releases {
        let shown = format!("{}@{}", key.0, key.1);
        match stored.releases.get(key) {
            None => diff("word_release", shown, "", "the table has no row"),
            Some(got) if got != body => diff("word_release", shown, "body", "the values differ"),
            Some(_) => {}
        }
    }
    for key in stored.releases.keys() {
        if !replayed.releases.contains_key(key) {
            diff(
                "word_release",
                format!("{}@{}", key.0, key.1),
                "",
                "the log has no event for the row",
            );
        }
    }
    out
}

/// Reads the state of main of a space from the state tables.
pub async fn stored(conn: &mut bembel_store::Conn, space: i16, main: Uuid) -> Result<Image> {
    let mut image = Image::default();
    let records: Vec<RecordRow> = sqlx::query_as(
        "SELECT space, branch, thing, is_home, vals, estimates, sketch, lc_state, deleted, \
         base, base_seq, seq FROM record WHERE space = $1 AND branch = $2 AND NOT deleted",
    )
    .bind(space)
    .bind(main)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    for row in records {
        image.records.insert(
            row.thing,
            RecordImage {
                is_home: row.is_home,
                vals: row.vals,
                estimates: sorted(row.estimates),
                sketch: row.sketch,
                lc_state: row.lc_state,
                seq: row.seq,
            },
        );
    }
    let words: Vec<WordRow> = sqlx::query_as(
        "SELECT space, branch, name, wtype, release, revision, state, published, body, base, \
         base_seq, seq FROM word WHERE space = $1 AND branch = $2",
    )
    .bind(space)
    .bind(main)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    for row in words {
        image.words.insert(
            row.name,
            WordImage {
                wtype: row.wtype,
                release: row.release.into(),
                revision: row.revision.into(),
                state: row.state,
                published: row.published,
                body: row.body,
                seq: row.seq,
            },
        );
    }
    let releases: Vec<(String, i32, Value)> =
        sqlx::query_as("SELECT name, release, body FROM word_release WHERE space = $1")
            .bind(space)
            .fetch_all(&mut *conn)
            .await
            .db()?;
    for (name, release, body) in releases {
        image.releases.insert((name, release.into()), body);
    }
    Ok(image)
}

/// Replaces the uuid of a record in a key with its thing id.
async fn name_things(
    conn: &mut bembel_store::Conn,
    differences: &mut [RebuildDifference],
) -> Result<()> {
    for difference in differences.iter_mut().filter(|d| d.table == "record") {
        let Ok(ulid) = difference.key.parse::<Uuid>() else {
            continue;
        };
        if let Some(thing) = state::thing(conn, ulid).await.db()? {
            difference.key = thing.id_text;
        }
    }
    Ok(())
}

impl Engine {
    /// `spaces.rebuild`: replays the log of the space into empty state and
    /// compares the result with the state tables of main. It reads one
    /// snapshot of the database and writes nothing.
    pub async fn space_rebuild(&self, space: &SpaceName) -> Result<RebuildReport> {
        let mut conn = self.pool.acquire().await.db()?;
        let mut tx = conn.begin().await.db()?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .db()?;
        let row = self.space(&mut tx, space).await?;
        let main = state::main_branch(&mut tx, row.id).await.db()?;
        let mut replay = Replay::new(main.id);
        loop {
            let page = state::events_after(&mut tx, row.id, replay.last_seq, PAGE)
                .await
                .db()?;
            for event in &page {
                replay.apply(event);
            }
            if page.len() < usize::try_from(PAGE).map_err(Problem::internal)? {
                break;
            }
        }
        let stored = stored(&mut tx, row.id, main.id).await?;
        let mut differences = replay.faults.clone();
        differences.extend(compare(&replay.image, &stored));
        let count = differences.len();
        differences.truncate(MAX_LISTED);
        name_things(&mut tx, &mut differences).await?;
        tx.rollback().await.db()?;
        Ok(RebuildReport {
            space: space.clone(),
            seq: replay.last_seq,
            events: replay.events,
            records: u64::try_from(replay.image.records.len()).unwrap_or(u64::MAX),
            words: u64::try_from(replay.image.words.len()).unwrap_or(u64::MAX),
            equal: count == 0,
            difference_count: u64::try_from(count).unwrap_or(u64::MAX),
            differences,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn main() -> Uuid {
        Uuid::from_u128(1)
    }

    fn thing() -> Uuid {
        Uuid::from_u128(7)
    }

    fn event(seq: i64, etype: &str, payload: Value) -> EventRow {
        EventRow {
            space: 1,
            seq,
            branch: main(),
            command: None,
            etype: etype.into(),
            thing: etype.starts_with("record").then(thing),
            word: etype.starts_with("word").then(|| "lab/item".to_owned()),
            payload,
            actor: Uuid::nil(),
            acts_for: None,
            origin: "api".into(),
            call_id: None,
            at: "2026-01-01T00:00:00Z".parse().unwrap(),
        }
    }

    fn replay(events: &[EventRow]) -> Replay {
        let mut replay = Replay::new(main());
        for event in events {
            replay.apply(event);
        }
        replay
    }

    #[test]
    fn the_patch_rules_apply_in_order() {
        let r = replay(&[
            event(
                1,
                "record.created",
                json!({"kind": "lab/item", "home": true, "set": {"lab/item.a": 1, "lab/item.b": 2},
                       "state": "new", "sketch": true, "estimate": ["lab/item.a"]}),
            ),
            event(
                2,
                "record.updated",
                json!({"set": {"lab/item.c": 3}, "unset": ["lab/item.b"], "final": ["lab/item.a"],
                       "estimate": ["lab/item.c"], "sketch": false}),
            ),
            event(
                3,
                "record.state-changed",
                json!({"from": "new", "to": "used"}),
            ),
        ]);
        assert!(r.faults().is_empty());
        let record = &r.image().records[&thing()];
        assert_eq!(record.vals, json!({"lab/item.a": 1, "lab/item.c": 3}));
        assert_eq!(record.estimates, vec!["lab/item.c".to_owned()]);
        assert!(!record.sketch);
        assert_eq!(record.lc_state.as_deref(), Some("used"));
        assert_eq!(record.seq, 3);
    }

    #[test]
    fn a_join_gives_the_full_record_and_a_retire_removes_it() {
        let mut events = vec![event(
            1,
            "record.created",
            json!({"set": {"lab/item.a": 1}, "home": true}),
        )];
        events.push(event(
            2,
            "record.updated",
            json!({"join": "br_01JF5B2X9Q0000000000000000", "values": {"lab/item.a": 5},
                   "state": null, "sketch": false, "estimates": []}),
        ));
        let r = replay(&events);
        assert_eq!(r.image().records[&thing()].vals, json!({"lab/item.a": 5}));
        events.push(event(3, "record.retired", json!({"kind": "lab/item"})));
        assert!(replay(&events).image().records.is_empty());
    }

    #[test]
    fn a_join_event_without_estimates_is_a_fault() {
        let r = replay(&[event(
            1,
            "record.updated",
            json!({"join": "br_01JF5B2X9Q0000000000000000", "values": {}}),
        )]);
        assert_eq!(r.faults().len(), 1);
        assert_eq!(r.faults()[0].key, "1");
    }

    #[test]
    fn words_follow_their_events_and_main_holds_no_draft() {
        let body = json!({"word": "kind", "name": "lab/item", "published": false});
        let r = replay(&[
            event(
                1,
                "word.changed",
                json!({"type": "kind", "release": 1, "revision": 1, "state": "draft",
                       "published": false, "declaration": body}),
            ),
            event(2, "word.published", json!({"published": true})),
            event(3, "word.deprecated", json!({"state": "deprecated"})),
        ]);
        let word = &r.image().words["lab/item"];
        assert_eq!(word.state, "deprecated");
        assert!(word.published);
        assert_eq!(word.body["published"], true);
        assert_eq!(word.seq, 3);
        assert_eq!(r.image().releases[&("lab/item".into(), 1)], word.body);
    }

    #[test]
    fn an_old_join_takes_the_declaration_of_the_branch() {
        let branch = Uuid::from_u128(9);
        let mut on_branch = event(
            1,
            "word.changed",
            json!({"declaration": {"word": "kind", "name": "lab/item"}}),
        );
        on_branch.branch = branch;
        let joined = event(
            2,
            "word.changed",
            json!({"join": bembel_core::BranchId::from_uuid(branch).to_string(),
                   "release": 1, "revision": 1, "state": "active"}),
        );
        let r = replay(&[on_branch, joined]);
        assert!(r.faults().is_empty());
        assert_eq!(r.image().words["lab/item"].body["name"], "lab/item");
    }

    #[test]
    fn compare_names_columns_and_never_values() {
        let r = replay(&[event(
            1,
            "record.created",
            json!({"set": {"lab/item.secret": "s3cret"}}),
        )]);
        let mut stored = r.image().clone();
        stored.records.get_mut(&thing()).unwrap().vals = json!({"lab/item.secret": "other"});
        let differences = compare(r.image(), &stored);
        assert_eq!(differences.len(), 1);
        assert_eq!(differences[0].column, "vals");
        let shown = serde_json::to_string(&differences).unwrap();
        assert!(!shown.contains("s3cret") && !shown.contains("other"));
        assert!(compare(r.image(), r.image()).is_empty());
    }
}
