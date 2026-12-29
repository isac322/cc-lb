use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use cc_lb_clock::{ClockHandle, unix_millis};
use cc_lb_config::CircuitBreakerConfig;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use uuid::Uuid;

use crate::circuit_breaker::BreakerRuntimeConfig;
use crate::error_envelope::MAX_RETRY_AFTER_DURATION;

mod model_cooldown;

pub use model_cooldown::ModelCooldownKey;

/// Healthy-regime baseline failure probability for Bernoulli CUSUM (`1%`).
pub const CUSUM_P0: f64 = 0.01;
/// Degraded-regime failure probability for Bernoulli CUSUM (`50%`).
pub const CUSUM_P1: f64 = 0.50;
/// Log-likelihood increment on an overload/connect failure: `ln(p1 / p0) ≈ 3.912023`.
pub const CUSUM_FAILURE_INC: f64 = 3.912_023_005_428_146;
/// Log-likelihood decrement on a real output/completion success: `ln((1 - p0) / (1 - p1)) ≈ 0.683097`.
pub const CUSUM_SUCCESS_DEC: f64 = 0.683_096_844_706_443_8;
const CUSUM_EPSILON: f64 = 1e-9;

const METRIC_CB_STATE: &str = "cc_lb_circuit_breaker_state";
const METRIC_HEALTH_TRANSITIONS: &str = "cc_lb_upstream_health_transitions_total";
const METRIC_ROUTING_PANIC: &str = "cc_lb_routing_health_panic_total";

/// Configuration for [`UpstreamAvailability`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpstreamHealthConfig {
    /// Whether Lane A overload isolation is enabled. Lane B explicit rate-limit
    /// cooldowns remain active independently.
    pub enabled: bool,
    /// Equivalent consecutive overload failures before isolating a healthy upstream (`>= 1`).
    pub failures_to_open: u32,
    /// Base isolation duration (`T0`) before admitting a single recovery probe.
    pub half_open_after: Duration,
    /// Exponential backoff cap expressed as a multiple of `half_open_after` (default `16`).
    pub max_backoff_multiplier: u32,
    /// Shared probe lease TTL across replicas (default `5s`).
    pub probe_lease_ttl: Duration,
}

impl Default for UpstreamHealthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            failures_to_open: 3,
            half_open_after: Duration::from_secs(30),
            max_backoff_multiplier: 16,
            probe_lease_ttl: Duration::from_secs(5),
        }
    }
}

impl From<CircuitBreakerConfig> for UpstreamHealthConfig {
    fn from(config: CircuitBreakerConfig) -> Self {
        Self {
            enabled: true,
            failures_to_open: config.failures_to_open.max(1),
            half_open_after: Duration::from_secs(config.half_open_after_secs.max(1)),
            ..Self::default()
        }
    }
}

impl From<BreakerRuntimeConfig> for UpstreamHealthConfig {
    fn from(config: BreakerRuntimeConfig) -> Self {
        Self {
            enabled: true,
            failures_to_open: config.failures_to_open.max(1),
            half_open_after: config.half_open_after.max(Duration::from_secs(1)),
            ..Self::default()
        }
    }
}

/// Lane A isolation state for an upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LaneAState {
    Healthy = 0,
    Demoted = 1,
    HalfOpen = 2,
}

impl LaneAState {
    pub fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Demoted,
            2 => Self::HalfOpen,
            _ => Self::Healthy,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Demoted => "demoted",
            Self::HalfOpen => "half_open",
        }
    }

    pub fn wire_code(self) -> &'static str {
        match self {
            Self::Healthy => "H",
            Self::Demoted => "D",
            Self::HalfOpen => "C",
        }
    }

    pub fn from_wire_code(code: &str) -> Option<Self> {
        match code {
            "H" => Some(Self::Healthy),
            "D" => Some(Self::Demoted),
            "C" => Some(Self::HalfOpen),
            _ => None,
        }
    }

    /// Exported breaker state. Unlike the enum values, which are stored and
    /// sent to peers, this is the metric's contract: 0 closed, 1 half-open, 2 open.
    fn gauge_value(self) -> f64 {
        match self {
            Self::Healthy => 0.0,
            Self::HalfOpen => 1.0,
            Self::Demoted => 2.0,
        }
    }
}

/// Reason an upstream health state changed or suffered a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum HealthDegradationReason {
    #[default]
    None = 0,
    Overload = 1,
    ConnectFailed = 2,
    BulkheadFull = 3,
    RateLimit = 4,
    WsHandshakeError = 5,
}

impl HealthDegradationReason {
    pub fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Overload,
            2 => Self::ConnectFailed,
            3 => Self::BulkheadFull,
            4 => Self::RateLimit,
            5 => Self::WsHandshakeError,
            _ => Self::None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Overload => "overload",
            Self::ConnectFailed => "connect_failed",
            Self::BulkheadFull => "bulkhead_full",
            Self::RateLimit => "rate_limit",
            Self::WsHandshakeError => "ws_handshake_error",
        }
    }
}

/// Point-in-time classification for one candidate during routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateHealth {
    /// Upstream is available for unrestricted routing.
    Healthy,
    /// Lane A isolation expired and neither a local nor remote probe holds the lease.
    ProbeReady,
    /// Upstream is isolated by Lane A, held by an active probe, or cooling down on Lane B.
    Degraded {
        lane_a: LaneAState,
        remaining_ms: u64,
        failure_streak: u32,
        probe_in_flight: bool,
    },
}

/// Result of partitioning candidates into healthy vs least-degraded panic fallback.
#[derive(Debug, Clone)]
pub struct PartitionOutcome<T> {
    pub selected: Vec<T>,
    pub degraded: Vec<T>,
    pub probe_ready_ids: Vec<Uuid>,
    pub panic_mode: bool,
}

/// Local transition event emitted to the background cluster sync writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamHealthTransition {
    pub upstream_id: Uuid,
    pub local_seq: u64,
    pub lane_a_state: LaneAState,
    pub demoted_remaining_ms: u64,
    pub rate_limited_remaining_ms: u64,
    pub failure_streak: u32,
    pub reason: HealthDegradationReason,
    pub clear_probe_lease: bool,
    pub update_lane_a: bool,
    pub update_rate_limit: bool,
}

/// Authoritative snapshot replicated from Postgres or `pg_notify`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerHealthSnapshot {
    pub upstream_id: Uuid,
    pub version: u64,
    pub lane_a_state: LaneAState,
    pub demoted_remaining_ms: u64,
    pub rate_limited_remaining_ms: u64,
    pub failure_streak: u32,
    pub reason: HealthDegradationReason,
    pub probe_lease_owner: Option<String>,
    pub probe_lease_remaining_ms: u64,
}

/// Non-blocking observer notified when an upstream transitions or needs persistence.
pub trait HealthTransitionSink: Send + Sync {
    fn on_transition(&self, event: UpstreamHealthTransition);

    /// A local 429 started or lengthened a cooldown that covers a single model.
    fn on_model_cooldown(&self, _key: ModelCooldownKey) {}

    /// The view gained upstreams. What peers reported about them earlier was
    /// refused, so their stored state has to be read.
    fn on_upstreams_admitted(&self) {}
}

#[derive(Clone)]
struct SinkBox(Arc<dyn HealthTransitionSink>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotSnapshot {
    pub upstream_id: Uuid,
    pub lane_a: LaneAState,
    pub cusum_milli: u64,
    pub failure_streak: u32,
    pub demoted_remaining_ms: u64,
    pub rate_limited_remaining_ms: u64,
    pub probe_in_flight: bool,
    pub last_applied_peer_version: u64,
    pub local_uncommitted_seq: u64,
}

#[derive(Debug)]
struct SlotDetail {
    lane_a: LaneAState,
    cusum: f64,
    failure_streak: u32,
    last_reason: HealthDegradationReason,
    demoted_until_ms: u64,
    rate_limited_until_ms: u64,
    rate_limited_epoch: u64,
    probe_in_flight: bool,
    probe_generation: u64,
    probe_started_at_ms: u64,
    local_probe_lease_until_ms: u64,
    remote_probe_lease_until_ms: u64,
    last_applied_peer_version: u64,
    local_seq: u64,
    committed_local_seq: u64,
    dirty_lane_a: bool,
    dirty_rate_limit: bool,
    dirty_clear_probe_lease: bool,
    is_suspect: bool,
    is_degraded: bool,
    removed: bool,
}

impl Default for SlotDetail {
    fn default() -> Self {
        Self {
            lane_a: LaneAState::Healthy,
            cusum: 0.0,
            failure_streak: 0,
            last_reason: HealthDegradationReason::None,
            demoted_until_ms: 0,
            rate_limited_until_ms: 0,
            rate_limited_epoch: 0,
            probe_in_flight: false,
            probe_generation: 0,
            probe_started_at_ms: 0,
            local_probe_lease_until_ms: 0,
            remote_probe_lease_until_ms: 0,
            last_applied_peer_version: 0,
            local_seq: 0,
            committed_local_seq: 0,
            dirty_lane_a: false,
            dirty_rate_limit: false,
            dirty_clear_probe_lease: false,
            is_suspect: false,
            is_degraded: false,
            removed: false,
        }
    }
}

struct UpstreamHealthSlot {
    upstream_id: Uuid,
    lane_a_atomic: AtomicU8,
    demoted_until_ms_atomic: AtomicU64,
    rate_limited_until_ms_atomic: AtomicU64,
    probe_in_flight_atomic: AtomicBool,
    local_probe_lease_until_ms_atomic: AtomicU64,
    remote_probe_lease_until_ms_atomic: AtomicU64,
    failure_streak_atomic: AtomicU32,
    detail: Mutex<SlotDetail>,
}

impl UpstreamHealthSlot {
    fn new(upstream_id: Uuid) -> Self {
        Self {
            upstream_id,
            lane_a_atomic: AtomicU8::new(LaneAState::Healthy as u8),
            demoted_until_ms_atomic: AtomicU64::new(0),
            rate_limited_until_ms_atomic: AtomicU64::new(0),
            probe_in_flight_atomic: AtomicBool::new(false),
            local_probe_lease_until_ms_atomic: AtomicU64::new(0),
            remote_probe_lease_until_ms_atomic: AtomicU64::new(0),
            failure_streak_atomic: AtomicU32::new(0),
            detail: Mutex::new(SlotDetail::default()),
        }
    }
}

/// Unified per-upstream health & rate-limit availability coordinator.
///
/// Design invariants:
/// - **Zero happy-path overhead**: `degraded_count` and `suspect_count` let normal routing and
///   normal `record_success` exit after a single `Acquire` atomic load (~1ns) with zero locks,
///   zero slot binary searches, zero clock calls, and zero allocations.
/// - **Lane A (Bernoulli CUSUM + Warm-Start)**: Detects partial and sustained overload/connect/
///   bulkhead failures without waiting for 100% outage, keeps a single-probe Half-Open gate with
///   RAII cleanup, and exponentially backs off with equal jitter (up to `max_backoff_multiplier`).
/// - **Lane B (Explicit rate-limit cooldown)**: Replaces `WsRateLimitCooldownCache` under one
///   `Uuid`-keyed source of truth shared across HTTP, compat, and WebSocket traffic.
type HealthSlotTable = Box<[(Uuid, Arc<UpstreamHealthSlot>)]>;

pub struct UpstreamAvailability {
    config: UpstreamHealthConfig,
    clock: ClockHandle,
    replica_id: String,
    replica_owner_tag: String,
    cluster_probe_lease_active: AtomicBool,
    suspect_count: AtomicUsize,
    degraded_count: AtomicUsize,
    rate_limit_epoch: AtomicU64,
    model_cooldowns: model_cooldown::ModelCooldowns,
    next_transition_seq: AtomicU64,
    slots: ArcSwap<HealthSlotTable>,
    /// Serializes changes to `slots` and holds the upstreams that may have one:
    /// those of the current view, or any before the first view. Taken before a
    /// slot's `detail` lock.
    slots_write: Mutex<Option<HashSet<Uuid>>>,
    rng: Mutex<StdRng>,
    sink: ArcSwap<Option<SinkBox>>,
}

impl std::fmt::Debug for UpstreamAvailability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpstreamAvailability")
            .field("config", &self.config)
            .field("replica_id", &self.replica_id)
            .field("suspect_count", &self.suspect_count.load(Ordering::Relaxed))
            .field(
                "degraded_count",
                &self.degraded_count.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

/// RAII lease guard held by a single Half-Open probe attempt.
///
/// If dropped without calling [`Self::record_success`] or [`Self::record_overload`] (for instance
/// when a client cancels mid-flight), [`Drop`] releases the in-flight probe slot back to
/// `Demoted` with its existing cooldown deadline so another probe can run immediately without
/// escalating failure streak.
pub struct ProbeGuard {
    availability: Arc<UpstreamAvailability>,
    slot: Arc<UpstreamHealthSlot>,
    generation: u64,
    rate_limit_epoch: u64,
    completed: bool,
}

impl ProbeGuard {
    pub fn upstream_id(&self) -> Uuid {
        self.slot.upstream_id
    }

    pub fn record_success(mut self) {
        self.completed = true;
        self.availability
            .finish_probe_success(&self.slot, self.generation, self.rate_limit_epoch);
    }

    pub fn record_overload(
        mut self,
        retry_after: Option<Duration>,
        reason: HealthDegradationReason,
    ) {
        self.completed = true;
        self.availability
            .finish_probe_overload(&self.slot, self.generation, retry_after, reason);
    }
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.availability.abort_probe(&self.slot, self.generation);
        }
    }
}

