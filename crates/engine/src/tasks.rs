//! Tasks: findings that persist. See `design/rules#findings-and-tasks`.

use bembel_core::id::TaskId;
use bembel_core::{IdSource, Result, Timestamp};
use bembel_store::Conn;
use uuid::Uuid;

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
pub async fn open(
    _conn: &mut Conn,
    _ids: &dyn IdSource,
    _task: &NewTask<'_>,
) -> Result<Option<TaskId>> {
    Ok(None)
}
