//! Rate-limit cooldowns that cover one model instead of a whole upstream.
//!
//! Google meters Gemini capacity per model, so a 429 for one model says nothing
//! about the others. These entries sit beside the upstream-wide Lane B: they never
//! mark an upstream degraded, and requests for other providers never look at them.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use uuid::Uuid;

use super::{MAX_RETRY_AFTER_DURATION, UpstreamAvailability};

/// Past this many live entries the one closest to expiry is dropped, which only
/// costs the next request for that model one rejected attempt.
const MAX_MODEL_COOLDOWNS: usize = 1_024;
/// Peers hear about a longer deadline only once it moves by this much, so a burst
/// of rejections does not become a burst of notifications.
const REPUBLISH_STEP_MS: u64 = 1_000;

/// Opaque digest of a quota scope, model, and service tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModelCooldownKey(pub Uuid);

struct Entry {
    /// Deadline that is final and may be shared with other replicas.
    confirmed_until_ms: u64,
    /// Guess that holds until the error body is read, with the epoch of its 429.
    fallback: Option<(u64, u64)>,
    /// Epoch of the first 429 since the cooldown was last cleared or expired.
    started_epoch: u64,
    epoch: u64,
    published_until_ms: u64,
}

#[derive(Default)]
pub(super) struct ModelCooldowns {
    /// Upper bound of every live deadline. Zero or past means there is nothing to check.
    latest_until_ms: AtomicU64,
    entries: Mutex<HashMap<ModelCooldownKey, Entry>>,
}

fn clamp_ms(cooldown: Duration) -> u64 {
    (cooldown.min(MAX_RETRY_AFTER_DURATION).as_millis() as u64).max(1_000)
}

impl UpstreamAvailability {
    /// Whether any model may be cooling down. One atomic load when none ever was.
    pub fn has_model_cooldowns(&self) -> bool {
        let latest = self.model_cooldowns.latest_until_ms.load(Ordering::Acquire);
        latest > 0 && self.now_ms() < latest
    }

    pub fn model_cooldown_remaining_ms(&self, key: ModelCooldownKey) -> u64 {
        if !self.has_model_cooldowns() {
            return 0;
        }
        let now_ms = self.now_ms();
        self.lock_model_cooldowns()
            .get(&key)
            .map_or(0, |entry| entry.until_ms().saturating_sub(now_ms))
    }

    /// Time left on the part of a cooldown that other replicas should adopt.
    pub fn confirmed_model_cooldown_ms(&self, key: ModelCooldownKey) -> u64 {
        let now_ms = self.now_ms();
        self.lock_model_cooldowns()
            .get(&key)
            .map_or(0, |entry| entry.confirmed_until_ms.saturating_sub(now_ms))
    }

    /// Starts or extends a cooldown whose length the provider stated.
    pub fn record_model_rate_limit(&self, key: ModelCooldownKey, cooldown: Duration) {
        self.store_model_cooldown(key, cooldown, false);
        self.publish_model_cooldown(key);
    }

    /// Cools `key` down for a guessed time until [`Self::settle_model_fallback`]
    /// receives the returned epoch. Other replicas do not hear about the guess.
    pub fn record_model_fallback(&self, key: ModelCooldownKey, cooldown: Duration) -> u64 {
        self.store_model_cooldown(key, cooldown, true)
    }

    /// Replaces the guess recorded at `epoch` with the stated `cooldown`, or confirms
    /// the guess without one. The longest stated deadline wins when responses overlap.
    /// Does nothing once the cooldown that `epoch` belonged to was cleared or expired.
    pub fn settle_model_fallback(
        &self,
        key: ModelCooldownKey,
        epoch: u64,
        cooldown: Option<Duration>,
    ) {
        let now_ms = self.now_ms();
        {
            let mut entries = self.lock_model_cooldowns();
            let Some(entry) = entries
                .get_mut(&key)
                .filter(|entry| epoch >= entry.started_epoch && entry.until_ms() > now_ms)
            else {
                return;
            };
            let guess = entry.fallback.take_if(|(at, _)| *at == epoch);
            let stated = cooldown.map(|cooldown| now_ms.saturating_add(clamp_ms(cooldown)));
            // Without either, a newer 429 still covers this one.
            let Some(until_ms) = stated.or(guess.map(|(_, until_ms)| until_ms)) else {
                return;
            };
            entry.confirmed_until_ms = entry.confirmed_until_ms.max(until_ms);
            self.refresh_latest_model_cooldown(&entries);
        }
        self.publish_model_cooldown(key);
    }

