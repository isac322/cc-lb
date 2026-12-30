//! Limit-reservation reconcile subscriber.
//!
//! Reconciles limit reservations by consuming `LifecycleEvent`s instead
//! of running inline on the handler. Tracks (per `event_id`):
//! - the reservation id carried on [`LifecycleEvent::LimitDecision`],
//! - the latest measured [`UsageSnapshot`] observed on
//!   [`LifecycleEvent::UsageObserved`] or a usage-present [`LifecycleEvent::StreamCompleted`],
//! - the cost breakdown carried on [`LifecycleEvent::Priced`].
//!
//! On [`LifecycleEvent::RequestTerminated`], the subscriber settles the
//! reservation exactly once: successful HTTP responses and all WebSocket turns
//! with observed usage are reconciled via [`LimitEngine::reconcile_by_id`].
//! WebSocket interruptions do not erase measured usage. Other outcomes are
//! refunded in full via [`LimitEngine::refund_by_id`]. The handler hands every committed response's
//! reservation to this subscriber (`ResponseAccountingGuard::forget`) whatever
//! its outcome, so no other owner refunds it. Reservations dropped before that
//! handoff (client cancel, failover pre-commit) are refunded by the handle's
//! RAII guard; the engine removes the record on first settlement, so the later
//! terminal event here is a no-op.
//!
//! Orphan protection is handled by the `LimitEngine`'s TTL sweeper — it
//! evicts reservations older than `ttl_secs` regardless of whether the
//! subscriber saw a `RequestTerminated` for them.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use cc_lb_lifecycle::{EventId, LifecycleEvent, TerminationReason, UsageSnapshot};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use cc_lb_control::api_keys::limit_engine::LimitEngine;

// A private, statically dispatched boundary lets tests observe real settlement
// calls without adding public engine hooks or runtime observation state.
trait ReservationSettlement {
    fn refund_by_id(&self, id: &str) -> bool;
    fn commit_reserved_by_id(&self, id: &str) -> bool;
    fn reconcile_by_id(&self, id: &str, input: u64, output: u64, cost: Option<i64>) -> bool;
    fn touch_by_id(&self, id: &str) -> bool;
}

impl ReservationSettlement for LimitEngine {
    #[inline]
    fn refund_by_id(&self, id: &str) -> bool {
        LimitEngine::refund_by_id(self, id)
    }

    #[inline]
    fn commit_reserved_by_id(&self, id: &str) -> bool {
        LimitEngine::commit_reserved_by_id(self, id)
    }

    #[inline]
    fn reconcile_by_id(&self, id: &str, input: u64, output: u64, cost: Option<i64>) -> bool {
        LimitEngine::reconcile_by_id(self, id, input, output, cost)
    }

    #[inline]
    fn touch_by_id(&self, id: &str) -> bool {
        LimitEngine::touch_reservation_by_id(self, id)
    }
}

fn is_client_closed(reason: &TerminationReason) -> bool {
    matches!(reason, TerminationReason::ErrorCode(code) if code == "client_closed_request")
}

pub const DEFAULT_LIMIT_RECONCILE_MAP_CAP: usize = 4096;
pub const DEFAULT_LIMIT_RECONCILE_TTL: Duration = cc_lb_lifecycle::DEFAULT_LIFECYCLE_IDLE_TTL;
pub const DEFAULT_LIMIT_RECONCILE_MAX_TTL: Duration = cc_lb_lifecycle::DEFAULT_LIFECYCLE_MAX_TTL;
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);

/// Same rationale as the assembler's grace period: `Priced` is emitted by
/// the pricing subscriber on a separate task and may arrive AFTER
/// `RequestTerminated` at this subscriber's channel. Holding the partial for
/// this window lets the cost merge in before we call `reconcile_by_id`.
const FINALIZATION_GRACE: Duration = Duration::from_millis(200);

/// Must be small compared to FINALIZATION_GRACE so terminated partials do
/// not sit past their deadline waiting for the next tick.
const FINALIZATION_TICK: Duration = Duration::from_millis(20);

/// Handle to the spawned subscriber task.
pub struct LimitReconcileSubscriberHandle {
    shutdown_tx: oneshot::Sender<()>,
    join: JoinHandle<()>,
}

impl LimitReconcileSubscriberHandle {
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(());
        if let Err(error) = self.join.await {
            tracing::warn!(%error, "lifecycle limit reconcile subscriber task panicked");
        }
    }
}

pub fn spawn_lifecycle_limit_reconcile_subscriber(
    rx: mpsc::Receiver<LifecycleEvent>,
    engine: Arc<LimitEngine>,
) -> LimitReconcileSubscriberHandle {
    spawn_with_config(
        rx,
        engine,
        DEFAULT_LIMIT_RECONCILE_MAP_CAP,
        DEFAULT_LIMIT_RECONCILE_TTL,
    )
}

pub fn spawn_with_config(
    rx: mpsc::Receiver<LifecycleEvent>,
    engine: Arc<LimitEngine>,
    map_cap: usize,
    ttl: Duration,
) -> LimitReconcileSubscriberHandle {
    spawn_with_ttls(
        rx,
        engine,
        map_cap,
        ttl,
        ttl.max(DEFAULT_LIMIT_RECONCILE_MAX_TTL),
    )
}

pub fn spawn_with_ttls(
    rx: mpsc::Receiver<LifecycleEvent>,
    engine: Arc<LimitEngine>,
    map_cap: usize,
    idle_ttl: Duration,
    max_ttl: Duration,
) -> LimitReconcileSubscriberHandle {
    let max_ttl = max_ttl.max(idle_ttl);
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let join = tokio::spawn(subscriber_loop(
        rx,
        engine,
        map_cap,
        idle_ttl,
        max_ttl,
        shutdown_rx,
    ));
    LimitReconcileSubscriberHandle { shutdown_tx, join }
}

#[derive(Default)]
struct Partial {
    created_at: Option<Instant>,
    last_activity_at: Option<Instant>,
    reservation_id: Option<String>,
    usage: UsageSnapshot,
    usage_seen: bool,
    audio_returned: bool,
    /// A flat fee was charged, so the cost is measured without token counts.
    fee_charged: bool,
    websocket: bool,
    cost_micros: Option<i64>,
    priced_seen: bool,
    termination: Option<TerminationInfo>,
}

struct TerminationInfo {
    reason: TerminationReason,
    deadline: Instant,
    expects_priced: bool,
}

impl TerminationInfo {
    fn is_ready(&self, partial: &Partial) -> bool {
        !self.expects_priced || partial.priced_seen
    }
}

