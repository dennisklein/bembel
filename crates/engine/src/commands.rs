//! `commands.submit`: one batch of commands in one transaction.
//! See `design/branch-and-join#commands`.
//!
//! The batch runs in one write transaction under the sequence lock of the
//! space. Each command reads the state that the commands before it wrote.
//! A problem of a command names its place in `command_index`.

mod events;
mod pools;
mod records;

pub(crate) use events::EventWords;

use bembel_core::command::Command;
use bembel_core::event::{CloudEvent, EventType};
use bembel_core::field::{FieldDef, FieldType};
use bembel_core::id::{CommandId, FieldPath, ThingId, ThingRef, WordName, WordRef};
use bembel_core::problem::{Code, Problem};

use bembel_core::space::SpaceSettings;
use bembel_core::value::REDACTED;
use bembel_core::word::{Declaration, KindDecl, Word, WordState, WordType};
use bembel_core::{
    Actor, BranchSel, CommandBatch, CommandResult, Permission, Result, SpaceName, SubjectKind,
    Values,
};
use bembel_rules::WordLookup;
use bembel_store::state::{self, RecordRow, ThingRow};
use bembel_store::{DbResultExt, state::append_outbox};
use serde_json::Value;
use uuid::Uuid;

use crate::branches;
use crate::engine::Engine;
use crate::findings;
use crate::pack::{RecordChange, RecordState};
use crate::patch::{self, Fields};
use crate::project;
use crate::rules_run::{self, Impact};
use crate::word_commands;
use crate::wordset::WordSet;
use crate::write::WriteCx;

impl Engine {
    /// Runs a batch on a branch, or on main with `main.write`. All commands
    /// commit, or none. `dry_run` gives the events and findings and commits
    /// nothing.
    pub async fn submit(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        batch: CommandBatch,
    ) -> Result<CommandResult> {
        batch.check_shape()?;
        let result = self.run_batch(actor, space, branch, &batch).await;
        let label = match &result {
            Ok(_) if batch.dry_run => "dry_run",
            other => crate::meter::result_of(other),
        };
        for command in &batch.commands {
            self.meter.command(space, command.op(), label);
        }
        result
    }

    /// The write of [`Engine::submit`].
    async fn run_batch(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        batch: &CommandBatch,
    ) -> Result<CommandResult> {
        self.write(actor, space, branch, batch.dry_run, |cx| {
            Box::pin(async {
                let policy = admit(cx, &batch.commands).await?;
                let mut run = Batch {
                    created: vec![None; batch.commands.len()],
                    policy,
                };
                for (index, command) in batch.commands.iter().enumerate() {
                    cx.command = Some(CommandId::from(cx.engine.ids.ulid()));
                    apply(cx, &mut run, index, command)
                        .await
                        .map_err(|p| p.at_command(index))?;
                }
                // The run reads the command to choose its time limit.
                let findings = rules_run::run(cx, &Impact::of(cx)).await;
                cx.command = None;
                let mut findings = findings?;
                if cx.actor.is_agent() {
                    let (space, branches) = (cx.space.id, [cx.branch.id, cx.main]);
                    let sets = [&*cx.words];
                    findings::redact_findings(
                        cx.conn,
                        space,
                        &branches,
                        &sets,
                        &mut findings.added,
                    )
                    .await?;
                }
                if cx.on_main() {
                    if let Some(problem) = rules_run::stop_problem(&findings) {
                        return Err(problem);
                    }
                    outbox(cx).await?;
                }
                let head = cx.events.last().map_or(cx.branch.head_seq, |e| e.seq);
                Ok(CommandResult {
                    events: cloud_events(cx),
                    findings,
                    head,
                })
            })
        })
        .await
    }
}

/// What the commands of one batch share.
pub(crate) struct Batch {
    /// The things that the commands create, by command index: `$n`.
    created: Vec<Option<ThingId>>,
    /// On main: the kinds that the direct-main policy of the actor names.
    policy: Option<Vec<WordRef>>,
}

