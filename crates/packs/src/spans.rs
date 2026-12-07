//! Interval arithmetic of pool domains and the strategies that choose a
//! free span. Both packs map their units to `u128`: rack units and VIDs as
//! numbers, IP addresses as their integer value.
//! See `design/primitives#pool`.

use bembel_core::command::Strategy;

/// An inclusive interval `[lo, hi]`.
pub type Interval = (u128, u128);

/// Sorts and merges intervals. Touching intervals become one.
pub fn merge(mut items: Vec<Interval>) -> Vec<Interval> {
    items.retain(|(lo, hi)| lo <= hi);
    items.sort_unstable();
    let mut out: Vec<Interval> = Vec::with_capacity(items.len());
    for (lo, hi) in items {
        match out.last_mut() {
            Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}

/// The parts of `domain` that no interval of `taken` covers, in order.
pub fn free(domain: &[Interval], taken: &[Interval]) -> Vec<Interval> {
    let taken = merge(taken.to_vec());
    let mut out = Vec::new();
    for &(lo, hi) in &merge(domain.to_vec()) {
        let mut start = lo;
        let mut open = true;
        for &(t_lo, t_hi) in &taken {
            if t_hi < start || t_lo > hi {
                continue;
            }
            if t_lo > start {
                out.push((start, t_lo - 1));
            }
            if t_hi >= hi {
                open = false;
                break;
            }
            start = t_hi + 1;
        }
        if open && start <= hi {
            out.push((start, hi));
        }
    }
    out
}

/// The count of units in the intervals, saturated at `u128::MAX`.
pub fn count(items: &[Interval]) -> u128 {
    items.iter().fold(0u128, |sum, (lo, hi)| {
        sum.saturating_add((hi - lo).saturating_add(1))
    })
}

/// True when `[lo, hi]` holds at least `size` units. `size` is at least 1.
fn fits(lo: u128, hi: u128, size: u128) -> bool {
    hi - lo >= size - 1
}

/// The first start in `[lo, hi]` that is a multiple of `align` and leaves
/// room for `size` units. `align` is a power of two.
fn first_aligned(lo: u128, hi: u128, size: u128, align: u128) -> Option<u128> {
    let start = lo.checked_next_multiple_of(align)?;
    (start <= hi && fits(start, hi, size)).then_some(start)
}

/// The last start in `[lo, hi]` that is a multiple of `align` and leaves
/// room for `size` units.
fn last_aligned(lo: u128, hi: u128, size: u128, align: u128) -> Option<u128> {
    let end = hi.checked_sub(size - 1)?;
    let start = end - end % align;
    (start >= lo).then_some(start)
}

/// Chooses a span of `size` units in the free intervals. `align` is 1 for
/// any start, else a power of two that the start is a multiple of.
/// `Exact` is not a choice; the caller checks a named span itself.
pub fn choose(free: &[Interval], size: u128, align: u128, strategy: Strategy) -> Option<Interval> {
    if size == 0 || align == 0 {
        return None;
    }
    let span = |start: u128| (start, start + (size - 1));
    match strategy {
        Strategy::First => free
            .iter()
            .find_map(|&(lo, hi)| first_aligned(lo, hi, size, align))
            .map(span),
        Strategy::Last => free
            .iter()
            .rev()
            .find_map(|&(lo, hi)| last_aligned(lo, hi, size, align))
            .map(span),
        Strategy::BestFit => free
            .iter()
            .filter_map(|&(lo, hi)| first_aligned(lo, hi, size, align).map(|s| (hi - lo, s)))
            .min_by_key(|&(length, start)| (length, start))
            .map(|(_, start)| span(start)),
        Strategy::Exact => None,
    }
}

/// True when `span` lies inside one of the free intervals.
pub fn is_free(free: &[Interval], span: Interval) -> bool {
    free.iter().any(|&(lo, hi)| lo <= span.0 && span.1 <= hi)
}

/// The length of the largest interval.
pub fn largest(items: &[Interval]) -> u128 {
    items
        .iter()
        .map(|(lo, hi)| (hi - lo).saturating_add(1))
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::{Just, prop, prop_assert, prop_assert_eq, prop_oneof, proptest};

    #[test]
    fn free_parts_of_a_domain() {
        let domain = [(1, 42)];
        assert_eq!(free(&domain, &[]), [(1, 42)]);
        assert_eq!(free(&domain, &[(10, 12), (11, 20)]), [(1, 9), (21, 42)]);
        assert_eq!(free(&domain, &[(1, 42)]), []);
        assert_eq!(free(&domain, &[(0, 1), (42, 50)]), [(2, 41)]);
        assert_eq!(count(&free(&domain, &[(10, 12)])), 39);
    }

    #[test]
    fn strategies() {
        let gaps = [(1, 9), (13, 14), (20, 42)];
        assert_eq!(choose(&gaps, 2, 1, Strategy::First), Some((1, 2)));
        assert_eq!(choose(&gaps, 2, 1, Strategy::Last), Some((41, 42)));
        assert_eq!(choose(&gaps, 2, 1, Strategy::BestFit), Some((13, 14)));
        assert_eq!(choose(&gaps, 30, 1, Strategy::First), None);
        assert_eq!(choose(&gaps, 4, 4, Strategy::First), Some((4, 7)));
        assert_eq!(choose(&gaps, 4, 4, Strategy::Last), Some((36, 39)));
        assert_eq!(choose(&gaps, 4, 4, Strategy::BestFit), Some((4, 7)));
        assert_eq!(choose(&gaps, 1, 1, Strategy::Exact), None);
    }

    #[test]
    fn the_whole_ipv6_space_does_not_overflow() {
        let all = [(0, u128::MAX)];
        assert_eq!(count(&all), u128::MAX);
        assert_eq!(
            choose(&all, 1 << 64, 1 << 64, Strategy::Last),
            Some((u128::MAX - (1 << 64) + 1, u128::MAX))
        );
        assert_eq!(free(&all, &[(0, u128::MAX)]), []);
    }

    fn intervals() -> impl proptest::strategy::Strategy<Value = Vec<Interval>> {
        use proptest::strategy::Strategy as _;
        prop::collection::vec((0u128..200, 0u128..20), 0..12)
            .prop_map(|v| v.into_iter().map(|(lo, len)| (lo, lo + len)).collect())
    }

    proptest! {
        #[test]
        fn a_choice_lies_in_the_free_part(
            taken in intervals(),
            size in 1u128..40,
            shift in 0u32..4,
            strategy in prop_oneof![
                Just(Strategy::First), Just(Strategy::Last), Just(Strategy::BestFit)
            ],
        ) {
            let align = 1u128 << shift;
            let domain = [(1, 220)];
            let gaps = free(&domain, &taken);
            for (lo, hi) in &gaps {
                prop_assert!(!taken.iter().any(|(a, b)| a <= hi && lo <= b));
            }
            prop_assert_eq!(count(&gaps) + count(&merge(taken.iter()
                .map(|&(a, b)| (a.max(1), b.min(220))).collect())), 220);
            match choose(&gaps, size, align, strategy) {
                Some(span) => {
                    prop_assert_eq!(span.1 - span.0 + 1, size);
                    prop_assert_eq!(span.0 % align, 0);
                    prop_assert!(is_free(&gaps, span));
                }
                None => {
                    let any = gaps.iter().any(|&(lo, hi)| first_aligned(lo, hi, size, align).is_some());
                    prop_assert!(!any);
                }
            }
        }
    }
}
