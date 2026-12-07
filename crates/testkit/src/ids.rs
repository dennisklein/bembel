//! ULIDs that depend only on a seed.

use std::sync::atomic::{AtomicU64, Ordering};

use bembel_core::{IdSource, Ulid};

/// The time part of the first id: 2030-01-01T00:00:00Z in milliseconds.
const BASE_MS: u64 = 1_893_456_000_000;

/// An id source with a seed. The same seed gives the same ids in the same
/// order; the ids grow.
#[derive(Debug)]
pub struct SeededIds {
    seed: u64,
    count: AtomicU64,
}

impl SeededIds {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            count: AtomicU64::new(0),
        }
    }
}

/// SplitMix64: a small mixer with a full period.
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

impl IdSource for SeededIds {
    fn ulid(&self) -> Ulid {
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        let high = mix(self.seed ^ mix(n));
        let low = mix(high ^ n);
        Ulid::from_parts(BASE_MS + n, (u128::from(high) << 64) | u128::from(low))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_growing_ids() {
        let (a, b) = (SeededIds::new(7), SeededIds::new(7));
        let ids: Vec<Ulid> = (0..50).map(|_| a.ulid()).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(ids, (0..50).map(|_| b.ulid()).collect::<Vec<_>>());
        assert_ne!(ids[0], SeededIds::new(8).ulid());
    }
}
