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
// Google documents a maximum 24-hour lifetime, not a guaranteed TTL.
const READ_MS: u64 = 24 * 60 * 60_000;
const PLACEMENT_MS: u64 = 60_000;
// A log-uniform mixture avoids picking a single deployment's half-life.
// Candidate half-lives double from one minute through the provider horizon.
const SCALES: usize = 12;
const INITIAL: [f64; SCALES] = [1.0 / SCALES as f64; SCALES];
#[derive(Debug)]
struct Entry {
    hint: Arc<GeminiCacheHint>,
    // Watermark for ordering; repeated weak inputs do not reset the clock.
    received: u64,
    // Preserve the previous start when a same-timestamp miss beats a hit.
    weak_start: u64,
}
type Set = [Option<Entry>; WAYS];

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
    retention: [f64; SCALES],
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

    /// Expected fraction of a reusable input at selection time.
    pub fn expected_fraction(&self, hint: &GeminiCacheHint, now_ms: u64) -> f64 {
        let slot = self.hash.hash_one(&hint.scope) as usize % self.calibration.len();
        let (reads, trials) = self.calibration[slot]
            .try_read()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .filter(|c| c.scope == hint.scope)
                    .map(|c| c.samples[evidence_class(hint.read_tokens)])
            })
            .unwrap_or_default();
        let prior = match hint.read_tokens {
            Some(0) => (1., 3.),
            None => (1., 2.),
            Some(_) => (2., 3.),
        };
        let expires = expires_at_ms(hint);
        let lifetime = expires.saturating_sub(hint.observed_at_ms).max(1);
        let remaining = expires.saturating_sub(now_ms).min(lifetime);
        (reads + prior.0) / (f64::from(trials) + prior.1) * remaining as f64 / lifetime as f64
    }

    /// Train only on the final selected attempt. Broadcast echoes and unchosen
    /// destinations carry no independent evidence about a prediction.
    pub fn record_reuse(&self, scope: &str, previous: Option<u64>, capacity: u64, actual: u64) {
        if capacity == 0 {
            return;
        }
        let slot = self.hash.hash_one(scope) as usize % self.calibration.len();
        let Some(mut guard) = self.calibration[slot].try_write() else {
            return;
        };
        if guard.as_ref().is_none_or(|c| c.scope != scope) {
            *guard = Some(Calibration {
                scope: scope.to_owned(),
                samples: Default::default(),
                retention: INITIAL,
            });
        }
        if let Some(c) = guard.as_mut() {
            let (reads, trials) = &mut c.samples[evidence_class(previous)];
            // Keep the estimator responsive to changes in provider behavior.
            if *trials >= 64 {
                *reads *= 0.5;
                *trials /= 2;
            }
            *reads += actual.min(capacity) as f64 / capacity as f64;
            *trials += 1;
        }
    }

    fn set(&self, scope: &str, prefix: &str) -> &RwLock<Set> {
        &self.sets[self.hash.hash_one((scope, prefix)) as usize % self.sets.len()]
    }

    pub fn get(&self, scope: &str, prefix: &str, now_ms: u64) -> Option<Arc<GeminiCacheHint>> {
        self.completed_input(scope, prefix, now_ms)
            .filter(|hit| hit.read_tokens != Some(0))
    }

    /// A miss supersedes the old hit but its completed input may now be cached.
    pub fn completed_input(
        &self,
        scope: &str,
        prefix: &str,
        now_ms: u64,
    ) -> Option<Arc<GeminiCacheHint>> {
        self.set(scope, prefix)
            .try_read()?
            .iter()
            .flatten()
            .map(|entry| &entry.hint)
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
        let received = hint.observed_at_ms;
        let mut weak_start = received;
        let mut hint = hint;
        for (i, entry) in set.iter().enumerate() {
            if let Some(entry) = entry
                && entry.hint.scope == hint.scope
                && entry.hint.prefix == hint.prefix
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
fn order(hint: &GeminiCacheHint) -> (bool, Option<u64>, u64, uuid::Uuid) {
    (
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
        assert_eq!(get(305000).unwrap().read_tokens, Some(6500));
        let mut miss = sample(5001, Some(0));
        miss.upstream_id = Uuid::from_u128(2);
        index.insert(miss, 5001);
        index.insert(hit.clone(), 5001);
        index.insert(sample(5001, Some(7000)), 5001);
        assert!(get(5002).is_none());
        index.insert(sample(5002, None), 5002);
        assert!(get(65000).is_some());
        assert!(get(65001).is_none());
        index.insert(sample(5002, None), 65002);
        assert!(get(65002).is_none());
        index.insert(sample(u64::MAX, Some(1)), 65002);
        assert!(get(65002).is_none());
    }

    #[test]
    fn calibration_is_scoped_bounded_and_counts_fractional_hits() {
        let index = GeminiIndex::default();
        let mut h = sample(5000, None);
        let baseline = index.expected_fraction(&h, 5000);
        index.record_reuse(&h.scope, None, 10_000, 5_000);
        assert_eq!(index.expected_fraction(&h, 5000), baseline);
        for _ in 0..100 {
            index.record_reuse(&h.scope, None, 10_000, 0);
        }
        assert!(index.expected_fraction(&h, 5000) < baseline);
        assert_eq!(index.expected_fraction(&h, 65000), 0.);
        let mut other = h.clone();
        other.scope = format!("sha256:{:064x}", 123);
        assert_eq!(index.expected_fraction(&other, 5000), baseline);
        h.read_tokens = Some(0);
        let missed = index.expected_fraction(&h, 5000);
        assert!(missed > 0. && missed < baseline);
        index.record_reuse(&h.scope, Some(0), 10_000, 100_000);
        assert_eq!(index.expected_fraction(&h, 5000), 0.5);
        assert!(index.expected_fraction(&h, 35000) < 0.5);
        h.read_tokens = Some(4000);
        assert!(index.expected_fraction(&h, 5000) > baseline);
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
