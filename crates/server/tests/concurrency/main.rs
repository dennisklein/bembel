//! The concurrency tier: real parallel transactions of two servers on one
//! PostgreSQL database. Each scenario lines up its calls with a barrier
//! and runs [`support::rounds`] rounds. See `design/testing#concurrency-tests`.
//!
//! Run it alone: `mise run test:concurrency`.

mod change_sets;
mod events;
mod joins;
mod keys;
mod pools;
mod refs;
mod retries;
mod support;

use std::future::Future;
use std::sync::Arc;

use tokio::sync::Barrier;

/// Runs `n` calls at the same time: each in its own task, released by one
/// barrier. Gives the results in the order of `i`.
pub async fn race<T, F, Fut>(n: usize, call: F) -> Vec<T>
where
    F: Fn(usize) -> Fut,
    Fut: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let barrier = Arc::new(Barrier::new(n));
    let tasks: Vec<_> = (0..n)
        .map(|i| {
            let (barrier, work) = (barrier.clone(), call(i));
            tokio::spawn(async move {
                barrier.wait().await;
                work.await
            })
        })
        .collect();
    let mut out = Vec::with_capacity(n);
    for task in tasks {
        match task.await {
            Ok(value) => out.push(value),
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }
    out
}