impl Partial {
    fn new(now: Instant) -> Self {
        Self {
            created_at: Some(now),
            last_activity_at: Some(now),
            ..Self::default()
        }
    }

    fn touch(&mut self, now: Instant) {
        self.last_activity_at = Some(now);
    }
}

async fn subscriber_loop(
    mut rx: mpsc::Receiver<LifecycleEvent>,
    engine: Arc<LimitEngine>,
    map_cap: usize,
    idle_ttl: Duration,
    max_ttl: Duration,
    mut shutdown: oneshot::Receiver<()>,
) {
    let mut partials: HashMap<EventId, Partial> = HashMap::new();
    let mut sweeper = tokio::time::interval(SWEEP_INTERVAL);
    sweeper.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    sweeper.tick().await;
    let mut finalization_tick = tokio::time::interval(FINALIZATION_TICK);
    finalization_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    finalization_tick.tick().await;

    loop {
        tokio::select! {
            biased;
            event = rx.recv() => {
                match event {
                    Some(event) => handle_event(engine.as_ref(), &mut partials, map_cap, event),
                    None => break,
                }
            }
            _ = finalization_tick.tick() => flush_expired_terminations(&engine, &mut partials),
            _ = sweeper.tick() => sweep_orphans(&mut partials, idle_ttl, max_ttl),
            _ = &mut shutdown => break,
        }
    }

    while let Ok(event) = rx.try_recv() {
        handle_event(engine.as_ref(), &mut partials, map_cap, event);
    }
    force_flush_terminations(&engine, &mut partials);
}

fn flush_expired_terminations(engine: &LimitEngine, partials: &mut HashMap<EventId, Partial>) {
    let now = Instant::now();
    let expired: Vec<EventId> = partials
        .iter()
        .filter_map(|(id, p)| {
            p.termination
                .as_ref()
                .filter(|t| now >= t.deadline)
                .map(|_| id.clone())
        })
        .collect();
    for event_id in expired {
        if let Some(partial) = partials.remove(&event_id) {
            let reason = partial
                .termination
                .as_ref()
                .map(|t| t.reason.clone())
                .expect("expired implies termination present");
            finalize(engine, partial, &reason);
        }
    }
}

fn force_flush_terminations(engine: &LimitEngine, partials: &mut HashMap<EventId, Partial>) {
    let pending: Vec<EventId> = partials
        .iter()
        .filter_map(|(id, p)| p.termination.as_ref().map(|_| id.clone()))
        .collect();
    for event_id in pending {
        if let Some(partial) = partials.remove(&event_id) {
            let reason = partial
                .termination
                .as_ref()
                .map(|t| t.reason.clone())
                .expect("pending implies termination present");
            finalize(engine, partial, &reason);
        }
    }
}

fn handle_event(
    engine: &impl ReservationSettlement,
    partials: &mut HashMap<EventId, Partial>,
    map_cap: usize,
    event: LifecycleEvent,
) {
    let now = Instant::now();
    let event_id = event.event_id().clone();

    if matches!(&event, LifecycleEvent::RequestActivity { .. }) {
        if let Some(partial) = partials.get_mut(&event_id)
            && partial.termination.is_none()
        {
            partial.touch(now);
            if let Some(reservation_id) = partial.reservation_id.as_deref() {
                engine.touch_by_id(reservation_id);
            }
        }
        return;
    }

    if let LifecycleEvent::RequestTerminated {
        reason,
        audio_returned,
        ..
    } = &event
    {
        let existing = partials.remove(&event_id);
        let Some(mut partial) = existing else {
            metrics::counter!(
                "cc_lb_limit_reconcile_subscriber_rows_total",
                "outcome" => "terminated_without_partial",
            )
            .increment(1);
            return;
        };
        partial.audio_returned = *audio_returned;
        // Measured WebSocket failures and HTTP client disconnects are billable too.
        // Wait for their existing background pricing event, while unmeasured
        // errors refund immediately (or commit reserved on post-content 499).
        let expects_priced = (partial.websocket
            || matches!(reason, TerminationReason::Success)
            || is_client_closed(reason))
            && (partial.usage_seen || partial.audio_returned)
            && !partial.priced_seen;
        let termination = TerminationInfo {
            reason: reason.clone(),
            deadline: now + FINALIZATION_GRACE,
            expects_priced,
        };
        if termination.is_ready(&partial) {
            finalize(engine, partial, &termination.reason);
            return;
        }
        partial.termination = Some(termination);
        partial.touch(now);
        partials.insert(event_id, partial);
        return;
    }

    let partial = partials
        .entry(event_id.clone())
        .or_insert_with(|| Partial::new(now));
    partial.touch(now);
    merge(partial, event);

    if partial
        .termination
        .as_ref()
        .is_some_and(|t| t.is_ready(partial))
        && let Some(partial) = partials.remove(&event_id)
    {
        let reason = partial
            .termination
            .as_ref()
            .map(|t| t.reason.clone())
            .expect("readiness implies termination present");
        finalize(engine, partial, &reason);
    }

    if partials.len() > map_cap {
        drop_oldest(partials);
    }
}

fn merge(partial: &mut Partial, event: LifecycleEvent) {
    match event {
        LifecycleEvent::ParseCompleted {
            result: Ok(info), ..
        } => {
            partial.websocket = info.method == "GET"
                && (matches!(
                    info.path.as_str(),
                    "/v1/responses"
                        | "/xai/v1/responses"
                        | "/v1/realtime"
                        | "/v1/live"
                        // The Muse socket handler reports scope-relative paths.
                        | "/v1/asr/realtime"
                        | "/v1/voice/realtime"
                ) || info.path.starts_with("/v1/live/")
                    || info.path.starts_with("/ws/"));
        }
        LifecycleEvent::LimitDecision {
            decision: cc_lb_lifecycle::LimitDecisionKind::Reserved { reservation_id, .. },
            ..
        } => {
            partial.reservation_id = Some(reservation_id);
        }
        LifecycleEvent::LimitDecision { .. } => {}
        LifecycleEvent::UsageObserved { usage, .. } => {
            partial.usage = usage;
            partial.usage_seen = true;
        }
        LifecycleEvent::StreamCompleted {
            result: Ok(success),
            ..
        } => {
            if success.usage_present {
                partial.usage = success.usage;
                partial.usage_seen = true;
            }
        }
        LifecycleEvent::Priced { cost, .. } => {
            partial.cost_micros = cost.total_micros;
            partial.fee_charged = cost.audio_generations.is_some();
            partial.priced_seen = true;
        }
        _ => {}
    }
}

