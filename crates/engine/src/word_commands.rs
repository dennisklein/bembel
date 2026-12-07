//! The word commands: `word.put`, `word.deprecate`, `word.retire`,
//! `word.publish`. See `design/words` and
//! `design/branch-and-join#command-catalogue`.

use bembel_core::word::Word;
use bembel_core::{Command, Problem, Result};
use bembel_store::DbResultExt;
use bembel_store::state::{self, WordRow};

use crate::write::WriteCx;

/// Runs one word command of a batch. `index` is its place in the batch.
pub async fn apply(_cx: &mut WriteCx<'_>, index: usize, command: &Command) -> Result<()> {
    Err(Problem::not_implemented(command.op()).at_command(index))
}

/// Writes a word on the branch of the transaction. `word.seq` is the
/// number of the event. The join uses it for merged words.
pub async fn put_word(cx: &mut WriteCx<'_>, word: Word) -> Result<()> {
    let row = WordRow {
        space: cx.space.id,
        branch: cx.branch.id,
        name: word.name.to_string(),
        wtype: word.wtype.to_string(),
        release: i32::try_from(word.release).map_err(Problem::internal)?,
        revision: i32::try_from(word.revision).map_err(Problem::internal)?,
        state: word.state.to_string(),
        published: word.published,
        body: serde_json::to_value(&word.declaration).map_err(Problem::internal)?,
        base: None,
        base_seq: None,
        seq: word.seq,
    };
    state::put_word(cx.conn, &row).await.db()?;
    cx.words_touched.insert(word.name.clone());
    cx.words.put(word);
    Ok(())
}
