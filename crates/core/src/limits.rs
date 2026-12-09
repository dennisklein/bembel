//! Fixed limits of the grammar. See `design/data-model#limits` and
//! `design/words#field-types`.

/// Size of the values of one record, in bytes.
pub const RECORD_BYTES: usize = 256 * 1024;
/// Fields of one aspect or kind.
pub const FIELDS_PER_WORD: usize = 200;
/// Aspects on one record.
pub const ASPECTS_PER_RECORD: usize = 64;
/// Values of one list, and items of one `set` value.
pub const LIST_ITEMS: usize = 1000;
/// Commands in one batch.
pub const COMMANDS_PER_BATCH: usize = 500;
/// Words in one space.
pub const WORDS_PER_SPACE: usize = 5000;
/// Bytes of a `string` value.
pub const STRING_BYTES: usize = 1024;
/// Bytes of a `text` value, and of a CEL string result.
pub const TEXT_BYTES: usize = 64 * 1024;
/// Bytes of a `json` value.
pub const JSON_BYTES: usize = 16 * 1024;
/// Characters of a word description.
pub const DESCRIPTION_CHARS: usize = 2000;
/// Bytes of a CEL expression.
pub const CEL_BYTES: usize = 4 * 1024;
/// Depth of a tree.
pub const TREE_DEPTH: usize = 32;
/// Days of the duration of a `window` value.
pub const WINDOW_DAYS: i64 = 366;

/// The longest duration of a `window` value.
pub const fn window_max() -> crate::time::SignedDuration {
    crate::time::days(WINDOW_DAYS)
}
/// Bytes of an evidence body.
pub const EVIDENCE_BYTES: usize = 1024 * 1024;
/// Default and largest page size.
pub const PAGE_SIZE_DEFAULT: u32 = 100;
pub const PAGE_SIZE_MAX: u32 = 1000;
/// Tools with `mcp` in the registry.
pub const MCP_TOOLS_MAX: usize = 25;
/// Addresses that one `pool.allocate` can take from an address pool.
pub const POOL_COUNT_MAX: u64 = 65_536;
/// The `last_seq` gap that `admin restore-finish` opens in each space.
pub const RESTORE_SEQ_GAP: i64 = 1_000_000;
/// Format version `v` of event payloads.
pub const EVENT_FORMAT: u32 = 1;

/// The most FQDNs in the payload of `branch.joined`. More set
/// `fqdns_truncated`.
pub const JOINED_FQDNS: usize = 500;