fn finalize(engine: &impl ReservationSettlement, partial: Partial, reason: &TerminationReason) {
    let Some(reservation_id) = partial.reservation_id else {
        metrics::counter!(
            "cc_lb_limit_reconcile_subscriber_rows_total",
            "outcome" => "no_reservation",
        )
        .increment(1);
        return;
    };
    if reservation_id.is_empty() {
        metrics::counter!(
            "cc_lb_limit_reconcile_subscriber_rows_total",
            "outcome" => "empty_reservation_id",
        )
        .increment(1);
        return;
    }
    // Audio whose price never arrived may carry a flat fee, so it keeps the
    // admitted cost. A price without a fee leaves it unmeasured.
    let measured = partial.usage_seen
        || partial.fee_charged
        || (partial.audio_returned && !partial.priced_seen);
    // HTTP keeps its existing full-refund error policy except on `client_closed_request`,
    // where post-usage disconnects reconcile observed work and post-content no-usage
    // disconnects commit the reservation instead of granting a 100% refund. WebSocket
    // turns settle measured work even when their transport or response ended unsuccessfully.
    if !partial.websocket && is_client_closed(reason) {
        if !measured {
            let committed = engine.commit_reserved_by_id(&reservation_id);
            let outcome = if committed {
                "committed_client_closed"
            } else {
                "already_released"
            };
            metrics::counter!(
                "cc_lb_limit_reconcile_subscriber_rows_total",
                "outcome" => outcome,
            )
            .increment(1);
            return;
        }
    } else if !measured || (!partial.websocket && !matches!(reason, TerminationReason::Success)) {
        let refunded = engine.refund_by_id(&reservation_id);
        let outcome = match (refunded, matches!(reason, TerminationReason::Success)) {
            (false, _) => "already_released",
            (true, true) => "refunded_no_usage",
            (true, false) => "refunded_non_success",
        };
        metrics::counter!(
            "cc_lb_limit_reconcile_subscriber_rows_total",
            "outcome" => outcome,
        )
        .increment(1);
        return;
    }
    let input = partial
        .usage
        .input_tokens
        .saturating_add(partial.usage.tool_use_prompt_tokens.unwrap_or(0));
    let output = partial.usage.output_tokens;
    let cost = partial.cost_micros;

    let reconciled = engine.reconcile_by_id(&reservation_id, input, output, cost);
    let outcome = if reconciled {
        "reconciled"
    } else {
        "id_unknown"
    };
    metrics::counter!(
        "cc_lb_limit_reconcile_subscriber_rows_total",
        "outcome" => outcome,
    )
    .increment(1);
}

fn sweep_orphans(partials: &mut HashMap<EventId, Partial>, idle_ttl: Duration, max_ttl: Duration) {
    let effective_max_ttl = max_ttl.max(idle_ttl);
    let now = Instant::now();
    let before = partials.len();
    partials.retain(|_, p| {
        if p.termination.is_some() {
            return true;
        }
        let idle_live = p
            .last_activity_at
            .is_none_or(|t| now.duration_since(t) < idle_ttl);
        let max_live = p
            .created_at
            .is_none_or(|t| now.duration_since(t) < effective_max_ttl);
        idle_live && max_live
    });
    let removed = before.saturating_sub(partials.len());
    if removed > 0 {
        metrics::counter!(
            "cc_lb_limit_reconcile_subscriber_rows_total",
            "outcome" => "orphan_ttl_evicted",
        )
        .increment(removed as u64);
    }
}

