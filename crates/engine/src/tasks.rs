//! Tasks: findings that persist. See `design/rules#findings-and-tasks`.

use bembel_core::dto::rules::{TaskClose, TasksQuery};
use bembel_core::event::EventType;
use bembel_core::id::{SpaceName, TaskId, ThingId};
use bembel_core::record::{Task, TaskState};
use bembel_core::{Actor, BranchSel, Code, IdSource, Page, PageParams, Problem, Result, Timestamp};
use bembel_store::{Conn, DbResultExt};
use serde_json::json;
use uuid::Uuid;

use crate::engine::Engine;
use crate::findings::{token, untoken};
use crate::write::WriteCx;

/// A task to open.
#[derive(Debug, Clone, Copy)]
pub struct NewTask<'a> {
    pub space: i16,
    pub thing: Option<Uuid>,
    /// `drift`, `facet.orphan`, `ref.retired` or `signal`.
    pub cause: &'a str,
    pub owner_team: Uuid,
    pub title: &'a str,
    /// One open task exists for each value.
    pub dedupe: &'a str,
    pub due: Option<Timestamp>,
}

/// Opens a task. `None`: an open task with the same `dedupe` exists.
/// The caller emits `task.opened`.
pub async fn open(
    conn: &mut Conn,
    ids: &dyn IdSource,
    task: &NewTask<'_>,
) -> Result<Option<TaskId>> {
    let id = TaskId(ids.ulid());
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO task (id, space, thing, cause, dedupe, owner_team, title, state, due) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'open', $8) \
         ON CONFLICT (space, dedupe) WHERE dedupe IS NOT NULL AND state = 'open' DO NOTHING \
         RETURNING id",
    )
    .bind(id.uuid())
    .bind(task.space)
    .bind(task.thing)
    .bind(task.cause)
    .bind(task.dedupe)
    .bind(task.owner_team)
    .bind(task.title)
    .bind(task.due)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(inserted.map(|_| id))
}

/// Opens a task in a write and emits `task.opened` for a new task.
pub async fn open_in(
    cx: &mut WriteCx<'_>,
    task: &NewTask<'_>,
    thing: Option<&ThingId>,
) -> Result<Option<TaskId>> {
    let opened = open(cx.conn, &*cx.engine.ids, task).await?;
    if let Some(id) = opened {
        let payload = json!({"task": id.to_string(), "cause": task.cause, "title": task.title});
        cx.emit(EventType::TaskOpened, thing, None, payload).await?;
    }
    Ok(opened)
}

type Row = (
    Uuid,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    Option<Timestamp>,
    Timestamp,
);

const SELECT: &str = "SELECT k.id, s.name, t.id_text, k.cause, m.handle, k.title, k.state, k.due, \
     k.created_at FROM task k JOIN space s ON s.id = k.space JOIN team m ON m.id = k.owner_team \
     LEFT JOIN thing t ON t.ulid = k.thing ";

fn task_of(row: &Row) -> Result<Task> {
    let (id, space, thing, cause, team, title, state, due, created_at) = row;
    let fault = || Problem::internal(format!("task {id}: bad row"));
    Ok(Task {
        id: TaskId::from_uuid(*id),
        space: space.parse().map_err(|_| fault())?,
        thing: thing
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|_| fault())?,
        cause: cause.clone(),
        owner_team: team.clone(),
        title: title.clone(),
        state: state.parse().map_err(|_| fault())?,
        due: *due,
        created_at: *created_at,
    })
}

impl Engine {
    /// `tasks.list`: the tasks of a space, by id.
    pub async fn tasks_list(
        &self,
        _actor: &Actor,
        space: &SpaceName,
        query: &TasksQuery,
    ) -> Result<Page<Task>> {
        let mut conn = self.pool.acquire().await.db()?;
        let space_row = self.space(&mut conn, space).await?;
        let page = PageParams {
            page_size: query.page_size,
            page_token: query.page_token.clone(),
        };
        let size = page.size()?;
        let filter = format!(
            "{space}|{:?}|{:?}",
            query.state.map(|s| s.to_string()),
            query.team
        );
        let after: Option<Uuid> = match &page.page_token {
            Some(text) => {
                let key = untoken(&filter, text)?;
                let id = key
                    .first()
                    .and_then(|k| k.parse().ok())
                    .ok_or_else(|| Problem::invalid_request("the page token is not valid"))?;
                Some(id)
            }
            None => None,
        };
        let sql = format!(
            "{SELECT} WHERE k.space = $1 AND ($2::text IS NULL OR k.state = $2) \
             AND ($3::text IS NULL OR m.handle = $3) AND ($4::uuid IS NULL OR k.id > $4) \
             ORDER BY k.id LIMIT $5"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(space_row.id)
            .bind(query.state.map(|s| s.to_string()))
            .bind(query.team.as_deref())
            .bind(after)
            .bind(i64::from(size) + 1)
            .fetch_all(&mut *conn)
            .await
            .db()?;
        let more = rows.len() > size as usize;
        let rows = &rows[..rows.len().min(size as usize)];
        let items = rows.iter().map(task_of).collect::<Result<Vec<_>>>()?;
        let next_page_token = match (more, rows.last()) {
            (true, Some(last)) => Some(token(&filter, &[&last.0.to_string()])),
            _ => None,
        };
        Ok(Page {
            items,
            next_page_token,
            count: None,
        })
    }

    /// `tasks.close`: sets an open task to `done` or `dismissed` and emits
    /// `task.closed` on main. Agents cannot close tasks.
    pub async fn task_close(
        &self,
        actor: &Actor,
        space: &SpaceName,
        task: &TaskId,
        body: &TaskClose,
    ) -> Result<Task> {
        if actor.is_agent() {
            return Err(Problem::new(Code::PermissionDenied).detail("an agent cannot close a task"));
        }
        if body.state == TaskState::Open {
            return Err(Problem::validation(
                "/state",
                "a task closes as done or dismissed",
            ));
        }
        let state = body.state.to_string();
        let note = body.note.clone();
        let select = format!("{SELECT} WHERE k.id = $1");
        self.write(actor, space, &BranchSel::Main, false, |cx| Box::pin(async {
            let current: Option<(String,)> =
                sqlx::query_as("SELECT state FROM task WHERE id = $1 AND space = $2 FOR UPDATE")
                    .bind(task.uuid())
                    .bind(cx.space.id)
                    .fetch_optional(&mut *cx.conn)
                    .await
                    .db()?;
            match current {
                None => return Err(Problem::not_found(format!("no task {task}"))),
                Some((current,)) if current != "open" => {
                    return Err(Problem::new(Code::Gone).detail(format!("the task {task} is {current}")));
                }
                Some(_) => {}
            }
            let now = cx.now();
            sqlx::query(
                "UPDATE task SET state = $2, note = $3, closed_at = $4, closed_by = $5 WHERE id = $1",
            )
            .bind(task.uuid())
            .bind(&state)
            .bind(&note)
            .bind(now)
            .bind(cx.actor.subject.uuid())
            .execute(&mut *cx.conn)
            .await
            .db()?;
            let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(select.clone()))
                .bind(task.uuid())
                .fetch_one(&mut *cx.conn)
                .await
                .db()?;
            let closed = task_of(&row)?;
            cx.emit(
                EventType::TaskClosed,
                closed.thing.as_ref(),
                None,
                json!({"task": task.to_string(), "state": state, "note": note}),
            )
            .await?;
            Ok(closed)
        }))
        .await
    }
}
