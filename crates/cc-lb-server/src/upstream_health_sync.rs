use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cc_lb_engine::{
    HealthDegradationReason, HealthTransitionSink, LaneAState, ModelCooldownKey,
    PeerHealthSnapshot, UpstreamAvailability, UpstreamHealthTransition,
};
use cc_lb_storage_api::{
    ChangeChannel, ModelCooldownNotice, ProbeLeaseResult, Storage, UpstreamHealthSnapshot,
    UpstreamHealthStateStore, UpstreamHealthUpsert, decode_upstream_health_notify_payload,
};
use tokio::sync::{Notify, broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PROBE_LEASE_POLL_INTERVAL: Duration = Duration::from_secs(1);
const NOTIFIER_RESUBSCRIBE_BACKOFF: Duration = Duration::from_millis(250);
/// Model cooldowns waiting to be sent. Peers learn dropped ones from their own 429.
const MODEL_COOLDOWN_QUEUE: usize = 256;
const MODEL_COOLDOWN_BATCH: usize = 16;

pub(crate) fn to_peer_snapshot(snapshot: UpstreamHealthSnapshot) -> PeerHealthSnapshot {
    PeerHealthSnapshot {
        upstream_id: snapshot.upstream_id,
        version: snapshot.version,
        lane_a_state: LaneAState::from_u8(snapshot.lane_a_state),
        demoted_remaining_ms: snapshot.demoted_remaining_ms,
        rate_limited_remaining_ms: snapshot.rate_limited_remaining_ms,
        failure_streak: snapshot.failure_streak,
        reason: HealthDegradationReason::from_u8(snapshot.last_reason),
        probe_lease_owner: snapshot.probe_lease_owner,
        probe_lease_remaining_ms: snapshot.probe_lease_remaining_ms,
    }
}

pub(crate) fn to_upsert(transition: &UpstreamHealthTransition) -> UpstreamHealthUpsert {
    UpstreamHealthUpsert {
        upstream_id: transition.upstream_id,
        lane_a_state: transition.lane_a_state as u8,
        demoted_remaining_ms: transition.demoted_remaining_ms,
        rate_limited_remaining_ms: transition.rate_limited_remaining_ms,
        failure_streak: transition.failure_streak,
        last_reason: transition.reason as u8,
        clear_probe_lease: transition.clear_probe_lease,
        update_lane_a: transition.update_lane_a,
        update_rate_limit: transition.update_rate_limit,
    }
}

/// Non-blocking transition sink that coalesces rapid state transitions per upstream ID and
/// notifies the background storage writer without blocking the proxy request path.
#[derive(Default)]
pub struct PendingTransitionQueue {
    pending: HashMap<Uuid, UpstreamHealthTransition>,
    flushed_seq: HashMap<Uuid, u64>,
}

impl PendingTransitionQueue {
    pub fn enqueue(&mut self, mut event: UpstreamHealthTransition) -> bool {
        let flushed = self
            .flushed_seq
            .get(&event.upstream_id)
            .copied()
            .unwrap_or(0);
        if event.local_seq <= flushed {
            return false;
        }
        match self.pending.get_mut(&event.upstream_id) {
            Some(existing) if event.local_seq <= existing.local_seq => {
                existing.update_lane_a |= event.update_lane_a;
                existing.update_rate_limit |= event.update_rate_limit;
                existing.clear_probe_lease |= event.clear_probe_lease;
            }
            Some(existing) => {
                event.update_lane_a |= existing.update_lane_a;
                event.update_rate_limit |= existing.update_rate_limit;
                event.clear_probe_lease |= existing.clear_probe_lease;
                *existing = event;
            }
            None => {
                self.pending.insert(event.upstream_id, event);
            }
        }
        true
    }

    pub fn record_flushed(&mut self, upstream_id: Uuid, local_seq: u64) {
        let entry = self.flushed_seq.entry(upstream_id).or_insert(0);
        *entry = (*entry).max(local_seq);
    }

    pub fn take_batch(&mut self) -> HashMap<Uuid, UpstreamHealthTransition> {
        std::mem::take(&mut self.pending)
            .into_iter()
            .filter(|(id, t)| t.local_seq > self.flushed_seq.get(id).copied().unwrap_or(0))
            .collect()
    }
}

pub type PendingTransitions = Arc<Mutex<PendingTransitionQueue>>;

pub struct SyncHealthTransitionSink {
    pending: PendingTransitions,
    notify: Arc<Notify>,
    admitted: Arc<Notify>,
    /// `None` when the store cannot reach other replicas.
    model_cooldowns: Option<mpsc::Sender<ModelCooldownKey>>,
}

impl SyncHealthTransitionSink {
    fn new(
        model_cooldowns: Option<mpsc::Sender<ModelCooldownKey>>,
        admitted: Arc<Notify>,
    ) -> (Arc<Self>, PendingTransitions, Arc<Notify>) {
        let pending = Arc::new(Mutex::new(PendingTransitionQueue::default()));
        let notify = Arc::new(Notify::new());
        let sink = Arc::new(Self {
            pending: Arc::clone(&pending),
            notify: Arc::clone(&notify),
            admitted,
            model_cooldowns,
        });
        (sink, pending, notify)
    }
}

impl HealthTransitionSink for SyncHealthTransitionSink {
    fn on_transition(&self, event: UpstreamHealthTransition) {
        let enqueued = {
            let mut queue = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            queue.enqueue(event)
        };
        if enqueued {
            self.notify.notify_one();
        }
    }

    fn on_model_cooldown(&self, key: ModelCooldownKey) {
        if let Some(queue) = &self.model_cooldowns
            && queue.try_send(key).is_err()
        {
            tracing::debug!("model cooldown queue is full; peers will learn from their own 429");
        }
    }

    fn on_upstreams_admitted(&self) {
        self.admitted.notify_one();
    }
}

pub struct UpstreamHealthSyncHandle {
    cancel: CancellationToken,
    writer_task: JoinHandle<()>,
    listener_task: JoinHandle<()>,
    probe_lease_task: JoinHandle<()>,
    model_cooldown_task: Option<JoinHandle<()>>,
}

impl UpstreamHealthSyncHandle {
    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.writer_task.await;
        let _ = self.listener_task.await;
        let _ = self.probe_lease_task.await;
        if let Some(task) = self.model_cooldown_task {
            let _ = task.await;
        }
    }
}