fn drop_oldest(partials: &mut HashMap<EventId, Partial>) {
    let Some((oldest_key, _)) = partials
        .iter()
        .min_by_key(|(_, p)| p.last_activity_at.unwrap_or_else(Instant::now))
        .map(|(k, v)| (k.clone(), v.last_activity_at))
    else {
        return;
    };
    partials.remove(&oldest_key);
    metrics::counter!(
        "cc_lb_limit_reconcile_subscriber_rows_total",
        "outcome" => "cap_evicted",
    )
    .increment(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
    use cc_lb_lifecycle::{LimitDecisionKind, StreamSuccess, UsageSource};

    fn build_engine() -> Arc<LimitEngine> {
        LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(cc_lb_clock::SystemClock),
        )
    }

    fn eid(s: &str) -> EventId {
        s.to_owned()
    }

    fn accounting_fixture() -> (
        Arc<LimitEngine>,
        cc_lb_control::api_keys::principal_view::PrincipalView,
        cc_lb_storage_api::StoredApiKeyRecord,
        Arc<KeyConcurrencyManager>,
    ) {
        use cc_lb_storage_api::principal::{Limit, LimitKind};

        let concurrency = Arc::new(KeyConcurrencyManager::new());
        let engine = LimitEngine::new(
            concurrency.clone(),
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000)),
        );
        let limits = vec![
            Limit {
                kind: LimitKind::TotalTokens,
                window_secs: 60,
                cap_micros: 1_000,
            },
            Limit {
                kind: LimitKind::CostUsd,
                window_secs: 60,
                cap_micros: 1_000,
            },
            Limit {
                kind: LimitKind::Concurrent,
                window_secs: 0,
                cap_micros: 1,
            },
        ];
        let view = cc_lb_control::api_keys::principal_view::PrincipalView::for_tests(
            "ws-accounting-principal",
            true,
            vec!["gpt-5-codex".to_owned()],
            limits,
            HashMap::new(),
        );
        let record = cc_lb_storage_api::StoredApiKeyRecord {
            key_hash_b64: "ws-accounting-key".to_owned(),
            ..Default::default()
        };
        (engine, view, record, concurrency)
    }

    fn reserved_partial(
        engine: &Arc<LimitEngine>,
        view: &cc_lb_control::api_keys::principal_view::PrincipalView,
        record: &cc_lb_storage_api::StoredApiKeyRecord,
        method: &str,
        usage: Option<UsageSnapshot>,
    ) -> Partial {
        let Ok(reservation) = engine.reserve(
            view,
            record,
            "ws-accounting-principal",
            "gpt-5-codex",
            Some(100),
            0,
            Some(200),
        ) else {
            panic!("accounting fixture must admit its initial reservation");
        };
        let mut partial = Partial {
            reservation_id: Some(reservation.id().to_owned()),
            cost_micros: usage.as_ref().map(|_| 25),
            priced_seen: usage.is_some(),
            ..Default::default()
        };
        reservation.forget();
        merge(
            &mut partial,
            LifecycleEvent::ParseCompleted {
                event_id: eid("ws-accounting"),
                result: Ok(cc_lb_lifecycle::ParseInfo {
                    path: "/v1/responses".to_owned(),
                    method: method.to_owned(),
                    model: Some("gpt-5-codex".to_owned()),
                    stream: true,
                    ..Default::default()
                }),
            },
        );
        if let Some(usage) = usage {
            merge(
                &mut partial,
                LifecycleEvent::UsageObserved {
                    event_id: eid("ws-accounting"),
                    usage,
                    source: UsageSource::NonStreamBody,
                },
            );
        }
        partial
    }

    fn remaining_tokens(
        engine: &LimitEngine,
        record: &cc_lb_storage_api::StoredApiKeyRecord,
    ) -> String {
        let headers = engine.headers_for(&record.key_hash_b64, "ws-accounting-principal");
        let Some((_, remaining)) = headers
            .into_iter()
            .find(|(name, _)| name == "anthropic-ratelimit-tokens-remaining")
        else {
            panic!("configured token limit must produce a remaining header");
        };
        remaining
    }

    #[test]
    fn stream_success_usage_presence_preserves_reconciliation_measurement() {
        let event_id = eid("stream-success-usage-presence");
        let mut partial = Partial::default();

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: event_id.clone(),
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot {
                        input_tokens: 99,
                        output_tokens: 101,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
        );
        assert!(!partial.usage_seen);

        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: event_id.clone(),
                usage: UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                },
                source: UsageSource::MessageDelta,
            },
        );
        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: event_id.clone(),
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot {
                        input_tokens: 99,
                        output_tokens: 101,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
        );
        assert!(partial.usage_seen);
        assert_eq!(partial.usage.input_tokens, 7);
        assert_eq!(partial.usage.output_tokens, 11);

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id,
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot::default(),
                    usage_present: true,
                    ..Default::default()
                }),
            },
        );
        assert!(partial.usage_seen);
        assert_eq!(partial.usage, UsageSnapshot::default());
    }

    #[test]
    fn websocket_interrupted_turn_reconciles_observed_usage_and_cost_once() {
        use cc_lb_control::api_keys::limit_engine::RejectReason;

        for reason in [
            TerminationReason::Dropped,
            TerminationReason::ErrorCode("client_closed_request".to_owned()),
            TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
        ] {
            let (engine, view, record, concurrency) = accounting_fixture();
            let partial = reserved_partial(
                &engine,
                &view,
                &record,
                "GET",
                Some(UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                }),
            );
            let Some(reservation_id) = partial.reservation_id.clone() else {
                panic!("the turn must retain its reservation identity");
            };
            assert_eq!(remaining_tokens(&engine, &record), "900");
            assert_eq!(concurrency.current(&record.key_hash_b64), 1);

            finalize(engine.as_ref(), partial, &reason);

            assert_eq!(remaining_tokens(&engine, &record), "982");
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            assert!(!engine.reconcile_by_id(&reservation_id, 7, 11, Some(25)));
            assert!(!engine.refund_by_id(&reservation_id));
            assert_eq!(remaining_tokens(&engine, &record), "982");
            assert!(matches!(
                engine.reserve(
                    &view,
                    &record,
                    "ws-accounting-principal",
                    "gpt-5-codex",
                    Some(0),
                    0,
                    Some(976),
                ),
                Err(RejectReason::CostRateLimit)
            ));
        }
    }

    #[test]
    fn provider_scoped_websocket_failure_reconciles_measured_usage() {
        for path in [
            "/xai/v1/responses",
            "/v1/asr/realtime",
            "/v1/voice/realtime",
        ] {
            let (engine, view, record, concurrency) = accounting_fixture();
            let mut partial = reserved_partial(
                &engine,
                &view,
                &record,
                "GET",
                Some(UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                }),
            );
            merge(
                &mut partial,
                LifecycleEvent::ParseCompleted {
                    event_id: eid("ws-accounting"),
                    result: Ok(cc_lb_lifecycle::ParseInfo {
                        path: path.to_owned(),
                        method: "GET".to_owned(),
                        stream: true,
                        ..Default::default()
                    }),
                },
            );

            finalize(
                engine.as_ref(),
                partial,
                &TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
            );

            assert_eq!(remaining_tokens(&engine, &record), "982", "{path}");
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
        }
    }

    #[test]
    fn websocket_interrupted_turn_without_usage_refunds_and_releases_once() {
        let (engine, view, record, concurrency) = accounting_fixture();
        let partial = reserved_partial(&engine, &view, &record, "GET", None);
        let Some(reservation_id) = partial.reservation_id.clone() else {
            panic!("the turn must retain its reservation identity");
        };
        assert_eq!(concurrency.current(&record.key_hash_b64), 1);

        finalize(engine.as_ref(), partial, &TerminationReason::Dropped);

        assert_eq!(remaining_tokens(&engine, &record), "1000");
        assert_eq!(concurrency.current(&record.key_hash_b64), 0);
        assert!(!engine.refund_by_id(&reservation_id));
        assert!(!engine.reconcile_by_id(&reservation_id, 0, 0, Some(0)));
        assert_eq!(remaining_tokens(&engine, &record), "1000");
    }

    #[test]
    fn http_responses_error_keeps_existing_full_refund_policy() {
        let (engine, view, record, concurrency) = accounting_fixture();
        let partial = reserved_partial(
            &engine,
            &view,
            &record,
            "POST",
            Some(UsageSnapshot {
                input_tokens: 7,
                output_tokens: 11,
                ..Default::default()
            }),
        );

        finalize(
            engine.as_ref(),
            partial,
            &TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
        );

        assert_eq!(remaining_tokens(&engine, &record), "1000");
        assert_eq!(concurrency.current(&record.key_hash_b64), 0);
    }

    #[test]
    fn websocket_failed_usage_waits_for_background_price_before_settlement() {
        let (engine, view, record, concurrency) = accounting_fixture();
        let mut partial = reserved_partial(
            &engine,
            &view,
            &record,
            "GET",
            Some(UsageSnapshot {
                input_tokens: 7,
                output_tokens: 11,
                ..Default::default()
            }),
        );
        partial.cost_micros = None;
        partial.priced_seen = false;
        let event_id = eid("ws-delayed-price");
        let mut partials = HashMap::from([(event_id.clone(), partial)]);
        handle_event(
            engine.as_ref(),
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: event_id.clone(),
                reason: TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
                client_status: 502,
                duration_ms: 20,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            },
        );
        assert_eq!(concurrency.current(&record.key_hash_b64), 1);
        assert_eq!(remaining_tokens(&engine, &record), "900");
        assert!(partials.contains_key(&event_id));

        handle_event(
            engine.as_ref(),
            &mut partials,
            16,
            LifecycleEvent::Priced {
                event_id: event_id.clone(),
                cost: cc_lb_request_log::CostBreakdown {
                    total_micros: Some(25),
                    ..Default::default()
                },
            },
        );
        assert!(!partials.contains_key(&event_id));
        assert_eq!(concurrency.current(&record.key_hash_b64), 0);
        assert_eq!(remaining_tokens(&engine, &record), "982");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn authoritative_mode_skips_when_reservation_unknown() {
        let (tx, rx) = mpsc::channel(16);
        let engine = build_engine();
        let handle = spawn_lifecycle_limit_reconcile_subscriber(rx, engine.clone());

        tx.send(LifecycleEvent::LimitDecision {
            event_id: eid("evt-2"),
            decision: LimitDecisionKind::Reserved {
                reservation_id: "unknown-id".to_owned(),
                amount: 100,
                limit_reserve_ms: None,
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UsageObserved {
            event_id: eid("evt-2"),
            usage: UsageSnapshot {
                input_tokens: 5,
                output_tokens: 10,
                ..Default::default()
            },
            source: UsageSource::NonStreamBody,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("evt-2"),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 20,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn non_success_termination_with_released_reservation_is_noop() {
        let (tx, rx) = mpsc::channel(16);
        let engine = build_engine();
        let handle = spawn_lifecycle_limit_reconcile_subscriber(rx, engine.clone());

        tx.send(LifecycleEvent::LimitDecision {
            event_id: eid("evt-3"),
            decision: LimitDecisionKind::Reserved {
                reservation_id: "res-3".to_owned(),
                amount: 100,
                limit_reserve_ms: None,
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("evt-3"),
            reason: TerminationReason::ErrorCode("upstream_5xx".into()),
            client_status: 500,
            duration_ms: 20,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminated_without_reservation_id_does_not_panic() {
        let (tx, rx) = mpsc::channel(16);
        let engine = build_engine();
        let handle = spawn_lifecycle_limit_reconcile_subscriber(rx, engine.clone());

        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("orphan"),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 1,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;
    }

    struct CountingSettlement<'a> {
        engine: &'a LimitEngine,
        refunds: std::cell::Cell<usize>,
        commits: std::cell::Cell<usize>,
        reconciles: std::cell::Cell<usize>,
    }

    impl ReservationSettlement for CountingSettlement<'_> {
        fn refund_by_id(&self, id: &str) -> bool {
            self.refunds.set(self.refunds.get() + 1);
            self.engine.refund_by_id(id)
        }

        fn commit_reserved_by_id(&self, id: &str) -> bool {
            self.commits.set(self.commits.get() + 1);
            self.engine.commit_reserved_by_id(id)
        }

        fn reconcile_by_id(&self, id: &str, input: u64, output: u64, cost: Option<i64>) -> bool {
            self.reconciles.set(self.reconciles.get() + 1);
            self.engine.reconcile_by_id(id, input, output, cost)
        }

        fn touch_by_id(&self, id: &str) -> bool {
            self.engine.touch_reservation_by_id(id)
        }
    }

    fn terminal_event(event_id: &str, reason: TerminationReason) -> LifecycleEvent {
        let client_status = if matches!(reason, TerminationReason::Success) {
            200
        } else {
            502
        };
        LifecycleEvent::RequestTerminated {
            event_id: event_id.to_owned(),
            reason,
            client_status,
            duration_ms: 20,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        }
    }

    #[test]
    fn real_settlement_invokes_exactly_one_refund_or_reconcile_per_terminal_turn() {
        for (method, measured, reason) in [
            ("GET", true, TerminationReason::Dropped),
            (
                "GET",
                true,
                TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
            ),
            ("GET", true, TerminationReason::Success),
            ("GET", false, TerminationReason::Dropped),
            ("GET", false, TerminationReason::Success),
            (
                "POST",
                true,
                TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
            ),
        ] {
            let (engine, view, record, concurrency) = accounting_fixture();
            let usage = measured.then_some(UsageSnapshot {
                input_tokens: 7,
                output_tokens: 11,
                ..Default::default()
            });
            let partial = reserved_partial(&engine, &view, &record, method, usage);
            let reservation_id = partial.reservation_id.clone().unwrap();
            let observer = CountingSettlement {
                engine: engine.as_ref(),
                refunds: std::cell::Cell::new(0),
                commits: std::cell::Cell::new(0),
                reconciles: std::cell::Cell::new(0),
            };
            let event_id = "ws-exactly-once";
            let mut partials = HashMap::from([(event_id.to_owned(), partial)]);
            let terminal = terminal_event(event_id, reason.clone());
            handle_event(&observer, &mut partials, 16, terminal.clone());
            let reconciled =
                measured && (method == "GET" || matches!(reason, TerminationReason::Success));
            assert_eq!(observer.reconciles.get(), usize::from(reconciled));
            assert_eq!(observer.refunds.get(), usize::from(!reconciled));
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            assert_eq!(
                remaining_tokens(&engine, &record),
                if reconciled { "982" } else { "1000" }
            );
            assert!(!partials.contains_key(event_id));

            handle_event(&observer, &mut partials, 16, terminal);
            assert_eq!(
                observer.reconciles.get(),
                usize::from(reconciled),
                "terminal replay cannot reconcile twice"
            );
            assert_eq!(
                observer.refunds.get(),
                usize::from(!reconciled),
                "terminal replay cannot refund twice"
            );
            assert!(!engine.refund_by_id(&reservation_id));
            assert!(!engine.reconcile_by_id(&reservation_id, 7, 11, Some(25)));
            assert_eq!(
                remaining_tokens(&engine, &record),
                if reconciled { "982" } else { "1000" }
            );
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            let probe = engine.reserve(
                &view,
                &record,
                "ws-accounting-principal",
                "gpt-5-codex",
                Some(0),
                0,
                Some(1_000),
            );
            if reconciled {
                assert!(
                    matches!(
                        probe,
                        Err(cc_lb_control::api_keys::limit_engine::RejectReason::CostRateLimit)
                    ),
                    "measured cost remains charged after an interrupted WebSocket response"
                );
            } else {
                let probe = probe.expect("a full refund restores the exact cost budget");
                drop(probe);
            }
        }
    }
    #[test]
    fn returned_audio_without_token_counts_settles_by_its_price() {
        let closed = || TerminationReason::ErrorCode("client_closed_request".to_owned());
        let failed = || TerminationReason::ErrorCode("upstream_error".to_owned());
        // reason, price if it arrives, expected (reconciles, commits, refunds)
        for (reason, price, expected) in [
            (TerminationReason::Success, Some(Some(25)), (1, 0, 0)),
            (TerminationReason::Success, Some(None), (0, 0, 1)),
            (TerminationReason::Success, None, (1, 0, 0)),
            (closed(), Some(Some(25)), (1, 0, 0)),
            (closed(), Some(None), (0, 1, 0)),
            (failed(), Some(Some(25)), (0, 0, 1)),
        ] {
            let (engine, view, record, _) = accounting_fixture();
            let partial = reserved_partial(&engine, &view, &record, "POST", None);
            let observer = CountingSettlement {
                engine: engine.as_ref(),
                refunds: std::cell::Cell::new(0),
                commits: std::cell::Cell::new(0),
                reconciles: std::cell::Cell::new(0),
            };
            let event_id = "returned-audio".to_owned();
            let mut partials = HashMap::from([(event_id.clone(), partial)]);
            let mut terminal = terminal_event(&event_id, reason.clone());
            let LifecycleEvent::RequestTerminated { audio_returned, .. } = &mut terminal else {
                panic!("expected a terminal event");
            };
            *audio_returned = true;
            handle_event(&observer, &mut partials, 16, terminal);
            if let Some(fee) = price {
                let priced = LifecycleEvent::Priced {
                    event_id: event_id.clone(),
                    cost: cc_lb_request_log::CostBreakdown {
                        total_micros: fee,
                        audio_generations: fee.map(|_| 1),
                        ..Default::default()
                    },
                };
                handle_event(&observer, &mut partials, 16, priced);
            } else {
                let partial = partials.remove(&event_id).expect("waits for the price");
                finalize(&observer, partial, &reason);
            }
            assert_eq!(
                (
                    observer.reconciles.get(),
                    observer.commits.get(),
                    observer.refunds.get()
                ),
                expected,
                "{reason:?} {price:?}"
            );
        }
    }

    #[test]
    fn unknown_priced_cost_is_terminal_before_or_after_termination() {
        // `Priced { total_micros: None }` is an explicit completed-but-unknown
        // result, not an absent pricing event. It must not consume the grace
        // window or be converted into a known zero-cost settlement.
        for priced_before_termination in [true, false] {
            let (engine, view, record, concurrency) = accounting_fixture();
            let mut partial = reserved_partial(
                &engine,
                &view,
                &record,
                "GET",
                Some(UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                }),
            );
            partial.cost_micros = None;
            partial.priced_seen = false;
            let observer = CountingSettlement {
                engine: engine.as_ref(),
                refunds: std::cell::Cell::new(0),
                commits: std::cell::Cell::new(0),
                reconciles: std::cell::Cell::new(0),
            };
            let event_id = format!("unknown-priced-{priced_before_termination}");
            let mut partials = HashMap::from([(event_id.clone(), partial)]);
            let unknown_cost = LifecycleEvent::Priced {
                event_id: event_id.clone(),
                cost: cc_lb_request_log::CostBreakdown {
                    total_micros: None,
                    ..Default::default()
                },
            };

            if priced_before_termination {
                handle_event(&observer, &mut partials, 16, unknown_cost.clone());
            }
            handle_event(
                &observer,
                &mut partials,
                16,
                terminal_event(&event_id, TerminationReason::Success),
            );
            if !priced_before_termination {
                assert!(
                    partials.contains_key(&event_id),
                    "a completed unknown cost is the only event still needed for settlement"
                );
                handle_event(&observer, &mut partials, 16, unknown_cost);
            }

            assert!(
                !partials.contains_key(&event_id),
                "explicit unknown pricing must finalize without grace expiry"
            );
            assert_eq!(
                observer.reconciles.get(),
                1,
                "unknown completed cost settles the measured reservation exactly once"
            );
            assert_eq!(observer.refunds.get(), 0);
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            assert_eq!(remaining_tokens(&engine, &record), "982");
            assert_cost_budget(&engine, &view, &record, 200);
        }
    }
    #[test]
    fn known_zero_and_positive_prices_settle_without_waiting() {
        for known_cost in [0, 25] {
            let (engine, view, record, concurrency) = accounting_fixture();
            let mut partial = reserved_partial(
                &engine,
                &view,
                &record,
                "GET",
                Some(UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                }),
            );
            partial.cost_micros = Some(known_cost);
            let observer = CountingSettlement {
                engine: engine.as_ref(),
                refunds: std::cell::Cell::new(0),
                commits: std::cell::Cell::new(0),
                reconciles: std::cell::Cell::new(0),
            };
            let event_id = format!("known-priced-{known_cost}");
            let mut partials = HashMap::from([(event_id.clone(), partial)]);
            handle_event(
                &observer,
                &mut partials,
                16,
                LifecycleEvent::Priced {
                    event_id: event_id.clone(),
                    cost: cc_lb_request_log::CostBreakdown {
                        total_micros: Some(known_cost),
                        ..Default::default()
                    },
                },
            );
            handle_event(
                &observer,
                &mut partials,
                16,
                terminal_event(&event_id, TerminationReason::Success),
            );

            assert!(!partials.contains_key(&event_id));
            assert_eq!(observer.reconciles.get(), 1);
            assert_eq!(observer.refunds.get(), 0);
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            assert_cost_budget(&engine, &view, &record, known_cost);
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn grace_expired_without_priced_keeps_estimate_and_ignores_late_events() {
        for (method, reason) in [
            ("POST", TerminationReason::Success),
            ("GET", TerminationReason::Dropped),
            (
                "GET",
                TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
            ),
        ] {
            let (engine, view, record, concurrency) = accounting_fixture();
            let mut partial = reserved_partial(
                &engine,
                &view,
                &record,
                method,
                Some(UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                }),
            );
            partial.cost_micros = None;
            partial.priced_seen = false;
            let reservation_id = partial.reservation_id.clone().unwrap();
            let event_id = "grace-expired-unknown";
            let mut partials = HashMap::from([(event_id.to_owned(), partial)]);
            let terminal = terminal_event(event_id, reason);
            handle_event(engine.as_ref(), &mut partials, 16, terminal.clone());
            assert!(partials.contains_key(event_id));
            assert_eq!(concurrency.current(&record.key_hash_b64), 1);
            assert_eq!(remaining_tokens(&engine, &record), "900");

            tokio::time::advance(FINALIZATION_GRACE - Duration::from_millis(1)).await;
            flush_expired_terminations(&engine, &mut partials);
            assert!(partials.contains_key(event_id));
            assert_eq!(concurrency.current(&record.key_hash_b64), 1);
            tokio::time::advance(Duration::from_millis(1)).await;
            flush_expired_terminations(&engine, &mut partials);
            assert!(!partials.contains_key(event_id));
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            assert_eq!(remaining_tokens(&engine, &record), "982");
            assert_cost_budget(&engine, &view, &record, 200);

            for late_cost in [Some(0), Some(25), None] {
                handle_event(
                    engine.as_ref(),
                    &mut partials,
                    16,
                    LifecycleEvent::Priced {
                        event_id: event_id.to_owned(),
                        cost: cc_lb_request_log::CostBreakdown {
                            total_micros: late_cost,
                            ..Default::default()
                        },
                    },
                );
                handle_event(engine.as_ref(), &mut partials, 16, terminal.clone());
                handle_event(engine.as_ref(), &mut partials, 16, terminal.clone());
                flush_expired_terminations(&engine, &mut partials);
                assert!(!partials.contains_key(event_id));
                assert!(!engine.refund_by_id(&reservation_id));
                assert!(!engine.reconcile_by_id(&reservation_id, 7, 11, late_cost));
                assert_eq!(concurrency.current(&record.key_hash_b64), 0);
                assert_eq!(remaining_tokens(&engine, &record), "982");
                assert_cost_budget(&engine, &view, &record, 200);
            }
        }
    }

    #[test]
    fn unknown_pricing_preserves_http_refunds_and_measured_websocket_interruptions() {
        for (method, measured, reason) in [
            ("POST", false, TerminationReason::Success),
            ("POST", false, TerminationReason::Dropped),
            (
                "POST",
                true,
                TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
            ),
            ("GET", false, TerminationReason::Dropped),
            ("GET", true, TerminationReason::Dropped),
            (
                "GET",
                true,
                TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
            ),
        ] {
            let (engine, view, record, concurrency) = accounting_fixture();
            let mut partial = reserved_partial(
                &engine,
                &view,
                &record,
                method,
                measured.then_some(UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                }),
            );
            partial.cost_micros = None;
            partial.priced_seen = false;
            let reservation_id = partial.reservation_id.clone().unwrap();
            let observer = CountingSettlement {
                engine: engine.as_ref(),
                refunds: std::cell::Cell::new(0),
                commits: std::cell::Cell::new(0),
                reconciles: std::cell::Cell::new(0),
            };
            let event_id = "unknown-pricing-policy";
            let mut partials = HashMap::from([(event_id.to_owned(), partial)]);
            handle_event(
                &observer,
                &mut partials,
                16,
                LifecycleEvent::Priced {
                    event_id: event_id.to_owned(),
                    cost: cc_lb_request_log::CostBreakdown {
                        total_micros: None,
                        ..Default::default()
                    },
                },
            );
            let terminal = terminal_event(event_id, reason);
            handle_event(&observer, &mut partials, 16, terminal.clone());
            handle_event(&observer, &mut partials, 16, terminal);
            let reconciled = method == "GET" && measured;
            assert!(!partials.contains_key(event_id));
            assert_eq!(observer.reconciles.get(), usize::from(reconciled));
            assert_eq!(observer.refunds.get(), usize::from(!reconciled));
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            assert_eq!(
                remaining_tokens(&engine, &record),
                if reconciled { "982" } else { "1000" }
            );
            assert_cost_budget(&engine, &view, &record, if reconciled { 200 } else { 0 });
            assert!(!engine.refund_by_id(&reservation_id));
            assert!(!engine.reconcile_by_id(&reservation_id, 7, 11, Some(0)));
            assert_eq!(concurrency.current(&record.key_hash_b64), 0);
            assert_cost_budget(&engine, &view, &record, if reconciled { 200 } else { 0 });
        }
    }

    fn assert_cost_budget(
        engine: &Arc<LimitEngine>,
        view: &cc_lb_control::api_keys::principal_view::PrincipalView,
        record: &cc_lb_storage_api::StoredApiKeyRecord,
        charged: i64,
    ) {
        let remaining = 1_000 - charged;
        let probe = engine
            .reserve(
                view,
                record,
                "ws-accounting-principal",
                "gpt-5-codex",
                Some(0),
                0,
                Some(remaining),
            )
            .expect("the exact remaining cost budget must be usable");
        drop(probe);
        if charged > 0 {
            assert!(matches!(
                engine.reserve(
                    view,
                    record,
                    "ws-accounting-principal",
                    "gpt-5-codex",
                    Some(0),
                    0,
                    Some(remaining + 1),
                ),
                Err(cc_lb_control::api_keys::limit_engine::RejectReason::CostRateLimit)
            ));
        }
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn request_activity_forwards_touch_to_reservation_and_respects_max_ttl() {
        let (engine, view, record, _concurrency) = accounting_fixture();
        let mut partials = HashMap::new();
        let idle_ttl = Duration::from_secs(300);
        let max_ttl = Duration::from_secs(900);

        // Unknown event_id must not create a zombie partial.
        handle_event(
            engine.as_ref(),
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: eid("unknown-reconcile"),
            },
        );
        assert!(!partials.contains_key("unknown-reconcile"));

        let res = engine
            .reserve(
                &view,
                &record,
                "ws-accounting-principal",
                "gpt-5-codex",
                Some(100),
                0,
                Some(200),
            )
            .expect("reserve fixture");
        let res_id = res.id().to_owned();
        res.forget();
        let active_id = eid("reconcile-active");
        handle_event(
            engine.as_ref(),
            &mut partials,
            16,
            LifecycleEvent::LimitDecision {
                event_id: active_id.clone(),
                decision: LimitDecisionKind::Reserved {
                    reservation_id: res_id.clone(),
                    amount: 100,
                    limit_reserve_ms: None,
                },
            },
        );

        // Advance past idle_ttl in 120s steps with RequestActivity heartbeats.
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(120)).await;
            handle_event(
                engine.as_ref(),
                &mut partials,
                16,
                LifecycleEvent::RequestActivity {
                    event_id: active_id.clone(),
                },
            );
            sweep_orphans(&mut partials, idle_ttl, max_ttl);
            assert!(partials.contains_key(&active_id));
        }
        // Reservation record must also remain live on LimitEngine via forwarded touch_by_id
        // and settle cleanly when finalized later.
        assert!(engine.touch_reservation_by_id(&res_id));
        assert!(engine.reconcile_by_id(&res_id, 10, 20, Some(0)));

        // Continuously touched partial still expires once age >= max_ttl.
        for _ in 0..6 {
            tokio::time::advance(Duration::from_secs(120)).await;
            handle_event(
                engine.as_ref(),
                &mut partials,
                16,
                LifecycleEvent::RequestActivity {
                    event_id: active_id.clone(),
                },
            );
        }
        sweep_orphans(&mut partials, idle_ttl, max_ttl);
        assert!(!partials.contains_key(&active_id));
    }

    #[test]
    fn http_client_closed_with_usage_waits_for_priced_and_reconciles() {
        let (engine, view, record, concurrency) = accounting_fixture();
        let mut partial = reserved_partial(
            &engine,
            &view,
            &record,
            "POST",
            Some(UsageSnapshot {
                input_tokens: 15,
                output_tokens: 25,
                ..Default::default()
            }),
        );
        partial.cost_micros = None;
        partial.priced_seen = false;
        let reservation_id = partial.reservation_id.clone().unwrap();
        let observer = CountingSettlement {
            engine: engine.as_ref(),
            refunds: std::cell::Cell::new(0),
            commits: std::cell::Cell::new(0),
            reconciles: std::cell::Cell::new(0),
        };
        let event_id = "http-499-usage";
        let mut partials = HashMap::from([(event_id.to_owned(), partial)]);

        handle_event(
            &observer,
            &mut partials,
            16,
            terminal_event(
                event_id,
                TerminationReason::ErrorCode("client_closed_request".to_owned()),
            ),
        );
        assert_eq!(
            observer.reconciles.get(),
            0,
            "should wait briefly for asynchronous Priced event"
        );
        assert_eq!(observer.refunds.get(), 0);

        handle_event(
            &observer,
            &mut partials,
            16,
            LifecycleEvent::Priced {
                event_id: event_id.to_owned(),
                cost: cc_lb_request_log::CostBreakdown {
                    input_micros: Some(15),
                    output_micros: Some(25),
                    total_micros: Some(40),
                    ..Default::default()
                },
            },
        );
        assert_eq!(observer.reconciles.get(), 1);
        assert_eq!(observer.refunds.get(), 0);
        assert_eq!(observer.commits.get(), 0);
        assert_eq!(concurrency.current(&record.key_hash_b64), 0);
        assert!(!engine.refund_by_id(&reservation_id));
        assert_eq!(remaining_tokens(&engine, &record), "960");
    }

    #[test]
    fn http_client_closed_without_usage_commits_if_handed_off_or_noop_if_raii_refunded() {
        // Case 1: handed off after content started without usage -> commit_reserved_by_id.
        let (engine, view, record, concurrency) = accounting_fixture();
        let res = engine
            .reserve(
                &view,
                &record,
                "ws-accounting-principal",
                "gpt-5-codex",
                Some(100),
                0,
                Some(200),
            )
            .unwrap();
        let res_id = res.id().to_owned();
        res.handoff_after_response();
        assert_eq!(concurrency.current(&record.key_hash_b64), 0);

        let observer = CountingSettlement {
            engine: engine.as_ref(),
            refunds: std::cell::Cell::new(0),
            commits: std::cell::Cell::new(0),
            reconciles: std::cell::Cell::new(0),
        };
        let event_id = "http-499-content-no-usage";
        let mut partial = Partial::new(Instant::now());
        partial.reservation_id = Some(res_id.clone());
        let mut partials = HashMap::from([(event_id.to_owned(), partial)]);

        handle_event(
            &observer,
            &mut partials,
            16,
            terminal_event(
                event_id,
                TerminationReason::ErrorCode("client_closed_request".to_owned()),
            ),
        );
        assert_eq!(observer.commits.get(), 1);
        assert_eq!(observer.refunds.get(), 0);
        assert_eq!(observer.reconciles.get(), 0);
        assert_eq!(remaining_tokens(&engine, &record), "900");

        // Case 2: RAII already refunded before handoff -> commit_reserved_by_id is no-op.
        let (engine2, view2, record2, concurrency2) = accounting_fixture();
        let res2 = engine2
            .reserve(
                &view2,
                &record2,
                "ws-accounting-principal",
                "gpt-5-codex",
                Some(100),
                0,
                Some(200),
            )
            .unwrap();
        let res_id2 = res2.id().to_owned();
        drop(res2);
        assert_eq!(concurrency2.current(&record2.key_hash_b64), 0);
        assert_eq!(remaining_tokens(&engine2, &record2), "1000");

        let observer2 = CountingSettlement {
            engine: engine2.as_ref(),
            refunds: std::cell::Cell::new(0),
            commits: std::cell::Cell::new(0),
            reconciles: std::cell::Cell::new(0),
        };
        let event_id2 = "http-499-pre-content";
        let mut partial2 = Partial::new(Instant::now());
        partial2.reservation_id = Some(res_id2.clone());
        let mut partials2 = HashMap::from([(event_id2.to_owned(), partial2)]);

        handle_event(
            &observer2,
            &mut partials2,
            16,
            terminal_event(
                event_id2,
                TerminationReason::ErrorCode("client_closed_request".to_owned()),
            ),
        );
        assert_eq!(observer2.commits.get(), 1);
        assert!(!engine2.commit_reserved_by_id(&res_id2));
        assert_eq!(remaining_tokens(&engine2, &record2), "1000");
    }

    #[test]
    fn http_upstream_stream_error_still_refunds_in_full() {
        let (engine, view, record, concurrency) = accounting_fixture();
        let partial = reserved_partial(
            &engine,
            &view,
            &record,
            "POST",
            Some(UsageSnapshot {
                input_tokens: 15,
                output_tokens: 25,
                ..Default::default()
            }),
        );
        let observer = CountingSettlement {
            engine: engine.as_ref(),
            refunds: std::cell::Cell::new(0),
            commits: std::cell::Cell::new(0),
            reconciles: std::cell::Cell::new(0),
        };
        let event_id = "http-upstream-error";
        let mut partials = HashMap::from([(event_id.to_owned(), partial)]);

        handle_event(
            &observer,
            &mut partials,
            16,
            terminal_event(
                event_id,
                TerminationReason::ErrorCode("upstream_stream_error".to_owned()),
            ),
        );
        assert_eq!(observer.refunds.get(), 1);
        assert_eq!(observer.commits.get(), 0);
        assert_eq!(observer.reconciles.get(), 0);
        assert_eq!(concurrency.current(&record.key_hash_b64), 0);
        assert_eq!(remaining_tokens(&engine, &record), "1000");
    }
}
