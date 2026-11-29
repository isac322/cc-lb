use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_aead::AeadService;
use cc_lb_clock::unix_secs;
use cc_lb_control::api_keys::limit_engine::Reservation;
use cc_lb_control::api_keys::principal_view::PrincipalStatus;
use cc_lb_engine::cache_keepalive::{
    DispatchOutcome, KeepaliveDispatchContext, KeepaliveOpenaiPlanResolver, RequestSnapshot,
    record_dispatch_skipped,
};
use cc_lb_scheduler::error::Result as SchedulerResult;
use cc_lb_scheduler::jobs::cache_keepalive::CacheKeepaliveJob;
use cc_lb_scheduler::retry::JobOutcome;
use cc_lb_scheduler::worker::AdaptiveJob;
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{
    CacheKeepaliveHitRefreshRequest, CacheKeepaliveSessionRecord, CacheKeepaliveSessionStatus,
    CacheKeepaliveSessionStore, CacheKeepaliveTerminalReason, UpstreamSubscriptionMetadataStore,
};

use super::SchedulerDispatch;
use crate::cache_keepalive_payload::{
    base_payload_generation, decrypt_cache_keepalive_payload, encrypt_cache_keepalive_payload,
};

#[path = "cache_keepalive/finalizer.rs"]
mod finalizer;
#[path = "cache_keepalive/lifecycle.rs"]
mod lifecycle;

pub(crate) struct StorageKeepaliveOpenaiPlanResolver {
    storage: Arc<dyn UpstreamSubscriptionMetadataStore>,
    aead: Arc<AeadService>,
}

impl StorageKeepaliveOpenaiPlanResolver {
    pub(crate) fn new(
        storage: Arc<dyn UpstreamSubscriptionMetadataStore>,
        aead: Arc<AeadService>,
    ) -> Self {
        Self { storage, aead }
    }
}

#[async_trait]
impl KeepaliveOpenaiPlanResolver for StorageKeepaliveOpenaiPlanResolver {
    async fn is_openai_enterprise_upstream(&self, upstream: &UpstreamRecord) -> bool {
        resolve_openai_enterprise_upstream(self.storage.as_ref(), self.aead.as_ref(), upstream)
            .await
    }
}

async fn resolve_openai_enterprise_upstream(
    storage: &dyn UpstreamSubscriptionMetadataStore,
    aead: &AeadService,
    upstream: &UpstreamRecord,
) -> bool {
    if upstream.kind != UpstreamKind::OpenaiOauth {
        return false;
    }
    let Some(tokens) = upstream
        .oauth_credentials
        .as_ref()
        .and_then(|credentials| credentials.decrypt(aead, upstream.id.as_bytes()).ok())
    else {
        return false;
    };
    let raw_bootstrap = storage
        .get_upstream_subscription_metadata(upstream.id)
        .await
        .ok()
        .flatten()
        .and_then(|record| record.raw_bootstrap);
    let plan = cc_lb_oauth_protocol::openai_verified_plan(
        tokens.account_id.as_deref(),
        &tokens.access_token,
        raw_bootstrap.as_deref(),
    );
    cc_lb_oauth_protocol::is_openai_enterprise_plan(plan.as_deref())
}