pub fn spawn_upstream_health_sync(
    availability: Arc<UpstreamAvailability>,
    storage: Arc<dyn Storage>,
) -> UpstreamHealthSyncHandle {
    let cancel = CancellationToken::new();
    let (model_cooldowns, model_cooldown_task) = match storage.subscribe_model_cooldowns() {
        Some(incoming) => {
            let (queue, outgoing) = mpsc::channel(MODEL_COOLDOWN_QUEUE);
            let task = tokio::spawn(run_model_cooldown_task(
                Arc::clone(&availability),
                Arc::clone(&storage),
                outgoing,
                incoming,
                cancel.clone(),
            ));
            (Some(queue), Some(task))
        }
        None => (None, None),
    };
    let admitted = Arc::new(Notify::new());
    let (sink, pending, notify) =
        SyncHealthTransitionSink::new(model_cooldowns, Arc::clone(&admitted));
    availability.set_transition_sink(Some(sink));
    let writer_task = tokio::spawn(run_coalescing_writer_task(
        Arc::clone(&availability),
        Arc::clone(&storage),
        pending,
        notify,
        cancel.clone(),
    ));
    let listener_task = tokio::spawn(run_notifier_listener_task(
        Arc::clone(&availability),
        Arc::clone(&storage),
        admitted,
        cancel.clone(),
    ));
    let probe_lease_task =
        tokio::spawn(run_probe_lease_task(availability, storage, cancel.clone()));

    UpstreamHealthSyncHandle {
        cancel,
        writer_task,
        listener_task,
        probe_lease_task,
        model_cooldown_task,
    }
}

