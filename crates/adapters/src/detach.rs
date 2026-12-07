//! Runs work whose future the compiler cannot prove `Send` on a blocking
//! thread of the runtime.
//!
//! The future of `Engine::write` holds references for a lifetime that the
//! compiler cannot name, so a handler or a worker, whose futures must be
//! `Send`, cannot hold it. [`detached`] runs such a future to its end on
//! a blocking thread and gives back the result.

use std::future::Future;

use bembel_core::{Problem, Result};

/// Runs the future of `work` on a blocking thread and waits for it.
/// Send workaround: see Engine::write.
pub async fn detached<T, F, Fut>(work: F) -> Result<T>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T>>,
    T: Send + 'static,
{
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || handle.block_on(work()))
        .await
        .map_err(|e| Problem::internal(format!("a detached task fails: {e}")))?
}
