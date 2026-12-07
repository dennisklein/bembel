//! `imports.create`: a command file becomes a branch with commands. See
//! `design/integrations#imports`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::dto::exports::ImportResult;
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, FieldPath, ThingId, WordName, to_uuid};
use bembel_core::{Actor, BranchSel, Problem, Result, SpaceName};
use bembel_engine::{Engine, WordSet, WriteCx};
use bembel_store::sqlx;
use bembel_store::state::{self, BranchRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};

use crate::command_file::{self, CommandFile};
use crate::detach::detached;

/// The field of each kind of the file that holds the key of the file.
fn key_fields(words: &WordSet, file: &CommandFile) -> BTreeMap<WordName, FieldPath> {
    let kinds: BTreeSet<&WordName> = file.items.iter().map(|i| &i.kind).collect();
    let mut out = BTreeMap::new();
    for kind in kinds {
        let field = words
            .fields_of(kind)
            .into_iter()
            .find(|(_, def)| def.key.as_deref() == Some(file.key.as_str()))
            .map(|(path, _)| path);
        if let Some(field) = field {
            out.insert(kind.clone(), field);
        }
    }
    out
}

/// The things of the key values of the file. A key of an active thing
/// counts, and a key of a proposed thing: an import into another space
/// can name the records of an open import branch there.
async fn existing(
    conn: &mut Conn,
    file: &CommandFile,
) -> Result<BTreeMap<(String, String), ThingId>> {
    let mut out = BTreeMap::new();
    for (name, values) in file.lookups() {
        let values: Vec<String> = values.into_iter().collect();
        for part in values.chunks(10_000) {
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT k.value, t.id_text FROM thing_key k JOIN thing t ON t.ulid = k.thing \
                 WHERE k.name = $1 AND k.value = ANY($2) \
                 AND (k.active OR t.state = 'proposed') ORDER BY k.active DESC",
            )
            .bind(&name)
            .bind(part)
            .fetch_all(&mut *conn)
            .await
            .db()?;
            for (value, id) in rows {
                let thing: ThingId = id.parse().map_err(Problem::internal)?;
                out.entry((name.clone(), value)).or_insert(thing);
            }
        }
    }
    Ok(out)
}

/// Opens the import branch with its `branch.opened` event.
async fn open_branch(
    engine: &Engine,
    actor: &Actor,
    space: &SpaceName,
    name: &str,
) -> Result<BranchId> {
    let (engine, actor, space, name) = (
        engine.clone(),
        actor.clone(),
        space.clone(),
        name.to_owned(),
    );
    // Send workaround: see Engine::write
    detached(move || async move {
        engine
            .write(&actor, &space, &BranchSel::Main, false, async |cx| {
                let taken: Option<(uuid::Uuid,)> =
                    sqlx::query_as("SELECT id FROM branch WHERE space = $1 AND name = $2")
                        .bind(cx.space.id)
                        .bind(&name)
                        .fetch_optional(&mut *cx.conn)
                        .await
                        .db()?;
                if taken.is_some() {
                    return Err(Problem::validation(
                        "/branch",
                        format!("a branch of {space} has the name {name}"),
                    ));
                }
                let mut row = BranchRow {
                    id: to_uuid(cx.engine.ids.ulid()),
                    space: cx.space.id,
                    name: name.clone(),
                    is_main: false,
                    author: Some(cx.actor.subject.uuid()),
                    acts_for: cx.actor.acts_for.map(|s| s.uuid()),
                    change_set: None,
                    visibility: "space".into(),
                    state: "open".into(),
                    opened_seq: 0,
                    joined_seq: None,
                    head_seq: 0,
                    head_at: None,
                };
                let payload = json!({"name": name, "visibility": "space", "change_set": null});
                let (seq, at) = {
                    let mut on = WriteCx {
                        engine: cx.engine,
                        conn: &mut *cx.conn,
                        actor: cx.actor,
                        space: cx.space,
                        space_name: cx.space_name.clone(),
                        branch: &row,
                        main: cx.main,
                        lock: &mut *cx.lock,
                        words: &mut *cx.words,
                        command: None,
                        events: Vec::new(),
                        touched: BTreeSet::new(),
                        words_touched: BTreeSet::new(),
                    };
                    let seq = on
                        .emit(EventType::BranchOpened, None, None, payload)
                        .await?;
                    (seq, on.now())
                };
                row.opened_seq = seq;
                row.head_seq = seq;
                row.head_at = Some(at);
                state::insert_branch(cx.conn, &row).await.db()?;
                Ok(BranchId::from_uuid(row.id))
            })
            .await
    })
    .await
}

/// The things of the `record.created` events of a batch answer, in order.
fn created_things(events: &[bembel_core::event::CloudEvent]) -> Vec<ThingId> {
    let wanted = format!("bembel.{}", EventType::RecordCreated.as_str());
    events
        .iter()
        .filter(|e| e.etype == wanted)
        .filter_map(|e| e.subject.as_deref()?.parse().ok())
        .collect()
}

/// Runs an import: resolves the keys, opens the branch and submits the
/// commands in batches. `progress` gets the state after each batch.
pub async fn run(
    engine: &Engine,
    actor: &Actor,
    space: &SpaceName,
    file: CommandFile,
    progress: &(dyn Fn(Value) + Send + Sync),
) -> Result<ImportResult> {
    file.check()?;
    if &file.space != space {
        return Err(Problem::validation(
            "/space",
            format!("the file is for {}, not for {space}", file.space),
        ));
    }
    let mut conn = engine.pool.acquire().await.db()?;
    let space_row = engine.space(&mut conn, space).await?;
    let main = state::main_branch(&mut conn, space_row.id).await.db()?;
    let words = WordSet::load(&mut conn, space, space_row.id, main.id, main.id)
        .await?
        .with_packs(engine.packs.clone());
    let fields = key_fields(&words, &file);
    let known = existing(&mut conn, &file).await?;
    drop(conn);
    let planned = command_file::plan(&file, &fields, &known)?;

    let branch = open_branch(engine, actor, space, &file.branch).await?;
    let ranges = command_file::chunks(&planned);
    let mut created: BTreeMap<usize, ThingId> = BTreeMap::new();
    let (mut commands, mut updates) = (0usize, 0usize);
    for (step, range) in ranges.iter().enumerate() {
        let batch = command_file::batch(&planned[range.clone()], &created)?;
        commands += batch.batch.commands.len();
        updates += batch.updates;
        let (engine, actor, space) = (engine.clone(), actor.clone(), space.clone());
        let commands_of = batch.batch;
        // Send workaround: see Engine::write
        let answer = detached(move || async move {
            engine
                .submit(&actor, &space, &BranchSel::Id(branch), commands_of)
                .await
        })
        .await?;
        let things = created_things(&answer.events);
        if things.len() != batch.creates.len() {
            return Err(Problem::internal(format!(
                "batch {step}: {} creates gave {} things",
                batch.creates.len(),
                things.len()
            )));
        }
        created.extend(batch.creates.into_iter().zip(things));
        progress(json!({
            "branch": branch,
            "batches": ranges.len(),
            "done": step + 1,
            "commands": commands,
        }));
    }
    Ok(ImportResult {
        branch,
        commands: commands as u64,
        updates: updates as u64,
    })
}