    fn publish_model_cooldown(&self, key: ModelCooldownKey) {
        let publish = self
            .lock_model_cooldowns()
            .get_mut(&key)
            .is_some_and(Entry::take_publishable);
        if publish {
            self.emit_model_cooldown(key);
        }
    }

    /// Adopts a peer's cooldown without publishing it again.
    pub fn apply_peer_model_cooldown(&self, key: ModelCooldownKey, remaining: Duration) {
        self.store_model_cooldown(key, remaining, false);
    }

    /// Clears `key` when the successful request was dispatched after its latest 429.
    pub fn record_model_success(&self, key: ModelCooldownKey, observed_epoch: u64) {
        if !self.has_model_cooldowns() {
            return;
        }
        let mut entries = self.lock_model_cooldowns();
        if entries
            .get(&key)
            .is_none_or(|entry| observed_epoch < entry.epoch)
        {
            return;
        }
        entries.remove(&key);
        self.refresh_latest_model_cooldown(&entries);
    }

    fn refresh_latest_model_cooldown(&self, entries: &HashMap<ModelCooldownKey, Entry>) {
        let latest = entries.values().map(Entry::until_ms).max();
        self.model_cooldowns
            .latest_until_ms
            .store(latest.unwrap_or(0), Ordering::Release);
    }

    fn store_model_cooldown(
        &self,
        key: ModelCooldownKey,
        cooldown: Duration,
        fallback: bool,
    ) -> u64 {
        let now_ms = self.now_ms();
        let until_ms = now_ms.saturating_add(clamp_ms(cooldown));
        let mut entries = self.lock_model_cooldowns();
        // An expired cooldown is over, so a late body for it must not reach the new one.
        if entries
            .get(&key)
            .is_some_and(|entry| entry.until_ms() <= now_ms)
        {
            entries.remove(&key);
        }
        if entries.len() >= MAX_MODEL_COOLDOWNS && !entries.contains_key(&key) {
            entries.retain(|_, entry| entry.until_ms() > now_ms);
            if entries.len() >= MAX_MODEL_COOLDOWNS
                && let Some(first) = entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.until_ms())
                    .map(|(key, _)| *key)
            {
                entries.remove(&first);
            }
        }
        let epoch = self
            .rate_limit_epoch
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let entry = entries.entry(key).or_insert(Entry {
            confirmed_until_ms: 0,
            fallback: None,
            started_epoch: epoch,
            epoch,
            published_until_ms: 0,
        });
        entry.epoch = epoch;
        if fallback {
            entry.fallback = Some((epoch, until_ms));
        } else {
            entry.confirmed_until_ms = entry.confirmed_until_ms.max(until_ms);
        }
        self.model_cooldowns
            .latest_until_ms
            .fetch_max(entry.until_ms(), Ordering::AcqRel);
        epoch
    }

    fn lock_model_cooldowns(&self) -> std::sync::MutexGuard<'_, HashMap<ModelCooldownKey, Entry>> {
        self.model_cooldowns
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn emit_model_cooldown(&self, key: ModelCooldownKey) {
        if let Some(sink) = self.sink.load().as_ref() {
            sink.0.on_model_cooldown(key);
        }
    }
}

impl Entry {
    fn until_ms(&self) -> u64 {
        self.confirmed_until_ms
            .max(self.fallback.map_or(0, |(_, until_ms)| until_ms))
    }