impl Batch {
    /// The thing of a reference. `$n` names the thing of an earlier command.
    fn resolve(&self, thing: &ThingRef, pointer: &str) -> Result<ThingId> {
        match thing {
            ThingRef::Thing(id) => Ok(id.clone()),
            ThingRef::Batch(n) => {
                self.created
                    .get(*n as usize)
                    .cloned()
                    .flatten()
                    .ok_or_else(|| {
                        Problem::validation(pointer, format!("${n} names no thing of this batch"))
                    })
            }
        }
    }

    /// Replaces `$n` in the values of `ref` fields with the thing id.
    fn resolve_values(&self, fields: &Fields, set: &Values, pointer: &str) -> Result<Values> {
        let mut out = set.clone();
        for (path, value) in out.iter_mut() {
            if fields.get(path).is_none_or(|d| d.ty != FieldType::Ref) {
                continue;
            }
            let Some(n) = value
                .as_str()
                .and_then(|t| t.strip_prefix('$'))
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let id = self.resolve(&ThingRef::Batch(n), &patch::set_pointer(pointer, path))?;
            *value = Value::String(id.to_string());
        }
        Ok(out)
    }

    /// On main, the direct-main policy must name the kind.
    fn allow_kind(&self, kind: &WordName) -> Result<()> {
        match &self.policy {
            Some(kinds) if !kinds.iter().any(|k| k.name == *kind) => {
                Err(Problem::denied(Permission::MainWrite).detail(format!(
                    "the direct-main policy of the space does not name the kind {kind}"
                )))
            }
            _ => Ok(()),
        }
    }
}

/// The access checks of a batch: `space.read`, the writer rule of the
/// branch, the permission of each command and, on main, the direct-main
/// policy. It returns the kinds of the policy on main.
///
/// A branch needs `branch.write`; main needs `main.write` in its place.
/// Word ops also need `word.write`. The `PerCommand` rule of the registry
/// asks for the same permissions.
async fn admit(cx: &mut WriteCx<'_>, commands: &[Command]) -> Result<Option<Vec<WordRef>>> {
    let access = cx.engine.access.clone();
    let space = cx.space_name.clone();
    if !access
        .can(cx.conn, cx.actor, Some(&space), Permission::SpaceRead)
        .await?
    {
        return Err(Problem::not_found(format!("no space {space}")));
    }
    if !cx.on_main() {
        check_branch(cx).await?;
    }
    let mut needs = vec![if cx.on_main() {
        Permission::MainWrite
    } else {
        Permission::BranchWrite
    }];
    if commands.iter().any(Command::is_word_op) {
        needs.push(Permission::WordWrite);
    }
    for permission in needs {
        if access
            .can(cx.conn, cx.actor, Some(&space), permission)
            .await?
        {
            continue;
        }
        let index = commands
            .iter()
            .position(|c| permission != Permission::WordWrite || c.is_word_op())
            .unwrap_or(0);
        return Err(Problem::denied(permission).at_command(index));
    }
    if !cx.on_main() {
        return Ok(None);
    }
    policy(cx).await.map(Some)
}

/// The writer rule of a branch. A branch in review or approved opens again;
/// its approval is void.
async fn check_branch(cx: &mut WriteCx<'_>) -> Result<()> {
    let branch = cx.branch;
    let me = cx.actor.subject.uuid();
    // A branch that the actor does not read gives the answer of an unknown
    // branch in each state. A person reads a private branch only as its
    // author or as the person it acts for, so it also writes there.
    if !branches::readable(cx.actor, branch) {
        return Err(Problem::not_found(format!(
            "no branch {} in {}",
            bembel_core::BranchId::from_uuid(branch.id),
            cx.space_name
        )));
    }
    if cx.actor.is_agent() && branch.author != Some(me) {
        return Err(Problem::denied(Permission::BranchWrite)
            .detail("an agent writes only on the branches that it opened"));
    }
    match branch.state.as_str() {
        "open" => Ok(()),
        // A new command ends the review: the approval goes with it.
        "review" | "approved" => {
            for statement in [
                "UPDATE branch SET state = 'open' WHERE id = $1",
                "DELETE FROM approval WHERE branch = $1",
            ] {
                sqlx::query(statement)
                    .bind(branch.id)
                    .execute(&mut *cx.conn)
                    .await
                    .db()?;
            }
            Ok(())
        }
        other => Err(Problem::new(Code::BranchNotOpen)
            .detail(format!("the branch is {other}"))
            .with("state", other)),
    }
}

