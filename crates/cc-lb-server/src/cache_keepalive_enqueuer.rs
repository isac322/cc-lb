use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_aead::AeadService;
use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_engine::cache_keepalive::{
    CacheKeepaliveCancelRequest, CacheKeepaliveEnqueueError, CacheKeepaliveEnqueueRequest,
    CacheKeepaliveEnqueuer, CacheKeepaliveNotTrackedRequest, CancelReason, record_cancel_error,
};
use cc_lb_scheduler::error::Result as SchedulerResult;
use cc_lb_scheduler::worker::{AdaptiveJob, SchedulerPushTask};
use cc_lb_storage_api::{
    CacheKeepaliveCompletionTicket, CacheKeepaliveDecisionRow, CacheKeepaliveProjectionStore,
    CacheKeepaliveReplaceRequest, CacheKeepaliveSessionStore, CacheKeepaliveTerminalReason,
    Storage,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cache_keepalive_payload::encrypt_cache_keepalive_payload;
use crate::cache_keepalive_writer::{PayloadWrite, PayloadWriter};

#[async_trait]
pub(crate) trait CacheKeepaliveTaskPusher: Send + Sync {
    async fn push_cache_keepalive_task(
        &self,
        task: SchedulerPushTask<AdaptiveJob>,
    ) -> SchedulerResult<()>;
}

#[async_trait]
impl CacheKeepaliveTaskPusher for crate::scheduler_factory::SchedulerBackend {
    async fn push_cache_keepalive_task(
        &self,
        task: SchedulerPushTask<AdaptiveJob>,
    ) -> SchedulerResult<()> {
        self.push_keepalive_task(task).await
    }
}

pub(crate) struct ServerCacheKeepaliveEnqueuerDeps {
    pub storage: Arc<dyn Storage>,
    pub pusher: Arc<dyn CacheKeepaliveTaskPusher>,
    pub aead: Arc<AeadService>,
    pub clock: ClockHandle,
    pub request_timeout: std::time::Duration,
    /// Longest time a payload stays in memory before it is stored.
    pub max_payload_hold: std::time::Duration,
    /// Cancelled when shutdown begins; releases every held payload.
    pub shutdown: CancellationToken,
}

pub(crate) struct ServerCacheKeepaliveEnqueuer {
    storage: Arc<dyn Storage>,
    writer: Arc<PayloadWriter>,
    aead: Arc<AeadService>,
    clock: ClockHandle,
    request_timeout: std::time::Duration,
}

impl ServerCacheKeepaliveEnqueuer {
    fn ticket_window(&self) -> (u64, u64) {
        let now = unix_secs(self.clock.now());
        let lease = self.request_timeout.as_secs().max(1).saturating_mul(2);
        (now, now.saturating_add(lease))
    }

    pub(crate) fn new(deps: ServerCacheKeepaliveEnqueuerDeps) -> Self {
        Self {
            writer: Arc::new(PayloadWriter::new(
                Arc::clone(&deps.storage),
                deps.pusher,
                deps.clock.clone(),
                deps.max_payload_hold,
                deps.shutdown,
            )),
            storage: deps.storage,
            aead: deps.aead,
            clock: deps.clock,
            request_timeout: deps.request_timeout,
        }
    }

    /// Waits up to `budget` for payload writes after shutdown began.
    pub(crate) async fn finish_payload_writes(&self, budget: std::time::Duration) {
        self.writer.finish(budget).await;
    }
}

#[async_trait]
impl CacheKeepaliveEnqueuer for ServerCacheKeepaliveEnqueuer {
    async fn observe_session_generation(
        &self,
        session_key_hash: &str,
    ) -> Result<Option<CacheKeepaliveCompletionTicket>, CacheKeepaliveEnqueueError> {
        let (now_unix_secs, protected_until_unix_secs) = self.ticket_window();
        let ticket = CacheKeepaliveSessionStore::allocate_cache_keepalive_completion_ticket(
            self.storage.as_ref(),
            session_key_hash,
            now_unix_secs,
            protected_until_unix_secs,
        )
        .await
        .map_err(cache_keepalive_enqueue_error)?;
        Ok(Some(ticket))
    }

    async fn observe_session_pair(
        &self,
        primary: &str,
        sibling: &str,
    ) -> Result<
        Option<(
            CacheKeepaliveCompletionTicket,
            CacheKeepaliveCompletionTicket,
        )>,
        CacheKeepaliveEnqueueError,
    > {
        let (now, until) = self.ticket_window();
        CacheKeepaliveSessionStore::allocate_cache_keepalive_completion_pair(
            self.storage.as_ref(),
            primary,
            sibling,
            now,
            until,
        )
        .await
        .map_err(cache_keepalive_enqueue_error)
    }

    async fn enqueue_cache_keepalive(
        &self,
        request: CacheKeepaliveEnqueueRequest,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        let _tracked = self.writer.track();
        let now_unix_secs = unix_secs(self.clock.now());
        let cache_anchor_at_unix_secs =
            now_unix_secs.saturating_sub(request.cache_anchor_age.as_secs());
        let run_at_unix_secs = now_unix_secs.saturating_add(request.params.delay.as_secs());
        let expires_at_unix_secs =
            cache_anchor_at_unix_secs.saturating_add(request.snapshot.ttl.as_secs());
        let Some(record) = CacheKeepaliveSessionStore::replace_from_real_request_fenced(
            self.storage.as_ref(),
            &CacheKeepaliveReplaceRequest {
                session_key_hash: request.session_key_hash.clone(),
                principal_id: request.principal_id.clone(),
                accounting_key_id: request.accounting_key_id.clone(),
                upstream_id: request.snapshot.upstream_id,
                cycle_id: request.cycle_id,
                cache_anchor_at_unix_secs,
                ttl: request.snapshot.ttl,
                run_at_unix_secs,
                expires_at_unix_secs,
                encrypted_payload: Vec::new(),
                display_reason: request.display_reason,
                config_snapshot: request.config_snapshot,
                now_unix_secs,
            },
            request.expected_generation,
        )
        .await
        .map_err(cache_keepalive_enqueue_error)?
        else {
            return Ok(());
        };
        let encrypted_payload = encrypt_cache_keepalive_payload(
            self.aead.as_ref(),
            &record.principal_id,
            &record.session_key_hash,
            record.upstream_id,
            record.generation,
            &request.snapshot,
        )
        .map_err(cache_keepalive_enqueue_error)?;
        drop(request.snapshot);
        let job = cc_lb_scheduler::jobs::cache_keepalive::CacheKeepaliveJob {
            session_key_hash: record.session_key_hash.clone(),
            generation: record.generation,
            principal_id: record.principal_id.clone(),
            upstream_id: record.upstream_id,
            ttl: record.ttl,
            cache_anchor_at_unix_secs: record.cache_anchor_at_unix_secs,
            expires_at_unix_secs: record.expires_at_unix_secs,
            refresh_delay_secs: request.params.delay.as_secs(),
            max_refreshes: request.params.max_refreshes,
            max_total_duration_secs: request.params.max_total_duration_secs,
            traceparent: None,
        };
        self.writer
            .submit(PayloadWrite {
                encrypted_payload,
                job,
                run_at_unix_secs: record.run_at_unix_secs,
            })
            .await
    }

    async fn cancel_cache_keepalive(
        &self,
        request: CacheKeepaliveCancelRequest,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        let now_unix_secs = unix_secs(self.clock.now());
        let cancel_anchor_at_unix_secs =
            now_unix_secs.saturating_sub(request.cache_anchor_age.as_secs());
        let held_payload = self.writer.held_id(&request.session_key_hash);
        let cancellation = if request.reason == CancelReason::NewRequest {
            // The fence stops synthetic renewals immediately, but is only
            // provisional until this real request is classified at completion.
            CacheKeepaliveSessionStore::begin_cache_keepalive_request_fenced(
                self.storage.as_ref(),
                &request.session_key_hash,
                request.expected_generation,
                now_unix_secs,
                now_unix_secs.saturating_add(self.request_timeout.as_secs().max(1)),
            )
            .await
        } else {
            CacheKeepaliveSessionStore::cancel_cache_keepalive_fenced(
                self.storage.as_ref(),
                &request.session_key_hash,
                request.expected_generation,
                cancel_anchor_at_unix_secs,
                terminal_reason_from_cancel(request.reason),
                Some(request.reason.as_str()),
                now_unix_secs,
            )
            .await
        };
        let accepted = match cancellation {
            Ok(accepted) => accepted,
            Err(error) => {
                record_cancel_error();
                tracing::warn!(
                    target: "cache_keepalive",
                    session_key_hash = %request.session_key_hash,
                    generation = ?request.expected_generation,
                    error = %error,
                    "cache keepalive cancellation fence failed"
                );
                return Err(cache_keepalive_enqueue_error(error));
            }
        };
        if accepted {
            if let Some(id) = held_payload {
                self.writer.discard(&request.session_key_hash, id);
            }
        } else {
            // Usually there is simply no active generation left to cancel.
            tracing::debug!(
                target: "cache_keepalive",
                session_key_hash = %request.session_key_hash,
                generation = ?request.expected_generation,
                "cache keepalive cancellation fence found nothing to apply"
            );
        }
        Ok(())
    }

    async fn record_cache_keepalive_not_tracked(
        &self,
        request: CacheKeepaliveNotTrackedRequest,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        let now_unix_secs = unix_secs(self.clock.now());
        let source_ref_id = format!("not-tracked:{}", Uuid::now_v7());
        CacheKeepaliveProjectionStore::append_cache_keepalive_decision(
            self.storage.as_ref(),
            &CacheKeepaliveDecisionRow {
                source_ref_id,
                principal_id: request.principal_id,
                session_key_hash: Some(request.session_key_hash),
                upstream_id: request.upstream_id,
                decision: "not_tracked".to_owned(),
                reason: request.reason,
                error: None,
                generation: 0,
                ttl: request.ttl,
                config_snapshot: Some(request.config_snapshot),
                last_message_at_ms: now_unix_secs.saturating_mul(1_000),
                ts: now_unix_secs,
            },
        )
        .await
        .map_err(cache_keepalive_enqueue_error)?;
        Ok(())
    }
}

fn terminal_reason_from_cancel(reason: CancelReason) -> CacheKeepaliveTerminalReason {
    match reason {
        CancelReason::NewRequest
        | CancelReason::UserTurnDetected
        | CancelReason::AmbiguousTurn
        | CancelReason::RetentionRecorded
        | CancelReason::RenewalNotBeneficial
        | CancelReason::SessionIdentityChanged
        | CancelReason::SnapshotTooLarge
        | CancelReason::CachedPrefixTooSmall
        | CancelReason::ZeroTokenRenewalUnsupported
        | CancelReason::CompletedNotRenewable => CacheKeepaliveTerminalReason::Cancelled,
    }
}

pub(crate) fn cache_keepalive_enqueue_error(
    error: impl std::fmt::Display,
) -> CacheKeepaliveEnqueueError {
    CacheKeepaliveEnqueueError(error.to_string())
}

#[cfg(test)]
#[path = "cache_keepalive_enqueuer_tests.rs"]
mod tests;