/// Exchanges model cooldowns with other replicas. Sending and receiving are independent,
/// so a stalled database cannot hold back a peer's notice.
async fn run_model_cooldown_task(
    availability: Arc<UpstreamAvailability>,
    storage: Arc<dyn Storage>,
    mut outgoing: mpsc::Receiver<ModelCooldownKey>,
    mut incoming: broadcast::Receiver<ModelCooldownNotice>,
    cancel: CancellationToken,
) {
    let origin = Uuid::new_v4();
    let send = async {
        let mut queued = Vec::with_capacity(MODEL_COOLDOWN_BATCH);
        while outgoing.recv_many(&mut queued, MODEL_COOLDOWN_BATCH).await != 0 {
            // Read the time left now: the queue may have waited on a slow database, and a
            // success may have cleared the cooldown since.
            let notices: Vec<_> = queued
                .drain(..)
                .filter_map(|key| {
                    let remaining_ms = availability.confirmed_model_cooldown_ms(key);
                    (remaining_ms > 0).then_some(ModelCooldownNotice {
                        origin,
                        key: key.0,
                        remaining_ms,
                    })
                })
                .collect();
            if notices.is_empty() {
                continue;
            }
            if let Err(error) = storage.publish_model_cooldowns(&notices).await {
                tracing::warn!(error = %error, "failed to share model cooldowns with replicas");
            }
        }
    };
    let receive = async {
        loop {
            match incoming.recv().await {
                Ok(notice) if notice.origin == origin => {}
                Ok(notice) => availability.apply_peer_model_cooldown(
                    ModelCooldownKey(notice.key),
                    Duration::from_millis(notice.remaining_ms),
                ),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    };
    tokio::select! {
        _ = cancel.cancelled() => {}
        _ = async { tokio::join!(send, receive) } => {}
    }
}

pub async fn hydrate_from_store(
    availability: &UpstreamAvailability,
    store: &dyn UpstreamHealthStateStore,
) {
    match store.list_active_upstream_health().await {
        Ok(records) => {
            let peers: Vec<PeerHealthSnapshot> =
                records.into_iter().map(to_peer_snapshot).collect();
            availability.hydrate_from_peers(&peers);
        }
        Err(error) => {
            tracing::warn!(error = %error, "failed to hydrate upstream health state from storage");
        }
    }
}

async fn flush_pending_batch(
    availability: &UpstreamAvailability,
    store: &dyn UpstreamHealthStateStore,
    pending: &PendingTransitions,
) -> bool {
    let batch = {
        let mut queue = pending.lock().unwrap_or_else(|e| e.into_inner());
        queue.take_batch()
    };
    let mut any_failed = false;
    for (upstream_id, transition) in batch {
        let upsert = to_upsert(&transition);
        match store.upsert_upstream_health(&upsert).await {
            Ok(snapshot) => {
                {
                    let mut queue = pending.lock().unwrap_or_else(|e| e.into_inner());
                    queue.record_flushed(upstream_id, transition.local_seq);
                }
                let all_committed =
                    availability.mark_local_seq_committed(upstream_id, transition.local_seq);
                if all_committed {
                    availability.apply_peer_snapshot(to_peer_snapshot(snapshot));
                } else {
                    availability.record_committed_peer_version(upstream_id, snapshot.version);
                }
            }
            Err(error) => {
                any_failed = true;
                {
                    let mut queue = pending.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = queue.enqueue(transition);
                }
                tracing::warn!(
                    upstream_id = %upstream_id,
                    error = %error,
                    "failed to persist upstream health transition; queued for retry"
                );
            }
        }
    }
    any_failed
}

async fn run_coalescing_writer_task(
    availability: Arc<UpstreamAvailability>,
    storage: Arc<dyn Storage>,
    pending: PendingTransitions,
    notify: Arc<Notify>,
    cancel: CancellationToken,
) {
    const RETRY_BACKOFF: Duration = Duration::from_secs(1);
    let mut needs_retry = false;
    loop {
        if needs_retry {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = flush_pending_batch(&availability, &*storage, &pending).await;
                    return;
                }
                _ = notify.notified() => {
                    needs_retry = flush_pending_batch(&availability, &*storage, &pending).await;
                }
                _ = tokio::time::sleep(RETRY_BACKOFF) => {
                    needs_retry = flush_pending_batch(&availability, &*storage, &pending).await;
                }
            }
        } else {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = flush_pending_batch(&availability, &*storage, &pending).await;
                    return;
                }
                _ = notify.notified() => {
                    needs_retry = flush_pending_batch(&availability, &*storage, &pending).await;
                }
            }
        }
    }
}

async fn run_notifier_listener_task(
    availability: Arc<UpstreamAvailability>,
    storage: Arc<dyn Storage>,
    admitted: Arc<Notify>,
    cancel: CancellationToken,
) {
    let mut hydrated = false;
    let mut last_epoch = None;

    loop {
        if cancel.is_cancelled() {
            return;
        }
        let mut rx = match storage.subscribe().await {
            Ok(rx) => rx,
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "failed to subscribe runtime change notifier for upstream health sync"
                );
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(NOTIFIER_RESUBSCRIBE_BACKOFF) => continue,
                }
            }
        };

        let current_epoch = storage
            .connection_state()
            .and_then(|state| state.current_epoch());
        if !hydrated || current_epoch != last_epoch {
            hydrated = true;
            last_epoch = current_epoch;
            hydrate_from_store(&availability, &*storage).await;
        }

        loop {
            let received = tokio::select! {
                _ = cancel.cancelled() => return,
                _ = admitted.notified() => {
                    hydrate_from_store(&availability, &*storage).await;
                    continue;
                }
                msg = rx.recv() => msg,
            };
            match received {
                Ok(event) => match event.channel {
                    ChangeChannel::UpstreamHealth
                        if event.payload == cc_lb_storage_api::API_KEY_STOP_NOTIFY_PAYLOAD => {}
                    ChangeChannel::UpstreamHealth => {
                        if let Some(snapshot) =
                            decode_upstream_health_notify_payload(&event.payload)
                        {
                            availability.apply_peer_snapshot(to_peer_snapshot(snapshot));
                        } else {
                            hydrate_from_store(&availability, &*storage).await;
                        }
                    }
                    ChangeChannel::Principal
                        if event.payload == "postgres-listener-established" =>
                    {
                        last_epoch = storage
                            .connection_state()
                            .and_then(|state| state.current_epoch());
                        hydrate_from_store(&availability, &*storage).await;
                    }
                    _ => {}
                },
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped,
                        "upstream health notifier lagged; hydrating full snapshot from storage"
                    );
                    hydrate_from_store(&availability, &*storage).await;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    }
}

