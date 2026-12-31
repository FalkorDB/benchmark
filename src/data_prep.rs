pub const BENCH_CAPACITY_MIN: i64 = 1;
pub const BENCH_CAPACITY_MAX: i64 = 20;

/// Independent positive synthetic distance and traversal cost, version 1.
pub fn bench_weight(
    src_id: u64,
    dst_id: u64,
) -> i64 {
    1 + (((src_id as u128) * 13 + (dst_id as u128) * 7) % 97) as i64
}

pub fn bench_cost(
    src_id: u64,
    dst_id: u64,
) -> i64 {
    1 + (((src_id as u128) + (dst_id as u128)) % 11) as i64
}

const BENCH_CAPACITY_SRC_MULTIPLIER: u128 = 31;
const BENCH_CAPACITY_DST_MULTIPLIER: u128 = 17;

pub fn bench_capacity(
    src_id: u64,
    dst_id: u64,
) -> i64 {
    let raw = ((src_id as u128)
        .saturating_mul(BENCH_CAPACITY_SRC_MULTIPLIER)
        .saturating_add((dst_id as u128).saturating_mul(BENCH_CAPACITY_DST_MULTIPLIER)))
        % (BENCH_CAPACITY_MAX as u128);

    BENCH_CAPACITY_MIN + raw as i64
}

#[cfg(test)]
mod tests {
    use super::{bench_capacity, BENCH_CAPACITY_MAX, BENCH_CAPACITY_MIN};

    #[test]
    fn independent_weights_and_costs_are_positive_and_overflow_safe() {
        for s in [0, 1, 19, 100_000, u64::MAX] {
            for d in [0, 1, 97, u64::MAX] {
                assert!((1..=97).contains(&super::bench_weight(s, d)));
                assert!((1..=11).contains(&super::bench_cost(s, d)));
            }
        }
        assert_eq!(super::bench_weight(1, 2), 28);
        assert_eq!(super::bench_cost(1, 2), 4);
    }
    #[test]
    fn bench_capacity_is_deterministic() {
        assert_eq!(bench_capacity(1, 1), bench_capacity(1, 1));
        assert_eq!(bench_capacity(42, 99), bench_capacity(42, 99));
        assert_eq!(bench_capacity(9998, 7777), bench_capacity(9998, 7777));
    }

    #[test]
    fn bench_capacity_stays_within_expected_range() {
        for src in [1, 2, 17, 100, 9998] {
            for dst in [1, 3, 9, 200, 9998] {
                let value = bench_capacity(src, dst);
                assert!(value >= BENCH_CAPACITY_MIN);
                assert!(value <= BENCH_CAPACITY_MAX);
            }
        }
    }

    #[test]
    fn bench_capacity_matches_formula_examples() {
        assert_eq!(bench_capacity(1, 1), 9);
        assert_eq!(bench_capacity(5, 10), 6);
    }
}
