//! Sparse integer ordering utility for plugin chain positioning.
//!
//! Maintains ordering with gaps (multiples of STEP) to allow insertions between
//! existing values without reordering the entire sequence.

use uuid::Uuid;

/// Gap size supporting ~10 consecutive inserts before rebalance needed.
pub const STEP: i64 = 1000;

/// Position selector for inserting a new entry into an ordered plugin chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainInsertPosition {
    First,
    Last,
    Before(Uuid),
    After(Uuid),
}

/// Errors produced when computing a new sparse order value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderError {
    UnknownBeforeEntry,
    UnknownAfterEntry,
    NeedsRebalance,
}

/// Returns the next available position after existing values, or `None` on overflow.
pub fn try_next_after(existing: &[i64]) -> Option<i64> {
    match existing.iter().max().copied() {
        Some(max) => max.checked_add(STEP),
        None => Some(STEP),
    }
}

/// Returns the next available position after existing values.
///
/// For an empty slice, returns STEP.
/// For non-empty input, returns max(existing) + STEP.
pub fn next_after(existing: &[i64]) -> i64 {
    existing.iter().max().copied().unwrap_or(0) + STEP
}

/// Returns a value strictly between lower and upper bounds, or `None` if gap < 2.
pub fn try_between(lower: i64, upper: i64) -> Option<i64> {
    let lower128 = i128::from(lower);
    let upper128 = i128::from(upper);
    if upper128 - lower128 < 2 {
        return None;
    }
    Some(((lower128 + upper128) / 2) as i64)
}

/// Computes the sparse integer order for an insertion into sorted `(id, order)` pairs.
pub fn compute_insert_order(
    entries: &[(Uuid, i64)],
    position: Option<&ChainInsertPosition>,
) -> Result<i64, OrderError> {
    match position.unwrap_or(&ChainInsertPosition::Last) {
        ChainInsertPosition::Last => {
            let orders: Vec<i64> = entries.iter().map(|(_, order)| *order).collect();
            try_next_after(&orders).ok_or(OrderError::NeedsRebalance)
        }
        ChainInsertPosition::First => match entries.iter().map(|(_, order)| *order).min() {
            Some(min) => min.checked_sub(STEP).ok_or(OrderError::NeedsRebalance),
            None => Ok(STEP),
        },
        ChainInsertPosition::Before(before) => {
            let Some(index) = entries.iter().position(|(id, _)| id == before) else {
                return Err(OrderError::UnknownBeforeEntry);
            };
            let upper = entries[index].1;
            if let Some(prev) = index.checked_sub(1) {
                try_between(entries[prev].1, upper).ok_or(OrderError::NeedsRebalance)
            } else {
                upper.checked_sub(STEP).ok_or(OrderError::NeedsRebalance)
            }
        }
        ChainInsertPosition::After(after) => {
            let Some(index) = entries.iter().position(|(id, _)| id == after) else {
                return Err(OrderError::UnknownAfterEntry);
            };
            let lower = entries[index].1;
            if let Some((_, upper)) = entries.get(index + 1) {
                try_between(lower, *upper).ok_or(OrderError::NeedsRebalance)
            } else {
                lower.checked_add(STEP).ok_or(OrderError::NeedsRebalance)
            }
        }
    }
}

/// Produces strictly increasing order values preserving `orders`' sequence.
///
/// Leaves distinct increasing values unchanged, advances ordinary ties by `STEP`,
/// and renumbers the entire slice from `STEP` if advancing any element would overflow `i64`.
pub fn normalize_copied_chain_orders(orders: &[i64]) -> Vec<i64> {
    let mut result = Vec::with_capacity(orders.len());
    let mut overflowed = false;
    let mut prev_order: Option<i64> = None;
    for &order in orders {
        let next = match prev_order {
            Some(prev) if order <= prev => {
                let Some(advanced) = prev.checked_add(STEP) else {
                    overflowed = true;
                    break;
                };
                advanced
            }
            _ => order,
        };
        prev_order = Some(next);
        result.push(next);
    }
    if overflowed {
        return (1..=orders.len())
            .map(|idx| (idx as i64).saturating_mul(STEP))
            .collect();
    }
    result
}
///
/// Returns a value strictly between lower and upper bounds.
///
/// In debug mode, panics if the gap is ≤1 (no space for a value between them).
/// In release mode, returns the midpoint without checking.
pub fn between(lower: i64, upper: i64) -> i64 {
    let lower128 = i128::from(lower);
    let upper128 = i128::from(upper);
    debug_assert!(
        upper128 - lower128 >= 2,
        "gap too tight: {} to {} (need gap ≥ 2 for between)",
        lower,
        upper
    );
    ((lower128 + upper128) / 2) as i64
}

