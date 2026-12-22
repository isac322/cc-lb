//! Best-effort placement hints. These never grant access to a cached resource.
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::Arc;

use cc_lb_storage_api::GeminiCacheHint;
use parking_lot::RwLock;

// Four-way sets bound memory and eviction work independently of traffic. A
// contended set is a miss: inference must never wait for the notification task.
const SETS: usize = 4096;
const WAYS: usize = 4;
const READ_MS: u64 = 300_000;
const PLACEMENT_MS: u64 = 60_000;
type Set = [Option<Arc<GeminiCacheHint>>; WAYS];

#[derive(Debug)]
pub struct GeminiIndex {
    hash: RandomState,
    sets: Box<[RwLock<Set>]>,
    // One bounded calibration table per process. A collision evicts old
    // statistics, never borrows another principal's observations.
    calibration: Box<[RwLock<Option<Calibration>>]>,
}

impl Default for GeminiIndex {
    fn default() -> Self {
        Self::with_sets(SETS)
    }
}

#[derive(Debug)]
struct Calibration {
    scope: String,
    // Fractional successes and trials by previous read / unknown / zero.
    samples: [(f64, u32); 3],
}

fn evidence_class(previous: Option<u64>) -> usize {
    match previous {
        Some(0) => 2,
        None => 1,
        Some(_) => 0,
    }
}

pub fn expires_at_ms(hint: &GeminiCacheHint) -> u64 {
    let ttl = match hint.read_tokens {
        Some(0) | None => PLACEMENT_MS,
        Some(_) => READ_MS,
    };
    hint.observed_at_ms.saturating_add(ttl)
}

impl GeminiIndex {
    fn with_sets(count: usize) -> Self {
        Self {
            hash: RandomState::new(),
            sets: (0..count).map(|_| RwLock::default()).collect(),
            calibration: (0..count).map(|_| RwLock::default()).collect(),
        }
    }

    fn set(&self, scope: &str, prefix: &str) -> &RwLock<Set> {
        &self.sets[self.hash.hash_one((scope, prefix)) as usize % self.sets.len()]
    }

    pub fn get(&self, scope: &str, prefix: &str, now_ms: u64) -> Option<Arc<GeminiCacheHint>> {
        self.set(scope, prefix)
            .try_read()?
            .iter()
            .flatten()
            .find(|hit| {
                hit.scope == scope
                    && hit.prefix == prefix
                    && hit.observed_at_ms <= now_ms
                    && expires_at_ms(hit) > now_ms
            })
            .cloned()
    }

    pub fn insert(&self, hint: GeminiCacheHint, now_ms: u64) {
        // Keep misses and expired weak hints as ordering barriers for as long as
        // an older positive observation could still be in flight.
        if hint.observed_at_ms > now_ms
            || now_ms - hint.observed_at_ms >= READ_MS
            || hint.prompt_tokens == 0
            || hint.read_tokens.is_some_and(|t| t > hint.prompt_tokens)
            || hint.scope.len() != 71
            || hint.prefix.len() != 71
        {
            return;
        }
        let Some(mut set) = self.set(&hint.scope, &hint.prefix).try_write() else {
            return;
        };
        let mut oldest = 0;
        for (i, entry) in set.iter().enumerate() {
            if let Some(current) = entry
                && current.scope == hint.scope
                && current.prefix == hint.prefix
            {
                if order(current) >= order(&hint) {
                    return;
                }
                oldest = i;
                break;
            }
            if entry.as_ref().map(|h| h.observed_at_ms)
                < set[oldest].as_ref().map(|h| h.observed_at_ms)
            {
                oldest = i;
            }
        }
        set[oldest] = Some(Arc::new(hint));
    }
}

// Identical milliseconds are possible across replicas. Resolve ties in the
// same order everywhere, preferring an explicit miss over conflicting evidence.
fn order(hint: &GeminiCacheHint) -> (u64, bool, Option<u64>, u64, uuid::Uuid) {
    (
        hint.observed_at_ms,
        hint.read_tokens == Some(0),
        hint.read_tokens,
        hint.prompt_tokens,
        hint.upstream_id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn sample(at: u64, read: Option<u64>) -> GeminiCacheHint {
        GeminiCacheHint {
            upstream_id: Uuid::from_u128(1),
            scope: format!("sha256:{:064x}", 1),
            prefix: format!("sha256:{:064x}", 2),
            prompt_tokens: 9000,
            read_tokens: read,
            observed_at_ms: at,
        }
    }

    #[test]
    fn project_miss_dominates_duplicate_reordered_and_expired_observations() {
        let index = GeminiIndex::default();
        let hit = sample(5000, Some(6500));
        let get = |now| index.get(&hit.scope, &hit.prefix, now);
        index.insert(hit.clone(), 5000);
        assert_eq!(get(304999).unwrap().read_tokens, Some(6500));
        assert!(get(305000).is_none());
        let mut miss = sample(5001, Some(0));
        miss.upstream_id = Uuid::from_u128(2);
        index.insert(miss, 5001);
        index.insert(hit.clone(), 5001);
        index.insert(sample(5001, Some(7000)), 5001);
        assert!(get(5002).is_none());
        index.insert(sample(5002, None), 5002);
        assert!(get(65001).is_some());
        index.insert(sample(5002, None), 65002);
        assert!(get(65002).is_none());
        index.insert(sample(u64::MAX, Some(1)), 65002);
        assert!(get(65002).is_none());
    }

    #[test]
    fn bounded_eviction_and_contention_fail_open() {
        let index = GeminiIndex::with_sets(1);
        let first = sample(1, None);
        for i in 1..=5 {
            let mut h = sample(i, None);
            h.prefix = format!("sha256:{:064x}", i + 1);
            index.insert(h, i);
        }
        assert!(index.get(&first.scope, &first.prefix, 6).is_none());
        let last = format!("sha256:{:064x}", 6);
        assert!(index.get(&first.scope, &last, 6).is_some());
        let _guard = index.set(&first.scope, &last).write();
        assert!(index.get(&first.scope, &last, 6).is_none());
        index.insert(first, 6);
    }
}
