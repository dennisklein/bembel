//! Writes of record state with their projections: registry keys, unique
//! fields, graph ends, pool spans and pack rows. Commands and the join
//! write records only through this module.
//! See `design/primitives#constraints-the-engine-enforces`.

use bembel_core::Result;
use bembel_store::DbResultExt;
use bembel_store::state::{self, RecordRow};

use crate::pack::RecordChange;
use crate::write::WriteCx;

/// Writes the new state of a record on the branch of the transaction and
/// keeps the projections in step. `row.seq` is the number of the event.
pub async fn put_record(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    row: &RecordRow,
) -> Result<()> {
    state::put_record(cx.conn, row).await.db()?;
    project_packs(cx, change).await?;
    cx.touched.insert(change.id.ulid);
    Ok(())
}

/// Removes a record from the branch of the transaction at `seq`.
pub async fn remove_record(
    cx: &mut WriteCx<'_>,
    change: &RecordChange<'_>,
    seq: i64,
) -> Result<()> {
    let (space, branch) = (cx.space.id, cx.branch.id);
    state::remove_record(cx.conn, space, branch, change.id.uuid(), seq)
        .await
        .db()?;
    project_packs(cx, change).await?;
    cx.touched.insert(change.id.ulid);
    Ok(())
}

async fn project_packs(cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
    let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
    for pack in packs {
        pack.project(cx, change).await?;
    }
    Ok(())
}