/// Returns true if any adjacent pair has a gap smaller than 2.
///
/// A gap < 2 means no value can be inserted between them.
pub fn needs_rebalance(existing: &[i64]) -> bool {
    if existing.len() < 2 {
        return false;
    }

    let mut sorted = existing.to_vec();
    sorted.sort_unstable();

    sorted
        .windows(2)
        .any(|pair| i128::from(pair[1]) - i128::from(pair[0]) < 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_after_empty() {
        assert_eq!(next_after(&[]), STEP);
    }

    #[test]
    fn next_after_grows_by_step() {
        assert_eq!(next_after(&[1000]), 2000);
        assert_eq!(next_after(&[1000, 2000, 3000]), 4000);
        assert_eq!(next_after(&[3000, 1000, 2000]), 4000); // order doesn't matter
    }

    #[test]
    fn between_midpoint() {
        assert_eq!(between(1000, 3000), 2000);
        assert_eq!(between(0, 10), 5);
        assert_eq!(between(100, 200), 150);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn between_too_tight_in_debug_panics() {
        // Gap of exactly 1 should panic in debug mode
        let result = std::panic::catch_unwind(|| between(1000, 1001));
        assert!(result.is_err(), "Should panic for gap < 2 in debug mode");
    }

    #[test]
    fn needs_rebalance_detects_tight_gap() {
        // Gap of exactly 1 between adjacent values
        assert!(needs_rebalance(&[1000, 1001]));

        // Gap of 2 is sufficient (can fit one value in between: 1000.5, but we work with integers)
        assert!(!needs_rebalance(&[1000, 1002]));

        // Multiple gaps, one too tight
        assert!(needs_rebalance(&[1000, 2000, 2001, 3000]));

        // Empty and single element don't need rebalance
        assert!(!needs_rebalance(&[]));
        assert!(!needs_rebalance(&[1000]));

        // Unsorted input still detects tight gaps
        assert!(needs_rebalance(&[1001, 1000])); // sorted: [1000, 1001]
    }

    #[test]
    fn needs_rebalance_healthy_gaps() {
        // Typical well-spaced sequence
        assert!(!needs_rebalance(&[1000, 2000, 3000, 4000]));

        // Even after many inserts (simulated with manual values)
        assert!(!needs_rebalance(&[1000, 1500, 2000, 2500, 3000]));
    }

    #[test]
    fn checked_insert_order_rejects_boundary_overflows() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);

        assert_eq!(
            compute_insert_order(&[(a, i64::MAX)], Some(&ChainInsertPosition::Last)),
            Err(OrderError::NeedsRebalance)
        );
        assert_eq!(
            compute_insert_order(&[(a, i64::MIN)], Some(&ChainInsertPosition::First)),
            Err(OrderError::NeedsRebalance)
        );
        assert_eq!(
            compute_insert_order(&[(a, i64::MIN)], Some(&ChainInsertPosition::Before(a))),
            Err(OrderError::NeedsRebalance)
        );
        assert_eq!(
            compute_insert_order(&[(a, i64::MAX)], Some(&ChainInsertPosition::After(a))),
            Err(OrderError::NeedsRebalance)
        );
        assert_eq!(
            compute_insert_order(
                &[(a, i64::MAX - 10), (b, i64::MAX)],
                Some(&ChainInsertPosition::After(a))
            ),
            Ok(i64::MAX - 5)
        );
        assert_eq!(
            compute_insert_order(
                &[(a, i64::MIN), (b, i64::MAX)],
                Some(&ChainInsertPosition::After(a))
            ),
            Ok(0)
        );
        assert_eq!(
            compute_insert_order(
                &[(a, 1000), (b, 1001)],
                Some(&ChainInsertPosition::Before(b))
            ),
            Err(OrderError::NeedsRebalance)
        );
        assert_eq!(
            compute_insert_order(&[(a, 1000)], Some(&ChainInsertPosition::Before(b))),
            Err(OrderError::UnknownBeforeEntry)
        );
        assert_eq!(
            compute_insert_order(&[(a, 1000)], Some(&ChainInsertPosition::After(b))),
            Err(OrderError::UnknownAfterEntry)
        );
    }

    #[test]
    fn normalize_copied_chain_orders_preserves_sequence_across_ties_and_max_bounds() {
        assert_eq!(normalize_copied_chain_orders(&[]), Vec::<i64>::new());
        assert_eq!(normalize_copied_chain_orders(&[0]), vec![0]);
        assert_eq!(normalize_copied_chain_orders(&[100, 200]), vec![100, 200]);
        assert_eq!(
            normalize_copied_chain_orders(&[500, 500]),
            vec![500, 500 + STEP]
        );
        assert_eq!(
            normalize_copied_chain_orders(&[i64::MAX, i64::MAX]),
            vec![STEP, STEP * 2]
        );
        assert_eq!(
            normalize_copied_chain_orders(&[i64::MAX - 1, i64::MAX - 1, i64::MAX]),
            vec![STEP, STEP * 2, STEP * 3]
        );
    }
}