    fn take_publishable(&mut self) -> bool {
        let publish =
            self.confirmed_until_ms >= self.published_until_ms.saturating_add(REPUBLISH_STEP_MS);
        if publish {
            self.published_until_ms = self.confirmed_until_ms;
        }
        publish
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cc_lb_clock::TestClock;

    use super::super::{HealthTransitionSink, UpstreamHealthConfig, UpstreamHealthTransition};
    use super::*;

    #[derive(Default)]
    struct Published(Mutex<Vec<ModelCooldownKey>>);

    impl HealthTransitionSink for Published {
        fn on_transition(&self, event: UpstreamHealthTransition) {
            panic!("a model cooldown must not touch upstream health: {event:?}");
        }

        fn on_model_cooldown(&self, key: ModelCooldownKey) {
            self.0.lock().unwrap().push(key);
        }
    }

    fn fixture() -> (Arc<TestClock>, UpstreamAvailability, Arc<Published>) {
        let clock = Arc::new(TestClock::new_at_secs(1_000));
        let availability =
            UpstreamAvailability::new(UpstreamHealthConfig::default(), clock.clone());
        let published = Arc::new(Published::default());
        availability.set_transition_sink(Some(published.clone()));
        (clock, availability, published)
    }

    const X: ModelCooldownKey = ModelCooldownKey(Uuid::from_u128(1));
    const Y: ModelCooldownKey = ModelCooldownKey(Uuid::from_u128(2));
    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn success_clears_only_its_own_model_and_only_after_the_429() {
        let (_, availability, _) = fixture();
        let before = availability.current_rate_limit_epoch();
        availability.record_model_rate_limit(X, MINUTE);
        availability.record_model_rate_limit(Y, MINUTE);
        assert!(availability.is_fast_all_healthy());

        availability.record_model_success(X, before);
        assert_eq!(availability.model_cooldown_remaining_ms(X), 60_000);
        availability.record_model_success(X, availability.current_rate_limit_epoch());
        assert_eq!(availability.model_cooldown_remaining_ms(X), 0);
        assert_eq!(availability.model_cooldown_remaining_ms(Y), 60_000);
        availability.record_model_success(Y, availability.current_rate_limit_epoch());
        assert!(!availability.has_model_cooldowns());
    }

    #[test]
    fn a_stated_delay_replaces_the_guess() {
        for secs in [5, 90] {
            let (clock, availability, _) = fixture();
            let epoch = availability.record_model_fallback(X, MINUTE);
            assert_eq!(availability.model_cooldown_remaining_ms(X), 60_000);
            availability.settle_model_fallback(X, epoch, Some(Duration::from_secs(secs)));
            assert_eq!(availability.model_cooldown_remaining_ms(X), secs * 1_000);
            clock.advance_secs(secs);
            assert!(!availability.has_model_cooldowns());
        }
    }

    #[test]
    fn settling_a_guess_keeps_longer_stated_deadlines() {
        let (_, availability, _) = fixture();
        availability.record_model_rate_limit(X, Duration::from_secs(300));
        let epoch = availability.record_model_fallback(X, MINUTE);
        availability.settle_model_fallback(X, epoch, Some(Duration::from_secs(2)));
        assert_eq!(availability.model_cooldown_remaining_ms(X), 300_000);

        // A peer's notice raises the epoch between the headers and the body.
        let epoch = availability.record_model_fallback(Y, MINUTE);
        availability.apply_peer_model_cooldown(Y, Duration::from_secs(10));
        availability.settle_model_fallback(Y, epoch, Some(Duration::from_secs(2)));
        assert_eq!(availability.model_cooldown_remaining_ms(Y), 10_000);
    }

    #[test]
    fn overlapping_429s_keep_the_longest_stated_delay() {
        for first_body_first in [true, false] {
            let (_, availability, _) = fixture();
            let first = availability.record_model_fallback(X, MINUTE);
            let second = availability.record_model_fallback(X, MINUTE);
            let mut bodies = [(first, 90), (second, 2)];
            if !first_body_first {
                bodies.reverse();
            }
            for (epoch, secs) in bodies {
                availability.settle_model_fallback(X, epoch, Some(Duration::from_secs(secs)));
            }
            assert_eq!(availability.model_cooldown_remaining_ms(X), 90_000);
            assert_eq!(availability.confirmed_model_cooldown_ms(X), 90_000);
        }
    }

    #[test]
    fn a_late_body_cannot_revive_a_cooldown_or_settle_a_newer_guess() {
        let (_, availability, _) = fixture();
        let first = availability.record_model_fallback(X, MINUTE);
        let second = availability.record_model_fallback(X, MINUTE);
        availability.settle_model_fallback(X, first, Some(Duration::from_secs(2)));
        assert_eq!(availability.model_cooldown_remaining_ms(X), 60_000);

        availability.record_model_success(X, second);
        availability.settle_model_fallback(X, second, Some(Duration::from_secs(90)));
        assert!(!availability.has_model_cooldowns());
        // The same holds once another 429 has started a new cooldown.
        availability.record_model_rate_limit(X, Duration::from_secs(5));
        availability.settle_model_fallback(X, second, Some(Duration::from_secs(90)));
        assert_eq!(availability.model_cooldown_remaining_ms(X), 5_000);
    }

    #[test]
    fn a_late_body_cannot_extend_a_cooldown_that_has_expired() {
        for new_429 in [true, false] {
            let (clock, availability, _) = fixture();
            let first = availability.record_model_fallback(X, MINUTE);
            let second = availability.record_model_fallback(X, MINUTE);
            availability.settle_model_fallback(X, second, Some(Duration::from_secs(2)));
            clock.advance_secs(2);
            availability.record_model_success(X, availability.current_rate_limit_epoch());
            if new_429 {
                availability.record_model_rate_limit(X, Duration::from_secs(5));
            }
            availability.settle_model_fallback(X, first, Some(Duration::from_secs(90)));
            let expected = if new_429 { 5_000 } else { 0 };
            assert_eq!(availability.model_cooldown_remaining_ms(X), expected);
        }
    }

    #[test]
    fn peers_hear_only_confirmed_deadlines() {
        let (_, availability, published) = fixture();
        let epoch = availability.record_model_fallback(X, MINUTE);
        assert!(published.0.lock().unwrap().is_empty());
        // A stated delay is shared at once, without the pending guess.
        availability.record_model_rate_limit(X, Duration::from_secs(5));
        assert_eq!(*published.0.lock().unwrap(), [X]);
        assert_eq!(availability.confirmed_model_cooldown_ms(X), 5_000);
        assert_eq!(availability.model_cooldown_remaining_ms(X), 60_000);

        availability.settle_model_fallback(X, epoch, None);
        assert_eq!(*published.0.lock().unwrap(), [X, X]);
        assert_eq!(availability.confirmed_model_cooldown_ms(X), 60_000);
    }

    #[test]
    fn a_burst_publishes_at_most_once_per_second_and_peers_are_not_echoed() {
        let (clock, availability, published) = fixture();
        for _ in 0..100 {
            availability.record_model_rate_limit(X, MINUTE);
        }
        assert_eq!(*published.0.lock().unwrap(), [X]);
        clock.advance_secs(1);
        for _ in 0..100 {
            availability.record_model_rate_limit(X, MINUTE);
        }
        assert_eq!(published.0.lock().unwrap().len(), 2);

        availability.apply_peer_model_cooldown(Y, MINUTE);
        assert_eq!(availability.model_cooldown_remaining_ms(Y), 60_000);
        assert_eq!(published.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn capacity_drops_expired_entries_before_live_ones() {
        let (clock, availability, _) = fixture();
        let key = |i: usize| ModelCooldownKey(Uuid::from_u128(i as u128 + 10));
        availability.record_model_rate_limit(X, Duration::from_secs(5));
        availability.record_model_rate_limit(Y, Duration::from_secs(30));
        for i in 0..MAX_MODEL_COOLDOWNS - 2 {
            availability.record_model_rate_limit(key(i), MINUTE);
        }
        clock.advance_secs(6);
        availability.record_model_rate_limit(key(MAX_MODEL_COOLDOWNS), MINUTE);
        assert_eq!(availability.model_cooldown_remaining_ms(Y), 24_000);
        availability.record_model_rate_limit(key(MAX_MODEL_COOLDOWNS + 1), MINUTE);
        assert_eq!(availability.model_cooldown_remaining_ms(Y), 0);
        assert_eq!(
            availability.lock_model_cooldowns().len(),
            MAX_MODEL_COOLDOWNS
        );
    }
}
