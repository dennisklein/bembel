//! The shared vocabulary of Bembel: ids, field types and values, word
//! declarations, commands, events, problems, the access model and the
//! `Clock` and `IdSource` traits. No other crate of the workspace is below
//! this one.

mod macros;

pub mod access;
pub mod branch;
pub mod command;
pub mod config;
pub mod context;
pub mod dto;
pub mod event;
pub mod field;
pub mod id;
pub mod limits;
pub mod page;
pub mod problem;
pub mod record;
pub mod space;
pub mod time;
pub mod units;
pub mod value;
pub mod word;
pub mod yaml;

pub use access::{
    Actor, AuthKind, Origin, Permission, Role, Scope, SubjectId, SubjectKind, TokenKind,
};
pub use branch::{
    Branch, BranchSel, BranchState, ChangeSet, Forecast, Hold, JoinResult, Visibility,
};
pub use command::{Command, CommandBatch, CommandResult};
pub use config::Config;
pub use context::{Context, ReadAt};
pub use event::{CloudEvent, Event, EventType};
pub use field::{FieldDef, FieldType};
pub use id::{
    BranchId, BuildId, CallId, ChangeSetId, CommandId, EventId, EvidenceId, FieldPath, GrantId,
    HoldId, IdError, OperationId, PoolRef, QueryId, RequestId, ScreenId, SpaceName, TaskId,
    ThingId, ThingRef, TokenId, Ulid, WordName, WordRef,
};
pub use page::{Page, PageParams};
pub use problem::{Code, Problem, Result};
pub use record::{Finding, FindingKey, Level, Record, Task, Thing, ThingState};
pub use space::{Space, SpaceKind, SpaceSettings, Team};
pub use time::{Clock, IdSource, SystemClock, SystemIdSource, Timestamp};
pub use value::Values;
pub use word::{Declaration, Word, WordState, WordType};
