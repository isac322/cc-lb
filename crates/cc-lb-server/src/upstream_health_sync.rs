use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cc_lb_engine::{
    HealthDegradationReason, HealthTransitionSink, LaneAState, PeerHealthSnapshot,
    UpstreamAvailability, UpstreamHealthTransition,
};
use cc_lb_storage_api::{
    ChangeChannel, ProbeLeaseResult, Storage, UpstreamHealthSnapshot, UpstreamHealthStateStore,
    UpstreamHealthUpsert, decode_upstream_health_notify_payload,
};
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PROBE_LEASE_POLL_INTERVAL: Duration = Duration::from_secs(1);
const NOTIFIER_RESUBSCRIBE_BACKOFF: Duration = Duration::from_millis(250);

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
pub type PendingTransitions = Arc<Mutex<HashMap<Uuid, UpstreamHealthTransition>>>;

pub struct SyncHealthTransitionSink {
    pending: PendingTransitions,
    notify: Arc<Notify>,
}

impl SyncHealthTransitionSink {
    pub fn new() -> (Arc<Self>, PendingTransitions, Arc<Notify>) {
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let notify = Arc::new(Notify::new());
        let sink = Arc::new(Self {
            pending: Arc::clone(&pending),
            notify: Arc::clone(&notify),
        });
        (sink, pending, notify)
    }
}

impl HealthTransitionSink for SyncHealthTransitionSink {
    fn on_transition(&self, mut event: UpstreamHealthTransition) {
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = map.get(&event.upstream_id) {
                event.update_lane_a |= prev.update_lane_a;
                event.update_rate_limit |= prev.update_rate_limit;
                event.clear_probe_lease |= prev.clear_probe_lease;
            }
            map.insert(event.upstream_id, event);
        }
        self.notify.notify_one();
    }
}

pub struct UpstreamHealthSyncHandle {
    cancel: CancellationToken,
    writer_task: JoinHandle<()>,
    listener_task: JoinHandle<()>,
    probe_lease_task: JoinHandle<()>,
}

impl UpstreamHealthSyncHandle {
    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.writer_task.await;
        let _ = self.listener_task.await;
        let _ = self.probe_lease_task.await;
    }
}

pub fn spawn_upstream_health_sync(
    availability: Arc<UpstreamAvailability>,
    storage: Arc<dyn Storage>,
) -> UpstreamHealthSyncHandle {
    let (sink, pending, notify) = SyncHealthTransitionSink::new();
    availability.set_transition_sink(Some(sink));

    let cancel = CancellationToken::new();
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
        cancel.clone(),
    ));
    let probe_lease_task =
        tokio::spawn(run_probe_lease_task(availability, storage, cancel.clone()));

    UpstreamHealthSyncHandle {
        cancel,
        writer_task,
        listener_task,
        probe_lease_task,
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
    pending: &Mutex<HashMap<Uuid, UpstreamHealthTransition>>,
) -> bool {
    let batch = {
        let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    let mut any_failed = false;
    for (upstream_id, transition) in batch {
        let upsert = to_upsert(&transition);
        match store.upsert_upstream_health(&upsert).await {
            Ok(snapshot) => {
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
                let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
                match guard.get_mut(&upstream_id) {
                    Some(newer) => {
                        newer.update_lane_a |= transition.update_lane_a;
                        newer.update_rate_limit |= transition.update_rate_limit;
                        newer.clear_probe_lease |= transition.clear_probe_lease;
                    }
                    None => {
                        guard.insert(upstream_id, transition);
                    }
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
    pending: Arc<Mutex<HashMap<Uuid, UpstreamHealthTransition>>>,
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
    cancel: CancellationToken,
) {
    hydrate_from_store(&availability, &*storage).await;
    let mut last_epoch = storage
        .connection_state()
        .and_then(|state| state.current_epoch());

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
        if current_epoch != last_epoch {
            last_epoch = current_epoch;
            hydrate_from_store(&availability, &*storage).await;
        }

        loop {
            let received = tokio::select! {
                _ = cancel.cancelled() => return,
                msg = rx.recv() => msg,
            };
            match received {
                Ok(event) => match event.channel {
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