/// The kinds that the direct-main policy gives the actor. Only a service
/// that the policy names writes on main.
async fn policy(cx: &mut WriteCx<'_>) -> Result<Vec<WordRef>> {
    let denied = |detail: &str| Problem::denied(Permission::MainWrite).detail(detail.to_owned());
    if cx.actor.kind() != SubjectKind::Service {
        return Err(denied("only a service writes on main"));
    }
    let handle: Option<String> = sqlx::query_scalar("SELECT handle FROM subject WHERE id = $1")
        .bind(cx.actor.subject.uuid())
        .fetch_optional(&mut *cx.conn)
        .await
        .db()?;
    let settings: SpaceSettings =
        serde_json::from_value(cx.space.settings.clone()).unwrap_or_default();
    let entry = handle.and_then(|h| settings.direct_main.into_iter().find(|d| d.service == h));
    match entry {
        Some(entry) => Ok(entry.kinds),
        None => Err(denied(
            "the direct-main policy of the space does not name the service",
        )),
    }
}

/// Runs one command.
async fn apply(
    cx: &mut WriteCx<'_>,
    run: &mut Batch,
    index: usize,
    command: &Command,
) -> Result<()> {
    let pointer = format!("/commands/{index}");
    match command {
        Command::RecordCreate(c) => {
            let id = records::create(cx, run, &pointer, c).await?;
            run.created[index] = id;
            Ok(())
        }
        Command::RecordUpdate(c) => records::update(cx, run, &pointer, c).await,
        Command::RecordSetState(c) => records::set_state(cx, run, &pointer, c).await,
        Command::RecordAdopt(c) => records::adopt(cx, run, &pointer, c).await,
        Command::RecordRetire(c) => records::retire(cx, run, &pointer, c).await,
        Command::RecordDelete(c) => records::delete(cx, run, &pointer, c).await,
        Command::EdgeConnect(c) => {
            let id = records::connect(cx, run, &pointer, c).await?;
            run.created[index] = Some(id);
            Ok(())
        }
        Command::EdgeDisconnect(c) => records::disconnect(cx, run, &pointer, c).await,
        Command::PoolAllocate(c) => pools::allocate(cx, run, &pointer, c).await,
        Command::PoolRelease(c) => pools::release(cx, run, &pointer, c).await,
        Command::ConflictResolve(c) => {
            if cx.on_main() {
                return Err(Problem::validation(
                    pointer,
                    "main has no conflicts; conflict.resolve works on a branch",
                ));
            }
            branches::resolve_conflict(cx, index, c).await
        }
        Command::WordPut(_)
        | Command::WordDeprecate(_)
        | Command::WordRetire(_)
        | Command::WordPublish(_) => word_commands::apply(cx, index, command).await,
    }
}

/// The events of the transaction in the CloudEvents form. An agent gets
/// `[redacted]` for the values of `sensitive` and `secret-ref` fields.
fn cloud_events(cx: &WriteCx<'_>) -> Vec<CloudEvent> {
    let (instance, url) = (cx.engine.instance(), cx.engine.config.public_url.as_str());
    cx.events
        .iter()
        .map(|event| {
            let mut cloud = event.to_cloud_event(instance, url);
            if cx.actor.is_agent() {
                redact(&mut cloud.data, cx.words);
            }
            cloud
        })
        .collect()
}

/// Replaces the values of `sensitive` and `secret-ref` fields in a payload:
/// each member whose name is a field path of such a field.
pub(crate) fn redact(value: &mut Value, words: &WordSet) {
    redact_by(value, &[words]);
}