impl UpstreamAvailability {
    pub fn new(config: UpstreamHealthConfig, clock: ClockHandle) -> Self {
        Self {
            config: sanitize_config(config),
            clock,
            replica_id: "local".to_owned(),
            replica_owner_tag: cc_lb_storage_api::probe_lease_owner_tag("local"),
            cluster_probe_lease_active: AtomicBool::new(false),
            suspect_count: AtomicUsize::new(0),
            degraded_count: AtomicUsize::new(0),
            rate_limit_epoch: AtomicU64::new(0),
            model_cooldowns: model_cooldown::ModelCooldowns::default(),
            next_transition_seq: AtomicU64::new(0),
            slots: ArcSwap::from_pointee(Box::new([])),
            slots_write: Mutex::new(None),
            rng: Mutex::new(rand::make_rng()),
            sink: ArcSwap::from_pointee(None),
        }
    }

    pub fn with_replica_id(mut self, replica_id: impl Into<String>) -> Self {
        let id = replica_id.into();
        self.replica_owner_tag = cc_lb_storage_api::probe_lease_owner_tag(&id);
        self.replica_id = id;
        self
    }

    pub fn set_cluster_probe_lease_active(&self, active: bool) {
        self.cluster_probe_lease_active
            .store(active, Ordering::Release);
    }

    pub fn with_rng_seed(mut self, seed: u64) -> Self {
        self.rng = Mutex::new(StdRng::seed_from_u64(seed));
        self
    }

    pub fn set_transition_sink(&self, sink: Option<Arc<dyn HealthTransitionSink>>) {
        self.sink.store(Arc::new(sink.map(SinkBox)));
    }

    pub fn config(&self) -> UpstreamHealthConfig {
        self.config
    }

    pub fn clock(&self) -> &ClockHandle {
        &self.clock
    }

    /// Monotonic token bumped whenever any upstream receives a newer Lane B rate-limit cooldown.
    /// Callers capture this before dispatching a request so an already-in-flight success cannot
    /// erase a 429 recorded concurrently after the healthy request started.
    pub fn current_rate_limit_epoch(&self) -> u64 {
        self.rate_limit_epoch.load(Ordering::Acquire)
    }

    #[expect(clippy::too_many_arguments)]
    fn build_transition_locked(
        &self,
        upstream_id: Uuid,
        detail: &mut SlotDetail,
        now_ms: u64,
        reason: HealthDegradationReason,
        update_lane_a: bool,
        update_rate_limit: bool,
        clear_probe_lease: bool,
    ) -> UpstreamHealthTransition {
        detail.dirty_lane_a |= update_lane_a;
        detail.dirty_rate_limit |= update_rate_limit;
        detail.dirty_clear_probe_lease |= clear_probe_lease;
        detail.local_seq = self
            .next_transition_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let transition_reason = if update_lane_a || !detail.dirty_lane_a {
            reason
        } else {
            detail.last_reason
        };
        UpstreamHealthTransition {
            upstream_id,
            local_seq: detail.local_seq,
            lane_a_state: detail.lane_a,
            demoted_remaining_ms: match detail.lane_a {
                LaneAState::Healthy => 0,
                LaneAState::Demoted | LaneAState::HalfOpen => {
                    detail.demoted_until_ms.saturating_sub(now_ms)
                }
            },
            rate_limited_remaining_ms: detail.rate_limited_until_ms.saturating_sub(now_ms),
            failure_streak: detail.failure_streak,
            reason: transition_reason,
            clear_probe_lease: detail.dirty_clear_probe_lease,
            update_lane_a: detail.dirty_lane_a,
            update_rate_limit: detail.dirty_rate_limit,
        }
    }

    pub fn replica_id(&self) -> &str {
        &self.replica_id
    }

    /// Returns `true` when zero upstreams are currently isolated, half-open, or rate-limited.
    /// Executes a single `Acquire` atomic load (~1ns).
    #[inline]
    pub fn is_fast_all_healthy(&self) -> bool {
        self.degraded_count.load(Ordering::Acquire) == 0
    }

    #[inline]
    pub fn suspect_count(&self) -> usize {
        self.suspect_count.load(Ordering::Acquire)
    }

    #[inline]
    pub fn degraded_count(&self) -> usize {
        self.degraded_count.load(Ordering::Acquire)
    }

    #[inline]
    fn now_ms(&self) -> u64 {
        u64::try_from(unix_millis(self.clock.now())).unwrap_or(u64::MAX)
    }

    fn threshold(&self) -> f64 {
        (self.config.failures_to_open.max(1) as f64) * CUSUM_FAILURE_INC - CUSUM_EPSILON
    }

    fn warm_start_cusum(&self) -> f64 {
        if self.config.failures_to_open > 1 {
            CUSUM_FAILURE_INC
        } else {
            0.0
        }
    }

    fn lookup_slot(&self, upstream_id: Uuid) -> Option<Arc<UpstreamHealthSlot>> {
        let table = self.slots.load();
        table
            .binary_search_by_key(&upstream_id, |(id, _)| *id)
            .ok()
            .map(|idx| Arc::clone(&table[idx].1))
    }

    /// Returns `None` for an upstream that is not in the current view. A deleted
    /// upstream has no health state, whatever a late failure, a peer notice, or a
    /// stored row says about it.
    fn get_or_create_slot(&self, upstream_id: Uuid) -> Option<Arc<UpstreamHealthSlot>> {
        if let Some(existing) = self.lookup_slot(upstream_id) {
            return Some(existing);
        }
        let live_ids = self.slots_write.lock().unwrap_or_else(|e| e.into_inner());
        if live_ids
            .as_ref()
            .is_some_and(|live_ids| !live_ids.contains(&upstream_id))
        {
            return None;
        }
        let current = self.slots.load();
        if let Ok(idx) = current.binary_search_by_key(&upstream_id, |(id, _)| *id) {
            return Some(Arc::clone(&current[idx].1));
        }
        let slot = Arc::new(UpstreamHealthSlot::new(upstream_id));
        let mut next: Vec<(Uuid, Arc<UpstreamHealthSlot>)> = Vec::with_capacity(current.len() + 1);
        next.extend(current.iter().map(|(id, s)| (*id, Arc::clone(s))));
        next.push((upstream_id, Arc::clone(&slot)));
        next.sort_unstable_by_key(|(id, _)| *id);
        self.slots.store(Arc::new(next.into_boxed_slice()));
        Some(slot)
    }

