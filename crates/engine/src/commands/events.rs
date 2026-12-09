//! `events.list`: the event log of a space after a cursor.
//! See `design/contract#events`.

use std::collections::{BTreeSet, HashMap};

use bembel_core::access::{Origin, SubjectId, SubjectKind};
use bembel_core::dto::commands::{EventList, EventsQuery};
use bembel_core::event::{Event, EventType};
use bembel_core::id::{BranchId, ChangeSetId, CommandId, from_uuid};
use bembel_core::page::PageParams;
use bembel_core::problem::{Code, Problem};
use bembel_core::value::REDACTED;
use bembel_core::{Actor, Permission, Result, SpaceName, Timestamp};
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use super::redact_by;
use crate::branches;
use crate::engine::Engine;
use crate::wordset::WordSet;

/// The words that redact the events of a space for an agent: the words of
/// main, and the words of each branch with word changes of its own. An
/// event of a branch takes the stricter of both, as a read of the branch
/// does. See `design/access#agents-that-act-for-a-person`.
pub(crate) struct EventWords {
    words: WordSet,
    /// The words of the branches with word changes, by branch.
    branches: HashMap<Uuid, WordSet>,
}

impl EventWords {
    /// The words of main, and of each branch of `branches` with word
    /// changes of its own.
    pub(crate) async fn load(
        conn: &mut Conn,
        space: &SpaceName,
        id: i16,
        branches: impl IntoIterator<Item = Uuid>,
    ) -> Result<Self> {
        let main = bembel_store::state::main_branch(conn, id).await.db()?.id;
        let words = WordSet::load(conn, space, id, main, main).await?;
        let wanted: Vec<Uuid> = branches
            .into_iter()
            .filter(|b| *b != main)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let own: Vec<Uuid> = if wanted.is_empty() {
            Vec::new()
        } else {
            sqlx::query_scalar(
                "SELECT DISTINCT branch FROM word WHERE space = $1 AND branch = ANY($2)",
            )
            .bind(id)
            .bind(&wanted)
            .fetch_all(&mut *conn)
            .await
            .db()?
        };
        let mut branches = HashMap::new();
        for branch in own {
            branches.insert(branch, WordSet::load(conn, space, id, branch, main).await?);
        }
        Ok(Self { words, branches })
    }

    /// Replaces the `sensitive` and `secret-ref` values in the payload of
    /// an event of `branch`, and its `forecast_hash`: the hash of a
    /// forecast lets an agent test guesses of redacted values.
    pub(crate) fn redact(&self, branch: Uuid, data: &mut Value) {
        match self.branches.get(&branch) {
            Some(own) => redact_by(data, &[&self.words, own]),
            None => redact_by(data, &[&self.words]),
        }
        if let Some(hash) = data.get_mut("forecast_hash") {
            *hash = Value::String(REDACTED.into());
        }
    }
}

/// One event with the data of its branch, thing and actor.
#[derive(Debug, FromRow)]
struct EventLine {
    seq: i64,
    branch: Uuid,
    is_main: bool,
    change_set: Option<Uuid>,
    command: Option<Uuid>,
    etype: String,
    thing_text: Option<String>,
    word: Option<String>,
    payload: Value,
    actor: Uuid,
    actor_kind: Option<String>,
    acts_for: Option<Uuid>,
    origin: String,
    call_id: Option<String>,
    at: Timestamp,
}

/// The type filter: exact types and prefixes of `name.*`.
fn type_filter(types: Option<&str>) -> Result<(Vec<String>, Vec<String>)> {
    let (mut exact, mut prefixes) = (Vec::new(), Vec::new());
    for item in types.into_iter().flat_map(|t| t.split(',')) {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        match item.strip_suffix('*') {
            Some(prefix) if EventType::ALL.iter().any(|t| t.matches(item)) => {
                prefixes.push(format!("{}%", prefix.replace('%', "")));
            }
            None if item.parse::<EventType>().is_ok() => exact.push(item.to_owned()),
            _ => {
                return Err(Problem::validation(
                    "/types",
                    format!("{item:?} names no event type"),
                ));
            }
        }
    }
    Ok((exact, prefixes))
}

fn to_event(space: &SpaceName, line: EventLine) -> Result<Event> {
    let fault = |what: &str| Problem::internal(format!("event {}: bad {what}", line.seq));
    let actor_kind = line
        .actor_kind
        .as_deref()
        .map_or(Ok(SubjectKind::System), str::parse)
        .map_err(|_| fault("actor"))?;
    Ok(Event {
        space: space.clone(),
        seq: line.seq,
        branch: if line.is_main {
            "main".into()
        } else {
            BranchId::from_uuid(line.branch).to_string()
        },
        command: line.command.map(CommandId::from_uuid),
        etype: line.etype.parse().map_err(|_| fault("type"))?,
        thing: line
            .thing_text
            .map(|t| t.parse())
            .transpose()
            .map_err(|_| fault("thing"))?,
        word: line
            .word
            .map(|w| w.parse())
            .transpose()
            .map_err(|_| fault("word"))?,
        payload: line.payload,
        actor: SubjectId::new(actor_kind, from_uuid(line.actor)),
        acts_for: line
            .acts_for
            .map(|p| SubjectId::new(SubjectKind::Person, from_uuid(p))),
        origin: line.origin.parse::<Origin>().map_err(|_| fault("origin"))?,
        change_set: line.change_set.map(ChangeSetId::from_uuid),
        call_id: line.call_id,
        at: line.at,
    })
}

