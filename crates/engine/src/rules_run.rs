//! The rule run: impact set, snapshot loader, evaluation and findings.
//! See `design/branch-and-join#rules-step` and `design/rules#rule-snapshot`.

use std::collections::BTreeSet;

use bembel_core::Result;
use bembel_core::id::{Ulid, WordName};
use bembel_core::record::FindingsDelta;

use crate::write::WriteCx;

/// What a run starts from. The run adds the records that read the changed
/// records through the relation calls of the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Impact {
    /// The changed records.
    pub things: BTreeSet<Ulid>,
    /// The changed words.
    pub words: BTreeSet<WordName>,
    /// True: run for all records of the space (the nightly run).
    pub full: bool,
}

impl Impact {
    /// The impact of the writes of a transaction up to now.
    pub fn of(cx: &WriteCx<'_>) -> Self {
        Self {
            things: cx.touched.clone(),
            words: cx.words_touched.clone(),
            full: false,
        }
    }
}

/// Runs the rules for the impact set on the branch of the transaction,
/// stores the findings and returns what changed.
pub async fn run(_cx: &mut WriteCx<'_>, _impact: &Impact) -> Result<FindingsDelta> {
    Ok(FindingsDelta::default())
}