    /// Lock-free classification of one upstream across both Lane A and Lane B using atomic shadows.
    pub fn classify_candidate(&self, upstream_id: Uuid, now_ms: u64) -> CandidateHealth {
        if self.degraded_count.load(Ordering::Acquire) == 0 {
            return CandidateHealth::Healthy;
        }
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return CandidateHealth::Healthy;
        };
        classify_slot_atomic(
            &slot,
            now_ms,
            self.config.half_open_after.as_millis() as u64,
            self.cluster_probe_lease_active.load(Ordering::Acquire),
        )
    }

    /// Lock-free classification of one upstream's Lane A availability (ignoring Lane B rate-limit
    /// cooldowns). Used by WebSocket dispatch gates once routing has already selected candidates.
    pub fn classify_lane_a(&self, upstream_id: Uuid, now_ms: u64) -> CandidateHealth {
        if self.degraded_count.load(Ordering::Acquire) == 0 {
            return CandidateHealth::Healthy;
        }
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return CandidateHealth::Healthy;
        };
        classify_lane_a_atomic(
            &slot,
            now_ms,
            self.config.half_open_after.as_millis() as u64,
            self.cluster_probe_lease_active.load(Ordering::Acquire),
        )
    }

    /// Partition `candidates` in order into available (`Healthy` / `ProbeReady`) vs `Degraded`.
    /// When all candidates are degraded, enters Panic Mode and promotes the least-degraded
    /// candidates (shortest remaining isolation/cooldown, lowest streak, not probe-busy).
    pub fn partition_candidates<T, F>(&self, candidates: Vec<T>, id_of: F) -> PartitionOutcome<T>
    where
        F: Fn(&T) -> Uuid,
    {
        self.partition_candidates_with_probe_policy(candidates, id_of, true)
    }

    /// Partition `candidates` with explicit control over whether `ProbeReady` upstreams may be
    /// placed into `selected` to claim a recovery probe. Non-recovery traffic (e.g. `GET /v1/models`
    /// or `generate: false` prewarm) passes `allow_probe_ready = false` so it routes around
    /// `ProbeReady` upstreams while healthy peers exist and only falls back to them in Panic Mode.
    pub fn partition_candidates_with_probe_policy<T, F>(
        &self,
        candidates: Vec<T>,
        id_of: F,
        allow_probe_ready: bool,
    ) -> PartitionOutcome<T>
    where
        F: Fn(&T) -> Uuid,
    {
        if candidates.is_empty() || self.is_fast_all_healthy() {
            return PartitionOutcome {
                selected: candidates,
                degraded: Vec::new(),
                probe_ready_ids: Vec::new(),
                panic_mode: false,
            };
        }
        self.partition_candidates_with_cooldowns(candidates, id_of, allow_probe_ready, |_| 0)
    }

    /// Like [`Self::partition_candidates_with_probe_policy`], and also treats a candidate
    /// as rate-limited while `cooldown_ms` reports time left for the requested model.
    pub fn partition_candidates_with_cooldowns<T, F, C>(
        &self,
        candidates: Vec<T>,
        id_of: F,
        allow_probe_ready: bool,
        cooldown_ms: C,
    ) -> PartitionOutcome<T>
    where
        F: Fn(&T) -> Uuid,
        C: Fn(&T) -> u64,
    {
        let now_ms = self.now_ms();
        let cluster_lease_active = self.cluster_probe_lease_active.load(Ordering::Acquire);
        let table = self.slots.load();
        let mut selected = Vec::with_capacity(candidates.len());
        let mut degraded = Vec::new();
        let mut degraded_scores: Vec<(usize, bool, u64, u32)> = Vec::new();
        let mut probe_ready_ids = Vec::new();

        for item in candidates {
            let upstream_id = id_of(&item);
            let health = match table.binary_search_by_key(&upstream_id, |(id, _)| *id) {
                Ok(idx) => classify_slot_atomic(
                    &table[idx].1,
                    now_ms,
                    self.config.half_open_after.as_millis() as u64,
                    cluster_lease_active,
                ),
                Err(_) => CandidateHealth::Healthy,
            };
            let health = match (health, cooldown_ms(&item)) {
                (health, 0) => health,
                (
                    CandidateHealth::Degraded {
                        lane_a,
                        remaining_ms,
                        failure_streak,
                        probe_in_flight,
                    },
                    cooldown_ms,
                ) => CandidateHealth::Degraded {
                    lane_a,
                    remaining_ms: remaining_ms.max(cooldown_ms),
                    failure_streak,
                    probe_in_flight,
                },
                (_, remaining_ms) => CandidateHealth::Degraded {
                    lane_a: LaneAState::Healthy,
                    remaining_ms,
                    failure_streak: 0,
                    probe_in_flight: false,
                },
            };
            match health {
                CandidateHealth::Healthy => selected.push(item),
                CandidateHealth::ProbeReady if allow_probe_ready => {
                    probe_ready_ids.push(upstream_id);
                    selected.push(item);
                }
                CandidateHealth::ProbeReady => {
                    let degraded_idx = degraded.len();
                    degraded.push(item);
                    degraded_scores.push((degraded_idx, false, 0, 0));
                }
                CandidateHealth::Degraded {
                    remaining_ms,
                    failure_streak,
                    probe_in_flight,
                    ..
                } => {
                    let degraded_idx = degraded.len();
                    degraded.push(item);
                    degraded_scores.push((
                        degraded_idx,
                        probe_in_flight,
                        remaining_ms,
                        failure_streak,
                    ));
                }
            }
        }

        if selected.is_empty() && !degraded.is_empty() {
            metrics::counter!(METRIC_ROUTING_PANIC).increment(1);
            degraded_scores
                .sort_unstable_by_key(|&(_, busy, rem_ms, streak)| (busy, rem_ms, streak));
            let mut opts: Vec<Option<T>> = degraded.into_iter().map(Some).collect();
            let mut panic_selected = Vec::with_capacity(degraded_scores.len());
            for (idx, _, _, _) in degraded_scores {
                if let Some(item) = opts[idx].take() {
                    panic_selected.push(item);
                }
            }
            return PartitionOutcome {
                selected: panic_selected,
                degraded: Vec::new(),
                probe_ready_ids,
                panic_mode: true,
            };
        }

        PartitionOutcome {
            selected,
            degraded,
            probe_ready_ids,
            panic_mode: false,
        }
    }

    /// Attempt to claim the single local Half-Open probe slot for an expired Demoted upstream.
    /// Returns `Some(ProbeGuard)` exclusively to the winning caller; concurrent callers see
    /// `HalfOpen` with `probe_in_flight == true` and skip straight to another candidate.
    pub fn try_begin_probe(self: &Arc<Self>, upstream_id: Uuid) -> Option<ProbeGuard> {
        if !self.config.enabled || self.degraded_count.load(Ordering::Acquire) == 0 {
            return None;
        }
        let slot = self.lookup_slot(upstream_id)?;
        let now_ms = self.now_ms();
        let rate_limit_epoch = self.rate_limit_epoch.load(Ordering::Acquire);
        let cluster_lease_active = self.cluster_probe_lease_active.load(Ordering::Acquire);
        let (generation, metric_change) = {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return None;
            }
            if detail.remote_probe_lease_until_ms > now_ms {
                return None;
            }
            if cluster_lease_active && detail.local_probe_lease_until_ms <= now_ms {
                return None;
            }
            let stale_probe = detail.probe_in_flight
                && now_ms.saturating_sub(detail.probe_started_at_ms)
                    >= self.probe_stuck_recovery_ms();
            if detail.probe_in_flight && !stale_probe {
                return None;
            }
            if detail.lane_a != LaneAState::Demoted
                && !(detail.lane_a == LaneAState::HalfOpen && stale_probe)
            {
                return None;
            }
            if detail.lane_a == LaneAState::Demoted && now_ms < detail.demoted_until_ms {
                return None;
            }

            let prev = detail.lane_a;
            detail.lane_a = LaneAState::HalfOpen;
            detail.probe_in_flight = true;
            detail.probe_generation = detail.probe_generation.wrapping_add(1);
            detail.probe_started_at_ms = now_ms;
            let generation = detail.probe_generation;
            self.sync_slot_locked(&slot, &mut detail, now_ms);
            // Keep HalfOpen strictly replica-local; Postgres & peers coordinate probes via
            // `(probe_lease_owner, probe_lease_until)` on the Demoted row.
            let gauge = (prev != LaneAState::HalfOpen).then_some((
                prev,
                LaneAState::HalfOpen,
                detail.last_reason,
            ));
            (generation, gauge)
        };

        if let Some((from, to, reason)) = metric_change {
            record_transition_metrics(upstream_id, from, to, reason);
        }

        Some(ProbeGuard {
            availability: Arc::clone(self),
            slot,
            generation,
            rate_limit_epoch,
            completed: false,
        })
    }

    fn probe_stuck_recovery_ms(&self) -> u64 {
        (self.config.probe_lease_ttl.as_millis() as u64)
            .max(5_000)
            .saturating_mul(6)
    }

    fn finish_probe_success(
        &self,
        slot: &UpstreamHealthSlot,
        generation: u64,
        observed_rl_epoch: u64,
    ) {
        let now_ms = self.now_ms();
        let (transition_event, metric_change) = {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return;
            }
            if detail.lane_a != LaneAState::HalfOpen || detail.probe_generation != generation {
                return;
            }
            let prev = detail.lane_a;
            let prev_reason = detail.last_reason;
            let was_rate_limited = detail.rate_limited_until_ms > 0;
            let cleared_rate_limit = was_rate_limited
                && (now_ms >= detail.rate_limited_until_ms
                    || observed_rl_epoch >= detail.rate_limited_epoch);
            detail.probe_in_flight = false;
            detail.lane_a = LaneAState::Healthy;
            detail.demoted_until_ms = 0;
            if cleared_rate_limit {
                detail.rate_limited_until_ms = 0;
            }
            detail.local_probe_lease_until_ms = 0;
            detail.remote_probe_lease_until_ms = 0;
            detail.cusum = self.warm_start_cusum();
            if detail.cusum == 0.0 {
                detail.failure_streak = 0;
                detail.last_reason = HealthDegradationReason::None;
            }
            let event = self.build_transition_locked(
                slot.upstream_id,
                &mut detail,
                now_ms,
                HealthDegradationReason::None,
                true,
                cleared_rate_limit,
                true,
            );
            self.sync_slot_locked(slot, &mut detail, now_ms);
            (Some(event), Some((prev, LaneAState::Healthy, prev_reason)))
        };

        if let Some((from, to, reason)) = metric_change {
            record_transition_metrics(slot.upstream_id, from, to, reason);
        }
        if let Some(event) = transition_event {
            self.emit_transition(event);
        }
    }

    fn finish_probe_overload(
        &self,
        slot: &UpstreamHealthSlot,
        generation: u64,
        retry_after: Option<Duration>,
        reason: HealthDegradationReason,
    ) {
        let now_ms = self.now_ms();
        let (transition_event, metric_change) = {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return;
            }
            if detail.lane_a != LaneAState::HalfOpen || detail.probe_generation != generation {
                return;
            }
            let prev = detail.lane_a;
            detail.probe_in_flight = false;
            detail.lane_a = LaneAState::Demoted;
            detail.cusum = self.threshold();
            detail.failure_streak = detail.failure_streak.saturating_add(1).min(32);
            detail.last_reason = reason;
            detail.local_probe_lease_until_ms = 0;
            detail.remote_probe_lease_until_ms = 0;
            let cooldown_ms = self.compute_cooldown_ms(detail.failure_streak, retry_after);
            detail.demoted_until_ms = now_ms.saturating_add(cooldown_ms);
            let event = self.build_transition_locked(
                slot.upstream_id,
                &mut detail,
                now_ms,
                reason,
                true,
                false,
                true,
            );
            self.sync_slot_locked(slot, &mut detail, now_ms);
            (Some(event), Some((prev, LaneAState::Demoted, reason)))
        };

        if let Some((from, to, reason)) = metric_change {
            record_transition_metrics(slot.upstream_id, from, to, reason);
        }
        if let Some(event) = transition_event {
            self.emit_transition(event);
        }
    }

    fn abort_probe(&self, slot: &UpstreamHealthSlot, generation: u64) {
        let now_ms = self.now_ms();
        let mut transition_event: Option<UpstreamHealthTransition> = None;
        let mut metric_change: Option<(LaneAState, LaneAState, HealthDegradationReason)> = None;

        {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return;
            }
            if !detail.probe_in_flight || detail.probe_generation != generation {
                return;
            }
            detail.probe_in_flight = false;
            let had_local_lease = detail.local_probe_lease_until_ms > now_ms;
            detail.local_probe_lease_until_ms = 0;
            if detail.lane_a == LaneAState::HalfOpen {
                detail.lane_a = LaneAState::Demoted;
                metric_change = Some((
                    LaneAState::HalfOpen,
                    LaneAState::Demoted,
                    detail.last_reason,
                ));
                if had_local_lease {
                    let reason = detail.last_reason;
                    transition_event = Some(self.build_transition_locked(
                        slot.upstream_id,
                        &mut detail,
                        now_ms,
                        reason,
                        true,
                        false,
                        true,
                    ));
                }
            }
            self.sync_slot_locked(slot, &mut detail, now_ms);
        }

        if let Some((from, to, reason)) = metric_change {
            record_transition_metrics(slot.upstream_id, from, to, reason);
        }
        if let Some(event) = transition_event {
            self.emit_transition(event);
        }
    }

    /// Record an overload / pre-send connect / bulkhead-full / WS-handshake 5xx failure on Lane A.
    pub fn record_overload(
        &self,
        upstream_id: Uuid,
        retry_after: Option<Duration>,
        reason: HealthDegradationReason,
    ) {
        if !self.config.enabled {
            return;
        }
        let Some(slot) = self.get_or_create_slot(upstream_id) else {
            return;
        };
        let now_ms = self.now_ms();
        let threshold = self.threshold();
        let mut transition_event: Option<UpstreamHealthTransition> = None;
        let mut metric_change: Option<(LaneAState, LaneAState, HealthDegradationReason)> = None;

        {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return;
            }
            let prev = detail.lane_a;
            match detail.lane_a {
                LaneAState::Healthy => {
                    detail.cusum += CUSUM_FAILURE_INC;
                    detail.last_reason = reason;
                    if detail.cusum >= threshold {
                        detail.cusum = threshold;
                        detail.lane_a = LaneAState::Demoted;
                        detail.failure_streak = detail.failure_streak.saturating_add(1).min(32);
                        let cooldown_ms =
                            self.compute_cooldown_ms(detail.failure_streak, retry_after);
                        detail.demoted_until_ms = now_ms.saturating_add(cooldown_ms);
                        metric_change = Some((prev, LaneAState::Demoted, reason));
                        transition_event = Some(self.build_transition_locked(
                            upstream_id,
                            &mut detail,
                            now_ms,
                            reason,
                            true,
                            false,
                            false,
                        ));
                    }
                }
                LaneAState::HalfOpen => {
                    // Only transition HalfOpen -> Demoted if no active probe guard owns it,
                    // or this caller explicitly reports failure on the HalfOpen slot.
                    detail.probe_in_flight = false;
                    detail.lane_a = LaneAState::Demoted;
                    detail.cusum = threshold;
                    detail.failure_streak = detail.failure_streak.saturating_add(1).min(32);
                    detail.last_reason = reason;
                    detail.local_probe_lease_until_ms = 0;
                    detail.remote_probe_lease_until_ms = 0;
                    let cooldown_ms = self.compute_cooldown_ms(detail.failure_streak, retry_after);
                    detail.demoted_until_ms = now_ms.saturating_add(cooldown_ms);
                    metric_change = Some((prev, LaneAState::Demoted, reason));
                    transition_event = Some(self.build_transition_locked(
                        upstream_id,
                        &mut detail,
                        now_ms,
                        reason,
                        true,
                        false,
                        true,
                    ));
                }
                LaneAState::Demoted => {
                    detail.cusum = threshold;
                    detail.last_reason = reason;
                    if now_ms >= detail.demoted_until_ms {
                        // Already expired cooldown hit by concurrent wave before probe claim.
                        detail.failure_streak = detail.failure_streak.saturating_add(1).min(32);
                        let cooldown_ms =
                            self.compute_cooldown_ms(detail.failure_streak, retry_after);
                        detail.demoted_until_ms = now_ms.saturating_add(cooldown_ms);
                        transition_event = Some(self.build_transition_locked(
                            upstream_id,
                            &mut detail,
                            now_ms,
                            reason,
                            true,
                            false,
                            false,
                        ));
                    } else if let Some(ra) = retry_after {
                        // Active Demoted window: honor larger explicit Retry-After without
                        // inflating failure_streak across a concurrent in-flight burst.
                        let capped_ms =
                            (ra.min(MAX_RETRY_AFTER_DURATION).as_millis() as u64).max(1_000);
                        let ra_deadline = now_ms.saturating_add(capped_ms);
                        if ra_deadline > detail.demoted_until_ms {
                            detail.demoted_until_ms = ra_deadline;
                            transition_event = Some(self.build_transition_locked(
                                upstream_id,
                                &mut detail,
                                now_ms,
                                reason,
                                true,
                                false,
                                false,
                            ));
                        }
                    }
                }
            }
            self.sync_slot_locked(&slot, &mut detail, now_ms);
        }

        if let Some((from, to, r)) = metric_change {
            record_transition_metrics(upstream_id, from, to, r);
        }
        if let Some(event) = transition_event {
            self.emit_transition(event);
        }
    }

    /// Record real output or successful completion for an upstream.
    ///
    /// Executes a single `Acquire` atomic load (~1ns) when no upstream has elevated CUSUM or
    /// degradation. Never call this merely on HTTP 200 response headers or WS `response.created`.
    pub fn record_success(&self, upstream_id: Uuid) {
        self.record_success_inner(upstream_id, None);
    }

    /// Record real output or successful completion while carrying the `rate_limit_epoch` captured
    /// before dispatching the attempt, preventing an already-in-flight success from wiping a
    /// newer concurrent Lane B 429 cooldown.
    pub fn record_success_with_rate_limit_epoch(
        &self,
        upstream_id: Uuid,
        observed_rate_limit_epoch: u64,
    ) {
        self.record_success_inner(upstream_id, Some(observed_rate_limit_epoch));
    }

    fn record_success_inner(&self, upstream_id: Uuid, observed_rl_epoch: Option<u64>) {
        if self.suspect_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return;
        };
        let now_ms = self.now_ms();
        let mut transition_event: Option<UpstreamHealthTransition> = None;
        let mut metric_change: Option<(LaneAState, LaneAState, HealthDegradationReason)> = None;

        {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return;
            }
            let was_rate_limited = detail.rate_limited_until_ms > 0;
            let cleared_rate_limit = was_rate_limited
                && (now_ms >= detail.rate_limited_until_ms
                    || observed_rl_epoch.is_some_and(|epoch| epoch >= detail.rate_limited_epoch));
            if cleared_rate_limit {
                detail.rate_limited_until_ms = 0;
            }

            match detail.lane_a {
                LaneAState::Healthy => {
                    let had_streak = detail.failure_streak > 0;
                    if detail.cusum > 0.0 {
                        detail.cusum = (detail.cusum - CUSUM_SUCCESS_DEC).max(0.0);
                        if detail.cusum == 0.0 {
                            detail.failure_streak = 0;
                            detail.last_reason = HealthDegradationReason::None;
                        }
                    }
                    let streak_cleared =
                        had_streak && detail.cusum == 0.0 && detail.failure_streak == 0;
                    if cleared_rate_limit || streak_cleared {
                        transition_event = Some(self.build_transition_locked(
                            upstream_id,
                            &mut detail,
                            now_ms,
                            HealthDegradationReason::None,
                            streak_cleared,
                            cleared_rate_limit,
                            false,
                        ));
                    }
                }
                LaneAState::HalfOpen => {
                    let prev_reason = detail.last_reason;
                    detail.probe_in_flight = false;
                    detail.lane_a = LaneAState::Healthy;
                    detail.demoted_until_ms = 0;
                    detail.local_probe_lease_until_ms = 0;
                    detail.remote_probe_lease_until_ms = 0;
                    detail.cusum = self.warm_start_cusum();
                    if detail.cusum == 0.0 {
                        detail.failure_streak = 0;
                        detail.last_reason = HealthDegradationReason::None;
                    }
                    metric_change = Some((LaneAState::HalfOpen, LaneAState::Healthy, prev_reason));
                    transition_event = Some(self.build_transition_locked(
                        upstream_id,
                        &mut detail,
                        now_ms,
                        HealthDegradationReason::None,
                        true,
                        cleared_rate_limit,
                        true,
                    ));
                }
                LaneAState::Demoted => {
                    if now_ms >= detail.demoted_until_ms {
                        // Cooldown already expired: an unguarded recovery succeeded.
                        let prev_reason = detail.last_reason;
                        detail.lane_a = LaneAState::Healthy;
                        detail.demoted_until_ms = 0;
                        detail.local_probe_lease_until_ms = 0;
                        detail.remote_probe_lease_until_ms = 0;
                        detail.cusum = self.warm_start_cusum();
                        if detail.cusum == 0.0 {
                            detail.failure_streak = 0;
                            detail.last_reason = HealthDegradationReason::None;
                        }
                        metric_change =
                            Some((LaneAState::Demoted, LaneAState::Healthy, prev_reason));
                        transition_event = Some(self.build_transition_locked(
                            upstream_id,
                            &mut detail,
                            now_ms,
                            HealthDegradationReason::None,
                            true,
                            cleared_rate_limit,
                            true,
                        ));
                    } else if cleared_rate_limit {
                        let reason = detail.last_reason;
                        transition_event = Some(self.build_transition_locked(
                            upstream_id,
                            &mut detail,
                            now_ms,
                            reason,
                            false,
                            true,
                            false,
                        ));
                    }
                    // Note: while `now_ms < demoted_until_ms`, a lucky in-flight request from a
                    // partial failure wave does NOT prematurely end the active isolation window.
                }
            }
            self.sync_slot_locked(&slot, &mut detail, now_ms);
        }

        if let Some((from, to, reason)) = metric_change {
            record_transition_metrics(upstream_id, from, to, reason);
        }
        if let Some(event) = transition_event {
            self.emit_transition(event);
        }
    }

    /// Record explicit Lane B rate-limit cooldown for an upstream.
    pub fn record_rate_limit(&self, upstream_id: Uuid, cooldown: Duration) {
        let now_ms = self.now_ms();
        let capped_ms = (cooldown.min(MAX_RETRY_AFTER_DURATION).as_millis() as u64).max(1_000);
        let until_ms = now_ms.saturating_add(capped_ms);
        let Some(slot) = self.get_or_create_slot(upstream_id) else {
            return;
        };
        let mut transition_event: Option<UpstreamHealthTransition> = None;

        {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return;
            }
            detail.rate_limited_epoch = self
                .rate_limit_epoch
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
            if until_ms > detail.rate_limited_until_ms {
                detail.rate_limited_until_ms = until_ms;
                if detail.last_reason == HealthDegradationReason::None {
                    detail.last_reason = HealthDegradationReason::RateLimit;
                }
                transition_event = Some(self.build_transition_locked(
                    upstream_id,
                    &mut detail,
                    now_ms,
                    HealthDegradationReason::RateLimit,
                    false,
                    true,
                    false,
                ));
            }
            self.sync_slot_locked(&slot, &mut detail, now_ms);
        }

        if let Some(event) = transition_event {
            self.emit_transition(event);
        }
    }

    /// Explicitly clear Lane B rate-limit cooldown for an upstream (without affecting Lane A).
    pub fn clear_rate_limit(&self, upstream_id: Uuid) {
        if self.suspect_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return;
        };
        let now_ms = self.now_ms();
        let event = {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed || detail.rate_limited_until_ms == 0 {
                return;
            }
            detail.rate_limited_until_ms = 0;
            let reason = detail.last_reason;
            let event = self.build_transition_locked(
                upstream_id,
                &mut detail,
                now_ms,
                reason,
                false,
                true,
                false,
            );
            self.sync_slot_locked(&slot, &mut detail, now_ms);
            event
        };

        self.emit_transition(event);
    }

    /// Check whether an upstream currently has an active Lane B rate-limit cooldown.
    pub fn is_rate_limited(&self, upstream_id: Uuid) -> bool {
        self.is_rate_limited_at_ms(upstream_id, self.now_ms())
    }

    /// Check whether an upstream has an active Lane B rate-limit cooldown at an explicit UNIX
    /// second timestamp.
    pub fn is_rate_limited_at_secs(&self, upstream_id: Uuid, now_unix_secs: u64) -> bool {
        self.is_rate_limited_at_ms(upstream_id, now_unix_secs.saturating_mul(1_000))
    }

    #[inline]
    fn is_rate_limited_at_ms(&self, upstream_id: Uuid, now_ms: u64) -> bool {
        if self.degraded_count.load(Ordering::Acquire) == 0 {
            return false;
        }
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return false;
        };
        let until_ms = slot.rate_limited_until_ms_atomic.load(Ordering::Acquire);
        until_ms > 0 && now_ms < until_ms
    }

    /// Check whether any upstream currently has an active Lane B rate-limit cooldown.
    pub fn has_any_rate_limited(&self) -> bool {
        if self.degraded_count.load(Ordering::Acquire) == 0 {
            return false;
        }
        let now_ms = self.now_ms();
        let table = self.slots.load();
        table.iter().any(|(_, slot)| {
            let until_ms = slot.rate_limited_until_ms_atomic.load(Ordering::Acquire);
            until_ms > 0 && now_ms < until_ms
        })
    }

    /// Returns `true` when the upstream is strictly `Healthy` across both Lane A and Lane B
    /// (excluding `ProbeReady` as well as `Demoted` and rate-limited states).
    #[inline]
    pub fn is_candidate_healthy(&self, upstream_id: Uuid, now_ms: u64) -> bool {
        matches!(
            self.classify_candidate(upstream_id, now_ms),
            CandidateHealth::Healthy
        )
    }

    /// Returns `true` when any upstream is degraded on Lane A or cooling down on Lane B.
    #[inline]
    pub fn is_candidate_degraded(&self, upstream_id: Uuid, now_ms: u64) -> bool {
        matches!(
            self.classify_candidate(upstream_id, now_ms),
            CandidateHealth::Degraded { .. }
        )
    }

    /// Mark a local sequence number as persisted and return `true` when no newer uncommitted
    /// local mutation remains pending on this slot.
    pub fn mark_local_seq_committed(&self, upstream_id: Uuid, local_seq: u64) -> bool {
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return true;
        };
        let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
        if detail.removed {
            return true;
        }
        if local_seq > detail.committed_local_seq {
            detail.committed_local_seq = local_seq;
        }
        let all_committed = detail.local_seq <= detail.committed_local_seq;
        if all_committed {
            detail.dirty_lane_a = false;
            detail.dirty_rate_limit = false;
            detail.dirty_clear_probe_lease = false;
        }
        all_committed
    }

    /// Record the peer database version produced by an own-write commit without applying stale
    /// snapshot state over newer uncommitted local mutations.
    pub fn record_committed_peer_version(&self, upstream_id: Uuid, version: u64) {
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return;
        };
        let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
        if !detail.removed && version > detail.last_applied_peer_version {
            detail.last_applied_peer_version = version;
        }
    }

    /// Apply an authoritative peer or storage snapshot anchored to this replica's local clock
    /// via `remaining_ms` (completely immune to cross-replica wall-clock skew).
    pub fn apply_peer_snapshot(&self, snapshot: PeerHealthSnapshot) {
        let now_ms = self.now_ms();
        let Some(slot) = self.get_or_create_slot(snapshot.upstream_id) else {
            return;
        };
        let threshold = self.threshold();
        let mut metric_change: Option<(LaneAState, LaneAState, HealthDegradationReason)> = None;
        let incoming_lane_a = match snapshot.lane_a_state {
            LaneAState::HalfOpen => LaneAState::Demoted,
            other => other,
        };

        {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed {
                return;
            }
            let peer_demoted_until = if snapshot.demoted_remaining_ms > 0 {
                now_ms.saturating_add(snapshot.demoted_remaining_ms)
            } else {
                0
            };
            let peer_rl_until = if snapshot.rate_limited_remaining_ms > 0 {
                now_ms.saturating_add(snapshot.rate_limited_remaining_ms)
            } else {
                0
            };
            let remote_lease_until = match snapshot.probe_lease_owner.as_deref() {
                Some(owner)
                    if owner != self.replica_id
                        && owner != self.replica_owner_tag
                        && snapshot.probe_lease_remaining_ms > 0
                        && now_ms >= detail.local_probe_lease_until_ms =>
                {
                    now_ms.saturating_add(snapshot.probe_lease_remaining_ms)
                }
                _ => 0,
            };

            if snapshot.version < detail.last_applied_peer_version {
                return;
            }
            if snapshot.version == detail.last_applied_peer_version {
                // Same DB version may carry a newly granted probe lease.
                if remote_lease_until > detail.remote_probe_lease_until_ms {
                    detail.remote_probe_lease_until_ms = remote_lease_until;
                    self.sync_slot_locked(&slot, &mut detail, now_ms);
                }
                return;
            }

            detail.last_applied_peer_version = snapshot.version;
            detail.remote_probe_lease_until_ms = remote_lease_until;

            let has_uncommitted_local = detail.local_seq > detail.committed_local_seq;
            let preserve_local_half_open = detail.lane_a == LaneAState::HalfOpen
                && detail.probe_in_flight
                && incoming_lane_a == LaneAState::Demoted
                && peer_demoted_until <= now_ms
                && remote_lease_until == 0;
            let prev = detail.lane_a;

            if peer_rl_until > now_ms {
                detail.rate_limited_epoch = self
                    .rate_limit_epoch
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1);
            }

            if has_uncommitted_local {
                // Defensive overlay merge: never regress a stronger uncommitted local demotion/cooldown
                // to a stale Healthy snapshot, while adopting any stricter/longer remote quarantine.
                if incoming_lane_a == LaneAState::Demoted {
                    if !preserve_local_half_open {
                        detail.lane_a = LaneAState::Demoted;
                        detail.probe_in_flight = false;
                    }
                    detail.cusum = threshold;
                    detail.demoted_until_ms = detail.demoted_until_ms.max(peer_demoted_until);
                    detail.failure_streak = detail.failure_streak.max(snapshot.failure_streak);
                    if snapshot.reason != HealthDegradationReason::None {
                        detail.last_reason = snapshot.reason;
                    }
                }
                detail.rate_limited_until_ms = detail.rate_limited_until_ms.max(peer_rl_until);
            } else {
                detail.demoted_until_ms = peer_demoted_until;
                detail.rate_limited_until_ms = peer_rl_until;
                detail.failure_streak = snapshot.failure_streak;
                detail.last_reason = snapshot.reason;
                if preserve_local_half_open {
                    detail.cusum = threshold;
                } else {
                    detail.lane_a = incoming_lane_a;
                    match incoming_lane_a {
                        LaneAState::Healthy => {
                            detail.probe_in_flight = false;
                            detail.local_probe_lease_until_ms = 0;
                            detail.cusum = if detail.failure_streak > 0 {
                                self.warm_start_cusum()
                            } else {
                                0.0
                            };
                        }
                        LaneAState::Demoted => {
                            detail.probe_in_flight = false;
                            detail.cusum = threshold;
                        }
                        LaneAState::HalfOpen => unreachable!("normalized above"),
                    }
                }
            }

            if prev != detail.lane_a {
                metric_change = Some((prev, detail.lane_a, detail.last_reason));
            }
            self.sync_slot_locked(&slot, &mut detail, now_ms);
        }

        if let Some((from, to, reason)) = metric_change {
            record_transition_metrics(snapshot.upstream_id, from, to, reason);
        }
    }

    /// Hydrate state from an authoritative full list of active DB records (e.g. startup or
    /// notifier reconnect/lag recovery). Clears remote state on clean committed slots absent
    /// from `active` while preserving any uncommitted local transitions.
    pub fn hydrate_from_peers(&self, active: &[PeerHealthSnapshot]) {
        let active_map: HashMap<Uuid, &PeerHealthSnapshot> =
            active.iter().map(|s| (s.upstream_id, s)).collect();
        let existing = self.slots.load();
        let now_ms = self.now_ms();
        let mut recovered_metrics = Vec::new();

        for (id, slot) in existing.iter() {
            if active_map.contains_key(id) {
                continue;
            }
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            if detail.removed || detail.local_seq > detail.committed_local_seq {
                continue;
            }
            let prev = detail.lane_a;
            if detail.lane_a != LaneAState::Healthy || detail.rate_limited_until_ms > 0 {
                detail.lane_a = LaneAState::Healthy;
                detail.demoted_until_ms = 0;
                detail.rate_limited_until_ms = 0;
                detail.remote_probe_lease_until_ms = 0;
                detail.probe_in_flight = false;
                detail.cusum = if detail.failure_streak > 0 {
                    self.warm_start_cusum()
                } else {
                    0.0
                };
                self.sync_slot_locked(slot, &mut detail, now_ms);
                if prev != LaneAState::Healthy {
                    recovered_metrics.push((*id, prev, LaneAState::Healthy, detail.last_reason));
                }
            }
        }

        for (id, prev, to, reason) in recovered_metrics {
            record_transition_metrics(id, prev, to, reason);
        }
        for snapshot in active {
            self.apply_peer_snapshot(snapshot.clone());
        }
    }

    /// Limit health state to the upstreams of the current view: drop the slots of
    /// all others, refuse new ones for them, and publish the state of every live
    /// upstream, so that one without traffic has a series too.
    pub fn retain_upstreams(&self, live_ids: HashSet<Uuid>) {
        let mut current_live_ids = self.slots_write.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.slots.load();
        let (kept, removed): (Vec<_>, Vec<_>) = current
            .iter()
            .cloned()
            .partition(|(id, _)| live_ids.contains(id));

        for id in &live_ids {
            match kept.binary_search_by_key(id, |(id, _)| *id) {
                Ok(idx) => {
                    let detail = kept[idx].1.detail.lock().unwrap_or_else(|e| e.into_inner());
                    publish_state(*id, detail.lane_a);
                }
                Err(_) => publish_state(*id, LaneAState::Healthy),
            }
        }
        let admitted = current_live_ids
            .as_ref()
            .is_none_or(|previous| !live_ids.is_subset(previous));
        *current_live_ids = Some(live_ids);
        if !removed.is_empty() {
            self.slots.store(Arc::new(kept.into_boxed_slice()));
        }
        for (id, slot) in removed {
            let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
            detail.removed = true;
            if detail.is_suspect {
                detail.is_suspect = false;
                self.suspect_count.fetch_sub(1, Ordering::AcqRel);
            }
            if detail.is_degraded {
                detail.is_degraded = false;
                self.degraded_count.fetch_sub(1, Ordering::AcqRel);
            }
            publish_state(id, LaneAState::Healthy);
        }
        drop(current_live_ids);

        if admitted && let Some(sink) = self.sink.load().as_ref() {
            sink.0.on_upstreams_admitted();
        }
    }

    /// List `Demoted` upstreams whose cooldown has expired and need a cluster probe lease.
    /// Executes a ~1ns fast check when all upstreams are healthy.
    pub fn list_probe_lease_candidates(&self) -> Vec<(Uuid, u64)> {
        if self.is_fast_all_healthy() {
            return Vec::new();
        }
        let now_ms = self.now_ms();
        let lease_ttl_ms = (self.config.probe_lease_ttl.as_millis() as u64).max(1_000);
        let table = self.slots.load();
        let mut out = Vec::new();
        for (id, slot) in table.iter() {
            if slot_needs_probe_lease(slot, now_ms) {
                out.push((*id, lease_ttl_ms));
            }
        }
        out
    }

    pub fn mark_local_probe_lease_acquired(
        &self,
        upstream_id: Uuid,
        version: u64,
        lease_remaining_ms: u64,
    ) {
        let Some(slot) = self.lookup_slot(upstream_id) else {
            return;
        };
        let now_ms = self.now_ms();
        let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
        if detail.removed {
            return;
        }
        detail.last_applied_peer_version = detail.last_applied_peer_version.max(version);
        detail.local_probe_lease_until_ms = now_ms.saturating_add(lease_remaining_ms);
        detail.remote_probe_lease_until_ms = 0;
        self.sync_slot_locked(&slot, &mut detail, now_ms);
    }

    pub fn set_remote_probe_lease(
        &self,
        upstream_id: Uuid,
        version: u64,
        holder: Option<String>,
        lease_remaining_ms: u64,
    ) {
        if lease_remaining_ms == 0 || holder.as_deref() == Some(&self.replica_id) {
            return;
        }
        let Some(slot) = self.get_or_create_slot(upstream_id) else {
            return;
        };
        let now_ms = self.now_ms();
        let mut detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
        if detail.removed {
            return;
        }
        detail.last_applied_peer_version = detail.last_applied_peer_version.max(version);
        if now_ms >= detail.local_probe_lease_until_ms {
            detail.remote_probe_lease_until_ms = now_ms.saturating_add(lease_remaining_ms);
            self.sync_slot_locked(&slot, &mut detail, now_ms);
        }
    }

    pub fn slot_snapshot(&self, upstream_id: Uuid) -> Option<SlotSnapshot> {
        let slot = self.lookup_slot(upstream_id)?;
        let now_ms = self.now_ms();
        let detail = slot.detail.lock().unwrap_or_else(|e| e.into_inner());
        if detail.removed {
            return None;
        }
        Some(SlotSnapshot {
            upstream_id,
            lane_a: detail.lane_a,
            cusum_milli: (detail.cusum * 1_000.0).round() as u64,
            failure_streak: detail.failure_streak,
            demoted_remaining_ms: detail.demoted_until_ms.saturating_sub(now_ms),
            rate_limited_remaining_ms: detail.rate_limited_until_ms.saturating_sub(now_ms),
            probe_in_flight: detail.probe_in_flight,
            last_applied_peer_version: detail.last_applied_peer_version,
            local_uncommitted_seq: detail.local_seq.saturating_sub(detail.committed_local_seq),
        })
    }

    fn compute_cooldown_ms(&self, streak: u32, retry_after: Option<Duration>) -> u64 {
        let base_ms = (self.config.half_open_after.as_millis() as u64).max(1_000);
        let max_mult = u64::from(self.config.max_backoff_multiplier.max(1));
        let max_ms = base_ms.saturating_mul(max_mult);
        let shift = streak.saturating_sub(1).min(10);
        let scaled_ms = base_ms
            .saturating_mul(1_u64.checked_shl(shift).unwrap_or(u64::MAX))
            .min(max_ms);
        let half = scaled_ms / 2;
        let jittered = if half > 0 {
            let mut rng = self.rng.lock().unwrap_or_else(|e| e.into_inner());
            half.saturating_add(rng.random_range(0..=half))
        } else {
            scaled_ms
        };
        let with_retry_after = match retry_after {
            Some(ra) => {
                let ra_ms = (ra.min(MAX_RETRY_AFTER_DURATION).as_millis() as u64).max(1_000);
                jittered.max(ra_ms)
            }
            None => jittered,
        };
        let max_cap_ms = MAX_RETRY_AFTER_DURATION.as_millis() as u64;
        with_retry_after.min(max_cap_ms).max(1_000)
    }

    fn sync_slot_locked(&self, slot: &UpstreamHealthSlot, detail: &mut SlotDetail, _now_ms: u64) {
        let lane_a = detail.lane_a as u8;
        if slot.lane_a_atomic.swap(lane_a, Ordering::AcqRel) != lane_a {
            // Under the `detail` lock, so a finishing transition cannot overwrite
            // what `retain_upstreams` publishes for a removed slot.
            publish_state(slot.upstream_id, detail.lane_a);
        }
        slot.demoted_until_ms_atomic
            .store(detail.demoted_until_ms, Ordering::Release);
        slot.rate_limited_until_ms_atomic
            .store(detail.rate_limited_until_ms, Ordering::Release);
        slot.probe_in_flight_atomic
            .store(detail.probe_in_flight, Ordering::Release);
        slot.local_probe_lease_until_ms_atomic
            .store(detail.local_probe_lease_until_ms, Ordering::Release);
        slot.remote_probe_lease_until_ms_atomic
            .store(detail.remote_probe_lease_until_ms, Ordering::Release);
        slot.failure_streak_atomic
            .store(detail.failure_streak, Ordering::Release);

        let now_degraded = detail.lane_a != LaneAState::Healthy || detail.rate_limited_until_ms > 0;
        let now_suspect = now_degraded || detail.cusum > 0.0;

        if now_suspect != detail.is_suspect {
            detail.is_suspect = now_suspect;
            if now_suspect {
                self.suspect_count.fetch_add(1, Ordering::AcqRel);
            } else {
                self.suspect_count.fetch_sub(1, Ordering::AcqRel);
            }
        }
        if now_degraded != detail.is_degraded {
            detail.is_degraded = now_degraded;
            if now_degraded {
                self.degraded_count.fetch_add(1, Ordering::AcqRel);
            } else {
                self.degraded_count.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    fn emit_transition(&self, event: UpstreamHealthTransition) {
        let guard = self.sink.load();
        if let Some(sink) = guard.as_ref() {
            sink.0.on_transition(event);
        }
    }
}

fn sanitize_config(mut config: UpstreamHealthConfig) -> UpstreamHealthConfig {
    config.failures_to_open = config.failures_to_open.max(1);
    config.half_open_after = config.half_open_after.max(Duration::from_secs(1));
    config.max_backoff_multiplier = config.max_backoff_multiplier.max(1);
    config.probe_lease_ttl = config.probe_lease_ttl.max(Duration::from_secs(1));
    config
}

fn slot_needs_probe_lease(slot: &UpstreamHealthSlot, now_ms: u64) -> bool {
    let lane_a = LaneAState::from_u8(slot.lane_a_atomic.load(Ordering::Acquire));
    if lane_a != LaneAState::Demoted {
        return false;
    }
    let demoted_until = slot.demoted_until_ms_atomic.load(Ordering::Acquire);
    if now_ms < demoted_until {
        return false;
    }
    let rl_until = slot.rate_limited_until_ms_atomic.load(Ordering::Acquire);
    if rl_until > now_ms {
        return false;
    }
    if slot.probe_in_flight_atomic.load(Ordering::Acquire) {
        return false;
    }
    let remote_lease_until = slot
        .remote_probe_lease_until_ms_atomic
        .load(Ordering::Acquire);
    if now_ms < remote_lease_until {
        return false;
    }
    let local_lease_until = slot
        .local_probe_lease_until_ms_atomic
        .load(Ordering::Acquire);
    now_ms >= local_lease_until
}

fn classify_slot_atomic(
    slot: &UpstreamHealthSlot,
    now_ms: u64,
    default_half_open_ms: u64,
    cluster_probe_lease_active: bool,
) -> CandidateHealth {
    let rl_until = slot.rate_limited_until_ms_atomic.load(Ordering::Acquire);
    if rl_until > now_ms {
        let lane_a = LaneAState::from_u8(slot.lane_a_atomic.load(Ordering::Acquire));
        let demoted_until = slot.demoted_until_ms_atomic.load(Ordering::Acquire);
        let probe_in_flight = slot.probe_in_flight_atomic.load(Ordering::Acquire);
        let streak = slot.failure_streak_atomic.load(Ordering::Acquire);
        let rl_rem = rl_until.saturating_sub(now_ms);
        let lane_rem = demoted_until.saturating_sub(now_ms);
        return CandidateHealth::Degraded {
            lane_a,
            remaining_ms: rl_rem.max(lane_rem),
            failure_streak: streak,
            probe_in_flight,
        };
    }

    classify_lane_a_atomic(
        slot,
        now_ms,
        default_half_open_ms,
        cluster_probe_lease_active,
    )
}

fn classify_lane_a_atomic(
    slot: &UpstreamHealthSlot,
    now_ms: u64,
    default_half_open_ms: u64,
    cluster_probe_lease_active: bool,
) -> CandidateHealth {
    let lane_a = LaneAState::from_u8(slot.lane_a_atomic.load(Ordering::Acquire));
    let demoted_until = slot.demoted_until_ms_atomic.load(Ordering::Acquire);
    let probe_in_flight = slot.probe_in_flight_atomic.load(Ordering::Acquire);
    let local_lease_until = slot
        .local_probe_lease_until_ms_atomic
        .load(Ordering::Acquire);
    let remote_lease_until = slot
        .remote_probe_lease_until_ms_atomic
        .load(Ordering::Acquire);
    let streak = slot.failure_streak_atomic.load(Ordering::Acquire);

    match lane_a {
        LaneAState::Healthy => CandidateHealth::Healthy,
        LaneAState::Demoted => {
            if now_ms < demoted_until {
                CandidateHealth::Degraded {
                    lane_a,
                    remaining_ms: demoted_until.saturating_sub(now_ms),
                    failure_streak: streak,
                    probe_in_flight,
                }
            } else if probe_in_flight || now_ms < remote_lease_until {
                CandidateHealth::Degraded {
                    lane_a,
                    remaining_ms: remote_lease_until.saturating_sub(now_ms).max(1_000),
                    failure_streak: streak,
                    probe_in_flight: true,
                }
            } else if cluster_probe_lease_active && now_ms >= local_lease_until {
                CandidateHealth::Degraded {
                    lane_a,
                    remaining_ms: 1_000,
                    failure_streak: streak,
                    probe_in_flight: false,
                }
            } else {
                CandidateHealth::ProbeReady
            }
        }
        LaneAState::HalfOpen => {
            if probe_in_flight || now_ms < remote_lease_until {
                CandidateHealth::Degraded {
                    lane_a,
                    remaining_ms: default_half_open_ms.max(1_000),
                    failure_streak: streak,
                    probe_in_flight: true,
                }
            } else if cluster_probe_lease_active && now_ms >= local_lease_until {
                CandidateHealth::Degraded {
                    lane_a,
                    remaining_ms: 1_000,
                    failure_streak: streak,
                    probe_in_flight: false,
                }
            } else {
                CandidateHealth::ProbeReady
            }
        }
    }
}

fn publish_state(upstream_id: Uuid, state: LaneAState) {
    metrics::gauge!(METRIC_CB_STATE, "upstream" => upstream_id.to_string())
        .set(state.gauge_value());
}

fn record_transition_metrics(
    upstream_id: Uuid,
    from: LaneAState,
    to: LaneAState,
    reason: HealthDegradationReason,
) {
    metrics::counter!(
        METRIC_HEALTH_TRANSITIONS,
        "upstream" => upstream_id.to_string(),
        "from" => from.as_str(),
        "to" => to.as_str(),
        "reason" => reason.as_str(),
    )
    .increment(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_clock::TestClock;

    #[test]
    fn cusum_isolates_on_three_failures_and_ignores_isolated_glitch() {
        let clock = Arc::new(TestClock::new());
        let avail = UpstreamAvailability::new(UpstreamHealthConfig::default(), clock);
        let id = Uuid::new_v4();

        assert!(avail.is_fast_all_healthy());

        avail.record_overload(id, None, HealthDegradationReason::Overload);
        assert!(avail.is_fast_all_healthy());
        assert_eq!(avail.suspect_count(), 1);

        for _ in 0..6 {
            avail.record_success(id);
        }
        assert_eq!(avail.suspect_count(), 0);
        assert!(avail.is_fast_all_healthy());

        for _ in 0..3 {
            avail.record_overload(id, None, HealthDegradationReason::Overload);
        }
        assert!(!avail.is_fast_all_healthy());
        let snap = avail.slot_snapshot(id).unwrap();
        assert_eq!(snap.lane_a, LaneAState::Demoted);
        assert_eq!(snap.failure_streak, 1);
    }

    #[test]
    fn half_open_probe_guard_recovers_with_warm_start_or_reverts_on_drop() {
        let clock = Arc::new(TestClock::new());
        let avail = Arc::new(
            UpstreamAvailability::new(
                UpstreamHealthConfig {
                    half_open_after: Duration::from_secs(10),
                    ..Default::default()
                },
                clock.clone(),
            )
            .with_rng_seed(7),
        );
        let id = Uuid::new_v4();
        for _ in 0..3 {
            avail.record_overload(id, None, HealthDegradationReason::Overload);
        }
        clock.advance(Duration::from_secs(11));

        let guard1 = avail.try_begin_probe(id).expect("first probe wins");
        assert!(avail.try_begin_probe(id).is_none(), "second probe rejected");
        drop(guard1);

        let guard2 = avail
            .try_begin_probe(id)
            .expect("drop restores ProbeReady without streak inflation");
        assert_eq!(avail.slot_snapshot(id).unwrap().failure_streak, 1);
        guard2.record_success();

        let snap = avail.slot_snapshot(id).unwrap();
        assert_eq!(snap.lane_a, LaneAState::Healthy);
        assert!(avail.is_fast_all_healthy());

        // Warm-start: 2 more failures re-open immediately (instead of 3).
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        assert!(avail.is_fast_all_healthy());
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        assert!(!avail.is_fast_all_healthy());
        assert_eq!(avail.slot_snapshot(id).unwrap().failure_streak, 2);
    }

    #[test]
    fn half_open_stays_local_and_stale_commit_never_clobbers_or_self_blocks() {
        struct CollectSink(Arc<Mutex<Vec<UpstreamHealthTransition>>>);
        impl HealthTransitionSink for CollectSink {
            fn on_transition(&self, event: UpstreamHealthTransition) {
                self.0.lock().unwrap().push(event);
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(TestClock::new());
        let avail = Arc::new(
            UpstreamAvailability::new(
                UpstreamHealthConfig {
                    failures_to_open: 2,
                    half_open_after: Duration::from_secs(10),
                    ..Default::default()
                },
                clock.clone(),
            )
            .with_replica_id("replica-alpha")
            .with_rng_seed(7),
        );
        avail.set_transition_sink(Some(Arc::new(CollectSink(Arc::clone(&events)))));

        let id = Uuid::new_v4();
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        let demote_seq = events.lock().unwrap().last().unwrap().local_seq;

        clock.advance(Duration::from_secs(11));
        events.lock().unwrap().clear();

        // P1-1: try_begin_probe must not emit HalfOpen transition to DB/peers.
        let guard = avail.try_begin_probe(id).expect("probe starts");
        assert!(
            events.lock().unwrap().is_empty(),
            "HalfOpen must remain strictly replica-local"
        );

        // P2-3: own hashed probe_lease_owner_tag in pg_notify must not self-block.
        avail.mark_local_probe_lease_acquired(id, 3, 5_000);
        avail.apply_peer_snapshot(PeerHealthSnapshot {
            upstream_id: id,
            version: 4,
            lane_a_state: LaneAState::Demoted,
            demoted_remaining_ms: 0,
            rate_limited_remaining_ms: 0,
            failure_streak: 1,
            reason: HealthDegradationReason::Overload,
            probe_lease_owner: Some(cc_lb_storage_api::probe_lease_owner_tag("replica-alpha")),
            probe_lease_remaining_ms: 5_000,
        });
        assert!(
            matches!(
                avail.classify_candidate(id, avail.now_ms()),
                CandidateHealth::Degraded { .. }
            ),
            "active local HalfOpen remains single-probe guarded"
        );

        // P1-2: Heal locally before older demote_seq finishes committing.
        guard.record_success();
        assert!(!avail.mark_local_seq_committed(id, demote_seq));
        avail.record_committed_peer_version(id, 5);
        assert_eq!(avail.slot_snapshot(id).unwrap().lane_a, LaneAState::Healthy);

        // Once the newer Healthy local_seq commits, slot stays committed & clean.
        let heal_seq = events.lock().unwrap().last().unwrap().local_seq;
        assert!(avail.mark_local_seq_committed(id, heal_seq));
        assert_eq!(avail.slot_snapshot(id).unwrap().local_uncommitted_seq, 0);
    }

    #[test]
    fn dirty_lane_flags_accumulate_across_uncommitted_local_seq() {
        struct CollectSink(Arc<Mutex<Vec<UpstreamHealthTransition>>>);
        impl HealthTransitionSink for CollectSink {
            fn on_transition(&self, event: UpstreamHealthTransition) {
                self.0.lock().unwrap().push(event);
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(TestClock::new());
        let avail = Arc::new(
            UpstreamAvailability::new(
                UpstreamHealthConfig {
                    failures_to_open: 2,
                    half_open_after: Duration::from_secs(10),
                    ..Default::default()
                },
                clock,
            )
            .with_rng_seed(11),
        );
        avail.set_transition_sink(Some(Arc::new(CollectSink(Arc::clone(&events)))));

        let id = Uuid::new_v4();
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        avail.record_rate_limit(id, Duration::from_secs(30));

        let guard = events.lock().unwrap();
        assert_eq!(guard.len(), 2);
        let first = &guard[0];
        let second = &guard[1];
        assert!(second.local_seq > first.local_seq);
        assert!(second.update_lane_a);
        assert!(second.update_rate_limit);
        assert_eq!(second.lane_a_state, LaneAState::Demoted);
        assert_eq!(second.reason, HealthDegradationReason::Overload);
        let second_seq = second.local_seq;
        drop(guard);

        assert!(avail.mark_local_seq_committed(id, second_seq));
        events.lock().unwrap().clear();

        avail.record_rate_limit(id, Duration::from_secs(45));
        let guard = events.lock().unwrap();
        assert_eq!(guard.len(), 1);
        assert!(!guard[0].update_lane_a);
        assert!(guard[0].update_rate_limit);
    }

    #[test]
    fn in_flight_success_before_429_does_not_clear_active_rate_limit() {
        let clock = Arc::new(TestClock::new());
        let avail = UpstreamAvailability::new(
            UpstreamHealthConfig {
                failures_to_open: 2,
                ..Default::default()
            },
            clock.clone(),
        );
        let id = Uuid::new_v4();

        // Request A starts cleanly before the 429 occurs.
        let epoch_before = avail.current_rate_limit_epoch();

        // Request B triggers a 429 rate-limit cooldown.
        avail.record_rate_limit(id, Duration::from_secs(30));
        let epoch_after = avail.current_rate_limit_epoch();
        assert!(epoch_after > epoch_before);
        assert!(avail.is_rate_limited(id));

        // Request A finishes successfully with stale epoch_before -> cooldown must stay active.
        avail.record_success_with_rate_limit_epoch(id, epoch_before);
        assert!(
            avail.is_rate_limited(id),
            "already-in-flight success must not clear a newer concurrent 429 cooldown"
        );

        // Request C (which started after the 429) succeeds -> clears active cooldown.
        avail.record_success_with_rate_limit_epoch(id, epoch_after);
        assert!(!avail.is_rate_limited(id));
    }

    #[test]
    fn model_cooldowns_join_the_partition_and_its_least_degraded_order() {
        let clock = Arc::new(TestClock::new_at_secs(10_000));
        let avail = UpstreamAvailability::new(UpstreamHealthConfig::default(), clock);
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let cooling = |id: &Uuid| if *id == b { 5_000 } else { 0 };
        let split =
            avail.partition_candidates_with_cooldowns(vec![a, b, c], |id| *id, true, cooling);
        assert_eq!((split.selected, split.degraded), (vec![a, c], vec![b]));

        avail.record_rate_limit(a, Duration::from_secs(30));
        avail.record_rate_limit(b, Duration::from_secs(2));
        avail.record_rate_limit(c, Duration::from_secs(3));
        let panic =
            avail.partition_candidates_with_cooldowns(vec![a, b, c], |id| *id, true, cooling);
        assert!(panic.panic_mode);
        assert_eq!(panic.selected, [c, b, a]);
    }

    #[test]
    fn newer_peer_429_with_shorter_deadline_advances_rate_limit_epoch() {
        let clock = Arc::new(TestClock::new());
        let avail = UpstreamAvailability::new(
            UpstreamHealthConfig {
                failures_to_open: 2,
                ..Default::default()
            },
            clock,
        );
        let id = Uuid::new_v4();

        // Uncommitted local 60s 429 cooldown raises local rate_limited_epoch.
        avail.record_rate_limit(id, Duration::from_secs(60));
        let epoch_after_local = avail.current_rate_limit_epoch();

        // Replica starts healthy request A before a newer peer 429 arrives with a shorter 30s deadline.
        avail.apply_peer_snapshot(PeerHealthSnapshot {
            upstream_id: id,
            version: 2,
            lane_a_state: LaneAState::Healthy,
            demoted_remaining_ms: 0,
            rate_limited_remaining_ms: 30_000,
            failure_streak: 0,
            reason: HealthDegradationReason::RateLimit,
            probe_lease_owner: None,
            probe_lease_remaining_ms: 0,
        });

        let epoch_after_peer = avail.current_rate_limit_epoch();
        assert!(
            epoch_after_peer > epoch_after_local,
            "newer active peer 429 must advance rate_limit_epoch even when deadline is shorter than uncommitted local cooldown"
        );

        // Request A started before the peer 429 must NOT clear the active cooldown.
        avail.record_success_with_rate_limit_epoch(id, epoch_after_local);
        assert!(avail.is_rate_limited(id));

        // Request B starting after the peer 429 clears it cleanly.
        avail.record_success_with_rate_limit_epoch(id, epoch_after_peer);
        assert!(!avail.is_rate_limited(id));
    }

    #[test]
    fn recreated_slot_transition_seq_stays_monotonic_above_prior_watermark() {
        struct CollectSink(Arc<Mutex<Vec<UpstreamHealthTransition>>>);
        impl HealthTransitionSink for CollectSink {
            fn on_transition(&self, event: UpstreamHealthTransition) {
                self.0.lock().unwrap().push(event);
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(TestClock::new());
        let avail = Arc::new(
            UpstreamAvailability::new(
                UpstreamHealthConfig {
                    failures_to_open: 1,
                    ..Default::default()
                },
                clock,
            )
            .with_rng_seed(5),
        );
        avail.set_transition_sink(Some(Arc::new(CollectSink(Arc::clone(&events)))));

        let id = Uuid::new_v4();
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        let first_seq = events.lock().unwrap().last().unwrap().local_seq;

        avail.retain_upstreams(HashSet::new());
        avail.retain_upstreams(HashSet::from([id]));
        assert!(
            avail.slot_snapshot(id).is_none(),
            "a returning upstream starts closed"
        );
        avail.record_overload(id, None, HealthDegradationReason::Overload);
        let recreated_seq = events.lock().unwrap().last().unwrap().local_seq;

        assert!(
            recreated_seq > first_seq,
            "recreated slot local_seq ({recreated_seq}) must stay strictly above prior watermark ({first_seq})"
        );
    }

    /// The rendered breaker gauge of `id`, `None` without a series.
    fn breaker_gauge(
        handle: &metrics_exporter_prometheus::PrometheusHandle,
        id: Uuid,
    ) -> Option<String> {
        let series = format!("cc_lb_circuit_breaker_state{{upstream=\"{id}\"}} ");
        handle
            .render()
            .lines()
            .find_map(|line| line.strip_prefix(&series).map(str::to_owned))
    }

    #[test]
    fn breaker_gauge_reports_closed_half_open_and_open() {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            let clock = Arc::new(TestClock::new());
            let avail = Arc::new(
                UpstreamAvailability::new(UpstreamHealthConfig::default(), clock.clone())
                    .with_rng_seed(7),
            );
            let id = Uuid::from_u128(1);
            for _ in 0..3 {
                avail.record_overload(id, None, HealthDegradationReason::Overload);
            }
            assert_eq!(breaker_gauge(&handle, id).as_deref(), Some("2"), "demoted");

            clock.advance(Duration::from_secs(31));
            let probe = avail.try_begin_probe(id).expect("probe starts");
            assert_eq!(breaker_gauge(&handle, id).as_deref(), Some("1"), "probing");
            probe.record_overload(None, HealthDegradationReason::Overload);
            assert_eq!(
                breaker_gauge(&handle, id).as_deref(),
                Some("2"),
                "failed probe"
            );

            clock.advance(Duration::from_secs(61));
            let probe = avail.try_begin_probe(id).expect("probe starts again");
            probe.record_success();
            assert_eq!(
                breaker_gauge(&handle, id).as_deref(),
                Some("0"),
                "recovered"
            );
        });
    }

    #[test]
    fn deleted_upstream_has_no_health_state_whatever_arrives_late() {
        struct CountSink(std::sync::atomic::AtomicUsize);
        impl HealthTransitionSink for CountSink {
            fn on_transition(&self, _event: UpstreamHealthTransition) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            let clock = Arc::new(TestClock::new());
            let avail = Arc::new(UpstreamAvailability::new(
                UpstreamHealthConfig {
                    failures_to_open: 1,
                    ..Default::default()
                },
                clock,
            ));
            let sink = Arc::new(CountSink(Default::default()));
            avail.set_transition_sink(Some(sink.clone()));
            let [deleted, live, idle] = [1, 2, 3].map(Uuid::from_u128);
            avail.retain_upstreams(HashSet::from([deleted, live, idle]));
            assert_eq!(breaker_gauge(&handle, idle).as_deref(), Some("0"));

            avail.record_overload(deleted, None, HealthDegradationReason::Overload);
            avail.record_overload(live, None, HealthDegradationReason::Overload);
            avail.retain_upstreams(HashSet::from([live, idle]));
            assert_eq!(breaker_gauge(&handle, deleted).as_deref(), Some("0"));
            assert_eq!(breaker_gauge(&handle, live).as_deref(), Some("2"));

            let transitions = sink.0.load(Ordering::Relaxed);
            let late = PeerHealthSnapshot {
                upstream_id: deleted,
                version: 9,
                lane_a_state: LaneAState::Demoted,
                demoted_remaining_ms: 0,
                rate_limited_remaining_ms: 0,
                failure_streak: 1,
                reason: HealthDegradationReason::Overload,
                probe_lease_owner: None,
                probe_lease_remaining_ms: 0,
            };
            avail.hydrate_from_peers(std::slice::from_ref(&late));
            avail.apply_peer_snapshot(late);
            avail.record_overload(deleted, None, HealthDegradationReason::Overload);
            avail.record_rate_limit(deleted, Duration::from_secs(30));
            avail.set_remote_probe_lease(deleted, 10, Some("peer".to_owned()), 5_000);

            assert!(avail.slot_snapshot(deleted).is_none());
            assert!(
                avail
                    .list_probe_lease_candidates()
                    .iter()
                    .all(|(id, _)| *id != deleted)
            );
            assert_eq!(sink.0.load(Ordering::Relaxed), transitions);
            assert_eq!(breaker_gauge(&handle, deleted).as_deref(), Some("0"));

            avail.retain_upstreams(HashSet::from([deleted, live, idle]));
            assert_eq!(breaker_gauge(&handle, deleted).as_deref(), Some("0"));
            avail.record_overload(deleted, None, HealthDegradationReason::Overload);
            assert_eq!(
                avail.slot_snapshot(deleted).expect("accepted again").lane_a,
                LaneAState::Demoted
            );
        });
    }

    /// Reading the store is only worth it for upstreams that are new to the view.
    #[test]
    fn only_a_view_with_new_upstreams_asks_for_their_stored_state() {
        struct CountSink(AtomicUsize);
        impl HealthTransitionSink for CountSink {
            fn on_transition(&self, _event: UpstreamHealthTransition) {}

            fn on_upstreams_admitted(&self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let avail =
            UpstreamAvailability::new(UpstreamHealthConfig::default(), Arc::new(TestClock::new()));
        let sink = Arc::new(CountSink(Default::default()));
        avail.set_transition_sink(Some(sink.clone()));
        let [a, b] = [1, 2].map(Uuid::from_u128);
        for (view, expected) in [
            (vec![a], 1),
            (vec![a], 1),
            (vec![a, b], 2),
            (vec![b], 2),
            (vec![a], 3),
            (vec![], 3),
        ] {
            avail.retain_upstreams(view.iter().copied().collect());
            assert_eq!(sink.0.load(Ordering::Relaxed), expected, "{view:?}");
        }
    }

    #[test]
    fn health_metrics_carry_their_declared_labels() {
        use metrics_util::debugging::DebuggingRecorder;

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            let avail = UpstreamAvailability::new(
                UpstreamHealthConfig {
                    failures_to_open: 1,
                    ..Default::default()
                },
                Arc::new(TestClock::new()),
            );
            let id = Uuid::from_u128(1);
            avail.record_overload(id, None, HealthDegradationReason::Overload);
            assert!(avail.partition_candidates(vec![id], |id| *id).panic_mode);
        });

        let mut emitted: Vec<_> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, ..)| {
                let labels: Vec<_> = key
                    .key()
                    .labels()
                    .map(|label| label.key().to_owned())
                    .collect();
                (key.key().name().to_owned(), labels)
            })
            .collect();
        emitted.sort();
        let names: Vec<_> = emitted.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                METRIC_CB_STATE,
                METRIC_ROUTING_PANIC,
                METRIC_HEALTH_TRANSITIONS
            ]
        );
        for (name, labels) in emitted {
            let definition = cc_lb_observability::metric_definitions()
                .iter()
                .find(|definition| definition.name == name)
                .unwrap_or_else(|| panic!("{name} is not registered"));
            assert_eq!(labels, definition.labels, "{name}");
        }
    }
}