impl Engine {
    /// `events.list`: the events after `after`, in `seq` order. A private
    /// branch shows its events only to the readers of
    /// [`branches::readable`], also after a close or a join without a
    /// review request. The review request makes the branch readable to all
    /// readers.
    pub async fn events_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &EventsQuery,
    ) -> Result<EventList> {
        self.events_read(actor, space, query, actor.is_agent())
            .await
    }

    /// The events of `events.list` for a webhook delivery: the read rights
    /// of the owner, and `[redacted]` for the values of `sensitive` and
    /// `secret-ref` fields, as for an agent. A delivery leaves the
    /// instance, so it holds no such value.
    pub async fn events_for_delivery(
        &self,
        owner: &Actor,
        space: &SpaceName,
        query: &EventsQuery,
    ) -> Result<EventList> {
        self.events_read(owner, space, query, true).await
    }

    async fn events_read(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &EventsQuery,
        redact: bool,
    ) -> Result<EventList> {
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()?;
        let (exact, prefixes) = type_filter(query.types.as_deref())?;
        if query.after < 0 {
            return Err(Problem::validation("/after", "a cursor is a seq from 0"));
        }
        let mut conn = self.pool.acquire().await.db()?;
        let row = self.space(&mut conn, space).await?;
        if !self
            .access
            .can(&mut conn, actor, Some(space), Permission::SpaceRead)
            .await?
        {
            return Err(Problem::not_found(format!("no space {space}")));
        }
        let branch = match &query.branch {
            Some(sel) => {
                let found = self.branch(&mut conn, &row, sel).await?;
                // A hidden branch gives the answer of an unknown one.
                if !branches::readable(actor, &found) {
                    return Err(Problem::not_found(format!("no branch {sel} in {space}")));
                }
                Some(found.id)
            }
            None => None,
        };
        if query.after > 0 && query.after <= row.last_seq {
            let known: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM event WHERE space = $1 AND seq = $2)",
            )
            .bind(row.id)
            .bind(query.after)
            .fetch_one(&mut *conn)
            .await
            .db()?;
            if !known {
                return Err(Problem::new(Code::Gone)
                    .detail("the cursor is in a gap of a restore; read the lists again"));
            }
        }
        let lines: Vec<EventLine> = sqlx::query_as(concat!(
            "SELECT e.seq, e.branch, b.is_main, b.change_set, e.command, e.type AS etype, \
               t.id_text AS thing_text, e.word, e.payload, e.actor, s.kind AS actor_kind, \
               e.acts_for, e.origin, e.call_id, e.at \
             FROM event e JOIN branch b ON b.id = e.branch \
               LEFT JOIN thing t ON t.ulid = e.thing \
               LEFT JOIN subject s ON s.id = e.actor \
             WHERE e.space = $1 AND e.seq > $2 AND ($3::uuid IS NULL OR e.branch = $3) \
               AND (cardinality($4::text[]) + cardinality($5::text[]) = 0 \
                    OR e.type = ANY($4) OR e.type LIKE ANY($5)) AND ",
            branches::readable_sql!("$6"),
            " ORDER BY e.seq LIMIT $7"
        ))
        .bind(row.id)
        .bind(query.after)
        .bind(branch)
        .bind(&exact)
        .bind(&prefixes)
        .bind(branches::readers(actor))
        .bind(i64::from(size))
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let words = if redact {
            let branches = lines.iter().map(|l| l.branch);
            Some(EventWords::load(&mut conn, space, row.id, branches).await?)
        } else {
            None
        };
        let next_after = lines.last().map_or(query.after, |l| l.seq);
        let (instance, url) = (self.instance(), self.config.public_url.as_str());
        let items = lines
            .into_iter()
            .map(|line| {
                let branch = line.branch;
                let mut cloud = to_event(space, line)?.to_cloud_event(instance, url);
                if let Some(words) = &words {
                    words.redact(branch, &mut cloud.data);
                }
                Ok(cloud)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(EventList { items, next_after })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_filters() {
        let (exact, prefixes) = type_filter(Some("record.*, branch.joined")).unwrap();
        assert_eq!(exact, ["branch.joined"]);
        assert_eq!(prefixes, ["record.%"]);
        assert!(type_filter(Some("record.merged")).is_err());
        assert!(type_filter(Some("nothing.*")).is_err());
        assert_eq!(type_filter(None).unwrap(), (vec![], vec![]));
    }
}