impl SchedulerDispatch {
    pub(super) async fn dispatch_cache_keepalive(
        &self,
        job: CacheKeepaliveJob,
    ) -> SchedulerResult<JobOutcome> {
        let Some(record) = CacheKeepaliveSessionStore::get_cache_keepalive_session(
            self.storage.as_ref(),
            &job.session_key_hash,
        )
        .await
        .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?
        else {
            return Ok(JobOutcome::Noop);
        };
        if record.generation != job.generation
            || record.status == CacheKeepaliveSessionStatus::Terminal
        {
            return Ok(JobOutcome::Noop);
        }

        let now = unix_secs(self.clock.now());
        if record.refresh_count >= job.max_refreshes {
            self.mark_cache_keepalive_terminal(
                &job,
                CacheKeepaliveTerminalReason::MaxRefreshes,
                None,
            )
            .await?;
            return Ok(JobOutcome::Done);
        }
        let deadline = record
            .first_scheduled_at_unix_secs
            .saturating_add(job.max_total_duration_secs);
        if record.run_at_unix_secs >= deadline || now >= deadline {
            self.mark_cache_keepalive_terminal(
                &job,
                CacheKeepaliveTerminalReason::MaxDuration,
                None,
            )
            .await?;
            return Ok(JobOutcome::Done);
        }
        if now >= record.expires_at_unix_secs {
            self.mark_cache_keepalive_terminal(&job, CacheKeepaliveTerminalReason::Expired, None)
                .await?;
            return Ok(JobOutcome::Done);
        }

        let claimed = CacheKeepaliveSessionStore::claim_cache_keepalive_turn(
            self.storage.as_ref(),
            &job.session_key_hash,
            job.generation,
            now,
        )
        .await
        .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?;
        if !claimed {
            return Ok(JobOutcome::Noop);
        }

        if !self.cache_keepalive_still_authorized(&record) {
            self.mark_cache_keepalive_terminal(&job, CacheKeepaliveTerminalReason::Cancelled, None)
                .await?;
            return Ok(JobOutcome::Done);
        }

        let decoded_payload = match decrypt_cache_keepalive_payload(
            self.aead.as_ref(),
            &record.principal_id,
            &record.session_key_hash,
            record.upstream_id,
            record.generation,
            record.refresh_count,
            &record.encrypted_payload,
        ) {
            Ok(payload) => payload,
            Err(error) => {
                self.mark_cache_keepalive_terminal(
                    &job,
                    CacheKeepaliveTerminalReason::DecryptFailed,
                    Some(&error.to_string()),
                )
                .await?;
                return Ok(JobOutcome::Done);
            }
        };
        let needs_payload_rewrite = decoded_payload.needs_rewrite;
        let snapshot = match RequestSnapshot::from_persisted(decoded_payload.snapshot) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.mark_cache_keepalive_terminal(
                    &job,
                    CacheKeepaliveTerminalReason::DecryptFailed,
                    Some(&error.to_string()),
                )
                .await?;
                return Ok(JobOutcome::Done);
            }
        };

        let (reservation, reserved_enterprise_plan) =
            match self.reserve_cache_keepalive(&record, &snapshot).await {
                Ok(reserved) => reserved,
                Err(error) => {
                    self.mark_cache_keepalive_terminal(
                        &job,
                        CacheKeepaliveTerminalReason::DispatchError,
                        Some(&error.to_string()),
                    )
                    .await?;
                    return Ok(JobOutcome::Done);
                }
            };
        let authorized = match CacheKeepaliveSessionStore::authorize_cache_keepalive_dispatch(
            self.storage.as_ref(),
            &job.session_key_hash,
            job.generation,
        )
        .await
        {
            Ok(authorized) => authorized,
            Err(error) => {
                // Same policy as a failed reservation: terminalize instead of
                // returning Err, because a retry could never re-claim the
                // generation this attempt already holds as `running`.
                drop(reservation);
                record_dispatch_skipped("storage_error");
                self.mark_cache_keepalive_terminal(
                    &job,
                    CacheKeepaliveTerminalReason::DispatchError,
                    Some(&error.to_string()),
                )
                .await?;
                return Ok(JobOutcome::Done);
            }
        };
        if !authorized {
            drop(reservation);
            record_dispatch_skipped("not_authorized");
            return Ok(JobOutcome::Done);
        }
        if unix_secs(self.clock.now()) >= deadline {
            drop(reservation);
            self.mark_cache_keepalive_terminal(
                &job,
                CacheKeepaliveTerminalReason::MaxDuration,
                None,
            )
            .await?;
            return Ok(JobOutcome::Done);
        }
        let source_ref_id = renewal_source_ref_id(&job, &record);

        let outcome = self
            .keepalive_dispatcher
            .dispatch(
                &snapshot,
                KeepaliveDispatchContext::new(reservation, source_ref_id, deadline)
                    .with_openai_enterprise_plan(reserved_enterprise_plan),
            )
            .await;
        let authorized_after_dispatch = self.cache_keepalive_still_authorized(&record);
        // Completed responses still own real usage after authorization is revoked.
        if !authorized_after_dispatch
            && matches!(
                &outcome,
                DispatchOutcome::UnsupportedProvider(_) | DispatchOutcome::Error(_)
            )
        {
            self.mark_cache_keepalive_terminal(&job, CacheKeepaliveTerminalReason::Cancelled, None)
                .await?;
            return Ok(JobOutcome::Done);
        }

        match outcome {
            DispatchOutcome::MaxDuration => {
                self.mark_cache_keepalive_terminal(
                    &job,
                    CacheKeepaliveTerminalReason::MaxDuration,
                    None,
                )
                .await?;
                Ok(JobOutcome::Done)
            }
            DispatchOutcome::CacheHit {
                cache_anchor_age,
                finalization,
            } => {
                self.finalize_cache_keepalive_renewal(
                    &job,
                    &record,
                    &snapshot,
                    finalization,
                    "hit",
                    authorized_after_dispatch,
                )
                .await?;
                if !authorized_after_dispatch {
                    self.mark_cache_keepalive_terminal(
                        &job,
                        CacheKeepaliveTerminalReason::Cancelled,
                        None,
                    )
                    .await?;
                    return Ok(JobOutcome::Done);
                }
                self.reschedule_cache_keepalive_hit(
                    job,
                    record,
                    snapshot,
                    cache_anchor_age,
                    needs_payload_rewrite,
                )
                .await
            }
            DispatchOutcome::CacheMiss { finalization } => {
                self.finalize_cache_keepalive_renewal(
                    &job,
                    &record,
                    &snapshot,
                    finalization,
                    "miss",
                    authorized_after_dispatch,
                )
                .await?;
                self.mark_cache_keepalive_terminal(
                    &job,
                    if authorized_after_dispatch {
                        CacheKeepaliveTerminalReason::CacheMiss
                    } else {
                        CacheKeepaliveTerminalReason::Cancelled
                    },
                    None,
                )
                .await?;
                Ok(JobOutcome::Done)
            }
            DispatchOutcome::UnsupportedProvider(error) => {
                self.mark_cache_keepalive_terminal(
                    &job,
                    CacheKeepaliveTerminalReason::UnsupportedProvider,
                    Some(error.as_str()),
                )
                .await?;
                Ok(JobOutcome::Done)
            }
            DispatchOutcome::Error(error) => {
                self.mark_cache_keepalive_terminal(
                    &job,
                    CacheKeepaliveTerminalReason::DispatchError,
                    Some(error.as_str()),
                )
                .await?;
                Ok(JobOutcome::Done)
            }
        }
    }

    fn cache_keepalive_still_authorized(&self, record: &CacheKeepaliveSessionRecord) -> bool {
        let view = self.dynamic_view.load();
        if view.principal_view.principal_status(&record.principal_id) != PrincipalStatus::Active {
            return false;
        }
        let Some(principal) = view.principal_view.get(&record.principal_id) else {
            return false;
        };
        let Some(config) = principal.cache_keepalive() else {
            return false;
        };
        if matches!(
            record.ttl,
            cc_lb_storage_api::CacheTtl::Ttl30m | cc_lb_storage_api::CacheTtl::Ttl12h
        ) && !config.classifier.openai_responses_enabled
        {
            return false;
        }
        let allowed = principal.allowed_upstreams();
        if allowed.is_empty() {
            true
        } else {
            allowed.contains(&record.upstream_id)
        }
    }

    pub(super) async fn is_openai_enterprise_upstream(&self, upstream: &UpstreamRecord) -> bool {
        resolve_openai_enterprise_upstream(self.storage.as_ref(), self.aead.as_ref(), upstream)
            .await
    }

    pub(super) async fn reserve_cache_keepalive(
        &self,
        record: &CacheKeepaliveSessionRecord,
        snapshot: &RequestSnapshot,
    ) -> SchedulerResult<(Option<Reservation>, bool)> {
        let model = snapshot.keepalive_model();
        let max_tokens = if snapshot.surface() == Some("responses") {
            16
        } else {
            0
        };
        let upstream = cc_lb_storage_api::UpstreamStore::get_by_id(
            self.storage.as_ref(),
            snapshot.upstream_id,
        )
        .await
        .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?;
        let openai_enterprise_plan = match upstream.as_ref() {
            Some(upstream) => self.is_openai_enterprise_upstream(upstream).await,
            None => false,
        };
        let Some(accounting_key_id) = record.accounting_key_id.as_deref() else {
            return Ok((None, openai_enterprise_plan));
        };
        let Some(key_record) = self
            .key_store
            .get(&record.principal_id, accounting_key_id)
            .await
            .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?
        else {
            return Err(cc_lb_scheduler::error::SchedulerError::Job(
                "cache keepalive accounting key is unavailable".to_owned(),
            ));
        };
        let pricing_context = match upstream.as_ref() {
            Some(upstream) => {
                cc_lb_pricing::PricingContext::from_upstream_kind(upstream.kind, None)
                    .with_enterprise_plan(openai_enterprise_plan)
            }
            None => cc_lb_pricing::PricingContext::Api,
        };
        let input_estimate = snapshot.cache_input_token_estimate();
        let service_tier = snapshot.keepalive_service_tier();
        let cost_estimate_micros = self
            .price_catalog
            .estimate_max_for_context(
                model,
                input_estimate,
                u64::try_from(max_tokens).unwrap_or(0),
                service_tier.as_deref(),
                pricing_context,
            )
            .map(|cost| i64::try_from(cost).unwrap_or(i64::MAX));
        let view = self.dynamic_view.load();
        self.limit_engine
            .reserve_async(
                view.principal_view.as_ref(),
                &key_record,
                &record.principal_id,
                model,
                Some(max_tokens),
                i64::try_from(input_estimate).unwrap_or(i64::MAX),
                cost_estimate_micros,
            )
            .await
            .map(|reservation| (Some(reservation), openai_enterprise_plan))
            .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(format!("{error:?}")))
    }

    async fn reschedule_cache_keepalive_hit(
        &self,
        job: CacheKeepaliveJob,
        record: cc_lb_storage_api::CacheKeepaliveSessionRecord,
        snapshot: RequestSnapshot,
        cache_anchor_age: std::time::Duration,
        needs_payload_rewrite: bool,
    ) -> SchedulerResult<JobOutcome> {
        let now = unix_secs(self.clock.now());
        if record.refresh_count.saturating_add(1) >= job.max_refreshes {
            // Use the same generation-fenced hit mutation as nonterminal
            // renewals so the paid final hit is counted on both adapters.
            // Do not enqueue the resulting generation: immediately retire it.
            let updated = CacheKeepaliveSessionStore::reschedule_after_cache_hit(
                self.storage.as_ref(),
                &CacheKeepaliveHitRefreshRequest {
                    session_key_hash: job.session_key_hash.clone(),
                    generation: job.generation,
                    cache_anchor_at_unix_secs: record.cache_anchor_at_unix_secs,
                    run_at_unix_secs: record.run_at_unix_secs,
                    expires_at_unix_secs: record.expires_at_unix_secs,
                    encrypted_payload: None,
                    now_unix_secs: now,
                },
            )
            .await
            .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?;
            let Some(updated) = updated else {
                return Ok(JobOutcome::Noop);
            };
            let terminal_job = CacheKeepaliveJob {
                generation: updated.generation,
                ..job
            };
            self.mark_cache_keepalive_terminal(
                &terminal_job,
                CacheKeepaliveTerminalReason::MaxRefreshes,
                None,
            )
            .await?;
            return Ok(JobOutcome::Done);
        }
        if now.saturating_sub(record.first_scheduled_at_unix_secs) >= job.max_total_duration_secs {
            self.mark_cache_keepalive_terminal(
                &job,
                CacheKeepaliveTerminalReason::MaxDuration,
                None,
            )
            .await?;
            return Ok(JobOutcome::Done);
        }

        let lead_secs = match record.ttl {
            cc_lb_storage_api::CacheTtl::Ttl5m | cc_lb_storage_api::CacheTtl::Ttl30m => record
                .config_snapshot
                .as_ref()
                .map_or(10, |config| config.refresh_lead_time_5m_secs),
            cc_lb_storage_api::CacheTtl::Ttl1h | cc_lb_storage_api::CacheTtl::Ttl12h => record
                .config_snapshot
                .as_ref()
                .map_or(300, |config| config.refresh_lead_time_1h_secs),
        };
        // The prior job may contain a delay shortened by the real response's age.
        // Every successful renewal starts a fresh cadence from its own anchor.
        let refresh_delay_secs = record
            .ttl
            .as_secs()
            .saturating_sub(u64::from(lead_secs))
            .max(1);
        let cache_anchor_at_unix_secs = now.saturating_sub(cache_anchor_age.as_secs());
        let run_at_unix_secs = cache_anchor_at_unix_secs
            .saturating_add(refresh_delay_secs)
            .max(now.saturating_add(1));
        if run_at_unix_secs
            >= record
                .first_scheduled_at_unix_secs
                .saturating_add(job.max_total_duration_secs)
        {
            self.mark_cache_keepalive_terminal(
                &job,
                CacheKeepaliveTerminalReason::MaxDuration,
                None,
            )
            .await?;
            return Ok(JobOutcome::Done);
        }
        let encrypted_payload = if needs_payload_rewrite {
            let payload_generation =
                base_payload_generation(record.generation, record.refresh_count).map_err(
                    |error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()),
                )?;
            Some(
                encrypt_cache_keepalive_payload(
                    self.aead.as_ref(),
                    &record.principal_id,
                    &record.session_key_hash,
                    record.upstream_id,
                    payload_generation,
                    &snapshot.to_persisted(),
                )
                .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?,
            )
        } else {
            None
        };
        let updated = CacheKeepaliveSessionStore::reschedule_after_cache_hit(
            self.storage.as_ref(),
            &CacheKeepaliveHitRefreshRequest {
                session_key_hash: job.session_key_hash.clone(),
                generation: job.generation,
                cache_anchor_at_unix_secs,
                run_at_unix_secs,
                expires_at_unix_secs: cache_anchor_at_unix_secs
                    .saturating_add(record.ttl.as_secs()),
                encrypted_payload,
                now_unix_secs: now,
            },
        )
        .await
        .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?;
        let Some(updated) = updated else {
            return Ok(JobOutcome::Noop);
        };

        let next_job = CacheKeepaliveJob {
            session_key_hash: updated.session_key_hash.clone(),
            generation: updated.generation,
            principal_id: updated.principal_id.clone(),
            upstream_id: updated.upstream_id,
            ttl: updated.ttl,
            cache_anchor_at_unix_secs: updated.cache_anchor_at_unix_secs,
            expires_at_unix_secs: updated.expires_at_unix_secs,
            refresh_delay_secs,
            max_refreshes: job.max_refreshes,
            max_total_duration_secs: job.max_total_duration_secs,
            traceparent: job.traceparent,
        };
        let idempotency_key = next_job.idempotency_key();
        let task = cc_lb_scheduler::worker::SchedulerPushTask {
            args: AdaptiveJob::CacheKeepalive(next_job),
            idempotency_key: Some(idempotency_key),
            run_at_unix_secs: Some(updated.run_at_unix_secs),
            max_attempts: Some(1),
        };
        match self
            .cache_keepalive_pusher
            .push_cache_keepalive_task(task)
            .await
        {
            Ok(()) | Err(cc_lb_scheduler::error::SchedulerError::Conflict(_)) => {
                // If a worker claimed, rescheduled, or terminated this generation first,
                // the pending-only guard makes this producer mark a no-op.
                CacheKeepaliveSessionStore::mark_cache_keepalive_enqueued(
                    self.storage.as_ref(),
                    &updated.session_key_hash,
                    updated.generation,
                    now,
                )
                .await
                .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?;
                Ok(JobOutcome::Done)
            }
            Err(error) => {
                tracing::warn!(
                    target: "cache_keepalive",
                    session_key_hash = %updated.session_key_hash,
                    generation = updated.generation,
                    terminal_reason = CacheKeepaliveTerminalReason::DispatchError.as_str(),
                    error = %error,
                    "cache keepalive reschedule enqueue failed"
                );
                CacheKeepaliveSessionStore::mark_cache_keepalive_terminal(
                    self.storage.as_ref(),
                    &updated.session_key_hash,
                    updated.generation,
                    CacheKeepaliveTerminalReason::DispatchError,
                    Some(&error.to_string()),
                    now,
                )
                .await
                .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))?;
                Err(error)
            }
        }
    }

    async fn mark_cache_keepalive_terminal(
        &self,
        job: &CacheKeepaliveJob,
        reason: CacheKeepaliveTerminalReason,
        error: Option<&str>,
    ) -> SchedulerResult<bool> {
        if let Some(error_text) = error {
            tracing::warn!(
                target: "cache_keepalive",
                session_key_hash = %job.session_key_hash,
                generation = job.generation,
                principal_id = %job.principal_id,
                upstream_id = %job.upstream_id,
                terminal_reason = reason.as_str(),
                error = %error_text,
                "cache keepalive renewal terminated with error"
            );
        }
        CacheKeepaliveSessionStore::mark_cache_keepalive_terminal(
            self.storage.as_ref(),
            &job.session_key_hash,
            job.generation,
            reason,
            error,
            unix_secs(self.clock.now()),
        )
        .await
        .map_err(|error| cc_lb_scheduler::error::SchedulerError::Job(error.to_string()))
    }
}

/// Versioned outside the legacy session-key namespace, including NULL cycles.
fn renewal_source_ref_id(job: &CacheKeepaliveJob, record: &CacheKeepaliveSessionRecord) -> String {
    format!(
        "keepalive-v2:{}:{}:{}",
        job.session_key_hash,
        record.cycle_id.unwrap_or_default(),
        job.generation
    )
}