async fn run_probe_lease_task(
    availability: Arc<UpstreamAvailability>,
    storage: Arc<dyn Storage>,
    cancel: CancellationToken,
) {
    let has_cluster_notifier = storage.connection_state().is_some();
    availability.set_cluster_probe_lease_active(has_cluster_notifier);
    let mut interval = tokio::time::interval(PROBE_LEASE_POLL_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = interval.tick() => {}
        }
        if availability.is_fast_all_healthy() {
            continue;
        }
        let candidates = availability.list_probe_lease_candidates();
        for (upstream_id, ttl_ms) in candidates {
            match storage
                .try_acquire_upstream_probe_lease(upstream_id, availability.replica_id(), ttl_ms)
                .await
            {
                Ok(ProbeLeaseResult::Acquired {
                    version,
                    lease_remaining_ms,
                }) => {
                    availability
                        .set_cluster_probe_lease_active(storage.connection_state().is_some());
                    availability.mark_local_probe_lease_acquired(
                        upstream_id,
                        version,
                        lease_remaining_ms,
                    );
                }
                Ok(ProbeLeaseResult::AlreadyHeld {
                    version,
                    holder,
                    lease_remaining_ms,
                }) => {
                    availability
                        .set_cluster_probe_lease_active(storage.connection_state().is_some());
                    availability.set_remote_probe_lease(
                        upstream_id,
                        version,
                        holder,
                        lease_remaining_ms,
                    );
                }
                Ok(ProbeLeaseResult::NotDue { .. }) => {
                    availability
                        .set_cluster_probe_lease_active(storage.connection_state().is_some());
                }
                Err(error) => {
                    // DB unreachable: fail-open to local equal-jitter + local single-probe admission.
                    availability.set_cluster_probe_lease_active(false);
                    tracing::warn!(
                        upstream_id = %upstream_id,
                        error = %error,
                        "probe lease acquisition failed; falling back to local jitter probing"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_engine::upstream_health::{HealthDegradationReason, LaneAState};

    #[test]
    fn pending_queue_preserves_newer_local_seq_and_merges_flags_on_reverse_delivery() {
        let (sink, pending, _notify) = SyncHealthTransitionSink::new(None, Arc::new(Notify::new()));
        let id = Uuid::new_v4();

        // seq=2 (e.g. Healthy recovery with update_rate_limit) arrives before older seq=1 (Demoted with update_lane_a).
        sink.on_transition(UpstreamHealthTransition {
            upstream_id: id,
            local_seq: 2,
            lane_a_state: LaneAState::Healthy,
            demoted_remaining_ms: 0,
            rate_limited_remaining_ms: 0,
            failure_streak: 0,
            reason: HealthDegradationReason::None,
            clear_probe_lease: false,
            update_lane_a: false,
            update_rate_limit: true,
        });
        sink.on_transition(UpstreamHealthTransition {
            upstream_id: id,
            local_seq: 1,
            lane_a_state: LaneAState::Demoted,
            demoted_remaining_ms: 10_000,
            rate_limited_remaining_ms: 0,
            failure_streak: 1,
            reason: HealthDegradationReason::Overload,
            clear_probe_lease: true,
            update_lane_a: true,
            update_rate_limit: false,
        });

        let mut queue = pending.lock().unwrap();
        let batch = queue.take_batch();
        let merged = batch.get(&id).expect("queued transition present");
        assert_eq!(
            merged.local_seq, 2,
            "older seq must never overwrite newer seq"
        );
        assert_eq!(merged.lane_a_state, LaneAState::Healthy);
        assert!(
            merged.update_lane_a,
            "dirty flags from older seq must merge"
        );
        assert!(merged.update_rate_limit);
        assert!(merged.clear_probe_lease);

        // Once seq=2 is flushed, a straggler seq=1 or seq=2 delivery is ignored.
        queue.record_flushed(id, merged.local_seq);
        assert!(!queue.enqueue(UpstreamHealthTransition {
            upstream_id: id,
            local_seq: 1,
            lane_a_state: LaneAState::Demoted,
            demoted_remaining_ms: 5_000,
            rate_limited_remaining_ms: 0,
            failure_streak: 1,
            reason: HealthDegradationReason::Overload,
            clear_probe_lease: false,
            update_lane_a: true,
            update_rate_limit: false,
        }));
    }
}
