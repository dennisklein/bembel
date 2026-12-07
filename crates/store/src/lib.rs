//! PostgreSQL access: the embedded migrations, the pool, the sequence lock
//! of a space, partition functions, error mapping and the rows of the state
//! tables that two or more crates share. See `design/data-model#storage`.
//!
//! Queries are checked at run time: `sqlx::query_as` with `FromRow`, and a
//! database test for each query. The build needs no database.

pub mod error;
pub mod landscape;
pub mod migrate;
pub mod operation;
pub mod partitions;
pub mod pool;
pub mod seq;
pub mod state;

pub use error::{
    Bounded, ConnFuture, DbResultExt, TxError, TxFuture, problem_from_db, settle, transact,
};
pub use migrate::MIGRATOR;
pub use pool::{Conn, Pool, Tx, connect, connect_url};
pub use seq::SeqLock;
pub use sqlx;
