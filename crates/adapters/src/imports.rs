//! `imports.create`: a command file becomes a branch with commands. See
//! `design/integrations#imports`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::dto::branches::BranchCreate;
use bembel_core::dto::exports::ImportResult;
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, FieldPath, ThingId, WordName};
use bembel_core::{Actor, BranchSel, Problem, Result, SpaceName};
use bembel_engine::{Engine, WordSet};
use bembel_store::sqlx;
use bembel_store::state;
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};

use crate::command_file::{self, CommandFile};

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

/// Opens the import branch, in the change set of the file if it names one.
async fn open_branch(
    engine: &Engine,
    actor: &Actor,
    space: &SpaceName,
    file: &CommandFile,
) -> Result<BranchId> {
    let input = BranchCreate {
        name: file.branch.clone(),
        visibility: None,
        change_set: file.change_set,
    };
    Ok(engine.branch_create(actor, space, input).await?.id)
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

    let branch = open_branch(engine, actor, space, &file).await?;
    let ranges = command_file::chunks(&planned);
    let mut created: BTreeMap<usize, ThingId> = BTreeMap::new();
    let (mut commands, mut updates) = (0usize, 0usize);
    for (step, range) in ranges.iter().enumerate() {
        let batch = command_file::batch(&planned[range.clone()], &created)?;
        commands += batch.batch.commands.len();
        updates += batch.updates;
        let (engine, actor, space) = (engine.clone(), actor.clone(), space.clone());
        let commands_of = batch.batch;
        let answer = async move {
            engine
                .submit(&actor, &space, &BranchSel::Id(branch), commands_of)
                .await
        }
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
