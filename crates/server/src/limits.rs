//! Rate limits of subjects and tokens. See `design/contract#conventions`.
//!
//! Each subject has a bucket for all calls (`limits.calls_per_second`) and a
//! bucket for command calls (`limits.commands_per_second`). A record-bound
//! token has its own buckets. The buckets live in the memory of one
//! replica. Body limits are here too.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use bembel_contract::{Body, Operation};
use bembel_core::config::LimitsConfig;
use bembel_core::{Actor, Code, Config, Problem, Result};

use crate::state::AppState;

/// The operation whose calls count as command calls.
pub const COMMANDS: &str = "commands.submit";

/// A bucket that idles this long and is full goes away.
const IDLE: Duration = Duration::from_secs(60);
/// With more buckets, a check removes the idle ones.
const SWEEP_AT: usize = 10_000;

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

/// Token buckets by key.
#[derive(Debug, Default)]
pub struct RateLimiter {
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl RateLimiter {
    /// Takes one token from the bucket of `key` with `rate` tokens per
    /// second and room for `rate` tokens. `Err` holds the seconds until
    /// the next token. A rate of 0 means no limit.
    pub fn take(&self, key: &str, rate: u32, now: Instant) -> Result<(), u64> {
        if rate == 0 {
            return Ok(());
        }
        let rate = f64::from(rate);
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if buckets.len() >= SWEEP_AT {
            buckets.retain(|_, b| now.duration_since(b.at) < IDLE);
        }
        let bucket = buckets.entry(key.to_owned()).or_insert(Bucket {
            tokens: rate,
            at: now,
        });
        let elapsed = now.saturating_duration_since(bucket.at).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate).min(rate);
        bucket.at = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            let wait = (1.0 - bucket.tokens) / rate;
            Err((wait.ceil() as u64).max(1))
        }
    }
}

/// The limiter of a server state. All clones of one state share it; two
/// states (for example two tests) have their own.
pub fn limiter(state: &AppState) -> Arc<RateLimiter> {
    type Limiters = Vec<(Weak<Config>, Arc<RateLimiter>)>;
    static LIMITERS: LazyLock<Mutex<Limiters>> = LazyLock::new(Mutex::default);
    let mut limiters = LIMITERS.lock().unwrap_or_else(|e| e.into_inner());
    limiters.retain(|(config, _)| config.strong_count() > 0);
    let config = &state.engine.config;
    if let Some((_, found)) = limiters
        .iter()
        .find(|(c, _)| c.upgrade().is_some_and(|c| Arc::ptr_eq(&c, config)))
    {
        return found.clone();
    }
    let limiter = Arc::new(RateLimiter::default());
    limiters.push((Arc::downgrade(config), limiter.clone()));
    limiter
}

/// The key of the buckets of an actor: the subject, and the record of a
/// record-bound token.
fn key(actor: &Actor) -> String {
    match &actor.record {
        Some(record) => format!("{}/{record}", actor.subject),
        None => actor.subject.to_string(),
    }
}

/// Counts one call of an actor. Too many calls give `429 rate.limited`
/// with the member `retry_after`.
pub fn check(state: &AppState, actor: &Actor, operation: &Operation) -> Result<()> {
    let limits = &state.config().limits;
    let limiter = limiter(state);
    let now = Instant::now();
    let key = key(actor);
    let refuse = |seconds: u64, what: &str| {
        Problem::new(Code::RateLimited)
            .detail(format!("more than {what} per second"))
            .with("retry_after", seconds)
    };
    limiter
        .take(&format!("calls:{key}"), limits.calls_per_second, now)
        .map_err(|s| refuse(s, &format!("{} calls", limits.calls_per_second)))?;
    if operation.name == COMMANDS {
        limiter
            .take(&format!("commands:{key}"), limits.commands_per_second, now)
            .map_err(|s| refuse(s, &format!("{} command calls", limits.commands_per_second)))?;
    }
    Ok(())
}

/// The body limit of an operation in bytes. `None`: it takes no body.
pub fn body_limit(limits: &LimitsConfig, operation: &Operation) -> Option<usize> {
    match operation.body {
        Body::None => None,
        Body::Json(_) => Some(limits.body_bytes),
        Body::Multipart => Some(limits.import_body_bytes),
        Body::Stream(_) => Some(limits.collector_body_bytes),
    }
}

/// `413 payload.too-large`.
pub fn too_large(limit: usize) -> Problem {
    Problem::new(Code::PayloadTooLarge).detail(format!("the limit is {limit} bytes"))
}

/// The problem of an error while a handler reads a stream body: `413`
/// when the body passed its limit, else `400`.
pub fn body_error(error: &(dyn std::error::Error + 'static), limit: usize) -> Problem {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = source {
        if e.is::<http_body_util::LengthLimitError>() {
            return too_large(limit);
        }
        source = e.source();
    }
    Problem::invalid_request(format!("body: {error}"))
}

/// A stream body that fails after `limit` bytes.
pub fn limit_stream(body: axum::body::Body, limit: usize) -> axum::body::Body {
    axum::body::Body::new(http_body_util::Limited::new(body, limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_refills_with_time() {
        let limiter = RateLimiter::default();
        let start = Instant::now();
        for _ in 0..3 {
            assert_eq!(limiter.take("a", 3, start), Ok(()));
        }
        assert_eq!(limiter.take("a", 3, start), Err(1));
        // Another key has its own bucket.
        assert_eq!(limiter.take("b", 3, start), Ok(()));
        // One token comes back after a third of a second.
        let later = start + Duration::from_millis(340);
        assert_eq!(limiter.take("a", 3, later), Ok(()));
        assert_eq!(limiter.take("a", 3, later), Err(1));
        // Rate 0 has no limit.
        for _ in 0..100 {
            assert_eq!(limiter.take("c", 0, start), Ok(()));
        }
    }

    #[test]
    fn retry_after_counts_whole_seconds() {
        let limiter = RateLimiter::default();
        let start = Instant::now();
        assert_eq!(limiter.take("slow", 1, start), Ok(()));
        assert_eq!(limiter.take("slow", 1, start), Err(1));
        let full = start + Duration::from_secs(5);
        assert_eq!(limiter.take("slow", 1, full), Ok(()));
    }
}