/// [`redact`] with the stricter of some word sets: a field that one of
/// them marks `sensitive` or `secret-ref` gives `[redacted]`.
pub(crate) fn redact_by(value: &mut Value, words: &[&WordSet]) {
    match value {
        Value::Object(map) => {
            for (key, member) in map.iter_mut() {
                let hidden = key.parse::<FieldPath>().ok().is_some_and(|path| {
                    words.iter().any(|w| {
                        WordLookup::field(*w, &path).is_some_and(FieldDef::is_redacted_for_agents)
                    })
                });
                if hidden {
                    *member = Value::String(REDACTED.into());
                } else {
                    redact_by(member, words);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| redact_by(item, words)),
        _ => {}
    }
}

/// Adds the events of a main transaction to the outbox, for the workers.
pub(crate) async fn outbox(cx: &mut WriteCx<'_>) -> Result<()> {
    if !cx.on_main() {
        return Ok(());
    }
    let (instance, url) = (cx.engine.instance(), cx.engine.config.public_url.clone());
    for event in &cx.events {
        let cloud = serde_json::to_value(event.to_cloud_event(instance, &url))
            .map_err(Problem::internal)?;
        append_outbox(cx.conn, cx.space.id, event.seq, &cloud)
            .await
            .db()?;
    }
    Ok(())
}

fn ref_unknown(pointer: &str, detail: String) -> Problem {
    Problem::new(Code::RefUnknown)
        .detail(detail)
        .with("pointer", pointer)
}

/// A thing that the branch sees: an active thing, or a thing that this
/// branch or another branch of its change set proposes. A home record that
/// the branch removed hides its thing.
async fn visible_thing(cx: &mut WriteCx<'_>, id: &ThingId) -> Result<Option<ThingRow>> {
    let row = if cx.on_main() {
        // The share lock holds until the commit. A join of another space
        // that ends the thing waits for this command, or this command
        // waits for the join and sees the end.
        sqlx::query_as(
            "SELECT ulid, id_text, home_space, kind, state, branch, merged_into FROM thing \
             WHERE ulid = $1 FOR SHARE",
        )
        .bind(id.uuid())
        .fetch_optional(&mut *cx.conn)
        .await
        .db()?
    } else {
        state::thing(cx.conn, id.uuid()).await.db()?
    };
    let Some(row) = row else {
        return Ok(None);
    };
    if row.id_text != id.to_string() {
        return Ok(None);
    }
    let seen = match row.state.as_str() {
        "active" => true,
        "proposed" if !cx.on_main() => {
            if row.branch == Some(cx.branch.id) {
                true
            } else if let (Some(set), Some(other)) = (cx.branch.change_set, row.branch) {
                let theirs: Option<Option<Uuid>> =
                    sqlx::query_scalar("SELECT change_set FROM branch WHERE id = $1")
                        .bind(other)
                        .fetch_optional(&mut *cx.conn)
                        .await
                        .db()?;
                theirs.flatten() == Some(set)
            } else {
                false
            }
        }
        _ => false,
    };
    if !seen {
        return Ok(None);
    }
    if row.home_space == cx.space.id {
        let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
        let record = state::record_on_branch(cx.conn, space, branch, main, id.uuid())
            .await
            .db()?;
        if record.is_none_or(|r| r.deleted) {
            return Ok(None);
        }
    }
    Ok(Some(row))
}

/// Checks the targets of the `ref` values: an active or proposed thing that
/// the branch sees, of the kind that the field names.
async fn check_refs(
    cx: &mut WriteCx<'_>,
    fields: &Fields,
    values: &Values,
    pointer: &str,
) -> Result<()> {
    for (path, value) in values {
        let Some(def) = fields.get(path).filter(|d| d.ty == FieldType::Ref) else {
            continue;
        };
        check_ref(cx, def, value, &patch::set_pointer(pointer, path)).await?;
    }
    Ok(())
}

/// Checks the target of one `ref` value. `at` is the pointer of the value.
pub(crate) async fn check_ref(
    cx: &mut WriteCx<'_>,
    def: &FieldDef,
    value: &Value,
    at: &str,
) -> Result<()> {
    let Some(id) = value.as_str().and_then(|t| t.parse::<ThingId>().ok()) else {
        return Err(ref_unknown(at, format!("{value} is no thing id")));
    };
    let Some(thing) = visible_thing(cx, &id).await? else {
        return Err(ref_unknown(
            at,
            format!("no active or proposed thing {id} is visible on this branch"),
        ));
    };
    if let Some(target) = &def.target
        && thing.kind != target.name.to_string()
    {
        return Err(ref_unknown(
            at,
            format!("{id} is a {}, not a {}", thing.kind, target.name),
        ));
    }
    Ok(())
}

/// A record as the branch sees it, with its thing and kind.
pub(crate) struct Current {
    pub id: ThingId,
    pub thing: ThingRow,
    pub row: RecordRow,
    pub state: RecordState,
    pub kind: Word,
    pub is_home: bool,
}

impl Current {
    /// True when this branch proposes the thing.
    fn proposed_here(&self, branch: Uuid) -> bool {
        self.thing.state == "proposed" && self.thing.branch == Some(branch)
    }

    /// The declaration of the kind of a home record.
    fn kind_decl(&self) -> Option<&KindDecl> {
        match &self.kind.declaration {
            Declaration::Kind(kind) if self.is_home => Some(kind),
            _ => None,
        }
    }
}

/// Retires a home record of main without a command: the reaper ends a
/// holder that its pack kept during a grace.
pub(crate) async fn retire_thing(cx: &mut WriteCx<'_>, id: &ThingId) -> Result<()> {
    let current = load(cx, id, "/thing").await?;
    records::end_thing(cx, &current, EventType::RecordRetired).await
}

/// Loads the record of a thing in this space. `pointer` names the input.
async fn load(cx: &mut WriteCx<'_>, id: &ThingId, pointer: &str) -> Result<Current> {
    let Some(thing) = visible_thing(cx, id).await? else {
        return Err(ref_unknown(
            pointer,
            format!("no active or proposed thing {id} is visible on this branch"),
        ));
    };
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    let row = state::record_on_branch(cx.conn, space, branch, main, id.uuid())
        .await
        .db()?
        .filter(|r| !r.deleted)
        .ok_or_else(|| ref_unknown(pointer, format!("the space has no record of {id}")))?;
    let kind: WordName = thing
        .kind
        .parse()
        .map_err(|_| Problem::internal(format!("thing {id}: bad kind")))?;
    let is_home = thing.home_space == cx.space.id;
    let kind = if is_home {
        cx.words.get(&kind).cloned().ok_or_else(|| {
            Problem::new(Code::WordUnknown)
                .detail(format!("the branch holds no word {kind}"))
                .with("pointer", pointer)
        })?
    } else {
        facet_kind(cx.words, &kind)
    };
    Ok(Current {
        id: id.clone(),
        state: RecordState::of_row(&row)?,
        thing,
        row,
        kind,
        is_home,
    })
}

/// The kind word of a facet. The kind is a word of the home; a facet holds
/// only the fields of the aspects of this space, so a kind without fields
/// stands in when the space has no copy of the word.
fn facet_kind(words: &WordSet, kind: &WordName) -> Word {
    if let Some(word) = words.get(kind) {
        return word.clone();
    }
    Word {
        name: kind.clone(),
        wtype: WordType::Kind,
        release: 1,
        revision: 1,
        state: WordState::Active,
        published: true,
        seq: 0,
        declaration: Declaration::Kind(KindDecl {
            name: kind.clone(),
            description: String::new(),
            release: None,
            published: true,
            keys: Vec::new(),
            fields: Default::default(),
            life_cycle: None,
            pools: Default::default(),
            rules: Vec::new(),
        }),
    }
}

/// `base` and `base_seq` of a branch row: kept from the first change, else
/// the main values.
async fn overlay_base(cx: &mut WriteCx<'_>, thing: Uuid) -> Result<(Option<Value>, Option<i64>)> {
    if cx.on_main() {
        return Ok((None, None));
    }
    let (space, branch, main) = (cx.space.id, cx.branch.id, cx.main);
    if let Some(row) = state::record(cx.conn, space, branch, thing).await.db()? {
        return Ok((row.base, row.base_seq));
    }
    Ok(
        match state::record(cx.conn, space, main, thing).await.db()? {
            Some(row) => (Some(row.vals), Some(row.seq)),
            None => (None, None),
        },
    )
}

fn row_of(
    cx: &WriteCx<'_>,
    thing: Uuid,
    is_home: bool,
    state: &RecordState,
    base: (Option<Value>, Option<i64>),
    seq: i64,
) -> Result<RecordRow> {
    Ok(RecordRow {
        space: cx.space.id,
        branch: cx.branch.id,
        thing,
        is_home,
        vals: serde_json::to_value(&state.values).map_err(Problem::internal)?,
        estimates: state.estimates.iter().map(ToString::to_string).collect(),
        sketch: state.sketch,
        lc_state: state.state.clone(),
        deleted: false,
        base: base.0,
        base_seq: base.1,
        seq,
    })
}

/// Writes the new state of a record at `seq`, with its projections.
async fn store(
    cx: &mut WriteCx<'_>,
    id: &ThingId,
    kind: &Word,
    is_home: bool,
    before: Option<&RecordState>,
    after: &RecordState,
    seq: i64,
) -> Result<()> {
    let base = overlay_base(cx, id.uuid()).await?;
    let row = row_of(cx, id.uuid(), is_home, after, base, seq)?;
    let change = RecordChange {
        id,
        kind,
        before,
        after: Some(after),
    };
    project::put_record(cx, &change, &row).await
}

/// Takes a record away at `seq`. On main the row goes; history keeps it. On
/// a branch a record that only the branch has goes, and a record of main
/// gets a tombstone. A thing that the branch proposes becomes `discarded`.
async fn take_away(cx: &mut WriteCx<'_>, current: &Current, seq: i64) -> Result<()> {
    let change = RecordChange {
        id: &current.id,
        kind: &current.kind,
        before: Some(&current.state),
        after: None,
    };
    let (space, main) = (cx.space.id, cx.main);
    let on_main_too = !cx.on_main()
        && state::record(cx.conn, space, main, current.id.uuid())
            .await
            .db()?
            .is_some();
    if !on_main_too {
        project::remove_record(cx, &change, seq).await?;
        if current.proposed_here(cx.branch.id) {
            state::set_thing_state(cx.conn, current.id.uuid(), "discarded")
                .await
                .db()?;
        }
        return Ok(());
    }
    let base = overlay_base(cx, current.id.uuid()).await?;
    let mut row = row_of(
        cx,
        current.id.uuid(),
        current.is_home,
        &current.state,
        base,
        seq,
    )?;
    row.deleted = true;
    project::put_record(cx, &change, &row).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn batch_references() {
        let id: ThingId = "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D".parse().unwrap();
        let run = Batch {
            created: vec![Some(id.clone()), None],
            policy: Some(vec!["config/group".parse().unwrap()]),
        };
        assert_eq!(run.resolve(&ThingRef::Batch(0), "/x").unwrap(), id);
        assert!(run.resolve(&ThingRef::Batch(1), "/x").is_err());
        assert!(run.resolve(&ThingRef::Batch(7), "/x").is_err());
        assert!(run.allow_kind(&"config/group".parse().unwrap()).is_ok());
        let denied = run.allow_kind(&"config/host".parse().unwrap()).unwrap_err();
        assert_eq!(denied.status, 403);

        let path: FieldPath = "config/host.group".parse().unwrap();
        let mut fields = Fields::new();
        fields.insert(path.clone(), FieldDef::of(FieldType::Ref));
        let set: Values = [(path.clone(), json!("$0"))].into_iter().collect();
        let out = run.resolve_values(&fields, &set, "/commands/1").unwrap();
        assert_eq!(out[&path], json!(id.to_string()));
        let bad: Values = [(path, json!("$1"))].into_iter().collect();
        assert!(run.resolve_values(&fields, &bad, "/commands/1").is_err());
    }

    #[test]
    fn redaction_of_sensitive_values() {
        let word = host_with_secret();
        let words = WordSet::new("cfg".parse().unwrap(), [word]);
        let mut payload = json!({"set": {"config/host.fqdn": "cn-1.example.org",
            "config/host.token": "vault://kv/cn-1"}, "v": 1});
        redact(&mut payload, &words);
        assert_eq!(payload["set"]["config/host.token"], REDACTED);
        assert_eq!(payload["set"]["config/host.fqdn"], "cn-1.example.org");
    }

    fn host_with_secret() -> Word {
        let declaration: Declaration = serde_json::from_value(json!({
            "word": "kind", "name": "config/host", "description": "A host.",
            "fields": {"fqdn": {"type": "string"}, "token": {"type": "secret-ref"}}
        }))
        .unwrap();
        Word {
            name: declaration.name().clone(),
            wtype: WordType::Kind,
            release: 1,
            revision: 1,
            state: WordState::Active,
            published: false,
            seq: 1,
            declaration,
        }
    }
}
