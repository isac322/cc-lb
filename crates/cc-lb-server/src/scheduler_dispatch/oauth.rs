use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bytes::Bytes;
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_clock::unix_secs;
use cc_lb_oauth_protocol::{
    ANTIGRAVITY_OAUTH_USER_AGENT, ExistingTokenParts, GeminiOAuthProfile, OAuthAccountIdentity,
    gemini_identity_from_responses, gemini_identity_is_bound, is_terminal_refresh_failure,
    oauth_account_from_bootstrap, openai_identity_from_token, refresh_requires_reconnect,
    refreshed_token_parts,
};
use cc_lb_scheduler::error::{Result as SchedulerResult, SchedulerError};
use cc_lb_scheduler::jobs::metadata_refresh::MetadataRefreshJob;
use cc_lb_scheduler::jobs::oauth_refresh::{
    OAuthRefreshJob, OAuthRefreshJobHandler, OAuthRefreshUpstreams, RefreshOutcome,
    RefreshedOAuthTokens,
};
use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
use cc_lb_scheduler::retry::JobOutcome;
use cc_lb_scheduler::worker::{
    AdaptiveJob, AdaptiveTaskKeyState, Filter, SchedulerPushTask, TaskStatus,
};
use cc_lb_signer_anthropic_oauth::LazyRefreshHandle;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{
    AnthropicCompatibilityKvStore, Storage, StorageError, SubscriptionQuotaSample,
    SubscriptionQuotaSampleKind, SubscriptionQuotaWindow, UpstreamRecord, UpstreamStatusUpdate,
    UpstreamStore,
};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::refresh::ActiveOAuthRefreshLease;

use cc_lb_control::anthropic_compat::{
    CLAUDE_CODE_LATEST_VERSION_FALLBACK, CLAUDE_CODE_LATEST_VERSION_KEY, claude_code_user_agent,
};

use cc_lb_control::anthropic_metadata::{
    CedarEmberIdentityRecord, CedarEmberPollRecord, CedarEmberStatus,
    cedar_ember_identity_meta_key, cedar_ember_meta_key, fetch_oauth_profile_at,
};
use cc_lb_control::gemini_period_unknown_quota::{
    GeminiRawQuotaBinding, persist_gemini_quota_observation,
};
use cc_lb_control::xai_subscription::{FetchError, XaiSubscriptionObservation, xai_quota_fence};

use crate::scheduler_dispatch::http::{
    RefreshRequestError, build_refresh_request, decrypt_bundle, fetch_codex_models,
    fetch_gemini_account_metadata, fetch_gemini_quota, fetch_usage, gemini_summary_groups,
    send_refresh_request, upstream_base_url,
};
use crate::scheduler_dispatch::storage::storage_scheduler_error;
use crate::scheduler_dispatch::time::now_unix_millis;
use crate::scheduler_dispatch::usage::parse_usage_body;

use super::SchedulerDispatch;

/// Shared only by the polls within one execution of the usage job.
#[derive(Default)]
pub(super) struct OAuthUsagePollBatch {
    claude_user_agent: OnceCell<Result<String, StorageError>>,
}

impl OAuthUsagePollBatch {
    async fn claude_code_user_agent(
        &self,
        store: &dyn AnthropicCompatibilityKvStore,
    ) -> SchedulerResult<&str> {
        // Cache failures too: all eligible Anthropic polls use the same lookup.
        match self
            .claude_user_agent
            .get_or_init(|| async {
                let record = store
                    .get_compatibility_kv(CLAUDE_CODE_LATEST_VERSION_KEY)
                    .await?;
                let version = record
                    .as_ref()
                    .map_or(CLAUDE_CODE_LATEST_VERSION_FALLBACK, |row| {
                        row.value.as_str()
                    });
                Ok(claude_code_user_agent(version))
            })
            .await
        {
            Ok(user_agent) => Ok(user_agent.as_str()),
            Err(StorageError::Conflict { message }) => {
                Err(SchedulerError::Conflict(message.clone()))
            }
            Err(error) => Err(SchedulerError::Job(error.to_string())),
        }
    }
}

const TOKEN_REFRESH_LOOKAHEAD_SECS: u64 = 60;

/// Coarse time bucket that re-keys long-lived metadata refreshes. Anthropic
/// refreshing access tokens live ~8 hours, so `oauth_token_generation` — the
/// discriminator in `MetadataRefreshJob::idempotency_key` — advances about
/// once per 8 hours on the refreshing path. No existing constant names that
/// lifetime (it arrives in the token endpoint's `expires_in`), so it is
/// pinned here: 8 * 60 * 60.
const LONG_LIVED_METADATA_REFRESH_BUCKET_SECS: u64 = 28_800;

fn oauth_refresh_job_is_superseded(
    job: &OAuthRefreshJob,
    upstream: &UpstreamRecord,
    aead: &AeadService,
) -> bool {
    if job
        .expected_generation
        .is_some_and(|expected| upstream.oauth_token_generation != expected)
    {
        return true;
    }
    if let Some(expected_expires_at) = job.expected_expires_at_unix_secs
        && let Ok(bundle) = decrypt_bundle(upstream, aead)
        && bundle.expires_at_unix_secs != expected_expires_at
    {
        return true;
    }
    false
}

struct FencedOAuthRefreshUpstreams {
    storage: Arc<dyn Storage>,
    lease: Arc<tokio::sync::Mutex<Option<ActiveOAuthRefreshLease>>>,
    lease_fenced_conflict: Arc<AtomicBool>,
    committed_generation: Arc<AtomicU64>,
}

impl OAuthRefreshUpstreams for FencedOAuthRefreshUpstreams {
    async fn get_by_id(&self, id: Uuid) -> SchedulerResult<Option<UpstreamRecord>> {
        UpstreamStore::get_by_id(self.storage.as_ref(), id)
            .await
            .map_err(storage_scheduler_error)
    }

    async fn complete_refresh(
        &self,
        id: Uuid,
        holder: Uuid,
        tokens: EncryptedOAuthTokens,
    ) -> SchedulerResult<UpstreamRecord> {
        let mut guard = self.lease.lock().await;
        let Some(active) = guard.as_mut() else {
            self.lease_fenced_conflict.store(true, Ordering::SeqCst);
            return Err(SchedulerError::Job(
                "oauth refresh lease is unavailable for commit".to_owned(),
            ));
        };
        let fence = match active.fence().await {
            Ok(Some(fence)) => fence,
            Ok(None) | Err(()) => {
                self.lease_fenced_conflict.store(true, Ordering::SeqCst);
                return Err(SchedulerError::Job(
                    "oauth refresh lease ownership lost before commit".to_owned(),
                ));
            }
        };
        let updated = match UpstreamStore::complete_refresh_fenced(
            self.storage.as_ref(),
            id,
            holder,
            tokens,
            &fence,
        )
        .await
        {
            Ok(updated) => updated,
            Err(StorageError::Conflict { .. }) => {
                self.lease_fenced_conflict.store(true, Ordering::SeqCst);
                return Err(SchedulerError::Job(
                    "oauth refresh lease ownership lost before commit".to_owned(),
                ));
            }
            Err(error) => return Err(storage_scheduler_error(error)),
        };
        active.mark_committed_and_released().await;
        self.committed_generation
            .store(updated.oauth_token_generation, Ordering::SeqCst);
        Ok(updated)
    }
}

impl SchedulerDispatch {
    async fn has_active_tagged_oauth_refresh_job(
        &self,
        upstream_id: Uuid,
        expected_generation: u64,
    ) -> SchedulerResult<bool> {
        const PAGE_SIZE: u32 = 500;
        for status in [
            TaskStatus::Pending,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Failed,
        ] {
            let is_failed = status == TaskStatus::Failed;
            let mut page = 1;
            loop {
                let filter = Filter {
                    status: Some(status.clone()),
                    page,
                    page_size: Some(PAGE_SIZE),
                };
                let tasks = self.backend.list_adaptive_tasks(&filter).await?;
                for task in &tasks {
                    if is_failed && task.attempts >= task.max_attempts {
                        continue;
                    }
                    if let AdaptiveJob::OAuthRefresh(candidate) = &task.args
                        && candidate.upstream_id == upstream_id
                        && candidate.expected_generation == Some(expected_generation)
                    {
                        return Ok(true);
                    }
                }
                if tasks.len() < PAGE_SIZE as usize {
                    break;
                }
                page += 1;
            }
        }
        Ok(false)
    }

    async fn reconcile_post_commit_work(
        &self,
        upstream: &UpstreamRecord,
        traceparent: Option<&str>,
    ) -> SchedulerResult<()> {
        // Muse Code has no refresh grant, so it never has a successor task.
        if upstream.deleted_at_unix_secs.is_some()
            || upstream.oauth_credentials.is_none()
            || upstream.oauth_never_refresh
            || refresh_requires_reconnect(upstream.last_apply_error.as_deref())
            || !matches!(
                upstream.kind,
                UpstreamKind::AnthropicOauth
                    | UpstreamKind::OpenaiOauth
                    | UpstreamKind::GeminiOauth
                    | UpstreamKind::XaiOauth
            )
        {
            return Ok(());
        }
        let bundle = decrypt_bundle(upstream, self.aead.as_ref())?;
        if bundle.never_refresh {
            return Ok(());
        }
        if upstream.kind == UpstreamKind::AnthropicOauth {
            let mut metadata_job =
                MetadataRefreshJob::new(upstream.id, upstream.oauth_token_generation);
            metadata_job.traceparent = traceparent.map(str::to_owned);
            self.enqueue_metadata_refresh(metadata_job).await?;
        }
        self.push_next_oauth_refresh_task(
            upstream.id,
            upstream.oauth_token_generation,
            bundle.expires_at_unix_secs,
        )
        .await
    }

    async fn reconcile_and_skip(
        &self,
        upstream: &UpstreamRecord,
        traceparent: Option<&str>,
    ) -> SchedulerResult<JobOutcome> {
        match self.reconcile_post_commit_work(upstream, traceparent).await {
            Ok(()) => Ok(JobOutcome::Skip),
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    upstream_id = %upstream.id,
                    generation = upstream.oauth_token_generation,
                    "failed to reconcile post-commit oauth refresh work; retrying without token exchange",
                );
                Ok(JobOutcome::Retry {
                    delay: Some(std::time::Duration::from_secs(30)),
                })
            }
        }
    }

    async fn reconcile_reloaded_and_skip(
        &self,
        upstream_id: Uuid,
        traceparent: Option<&str>,
    ) -> SchedulerResult<JobOutcome> {
        let Some(current) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream_id)
            .await
            .map_err(storage_scheduler_error)?
        else {
            return Ok(JobOutcome::Skip);
        };
        self.reconcile_and_skip(&current, traceparent).await
    }

    pub(super) async fn dispatch_oauth_refresh(
        &self,
        job: OAuthRefreshJob,
    ) -> SchedulerResult<JobOutcome> {
        let replica_id = self
            .replica_id
            .ok_or_else(|| SchedulerError::Job("scheduler replica id is unavailable".to_owned()))?;
        let Some(upstream) = UpstreamStore::get_by_id(self.storage.as_ref(), job.upstream_id)
            .await
            .map_err(storage_scheduler_error)?
        else {
            return Ok(JobOutcome::Skip);
        };
        if upstream.credential_mode == cc_lb_domain::CredentialMode::Wif {
            return Ok(JobOutcome::Skip);
        }
        let traceparent = job.traceparent.clone();
        if oauth_refresh_job_is_superseded(&job, &upstream, self.aead.as_ref()) {
            return self
                .reconcile_and_skip(&upstream, traceparent.as_deref())
                .await;
        }
        // Legacy untagged rows serialized before generation/expiry tagging
        // must retire cleanly once the current generation is already covered or
        // holds a fresh non-due replacement credential.
        if job.expected_generation.is_none() && job.expected_expires_at_unix_secs.is_none() {
            let now = unix_secs(self.clock.now());
            let covered = self
                .has_active_tagged_oauth_refresh_job(upstream.id, upstream.oauth_token_generation)
                .await?;
            let fresh_replacement = !upstream.oauth_never_refresh
                && decrypt_bundle(&upstream, self.aead.as_ref())
                    .ok()
                    .is_some_and(|bundle| {
                        !bundle.never_refresh
                            && now
                                < OAuthRefreshJob::run_at_for_expires_at(
                                    bundle.expires_at_unix_secs,
                                )
                    });
            if covered || fresh_replacement {
                return self
                    .reconcile_and_skip(&upstream, traceparent.as_deref())
                    .await;
            }
        }
        let starting_generation = upstream.oauth_token_generation;
        let Some(lease) = crate::refresh::try_acquire_oauth_refresh_lease_cancellation_safe(
            self.storage.clone(),
            self.storage.clone(),
            job.upstream_id,
            starting_generation,
            unix_secs(self.clock.now()),
        )
        .await
        .map_err(storage_scheduler_error)?
        else {
            let now = unix_secs(self.clock.now());
            match UpstreamStore::read_oauth_token_generation(self.storage.as_ref(), job.upstream_id)
                .await
                .map_err(storage_scheduler_error)?
            {
                None => return Ok(JobOutcome::Skip),
                Some(current_generation) if current_generation > starting_generation => {
                    return self
                        .reconcile_reloaded_and_skip(job.upstream_id, traceparent.as_deref())
                        .await;
                }
                Some(_) => {}
            }
            let observed_expires_at = crate::refresh::read_oauth_refresh_lease_expires_at(
                self.storage.as_ref(),
                job.upstream_id,
            )
            .await
            .ok()
            .flatten();
            let retry_delay =
                crate::refresh::oauth_refresh_lease_retry_delay(now, observed_expires_at);
            tracing::info!(
                upstream_id = %job.upstream_id,
                generation = starting_generation,
                retry_delay_secs = retry_delay.as_secs(),
                "oauth refresh credential lease is held by another worker or fallback; retrying after lease expiry",
            );
            return Ok(JobOutcome::Retry {
                delay: Some(retry_delay),
            });
        };
        self.spawn_leased_oauth_refresh(job, lease, replica_id, starting_generation, traceparent)
            .await
            .map_err(|error| SchedulerError::Job(format!("oauth refresh task aborted: {error}")))?
    }

    async fn retry_delay_for_retained_lease(
        &self,
        upstream_id: Uuid,
        retained_expires_at: Option<u64>,
        base_delay: std::time::Duration,
    ) -> std::time::Duration {
        let now = unix_secs(self.clock.now());
        let stored =
            crate::refresh::read_oauth_refresh_lease_expires_at(self.storage.as_ref(), upstream_id)
                .await
                .ok()
                .flatten();
        let observed_expires_at = match (retained_expires_at, stored) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        observed_expires_at.map_or(base_delay, |expires_at| {
            crate::refresh::oauth_refresh_lease_retry_delay(now, Some(expires_at)).max(base_delay)
        })
    }

    fn spawn_leased_oauth_refresh(
        &self,
        job: OAuthRefreshJob,
        lease: crate::refresh::OAuthRefreshLease,
        replica_id: Uuid,
        starting_generation: u64,
        traceparent: Option<String>,
    ) -> tokio::task::JoinHandle<SchedulerResult<JobOutcome>> {
        let dispatch = self.clone();
        #[cfg(test)]
        use super::http::spawn_with_xai_test_endpoint as spawn;
        #[cfg(not(test))]
        use tokio::spawn;
        spawn(async move {
            let upstream_id = job.upstream_id;
            let active_lease = ActiveOAuthRefreshLease::start(
                dispatch.storage.clone(),
                dispatch.clock.clone(),
                dispatch.cancel.clone(),
                lease,
                starting_generation,
            );
            let lease_cancel = active_lease.cancel_token();
            let lease_slot = Arc::new(tokio::sync::Mutex::new(Some(active_lease)));
            let lease_fenced_conflict = Arc::new(AtomicBool::new(false));
            let committed_generation = Arc::new(AtomicU64::new(starting_generation));
            let snapshot_superseded = Arc::new(AtomicBool::new(false));
            let definite_no_rotation = Arc::new(AtomicBool::new(false));
            let fenced_upstreams = FencedOAuthRefreshUpstreams {
                storage: dispatch.storage.clone(),
                lease: Arc::clone(&lease_slot),
                lease_fenced_conflict: Arc::clone(&lease_fenced_conflict),
                committed_generation: Arc::clone(&committed_generation),
            };
            let job_for_check = job.clone();
            let aead_for_check = Arc::clone(&dispatch.aead);
            let lease_cancel_for_refresh = lease_cancel.clone();
            let committed_for_schedule = Arc::clone(&committed_generation);
            let superseded_for_check = Arc::clone(&snapshot_superseded);
            let definite_no_rotation_for_refresh = Arc::clone(&definite_no_rotation);
            let dispatch_for_refresh = dispatch.clone();
            let lease_slot_for_refresh = Arc::clone(&lease_slot);
            let outcome = OAuthRefreshJobHandler::new(fenced_upstreams, replica_id)
                .handle(
                    job,
                    unix_secs(dispatch.clock.now()),
                    move |upstream| {
                        let dispatch = dispatch_for_refresh.clone();
                        let lease_slot = Arc::clone(&lease_slot_for_refresh);
                        let lease_cancel = lease_cancel_for_refresh.clone();
                        let definite_no_rotation = Arc::clone(&definite_no_rotation_for_refresh);
                        async move {
                            if upstream.oauth_token_generation != starting_generation
                                || oauth_refresh_job_is_superseded(
                                    &job_for_check,
                                    &upstream,
                                    aead_for_check.as_ref(),
                                )
                            {
                                superseded_for_check.store(true, Ordering::SeqCst);
                                return Ok(RefreshOutcome::NotRefreshable);
                            }
                            dispatch
                                .refresh_upstream_with_cancel(
                                    upstream,
                                    &lease_cancel,
                                    Some(&lease_slot),
                                    Some(&definite_no_rotation),
                                    true,
                                )
                                .await
                        }
                    },
                    |metadata_job| dispatch.enqueue_metadata_refresh(metadata_job),
                    |upstream_id, expires_at_unix_secs| {
                        let expected_generation = committed_for_schedule.load(Ordering::SeqCst);
                        dispatch.push_next_oauth_refresh_task(
                            upstream_id,
                            expected_generation,
                            expires_at_unix_secs,
                        )
                    },
                )
                .await;
            let observed_generation_result =
                UpstreamStore::read_oauth_token_generation(dispatch.storage.as_ref(), upstream_id)
                    .await
                    .ok();
            let upstream_deleted = matches!(observed_generation_result, Some(None));
            let observed_generation = observed_generation_result.flatten();
            let final_generation = observed_generation.unwrap_or(starting_generation);
            let generation_advanced =
                observed_generation.is_some_and(|current| current > starting_generation);
            let (was_lost, retained_expires_at) =
                if let Some(active) = lease_slot.lock().await.take() {
                    let lost = active.is_lost().await;
                    let retained_expires_at = if active.provider_exchange_started()
                        && !generation_advanced
                        && !definite_no_rotation.load(Ordering::SeqCst)
                    {
                        active.retire_without_release().await
                    } else {
                        if let Err(error) = active.release(final_generation).await {
                            tracing::warn!(
                                error = %error,
                                upstream_id = %upstream_id,
                                "failed to release scheduled oauth refresh lease",
                            );
                        }
                        None
                    };
                    (lost, retained_expires_at)
                } else {
                    (false, None)
                };
            if snapshot_superseded.load(Ordering::SeqCst)
                || (matches!(outcome, Ok(JobOutcome::Retry { .. }) | Err(_))
                    && (generation_advanced
                        || was_lost
                        || lease_fenced_conflict.load(Ordering::SeqCst)))
            {
                if upstream_deleted || generation_advanced {
                    return dispatch
                        .reconcile_reloaded_and_skip(upstream_id, traceparent.as_deref())
                        .await;
                }
                let base_delay = match outcome {
                    Ok(JobOutcome::Retry { delay: Some(delay) }) => delay,
                    _ => std::time::Duration::from_secs(30),
                };
                let retry_delay = dispatch
                    .retry_delay_for_retained_lease(upstream_id, retained_expires_at, base_delay)
                    .await;
                return Ok(JobOutcome::Retry {
                    delay: Some(retry_delay),
                });
            }
            match outcome {
                Ok(JobOutcome::Retry { delay }) if retained_expires_at.is_some() => {
                    let base_delay = delay.unwrap_or_else(|| std::time::Duration::from_secs(30));
                    let retry_delay = dispatch
                        .retry_delay_for_retained_lease(
                            upstream_id,
                            retained_expires_at,
                            base_delay,
                        )
                        .await;
                    Ok(JobOutcome::Retry {
                        delay: Some(retry_delay),
                    })
                }
                Err(error) if retained_expires_at.is_some() => {
                    tracing::warn!(
                        error = %error,
                        upstream_id = %upstream_id,
                        "oauth refresh failed after provider send while lease is retained; deferring retry past lease expiry",
                    );
                    let retry_delay = dispatch
                        .retry_delay_for_retained_lease(
                            upstream_id,
                            retained_expires_at,
                            std::time::Duration::from_secs(30),
                        )
                        .await;
                    Ok(JobOutcome::Retry {
                        delay: Some(retry_delay),
                    })
                }
                other => other,
            }
        })
    }

    #[cfg(test)]
    pub(super) async fn refresh_upstream(
        &self,
        upstream: UpstreamRecord,
    ) -> SchedulerResult<RefreshOutcome> {
        self.refresh_upstream_with_cancel(upstream, &self.cancel, None, None, true)
            .await
    }

    async fn refresh_upstream_with_cancel(
        &self,
        upstream: UpstreamRecord,
        cancel: &CancellationToken,
        lease_slot: Option<&tokio::sync::Mutex<Option<ActiveOAuthRefreshLease>>>,
        definite_no_rotation: Option<&AtomicBool>,
        record_terminal_failures: bool,
    ) -> SchedulerResult<RefreshOutcome> {
        if refresh_requires_reconnect(upstream.last_apply_error.as_deref()) {
            return Ok(RefreshOutcome::NotRefreshable);
        }
        let bundle = decrypt_bundle(&upstream, self.aead.as_ref())?;
        if bundle.never_refresh {
            // Access-only imports and Anthropic long-lived grants must never
            // reach a token endpoint, including direct scheduler dispatch.
            return Ok(RefreshOutcome::NotRefreshable);
        }
        if bundle
            .refresh_token_expires_at_unix_secs
            .is_some_and(|deadline| deadline <= unix_secs(self.clock.now()))
        {
            if record_terminal_failures {
                self.record_reconnect_required(&upstream, "refresh_token_expired")
                    .await?;
            }
            return Ok(RefreshOutcome::NotRefreshable);
        }
        let request = build_refresh_request(
            self.oauth_cfg.as_ref(),
            &self.config,
            upstream.kind,
            bundle.oauth_profile,
            &bundle.refresh_token,
        )?;
        if cancel.is_cancelled() {
            return Err(SchedulerError::Job("oauth refresh cancelled".to_owned()));
        }
        if let Some(lease_slot) = lease_slot {
            let mut guard = lease_slot.lock().await;
            if cancel.is_cancelled() {
                return Err(SchedulerError::Job("oauth refresh cancelled".to_owned()));
            }
            if let Some(active) = guard.as_mut() {
                active.mark_provider_exchange_started();
            }
        }
        let response = match send_refresh_request(&self.http, request, cancel).await {
            Ok(response) => response,
            Err(RefreshRequestError::Endpoint { status, body })
                if is_terminal_refresh_failure(status.as_u16(), &body) =>
            {
                if crate::refresh::oauth_refresh_http_status_proves_no_rotation(status)
                    && let Some(flag) = definite_no_rotation
                {
                    flag.store(true, Ordering::SeqCst);
                }
                if record_terminal_failures {
                    let reason = if status == http::StatusCode::UNAUTHORIZED {
                        "status_401"
                    } else {
                        "status_400"
                    };
                    self.record_reconnect_required(&upstream, reason).await?;
                } else {
                    tracing::warn!(
                        upstream_id = %upstream.id,
                        %status,
                        "preserving inference eligibility after terminal auxiliary-triggered OAuth refresh rejection"
                    );
                }
                return Ok(RefreshOutcome::NotRefreshable);
            }
            Err(RefreshRequestError::Endpoint { status, .. }) => {
                if crate::refresh::oauth_refresh_http_status_proves_no_rotation(status)
                    && let Some(flag) = definite_no_rotation
                {
                    flag.store(true, Ordering::SeqCst);
                }
                return Err(SchedulerError::Job(format!(
                    "oauth token endpoint returned {status}"
                )));
            }
            Err(RefreshRequestError::Connect(error)) => {
                if let Some(flag) = definite_no_rotation {
                    flag.store(true, Ordering::SeqCst);
                }
                return Err(error);
            }
            Err(RefreshRequestError::Other(error)) => return Err(error),
        };
        let account_id = if upstream.kind == UpstreamKind::XaiOauth {
            bundle.account_id.or_else(|| {
                response.id_token.as_deref().and_then(|token| {
                    cc_lb_oauth_protocol::xai_identity_from_token(token).account_id
                })
            })
        } else {
            response.account_id.clone().or(bundle.account_id)
        };
        let refreshed = refreshed_token_parts(
            ExistingTokenParts {
                refresh_token: bundle.refresh_token,
                refresh_token_expires_at_unix_secs: bundle.refresh_token_expires_at_unix_secs,
                scopes: bundle.scopes,
            },
            response,
            unix_secs(self.clock.now()),
        );
        let updated = OAuthTokenBundle {
            access_token: refreshed.access_token,
            refresh_token: refreshed.refresh_token,
            expires_at_unix_secs: refreshed.expires_at_unix_secs,
            refresh_token_expires_at_unix_secs: refreshed.refresh_token_expires_at_unix_secs,
            account_id,
            project_id: bundle.project_id,
            oauth_profile: bundle.oauth_profile,
            scopes: refreshed.scopes,
            never_refresh: bundle.never_refresh,
            muse: None,
        };
        let encrypted_tokens =
            EncryptedOAuthTokens::encrypt(self.aead.as_ref(), &updated, upstream.id.as_bytes())
                .map_err(|error| SchedulerError::Job(error.to_string()))?;
        Ok(RefreshOutcome::Refreshed(RefreshedOAuthTokens {
            encrypted_tokens,
            expires_at_unix_secs: updated.expires_at_unix_secs,
        }))
    }

    pub(super) async fn record_reconnect_required(
        &self,
        upstream: &UpstreamRecord,
        reason: &str,
    ) -> SchedulerResult<()> {
        match UpstreamStore::set_status(
            self.storage.as_ref(),
            upstream.id,
            UpstreamStatusUpdate {
                last_apply_error: Some(Some(reason.to_owned())),
                expected_oauth_token_generation: Some(upstream.oauth_token_generation),
                ..UpstreamStatusUpdate::default()
            },
        )
        .await
        {
            Ok(()) | Err(StorageError::Conflict { .. }) => Ok(()),
            Err(error) => Err(storage_scheduler_error(error)),
        }
    }

    pub(super) async fn enqueue_metadata_refresh(
        &self,
        job: MetadataRefreshJob,
    ) -> SchedulerResult<()> {
        let idempotency_key = job.idempotency_key();
        let task = SchedulerPushTask {
            args: AdaptiveJob::MetadataRefresh(job),
            idempotency_key: Some(idempotency_key),
            run_at_unix_secs: None,
            max_attempts: None,
        };
        match self.backend.push_adaptive_task(task).await {
            Ok(()) | Err(SchedulerError::Conflict(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn reconcile_metadata_refresh(
        &self,
        job: MetadataRefreshJob,
        tick_unix_secs: u64,
    ) -> SchedulerResult<()> {
        let canonical_key = job.idempotency_key();
        let task = SchedulerPushTask {
            args: AdaptiveJob::MetadataRefresh(job.clone()),
            idempotency_key: Some(canonical_key.clone()),
            run_at_unix_secs: None,
            max_attempts: None,
        };
        match self.backend.push_adaptive_task(task).await {
            Ok(()) => Ok(()),
            Err(SchedulerError::Conflict(_)) => {
                match self
                    .backend
                    .adaptive_task_key_family_state(&canonical_key)
                    .await?
                {
                    AdaptiveTaskKeyState::Active
                    | AdaptiveTaskKeyState::RetryScheduled
                    | AdaptiveTaskKeyState::Done => Ok(()),
                    AdaptiveTaskKeyState::Missing | AdaptiveTaskKeyState::TerminalFailure => {
                        let recovery_key = format!("{canonical_key}:watchdog:{tick_unix_secs}");
                        let recovery_task = SchedulerPushTask {
                            args: AdaptiveJob::MetadataRefresh(job),
                            idempotency_key: Some(recovery_key),
                            run_at_unix_secs: None,
                            max_attempts: None,
                        };
                        match self.backend.push_adaptive_task(recovery_task).await {
                            Ok(()) | Err(SchedulerError::Conflict(_)) => Ok(()),
                            Err(error) => Err(error),
                        }
                    }
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Enqueues a metadata refresh for a long-lived credential, which never
    /// reaches the token-refresh path that normally schedules this job. A
    /// long-lived credential's `oauth_token_generation` is frozen, so the
    /// generation in `MetadataRefreshJob::idempotency_key` cannot rotate the
    /// key — and the unique index on `(job_type, idempotency_key)` covers
    /// `Done` rows until housekeeping reaps them (`dlq_retention_days`,
    /// default 30 days). Appending a coarse time bucket rotates the key on
    /// the same ~8-hour cadence at which a refreshing credential's
    /// generation advances, while repeated 60-second usage-poll ticks inside
    /// one bucket still collapse into a single job. The job payload keeps
    /// the real generation so the handler's stale check still applies, and a
    /// `Conflict` means this bucket's refresh is already queued — not an
    /// error.
    async fn enqueue_metadata_refresh_for_long_lived(
        &self,
        upstream: &UpstreamRecord,
        traceparent: Option<&str>,
    ) -> SchedulerResult<()> {
        let mut job = MetadataRefreshJob::new(upstream.id, upstream.oauth_token_generation);
        job.traceparent = traceparent.map(str::to_owned);
        let bucket = unix_secs(self.clock.now()) / LONG_LIVED_METADATA_REFRESH_BUCKET_SECS;
        let idempotency_key = format!("{}:{bucket}", job.idempotency_key());
        let task = SchedulerPushTask {
            args: AdaptiveJob::MetadataRefresh(job),
            idempotency_key: Some(idempotency_key),
            run_at_unix_secs: None,
            max_attempts: None,
        };
        match self.backend.push_adaptive_task(task).await {
            Ok(()) | Err(SchedulerError::Conflict(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn push_next_oauth_refresh_task(
        &self,
        upstream_id: uuid::Uuid,
        expected_generation: u64,
        expires_at_unix_secs: u64,
    ) -> SchedulerResult<()> {
        let job =
            OAuthRefreshJob::for_credential(upstream_id, expected_generation, expires_at_unix_secs);
        let idempotency_key =
            job.generation_idempotency_key(expected_generation, expires_at_unix_secs);
        let task = SchedulerPushTask {
            args: AdaptiveJob::OAuthRefresh(job),
            idempotency_key: Some(idempotency_key),
            run_at_unix_secs: Some(OAuthRefreshJob::run_at_for_expires_at(expires_at_unix_secs)),
            max_attempts: None,
        };
        match self.backend.push_adaptive_task(task).await {
            Ok(()) | Err(SchedulerError::Conflict(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn poll_usage(
        &self,
        upstream_id: uuid::Uuid,
        traceparent: Option<&str>,
    ) -> SchedulerResult<OAuthUsagePollObservation> {
        self.poll_usage_in_batch(upstream_id, traceparent, &OAuthUsagePollBatch::default())
            .await
    }

    pub(super) async fn poll_usage_in_batch(
        &self,
        upstream_id: uuid::Uuid,
        traceparent: Option<&str>,
        batch: &OAuthUsagePollBatch,
    ) -> SchedulerResult<OAuthUsagePollObservation> {
        self.poll_usage_into(upstream_id, traceparent, batch, None)
            .await
    }

    /// Polls like [`Self::poll_usage`] and also returns the quota samples this
    /// poll parsed. A caller that must judge its own request's effect reads
    /// these instead of the shared cache, which a concurrent poll that started
    /// earlier may overwrite with an older provider response.
    pub(super) async fn poll_usage_with_records(
        &self,
        upstream_id: uuid::Uuid,
    ) -> SchedulerResult<(OAuthUsagePollObservation, Vec<SubscriptionQuotaSample>)> {
        let mut records = Vec::new();
        let observation = self
            .poll_usage_into(
                upstream_id,
                None,
                &OAuthUsagePollBatch::default(),
                Some(&mut records),
            )
            .await?;
        Ok((observation, records))
    }

    async fn poll_usage_into(
        &self,
        upstream_id: uuid::Uuid,
        traceparent: Option<&str>,
        batch: &OAuthUsagePollBatch,
        records_out: Option<&mut Vec<SubscriptionQuotaSample>>,
    ) -> SchedulerResult<OAuthUsagePollObservation> {
        let Some(mut upstream) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream_id)
            .await
            .map_err(storage_scheduler_error)?
        else {
            return Ok(OAuthUsagePollObservation::Skip);
        };
        if !should_poll_oauth_usage(&upstream) {
            return Ok(OAuthUsagePollObservation::Skip);
        }
        if upstream.kind == UpstreamKind::MuseOauth {
            // The key exchange is both the credential renewal and the usage read.
            return self.poll_muse_subscription(upstream, records_out).await;
        }
        self.ensure_fresh_usage_token(&mut upstream).await?;
        if !should_poll_oauth_usage(&upstream) {
            return Ok(OAuthUsagePollObservation::Skip);
        }
        if upstream.kind == UpstreamKind::XaiOauth {
            return self.poll_xai_subscription(upstream, records_out).await;
        }
        let is_anthropic = upstream.kind == UpstreamKind::AnthropicOauth;
        let is_antigravity = upstream.kind == UpstreamKind::GeminiOauth
            && decrypt_bundle(&upstream, self.aead.as_ref())
                .ok()
                .is_some_and(|bundle| bundle.oauth_profile == GeminiOAuthProfile::Antigravity);
        let user_agent = if is_anthropic {
            batch
                .claude_code_user_agent(self.stores.anthropic_compatibility_kv.as_ref())
                .await?
        } else if is_antigravity {
            ANTIGRAVITY_OAUTH_USER_AGENT
        } else {
            ""
        };
        let fence = self.capture_usage_poll_fence(&upstream).await?;
        let poll_sequence = self.subscription_quota_cache.begin_poll();
        let observed_at_unix_secs = unix_secs(self.clock.now());
        let first_response = match self
            .fetch_usage_with_current_token(&upstream, user_agent)
            .await
        {
            FetchOutcome::Response(response) => response,
            FetchOutcome::Network => {
                self.refresh_openai_reset_inventory_without_usage(&upstream, &fence)
                    .await;
                return Ok(OAuthUsagePollObservation::NetworkFailure {
                    observed_at_unix_secs,
                });
            }
        };
        let response = if first_response.status == http::StatusCode::UNAUTHORIZED {
            match self.force_refresh_usage_token(&mut upstream).await {
                Ok(true) => match self
                    .fetch_usage_with_current_token(&upstream, user_agent)
                    .await
                {
                    FetchOutcome::Response(retry_response) => {
                        if retry_response.status == http::StatusCode::UNAUTHORIZED {
                            self.record_reconnect_required(&upstream, "status_401")
                                .await?;
                        }
                        retry_response
                    }
                    FetchOutcome::Network => {
                        self.refresh_openai_reset_inventory_without_usage(&upstream, &fence)
                            .await;
                        return Ok(OAuthUsagePollObservation::NetworkFailure {
                            observed_at_unix_secs,
                        });
                    }
                },
                Ok(false) => first_response,
                Err(error) => {
                    tracing::warn!(upstream_id = %upstream.id, %error, "oauth usage force-refresh failed");
                    first_response
                }
            }
        } else {
            first_response
        };
        let response_received_at_unix_millis = now_unix_millis(&*self.clock);
        if !response.status.is_success() {
            if !matches!(
                response.status,
                http::StatusCode::UNAUTHORIZED
                    | http::StatusCode::FORBIDDEN
                    | http::StatusCode::PROXY_AUTHENTICATION_REQUIRED
            ) {
                self.refresh_openai_reset_inventory_without_usage(&upstream, &fence)
                    .await;
            }
            return Ok(if response.status == http::StatusCode::TOO_MANY_REQUESTS {
                OAuthUsagePollObservation::Throttled {
                    observed_at_unix_secs,
                }
            } else {
                OAuthUsagePollObservation::StatusFailure {
                    observed_at_unix_secs,
                    status: response.status.as_u16(),
                }
            });
        }
        let is_openai = upstream.kind == UpstreamKind::OpenaiOauth;
        if !is_openai {
            self.validate_usage_poll_fence(&upstream, &fence).await?;
        }
        let observed_at_unix_millis = response_received_at_unix_millis;
        let (mut records, cedar_ember, affected_main_published, raw_updates) = if is_anthropic {
            let (records, cedar_ember) =
                parse_usage_body(upstream.id, &response.body, observed_at_unix_millis)?;
            let affected_main_published = records.iter().any(|sample| {
                sample.window != SubscriptionQuotaWindow::Overage
                    && sample.sample_kind != SubscriptionQuotaSampleKind::Absent
                    && (sample.utilization.is_some() || sample.status.is_some())
            });
            (
                records,
                cedar_ember,
                affected_main_published,
                super::usage::GeminiRawUpdates::default(),
            )
        } else {
            let bundle = decrypt_bundle(&upstream, self.aead.as_ref())?;
            let (records, affected_main_published, raw_updates) =
                match super::usage::parse_provider_usage_body(
                    super::usage::ProviderUsageContext {
                        upstream_id: upstream.id,
                        kind: upstream.kind,
                        profile: bundle.oauth_profile,
                        project_id: bundle.project_id.as_deref(),
                    },
                    &response.body,
                    observed_at_unix_millis,
                ) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        self.refresh_openai_reset_inventory_without_usage(&upstream, &fence)
                            .await;
                        return Err(error);
                    }
                };
            (records, None, affected_main_published, raw_updates)
        };
        let openai_inventory = if is_openai {
            let inventory = self
                .fetch_openai_reset_inventory(&upstream, &fence, Some(response.body.as_ref()))
                .await?;
            self.validate_usage_poll_fence(&upstream, &fence).await?;
            let order = self
                .subscription_quota_cache
                .credit_request_order(poll_sequence);
            for record in &mut records {
                if let Some(credits) = record.credits.as_mut() {
                    credits.stamp_observations(
                        observed_at_unix_millis,
                        cc_lb_domain::CreditSource::Api,
                    );
                    credits.stamp_request_order(order);
                }
            }
            inventory
        } else {
            None
        };
        self.publish_usage_poll(&upstream, &fence, poll_sequence, &records)
            .await?;
        if let Some(out) = records_out {
            *out = std::mem::take(&mut records);
        }
        if upstream.kind == UpstreamKind::GeminiOauth {
            let bundle = decrypt_bundle(&upstream, self.aead.as_ref())?;
            let binding = GeminiRawQuotaBinding::from_credential(
                bundle.account_id.as_deref(),
                bundle.project_id.as_deref(),
                upstream.oauth_token_generation,
            );
            self.validate_usage_poll_fence(&upstream, &fence).await?;
            if let Err(error) = persist_gemini_quota_observation(
                self.storage.as_ref(),
                upstream.id,
                binding,
                raw_updates.gemini,
                raw_updates.third_party,
                raw_updates.responses,
            )
            .await
            {
                tracing::warn!(upstream_id = %upstream.id, %error, "Gemini period-unknown quota write failed");
            }
        }
        if !is_anthropic {
            let bundle = decrypt_bundle(&upstream, self.aead.as_ref())?;
            self.enrich_provider_account_metadata(
                &upstream,
                &bundle,
                &response.body,
                observed_at_unix_millis,
            )
            .await;
            if is_openai {
                self.refresh_codex_model_catalog_if_due(
                    &upstream,
                    &bundle,
                    &fence,
                    &response.body,
                    observed_at_unix_millis,
                )
                .await;
            }
        }
        if is_anthropic
            && self
                .validate_usage_poll_fence(&upstream, &fence)
                .await
                .is_ok()
        {
            let fingerprint = upstream.oauth_credential_fingerprint().unwrap_or_default();
            self.persist_cedar_ember(
                upstream.id,
                fingerprint,
                fence.epoch(),
                cedar_ember.clone(),
                observed_at_unix_millis,
            )
            .await;
            if cedar_ember.is_some() {
                self.ensure_cedar_ember_identity(&upstream, fingerprint, user_agent)
                    .await;
            }
        }
        if let Some(record) = openai_inventory {
            self.persist_openai_reset_inventory(&upstream, &fence, &record)
                .await;
        }
        if is_anthropic && upstream.oauth_never_refresh {
            self.enqueue_metadata_refresh_for_long_lived(&upstream, traceparent)
                .await?;
        }
        Ok(OAuthUsagePollObservation::Success {
            observed_at_unix_secs,
            window_start_unix_millis: observed_at_unix_millis,
            window_end_unix_millis: observed_at_unix_millis,
            affected_main_quota_published: affected_main_published,
        })
    }

    async fn fetch_xai_subscription_with_cancel(
        &self,
        base_url: Option<&url::Url>,
        access_token: &str,
    ) -> SchedulerResult<XaiSubscriptionObservation> {
        if self.cancel.is_cancelled() {
            return Err(SchedulerError::Job(
                "xAI subscription poll cancelled".to_owned(),
            ));
        }
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {
                Err(SchedulerError::Job("xAI subscription poll cancelled".to_owned()))
            }
            observation = XaiSubscriptionObservation::fetch(base_url, access_token) => {
                Ok(observation)
            }
        }
    }

    async fn try_refresh_xai_auxiliary_token(
        &self,
        upstream: &mut UpstreamRecord,
    ) -> SchedulerResult<bool> {
        if refresh_requires_reconnect(upstream.last_apply_error.as_deref()) {
            return Ok(false);
        }
        let bundle = decrypt_bundle(upstream, self.aead.as_ref())?;
        if bundle.never_refresh
            || bundle.refresh_token.trim().is_empty()
            || bundle
                .refresh_token_expires_at_unix_secs
                .is_some_and(|deadline| deadline <= unix_secs(self.clock.now()))
        {
            // Auxiliary endpoints have separate permissions; never mark reconnect required here.
            return Ok(false);
        }
        let starting_generation = upstream.oauth_token_generation;
        let lease_opt = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {
                return Err(SchedulerError::Job("xAI auxiliary refresh cancelled".to_owned()));
            }
            lease = crate::refresh::try_acquire_oauth_refresh_lease_cancellation_safe(
                self.storage.clone(),
                self.storage.clone(),
                upstream.id,
                starting_generation,
                unix_secs(self.clock.now()),
            ) => lease.map_err(storage_scheduler_error)?,
        };
        let Some(lease) = lease_opt else {
            if let Some(refreshed) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream.id)
                .await
                .map_err(storage_scheduler_error)?
                && refreshed.oauth_token_generation > starting_generation
            {
                *upstream = refreshed;
                return Ok(true);
            }
            return Ok(false);
        };

        let replica_id = self.replica_id.unwrap_or_else(Uuid::new_v4);
        let (refreshed_ok, updated) = self
            .spawn_leased_xai_auxiliary_refresh(
                upstream.clone(),
                lease,
                replica_id,
                starting_generation,
            )
            .await
            .map_err(|error| {
                SchedulerError::Job(format!("xAI auxiliary refresh task failed: {error}"))
            })??;
        if let Some(updated) = updated {
            *upstream = updated;
        }
        Ok(refreshed_ok)
    }

    fn spawn_leased_xai_auxiliary_refresh(
        &self,
        upstream: UpstreamRecord,
        lease: crate::refresh::OAuthRefreshLease,
        replica_id: Uuid,
        starting_generation: u64,
    ) -> tokio::task::JoinHandle<SchedulerResult<(bool, Option<UpstreamRecord>)>> {
        let dispatch = self.clone();
        #[cfg(test)]
        use super::http::spawn_with_xai_test_endpoint as spawn;
        #[cfg(not(test))]
        use tokio::spawn;
        spawn(async move {
            let upstream_id = upstream.id;
            let active_lease = ActiveOAuthRefreshLease::start(
                dispatch.storage.clone(),
                dispatch.clock.clone(),
                dispatch.cancel.clone(),
                lease,
                starting_generation,
            );
            let lease_cancel = active_lease.cancel_token();
            let lease_slot = Arc::new(tokio::sync::Mutex::new(Some(active_lease)));
            let lease_fenced_conflict = Arc::new(AtomicBool::new(false));
            let committed_generation = Arc::new(AtomicU64::new(starting_generation));
            let definite_no_rotation = Arc::new(AtomicBool::new(false));
            let fenced_upstreams = FencedOAuthRefreshUpstreams {
                storage: dispatch.storage.clone(),
                lease: Arc::clone(&lease_slot),
                lease_fenced_conflict,
                committed_generation,
            };

            // Execute leased refresh with `record_terminal_failures = false` so a
            // rejected refresh token triggered while polling billing never writes
            // `last_apply_error` and never disables still-valid inference tokens.
            let refresh_result = dispatch
                .refresh_upstream_with_cancel(
                    upstream,
                    &lease_cancel,
                    Some(&lease_slot),
                    Some(&definite_no_rotation),
                    false,
                )
                .await;

            let mut refreshed_ok = false;
            let mut updated_record: Option<UpstreamRecord> = None;
            let mut commit_or_refresh_error: Option<SchedulerError> = None;
            match refresh_result {
                Ok(RefreshOutcome::Refreshed(refreshed)) => {
                    match fenced_upstreams
                        .complete_refresh(upstream_id, replica_id, refreshed.encrypted_tokens)
                        .await
                    {
                        Ok(updated) => {
                            let new_generation = updated.oauth_token_generation;
                            updated_record = Some(updated);
                            refreshed_ok = true;
                            if let Err(error) = dispatch
                                .push_next_oauth_refresh_task(
                                    upstream_id,
                                    new_generation,
                                    refreshed.expires_at_unix_secs,
                                )
                                .await
                            {
                                tracing::warn!(
                                    upstream_id = %upstream_id,
                                    %error,
                                    "failed to schedule next oauth refresh after xAI auxiliary refresh"
                                );
                            }
                        }
                        Err(error) => commit_or_refresh_error = Some(error),
                    }
                }
                Ok(RefreshOutcome::NotRefreshable) => {}
                Err(error) => commit_or_refresh_error = Some(error),
            }

            let observed_generation =
                UpstreamStore::read_oauth_token_generation(dispatch.storage.as_ref(), upstream_id)
                    .await
                    .ok()
                    .flatten();
            let final_generation = observed_generation.unwrap_or(starting_generation);
            let generation_advanced =
                observed_generation.is_some_and(|current| current > starting_generation);

            if let Some(active) = lease_slot.lock().await.take() {
                if active.provider_exchange_started()
                    && !generation_advanced
                    && !definite_no_rotation.load(Ordering::SeqCst)
                {
                    active.retire_without_release().await;
                } else if let Err(error) = active.release(final_generation).await {
                    tracing::warn!(
                        error = %error,
                        upstream_id = %upstream_id,
                        "failed to release xAI auxiliary oauth refresh lease"
                    );
                }
            }

            let result = if dispatch.cancel.is_cancelled() {
                Err(SchedulerError::Job(
                    "xAI auxiliary refresh cancelled".to_owned(),
                ))
            } else if !refreshed_ok
                && generation_advanced
                && let Some(reloaded) =
                    UpstreamStore::get_by_id(dispatch.storage.as_ref(), upstream_id)
                        .await
                        .map_err(storage_scheduler_error)
                        .ok()
                        .flatten()
            {
                Ok((true, Some(reloaded)))
            } else if let Some(error) = commit_or_refresh_error {
                Err(error)
            } else {
                Ok((refreshed_ok, updated_record))
            };
            #[cfg(test)]
            super::http::notify_xai_test_aux_refresh_done();
            result
        })
    }

    async fn poll_xai_subscription(
        &self,
        mut upstream: UpstreamRecord,
        records_out: Option<&mut Vec<SubscriptionQuotaSample>>,
    ) -> SchedulerResult<OAuthUsagePollObservation> {
        use http::StatusCode;
        let mut bundle = decrypt_bundle(&upstream, self.aead.as_ref())?;
        let mut observed_at = now_unix_millis(&*self.clock);
        let mut observed_at_unix_secs = observed_at / 1_000;
        if bundle.expires_at_unix_secs <= observed_at_unix_secs {
            return Ok(OAuthUsagePollObservation::Skip);
        }
        // Auxiliary endpoints and inference have different permissions.
        // Their failures affect the poll cursor, never credential eligibility.
        let mut fence = self.capture_usage_poll_fence(&upstream).await?;
        let poll_sequence = self.subscription_quota_cache.begin_poll();
        let mut observation = self
            .fetch_xai_subscription_with_cancel(upstream.base_url.as_ref(), &bundle.access_token)
            .await?;
        if matches!(
            observation.billing_result(),
            Err(FetchError::Status(StatusCode::UNAUTHORIZED))
        ) {
            match self.try_refresh_xai_auxiliary_token(&mut upstream).await {
                Ok(true) => {
                    bundle = decrypt_bundle(&upstream, self.aead.as_ref())?;
                    fence = self.capture_usage_poll_fence(&upstream).await?;
                    observed_at = now_unix_millis(&*self.clock);
                    observed_at_unix_secs = observed_at / 1_000;
                    observation = self
                        .fetch_xai_subscription_with_cancel(
                            upstream.base_url.as_ref(),
                            &bundle.access_token,
                        )
                        .await?;
                }
                Ok(false) => {}
                Err(error) => {
                    if self.cancel.is_cancelled() {
                        return Err(error);
                    }
                    tracing::warn!(
                        upstream_id = %upstream.id,
                        %error,
                        "xAI auxiliary usage force-refresh failed"
                    );
                }
            }
        }
        self.validate_usage_poll_fence(&upstream, &fence).await?;
        let previous = self
            .storage
            .get_upstream_subscription_metadata(upstream.id)
            .await
            .map_err(storage_scheduler_error)?;
        let mut claims = cc_lb_oauth_protocol::xai_identity_from_token(&bundle.access_token);
        claims.account_id = bundle.account_id;
        let (metadata, _) = observation.metadata_record(
            upstream.id,
            upstream.oauth_token_generation,
            claims,
            previous.as_ref(),
            observed_at,
        );
        if previous.as_ref().is_none_or(|stored| {
            stored.observed_at_unix_millis <= metadata.observed_at_unix_millis
                && (stored.raw_bootstrap != metadata.raw_bootstrap
                    || stored.organization_role != metadata.organization_role)
        }) && let Err(error) = self
            .storage
            .compare_and_put_upstream_subscription_metadata(
                &metadata,
                upstream.oauth_token_generation,
                previous.as_ref(),
            )
            .await
        {
            tracing::warn!(upstream_id = %upstream.id, %error, "xAI subscription metadata write failed");
        }
        match observation.billing_result() {
            Ok(()) => {}
            Err(FetchError::Status(StatusCode::TOO_MANY_REQUESTS)) => {
                return Ok(OAuthUsagePollObservation::Throttled {
                    observed_at_unix_secs,
                });
            }
            Err(FetchError::Status(status)) => {
                return Ok(OAuthUsagePollObservation::StatusFailure {
                    observed_at_unix_secs,
                    status: status.as_u16(),
                });
            }
            Err(FetchError::InvalidBody) => {
                tracing::warn!(
                    upstream_id = %upstream.id,
                    reason = "invalid_body",
                    "xAI billing response returned invalid body"
                );
                return Ok(OAuthUsagePollObservation::NetworkFailure {
                    observed_at_unix_secs,
                });
            }
            Err(FetchError::Transport) => {
                return Ok(OAuthUsagePollObservation::NetworkFailure {
                    observed_at_unix_secs,
                });
            }
        }
        let samples = observation.quota_samples(upstream.id, observed_at);
        let mut affected_main_quota_published = false;
        if !samples.is_empty() {
            if !self
                .storage
                .record_subscription_quota_poll(&samples, &xai_quota_fence(&upstream))
                .await
                .map_err(storage_scheduler_error)?
            {
                return Err(SchedulerError::Job(
                    "xAI usage poll identity changed before durable publication".to_owned(),
                ));
            }
            if !self
                .subscription_quota_cache
                .publish_poll(upstream.id, poll_sequence, &samples)
            {
                return Err(SchedulerError::Job(
                    "a newer usage poll already published routing quota".to_owned(),
                ));
            }
            affected_main_quota_published = samples.iter().any(|sample| {
                sample.sample_kind != cc_lb_storage_api::SubscriptionQuotaSampleKind::Absent
                    && (sample.utilization.is_some() || sample.status.is_some())
            });
        } else if let Some(reason) = observation.sample_drop_reason() {
            tracing::warn!(
                upstream_id = %upstream.id,
                reason,
                "xAI billing period was present but produced no quota samples"
            );
        }
        if let Some(out) = records_out {
            *out = samples;
        }
        Ok(OAuthUsagePollObservation::Success {
            observed_at_unix_secs,
            window_start_unix_millis: observed_at,
            window_end_unix_millis: observed_at,
            affected_main_quota_published,
        })
    }

    /// Display metadata is independent of quota observation success. Failed
    /// enrichment never changes credentials, quotas, or the poll outcome.
    async fn enrich_provider_account_metadata(
        &self,
        upstream: &UpstreamRecord,
        bundle: &OAuthTokenBundle,
        usage_body: &[u8],
        observed_at_unix_millis: u64,
    ) {
        let expected_generation = upstream.oauth_token_generation;
        let metadata = match self
            .storage
            .get_upstream_subscription_metadata(upstream.id)
            .await
        {
            Ok(metadata) => metadata,
            Err(_) => return,
        };
        let mut identity = bound_provider_identity(
            upstream.kind,
            bundle,
            metadata.as_ref(),
            expected_generation,
        );
        let changed = match upstream.kind {
            UpstreamKind::OpenaiOauth => {
                let Ok(usage) = serde_json::from_slice::<serde_json::Value>(usage_body) else {
                    return;
                };
                // An unchanged write would still notify every replica to rebuild
                // its routing view on each usage poll.
                let stored = identity.clone();
                merge_openai_usage_identity(&mut identity, bundle, &usage) && identity != stored
            }
            UpstreamKind::GeminiOauth => {
                let missing = identity.plan.is_none()
                    || (identity.account_name.is_none() && identity.plan_name.is_none());
                let recent = metadata.as_ref().is_some_and(|record| {
                    observed_at_unix_millis.saturating_sub(
                        u64::try_from(record.observed_at_unix_millis).unwrap_or_default(),
                    ) < LONG_LIVED_METADATA_REFRESH_BUCKET_SECS * 1_000
                });
                if recent && !missing {
                    return;
                }
                let (load, userinfo) = fetch_gemini_account_metadata(
                    &self.http,
                    &self.config,
                    upstream.base_url.as_ref(),
                    bundle,
                    &self.cancel,
                )
                .await;
                merge_gemini_account_metadata(
                    &mut identity,
                    bundle,
                    load.as_ref(),
                    userinfo.as_ref(),
                )
            }
            _ => false,
        };
        if !changed {
            return;
        }
        let mut bootstrap = serde_json::json!({"oauth_account": identity});
        if upstream.kind == UpstreamKind::GeminiOauth
            && bundle
                .account_id
                .as_deref()
                .is_none_or(|email| email.trim().is_empty())
        {
            bootstrap["oauth_account_generation"] = serde_json::json!(expected_generation);
        }
        let record = cc_lb_storage_api::UpstreamSubscriptionMetadataRecord {
            upstream_id: upstream.id,
            organization_uuid: None,
            organization_role: None,
            workspace_role: None,
            observed_at_unix_millis: i64::try_from(observed_at_unix_millis).unwrap_or(i64::MAX),
            last_error: None,
            raw_roles: None,
            account_email: None,
            raw_bootstrap: Some(bootstrap.to_string()),
        };
        #[cfg(test)]
        tests::before_provider_metadata_write().await;
        if let Err(error) = self
            .storage
            .compare_and_put_upstream_subscription_metadata(
                &record,
                expected_generation,
                metadata.as_ref(),
            )
            .await
        {
            tracing::warn!(upstream_id = %upstream.id, %error, "provider display metadata write failed");
        }
    }

    async fn refresh_codex_model_catalog_if_due(
        &self,
        upstream: &UpstreamRecord,
        bundle: &OAuthTokenBundle,
        fence: &super::limit_resets::UsagePollFence,
        usage_body: &[u8],
        observed_at_unix_millis: u64,
    ) {
        let now_unix_secs = observed_at_unix_millis / 1000;
        let base_url = match upstream_base_url(upstream) {
            Ok(url) => url,
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "codex model catalog base_url invalid");
                return;
            }
        };
        let plan = sonic_rs::from_slice::<serde_json::Value>(usage_body)
            .ok()
            .and_then(|val| metadata_text(val.get("plan_type")))
            .or_else(|| openai_identity_from_token(&bundle.access_token).plan);
        {
            let view = self.dynamic_view.load();
            let mut cache = view.codex_model_catalog_cache.write();
            if let Some(plan_value) = plan.clone() {
                cache.set_plan_for_fence(
                    upstream.id,
                    bundle.account_id.as_deref(),
                    base_url.as_str(),
                    plan_value,
                );
            }
            if !cache.should_refresh(
                upstream.id,
                bundle.account_id.as_deref(),
                base_url.as_str(),
                now_unix_secs,
                cc_lb_control::DEFAULT_CODEX_MODEL_CATALOG_REFRESH_INTERVAL_SECS,
            ) {
                return;
            }
            cache.record_refresh_attempt(
                upstream.id,
                bundle.account_id.as_deref(),
                base_url.as_str(),
                now_unix_secs,
            );
        }
        let user_agent = "codex-cli";
        let response = match fetch_codex_models(
            &self.http,
            &base_url,
            &bundle.access_token,
            bundle.account_id.as_deref(),
            user_agent,
            &self.cancel,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "codex model catalog fetch failed");
                return;
            }
        };
        if !response.status.is_success() {
            tracing::warn!(
                upstream_id = %upstream.id,
                status = response.status.as_u16(),
                "codex model catalog fetch returned non-success status"
            );
            return;
        }
        if self
            .validate_usage_poll_fence(upstream, fence)
            .await
            .is_err()
        {
            return;
        }
        // Fence against destination (`base_url`) or upstream deletion landing
        // while the `/codex/models` fetch was in flight.
        let live_base_matches = |view: &cc_lb_control::DynamicView| {
            view.upstreams_snapshot()
                .iter()
                .find(|u| u.id == upstream.id)
                .and_then(|live| upstream_base_url(live).ok())
                .is_some_and(|live_url| {
                    live_url.as_str().trim_end_matches('/')
                        == base_url.as_str().trim_end_matches('/')
                })
        };
        if !live_base_matches(&self.dynamic_view.load()) {
            return;
        }
        let value = match sonic_rs::from_slice::<serde_json::Value>(&response.body) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "codex model catalog body invalid JSON");
                return;
            }
        };
        let Some(mut snapshot) = cc_lb_control::parse_codex_models_snapshot(
            upstream.id,
            bundle.account_id.clone(),
            base_url.as_str().to_owned(),
            now_unix_secs,
            &value,
        ) else {
            tracing::warn!(upstream_id = %upstream.id, "codex model catalog body had no valid models");
            return;
        };
        snapshot.observed_at_unix_millis = Some(observed_at_unix_millis);
        for drift in cc_lb_control::detect_plan_seed_drift(plan.as_deref(), &snapshot) {
            metrics::counter!(
                "cc_lb_codex_plan_seed_drift_total",
                "plan" => drift.plan.clone(),
                "service_tier" => drift.service_tier
            )
            .increment(1);
            tracing::warn!(
                upstream_id = %upstream.id,
                plan = drift.plan.as_str(),
                service_tier = drift.service_tier,
                seed_expected = drift.seed_expected,
                observed = drift.observed,
                "codex /models observation disagreed with cold-start plan seed"
            );
        }
        let serialized = match serde_json::to_string(&snapshot) {
            Ok(serialized) => serialized,
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "codex model catalog serialize failed");
                return;
            }
        };
        let _guard = tokio::select! {
            _ = self.cancel.cancelled() => return,
            guard = self.dynamic_view.lock_rebuild() => guard,
        };
        let view = self.dynamic_view.load();
        if !live_base_matches(&view) {
            return;
        }
        let epoch_key =
            cc_lb_control::openai_limit_resets::openai_limit_reset_epoch_meta_key(upstream.id);
        let write = cc_lb_storage_api::CodexCatalogWrite {
            upstream,
            reset_epoch_key: &epoch_key,
            reset_epoch: fence.epoch(),
            account_id: bundle.account_id.as_deref(),
            source_url: base_url.as_str(),
            observed_at_unix_millis,
            value: &serialized,
        };
        match self.storage.put_codex_catalog(&write).await {
            Ok(true) => {
                // Read the committed slot, not the in-flight observation. A
                // slower local publisher must not race a newer replica read.
                let ids = std::collections::HashSet::from([upstream.id]);
                crate::dynamic_view_builder::refresh_codex_catalog_from_store(
                    self.storage.as_ref(),
                    &view.codex_model_catalog_cache,
                    Some(&ids),
                )
                .await;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "codex model catalog persist failed");
            }
        }
    }

    /// Persists the polled `cedar_ember` block so every replica — not just
    /// the one that polled — can serve it. Best-effort: a failed write is
    /// retried by the next tick.
    async fn persist_cedar_ember(
        &self,
        upstream_id: uuid::Uuid,
        credential_fingerprint: u64,
        epoch: Option<uuid::Uuid>,
        status: Option<CedarEmberStatus>,
        observed_at_unix_millis: u64,
    ) {
        let record = CedarEmberPollRecord {
            credential_fingerprint,
            epoch,
            observed_at_unix_millis,
            status,
        };
        let value = match serde_json::to_string(&record) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%upstream_id, %error, "cedar_ember snapshot serialize failed");
                return;
            }
        };
        if let Err(error) = self
            .storage
            .put_meta_value(&cedar_ember_meta_key(upstream_id), &value)
            .await
        {
            tracing::warn!(%upstream_id, %error, "cedar_ember snapshot write failed");
        }
    }

    /// Fetches the OAuth identity once per credential — only when a coupon
    /// exists and no identity is bound to this fingerprint yet. The claim
    /// endpoint still re-verifies the live profile; this record only fills
    /// the GET's account/org fields.
    async fn ensure_cedar_ember_identity(
        &self,
        upstream: &UpstreamRecord,
        credential_fingerprint: u64,
        user_agent: &str,
    ) {
        let upstream_id = upstream.id;
        let key = cedar_ember_identity_meta_key(upstream_id);
        match self.storage.get_meta_value(&key).await {
            Ok(Some(raw)) => {
                let bound = serde_json::from_str::<CedarEmberIdentityRecord>(&raw)
                    .map(|record| record.credential_fingerprint == credential_fingerprint)
                    .unwrap_or(false);
                if bound {
                    return;
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%upstream_id, %error, "cedar_ember identity read failed");
                return;
            }
        }
        let bundle = match decrypt_bundle(upstream, self.aead.as_ref()) {
            Ok(bundle) => bundle,
            Err(error) => {
                tracing::warn!(%upstream_id, %error, "cedar_ember identity decrypt failed");
                return;
            }
        };
        let base_url = match upstream_base_url(upstream) {
            Ok(base_url) => base_url,
            Err(error) => {
                tracing::warn!(%upstream_id, %error, "cedar_ember identity base url invalid");
                return;
            }
        };
        let profile = match fetch_oauth_profile_at(
            &self.http,
            &base_url,
            &bundle.access_token,
            user_agent,
            &self.cancel,
        )
        .await
        {
            Ok(profile) => profile,
            Err(error) => {
                tracing::warn!(%upstream_id, %error, "cedar_ember identity profile fetch failed");
                return;
            }
        };
        let (Some(account_id), Some(organization_id)) = (
            profile.account.and_then(|account| account.uuid),
            profile
                .organization
                .and_then(|organization| organization.uuid),
        ) else {
            tracing::warn!(%upstream_id, "cedar_ember identity profile missing account/org uuid");
            return;
        };
        let record = CedarEmberIdentityRecord {
            credential_fingerprint,
            account_id,
            organization_id,
        };
        let value = match serde_json::to_string(&record) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%upstream_id, %error, "cedar_ember identity serialize failed");
                return;
            }
        };
        if let Err(error) = self.storage.put_meta_value(&key, &value).await {
            tracing::warn!(%upstream_id, %error, "cedar_ember identity write failed");
        }
    }

    async fn fetch_usage_with_current_token(
        &self,
        upstream: &UpstreamRecord,
        user_agent: &str,
    ) -> FetchOutcome {
        let bundle = match decrypt_bundle(upstream, self.aead.as_ref()) {
            Ok(bundle) => bundle,
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "oauth usage decrypt bundle failed");
                return FetchOutcome::Network;
            }
        };
        let base_url = match upstream_base_url(upstream) {
            Ok(base_url) => base_url,
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "oauth usage base url invalid");
                return FetchOutcome::Network;
            }
        };
        let summary_response = match fetch_usage(
            &self.http,
            &base_url,
            upstream.kind,
            bundle.oauth_profile,
            &bundle.access_token,
            bundle.account_id.as_deref(),
            bundle.project_id.as_deref(),
            user_agent,
            &self.cancel,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "oauth usage poll fetch failed");
                return FetchOutcome::Network;
            }
        };
        if upstream.kind == UpstreamKind::GeminiOauth {
            let user_agent = match bundle.oauth_profile {
                GeminiOAuthProfile::GeminiCli => user_agent,
                GeminiOAuthProfile::Antigravity => {
                    cc_lb_oauth_protocol::ANTIGRAVITY_OAUTH_USER_AGENT
                }
            };
            return self
                .complete_gemini_usage(
                    &base_url,
                    bundle.oauth_profile,
                    &bundle.access_token,
                    bundle.project_id.as_deref(),
                    user_agent,
                    summary_response,
                )
                .await;
        }
        FetchOutcome::Response(summary_response)
    }

    async fn complete_gemini_usage(
        &self,
        base_url: &url::Url,
        profile: GeminiOAuthProfile,
        access_token: &str,
        project_id: Option<&str>,
        user_agent: &str,
        summary_response: crate::scheduler_dispatch::http::UsageFetchResponse,
    ) -> FetchOutcome {
        let summary_observed_at_unix_millis = summary_response
            .status
            .is_success()
            .then(|| now_unix_millis(&*self.clock));
        if summary_response.status == http::StatusCode::UNAUTHORIZED
            || summary_response.status == http::StatusCode::TOO_MANY_REQUESTS
        {
            return FetchOutcome::Response(summary_response);
        }
        let present = if summary_response.status.is_success() {
            gemini_summary_groups(&summary_response.body).unwrap_or((false, false))
        } else {
            (false, false)
        };
        let mut fallback = None;
        let mut fallback_observed_at_unix_millis = None;
        let mut fallback_succeeded = false;
        if !present.0 || !present.1 {
            match fetch_gemini_quota(
                &self.http,
                base_url,
                profile,
                access_token,
                project_id,
                user_agent,
                &self.cancel,
            )
            .await
            {
                Ok(response) if response.status == http::StatusCode::UNAUTHORIZED => {
                    return FetchOutcome::Response(response);
                }
                Ok(response) if response.status.is_success() => {
                    let received_at_unix_millis = now_unix_millis(&*self.clock);
                    match sonic_rs::from_slice::<serde_json::Value>(&response.body) {
                        Ok(value) if value.is_object() => {
                            fallback = Some(value);
                            fallback_observed_at_unix_millis = Some(received_at_unix_millis);
                            fallback_succeeded = true;
                        }
                        Ok(_) => {
                            tracing::warn!(status = %response.status, "Gemini quota fallback was not a JSON object")
                        }
                        Err(error) => {
                            tracing::warn!(status = %response.status, line = error.line(), column = error.column(), "Gemini quota fallback JSON parse failed")
                        }
                    }
                }
                Ok(response) => {
                    tracing::warn!(status = %response.status, "Gemini quota fallback failed")
                }
                Err(error) => tracing::warn!(%error, "Gemini quota fallback fetch failed"),
            }
        }
        if !summary_response.status.is_success() && !fallback_succeeded {
            return FetchOutcome::Response(summary_response);
        }
        let summary = if summary_response.status.is_success() {
            serde_json::from_slice(&summary_response.body).unwrap_or(serde_json::Value::Null)
        } else {
            serde_json::Value::Null
        };
        let body = match serde_json::to_vec(&serde_json::json!({
            "summary": summary,
            "fallback": fallback,
            "summary_observed_at_unix_millis": summary_observed_at_unix_millis,
            "fallback_observed_at_unix_millis": fallback_observed_at_unix_millis,
            "fallback_groups": {"gemini": !present.0, "third_party": !present.1},
        })) {
            Ok(body) => Bytes::from(body),
            Err(error) => {
                tracing::warn!(%error, "Gemini quota response envelope encode failed");
                return FetchOutcome::Network;
            }
        };
        FetchOutcome::Response(crate::scheduler_dispatch::http::UsageFetchResponse {
            status: http::StatusCode::OK,
            body,
        })
    }

    pub(super) async fn ensure_fresh_usage_token(
        &self,
        upstream: &mut UpstreamRecord,
    ) -> SchedulerResult<()> {
        if refresh_requires_reconnect(upstream.last_apply_error.as_deref()) {
            return Ok(());
        }
        let bundle = decrypt_bundle(upstream, self.aead.as_ref())?;
        if bundle.never_refresh {
            // Long-lived credentials are never refreshed.
            return Ok(());
        }
        if bundle
            .refresh_token_expires_at_unix_secs
            .is_some_and(|deadline| deadline <= unix_secs(self.clock.now()))
        {
            self.record_reconnect_required(upstream, "refresh_token_expired")
                .await?;
        } else {
            if bundle
                .expires_at_unix_secs
                .saturating_sub(TOKEN_REFRESH_LOOKAHEAD_SECS)
                > unix_secs(self.clock.now())
            {
                return Ok(());
            }
            let Some(lazy_refresher) = self.lazy_refresher.as_ref() else {
                return Ok(());
            };
            if let Err(error) = lazy_refresher.refresh_one(upstream.id).await {
                tracing::warn!(upstream_id = %upstream.id, %error, "oauth usage proactive refresh failed");
            }
        }
        if let Some(refreshed) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream.id)
            .await
            .map_err(storage_scheduler_error)?
        {
            *upstream = refreshed;
        }
        Ok(())
    }

    pub(super) async fn force_refresh_usage_token(
        &self,
        upstream: &mut UpstreamRecord,
    ) -> SchedulerResult<bool> {
        if refresh_requires_reconnect(upstream.last_apply_error.as_deref()) {
            return Ok(false);
        }
        let bundle = decrypt_bundle(upstream, self.aead.as_ref())?;
        let reason = if bundle.never_refresh {
            // A long-lived credential cannot rotate after a usage endpoint 401.
            Some("status_401")
        } else if bundle
            .refresh_token_expires_at_unix_secs
            .is_some_and(|deadline| deadline <= unix_secs(self.clock.now()))
        {
            Some("refresh_token_expired")
        } else {
            None
        };
        if let Some(reason) = reason {
            self.record_reconnect_required(upstream, reason).await?;
            if let Some(refreshed) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream.id)
                .await
                .map_err(storage_scheduler_error)?
            {
                *upstream = refreshed;
            }
            return Ok(false);
        }
        let Some(lazy_refresher) = self.lazy_refresher.as_ref() else {
            return Ok(false);
        };
        let generation = upstream.oauth_token_generation;
        let result = lazy_refresher.refresh_one(upstream.id).await;
        if let Some(refreshed) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream.id)
            .await
            .map_err(storage_scheduler_error)?
        {
            *upstream = refreshed;
        }
        if refresh_requires_reconnect(upstream.last_apply_error.as_deref()) {
            return Ok(false);
        }
        if let Err(error) = result
            && upstream.oauth_token_generation == generation
        {
            return Err(SchedulerError::Job(error.to_string()));
        }
        Ok(true)
    }
}

enum FetchOutcome {
    Response(crate::scheduler_dispatch::http::UsageFetchResponse),
    Network,
}

fn bound_provider_identity(
    kind: UpstreamKind,
    bundle: &OAuthTokenBundle,
    metadata: Option<&cc_lb_storage_api::UpstreamSubscriptionMetadataRecord>,
    credential_generation: u64,
) -> OAuthAccountIdentity {
    let (identity, metadata_generation) = oauth_account_from_bootstrap(
        metadata.and_then(|metadata| metadata.raw_bootstrap.as_deref()),
    );
    let bound = match kind {
        UpstreamKind::OpenaiOauth => bundle
            .account_id
            .as_ref()
            .is_some_and(|account| identity.account_id.as_ref() == Some(account)),
        UpstreamKind::GeminiOauth => gemini_identity_is_bound(
            &identity,
            bundle.account_id.as_deref(),
            bundle.project_id.as_deref(),
            metadata_generation,
            credential_generation,
        ),
        _ => false,
    };
    if bound {
        identity
    } else {
        OAuthAccountIdentity::default()
    }
}

fn metadata_text(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn merge_openai_usage_identity(
    identity: &mut OAuthAccountIdentity,
    bundle: &OAuthTokenBundle,
    usage: &serde_json::Value,
) -> bool {
    let Some(account_id) = bundle.account_id.as_deref().filter(|id| !id.is_empty()) else {
        return false;
    };
    if usage
        .get("account_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        != Some(account_id)
    {
        return false;
    }
    let claims = openai_identity_from_token(&bundle.access_token);
    if claims.account_id.as_deref() == Some(account_id) {
        identity.account_name = identity.account_name.take().or(claims.account_name);
        identity.account_email = identity.account_email.take().or(claims.account_email);
        identity.plan = identity.plan.take().or(claims.plan);
    }
    identity.account_id = Some(account_id.to_owned());
    if let Some(email) = metadata_text(usage.get("email")) {
        identity.account_email = Some(email);
    }
    if let Some(plan) = metadata_text(usage.get("plan_type")) {
        identity.plan = Some(plan);
    }
    identity.plan_name = None;
    true
}

fn merge_gemini_account_metadata(
    identity: &mut OAuthAccountIdentity,
    bundle: &OAuthTokenBundle,
    load: Option<&serde_json::Value>,
    userinfo: Option<&serde_json::Value>,
) -> bool {
    let email = bundle
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|email| !email.is_empty());
    let Some(project) = bundle
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|project| !project.is_empty())
    else {
        return false;
    };
    let update = gemini_identity_from_responses(
        load.unwrap_or(&serde_json::Value::Null),
        userinfo.unwrap_or(&serde_json::Value::Null),
    );
    if update
        .account_email
        .as_deref()
        .zip(email)
        .is_some_and(|(provided, expected)| !provided.eq_ignore_ascii_case(expected))
        || update
            .project_id
            .as_deref()
            .is_some_and(|provided| provided != project)
    {
        return false;
    }
    let project_matches = update.project_id.as_deref() == Some(project);
    let requested_cli_project = bundle.oauth_profile == GeminiOAuthProfile::GeminiCli
        && update.project_id.is_none()
        && load.is_some_and(serde_json::Value::is_object);
    if email.is_none() && !project_matches && !requested_cli_project {
        return false;
    }
    let mut changed = false;
    if update.account_email.is_some() {
        identity.account_email = update.account_email;
        if let Some(name) = update.account_name {
            identity.account_name = Some(name);
        }
        changed = true;
    }
    // CLI requests explicitly carry the stored project. Code Assist may omit
    // that project in a standard-tier response, as Gemini CLI setup.ts allows.
    if (project_matches || requested_cli_project)
        && let Some(plan) = update.plan
    {
        if identity.plan.as_ref() != Some(&plan) || update.plan_name.is_some() {
            identity.plan_name = update.plan_name;
        }
        identity.plan = Some(plan);
        changed = true;
    }
    if changed {
        identity.account_email = identity
            .account_email
            .take()
            .or_else(|| email.map(str::to_owned));
        identity.project_id = Some(project.to_owned());
    }
    changed
}

pub(super) fn should_poll_oauth_usage(upstream: &UpstreamRecord) -> bool {
    matches!(
        upstream.kind,
        UpstreamKind::AnthropicOauth
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth
    ) && upstream.deleted_at_unix_secs.is_none()
        && upstream.oauth_credentials.is_some()
        && !refresh_requires_reconnect(upstream.last_apply_error.as_deref())
}

/// Result of one Muse key exchange run by a background worker.
pub(super) enum MuseExchangeOutcome {
    /// `upstream` is the record after the exchange. Capture poll fences from it:
    /// its generation advanced if Meta returned a different key.
    Exchanged {
        upstream: Box<UpstreamRecord>,
        exchange: Box<cc_lb_oauth_protocol::MuseKeyExchange>,
    },
    /// Meta rejected the OAuth token; reconnect-required is already recorded.
    Unauthorized,
    Status(http::StatusCode),
    Network,
    /// Another worker or a newer login owns the credential.
    Skip,
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static MUSE_TEST_KEY_ENDPOINT: Arc<str>;
}

fn muse_key_endpoint() -> Arc<str> {
    #[cfg(test)]
    if let Ok(endpoint) = MUSE_TEST_KEY_ENDPOINT.try_with(Clone::clone) {
        return endpoint;
    }
    Arc::from(cc_lb_oauth_protocol::MUSE_KEY_EXCHANGE_URL)
}

impl SchedulerDispatch {
    /// Exchanges the stored OAuth token under the shared refresh lease and
    /// commits a changed key through its generation fence.
    pub(super) async fn exchange_muse_key(
        &self,
        upstream: UpstreamRecord,
    ) -> SchedulerResult<MuseExchangeOutcome> {
        use crate::refresh::{MuseKeyRenewer, MuseRenewal, RefreshError};
        use cc_lb_control::muse_key_exchange::MuseExchangeError;

        let renewer = MuseKeyRenewer {
            upstreams: self.storage.clone(),
            meta: self.storage.clone(),
            audit: self.stores.audit.clone(),
            aead: Arc::clone(&self.aead),
            clock: self.clock.clone(),
            replica_id: self.replica_id.unwrap_or_else(Uuid::new_v4),
            cancel: self.cancel.clone(),
            endpoint: muse_key_endpoint(),
        };
        match renewer
            .renew(upstream.id, upstream.oauth_token_generation)
            .await
        {
            Ok(MuseRenewal::Exchanged { upstream, exchange }) => {
                Ok(MuseExchangeOutcome::Exchanged { upstream, exchange })
            }
            Ok(MuseRenewal::Rejected) => Ok(MuseExchangeOutcome::Unauthorized),
            Ok(MuseRenewal::Failed(MuseExchangeError::Status(status))) => {
                Ok(MuseExchangeOutcome::Status(status))
            }
            Ok(MuseRenewal::Failed(
                MuseExchangeError::Transport
                | MuseExchangeError::InvalidBody
                | MuseExchangeError::UntrustedOrigin,
            )) => Ok(MuseExchangeOutcome::Network),
            Ok(
                MuseRenewal::Superseded | MuseRenewal::LeaseHeld | MuseRenewal::ReconnectRequired,
            )
            | Err(RefreshError::LeaseLost | RefreshError::NotFound) => {
                Ok(MuseExchangeOutcome::Skip)
            }
            Err(RefreshError::Storage(error)) => Err(storage_scheduler_error(error)),
            Err(error) => Err(SchedulerError::Job(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod xai_unit_tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    use async_trait::async_trait;
    use cc_lb_clock::{ClockHandle, SystemClock, TestClock};
    use cc_lb_config::{AnthropicOAuthConfig, Config, SchedulerConfig, StorageConfig};
    use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
    use cc_lb_control::api_keys::key_store::KeyStore;
    use cc_lb_control::api_keys::limit_engine::LimitEngine;
    use cc_lb_control::api_keys::principal_view::PrincipalView;
    use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, RequestEventBus};
    use cc_lb_domain::Upstream;
    use cc_lb_engine::ApiKeyAwareSignerFactory;
    use cc_lb_engine::cache_keepalive::{
        DispatchOutcome, KeepaliveDispatchContext, KeepaliveDispatcher, RequestSnapshot,
    };
    use cc_lb_runtime_wasmtime::{HotEngineConfig, WasmtimeRuntime};
    use cc_lb_storage_api::upstream::UpstreamCreate;
    use cc_lb_storage_api::{MetaStore, StorageResult};
    use cc_lb_upstream::{
        RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
        SigningCapability, UpstreamError,
    };
    use serde_json::json;
    use tempfile::TempDir;
    use tracing::instrument::WithSubscriber as _;
    use url::Url;

    use crate::cache_keepalive_enqueuer::CacheKeepaliveTaskPusher;
    use crate::dynamic_view_builder::Stores;
    use crate::refresh::{
        LazyRefreshClaim, LazyRefreshClaimGuard, LazyRefresher, LazyRefresherDeps,
    };
    use crate::scheduler_dispatch::{SchedulerDispatch, SchedulerDispatchDeps};
    use crate::subscription_quota_cache::SubscriptionQuotaCache;

    #[derive(Clone, Default)]
    struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLogs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .expect("captured logs lock")
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct CompleteRefreshClaimGuard {
        storage: Arc<dyn UpstreamStore>,
        aead: Arc<AeadService>,
        replacement_access_token: String,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl LazyRefreshClaimGuard for CompleteRefreshClaimGuard {
        async fn begin_refresh(
            &self,
            upstream_id: Uuid,
            _holder: &str,
            _expires_at_unix_secs: u64,
            now_unix_secs: u64,
        ) -> StorageResult<LazyRefreshClaim> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let upstream = self
                .storage
                .get_by_id(upstream_id)
                .await?
                .expect("upstream exists for claim guard");
            let mut bundle = upstream
                .oauth_credentials
                .as_ref()
                .expect("oauth credentials exist")
                .decrypt(self.aead.as_ref(), upstream_id.as_bytes())
                .expect("decrypt oauth bundle");
            bundle.access_token = self.replacement_access_token.clone();
            bundle.expires_at_unix_secs = now_unix_secs + 3600;
            let encrypted =
                EncryptedOAuthTokens::encrypt(self.aead.as_ref(), &bundle, upstream_id.as_bytes())
                    .expect("encrypt replacement oauth bundle");
            self.storage
                .complete_refresh(upstream_id, Uuid::new_v4(), encrypted)
                .await?;
            Ok(LazyRefreshClaim::Enqueued {
                idempotency_key: format!("xai-poll-test-{upstream_id}"),
            })
        }

        async fn lease_state(
            &self,
            _upstream_id: Uuid,
            _now_unix_secs: u64,
        ) -> StorageResult<crate::refresh::OAuthRefreshLeaseState> {
            Ok(crate::refresh::OAuthRefreshLeaseState::Free)
        }

        async fn mark_fallback_claim_retained(
            &self,
            _upstream_id: Uuid,
            _lease: &crate::refresh::LazyRefreshFallbackLease,
        ) -> StorageResult<()> {
            Ok(())
        }

        async fn complete_and_bump_generation(
            &self,
            _upstream_id: Uuid,
            _holder: &str,
            _generation: u64,
        ) -> StorageResult<bool> {
            Ok(true)
        }

        async fn release_if_holder(
            &self,
            _upstream_id: Uuid,
            _holder: &str,
        ) -> StorageResult<bool> {
            Ok(true)
        }
    }

    struct NoopKeepalivePusher;

    #[async_trait]
    impl CacheKeepaliveTaskPusher for NoopKeepalivePusher {
        async fn push_cache_keepalive_task(
            &self,
            _task: SchedulerPushTask<AdaptiveJob>,
        ) -> SchedulerResult<()> {
            Ok(())
        }
    }

    struct NoopKeepaliveDispatcher;

    #[async_trait]
    impl KeepaliveDispatcher for NoopKeepaliveDispatcher {
        async fn dispatch(
            &self,
            _snapshot: &RequestSnapshot,
            _context: KeepaliveDispatchContext,
        ) -> DispatchOutcome {
            DispatchOutcome::Error("unused in xai dispatch unit tests".to_owned())
        }
    }

    struct StubSignerFactory;

    impl ApiKeyAwareSignerFactory for StubSignerFactory {
        fn with_router_choice(
            &self,
            _router_chosen_upstream_name: String,
        ) -> Arc<dyn SignerFactory> {
            Arc::new(StubSigner)
        }
    }

    struct StubSigner;

    #[async_trait]
    impl SignerFactory for StubSigner {
        async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
            Ok(Arc::new(StubSigner))
        }
    }

    #[async_trait]
    impl Signer for StubSigner {
        async fn sign(
            &self,
            shaped: ShapedRequest,
            capability: &mut SigningCapability,
        ) -> Result<SignedRequest, SignerError> {
            Ok(SignedRequest::from_shaped(shaped, capability))
        }

        async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
            RetryDecision::Fail
        }
    }

    struct XaiFixture {
        _dir: TempDir,
        storage: Arc<cc_lb_storage_sqlite::SqliteStorage>,
        aead: Arc<AeadService>,
        dispatch: SchedulerDispatch,
        refresh_calls: Arc<std::sync::atomic::AtomicUsize>,
        _quota_rx: tokio::sync::mpsc::Receiver<
            cc_lb_engine::subscription_quota_events::QueuedSubscriptionQuota,
        >,
    }

    impl XaiFixture {
        async fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let sqlite_path = dir.path().join("cc-lb.sqlite");
            let database_url = format!("sqlite://{}", sqlite_path.display());
            let storage = Arc::new(
                cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(SystemClock))
                    .await
                    .expect("open sqlite"),
            );
            storage.initialize().await.expect("initialize sqlite");
            let scheduler = crate::scheduler_factory::open_scheduler_storage(
                &StorageConfig::Sqlite {
                    path: sqlite_path.clone(),
                },
                &SchedulerConfig::default(),
                Arc::new(SystemClock),
            )
            .await
            .expect("open scheduler storage");
            let storage_dyn: Arc<dyn Storage> = storage.clone();
            let aead = Arc::new(AeadService::from_master_key([9; 32]));
            let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
            let clock: ClockHandle = test_clock.clone();
            let oauth_cfg = Arc::new(AnthropicOAuthConfig {
                client_id: "test-client".to_owned(),
                auth_url: Url::parse("http://127.0.0.1/oauth/authorize").expect("auth url"),
                token_url: Url::parse("http://127.0.0.1/oauth/token").expect("token url"),
                redirect_uri: Url::parse("http://127.0.0.1/callback").expect("redirect url"),
                scopes: vec!["messages".to_owned()],
            });
            let stores = Arc::new(Stores {
                upstreams: storage.clone(),
                vertex_state: Arc::new(crate::dynamic_view_builder::VertexState::new(
                    storage.clone(),
                )),
                principals: storage.clone(),
                plugin_registry: storage.clone(),
                upstream_rate_limits: storage.clone(),
                upstream_subscription_quotas: storage.clone(),
                upstream_subscription_metadata: storage.clone(),
                organization_metadata: storage.clone(),
                plan_tiers: storage.clone(),
                prompt_cache_observations: storage.clone(),
                meta: storage.clone(),
                anthropic_compatibility_kv: storage.clone(),
                audit: Some(storage_dyn.clone()),
                federation: None,
            });
            let refresh_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let claim_guard = Arc::new(CompleteRefreshClaimGuard {
                storage: storage.clone(),
                aead: aead.clone(),
                replacement_access_token: "refreshed-xai-access".to_owned(),
                calls: refresh_calls.clone(),
            });
            let lazy_refresher = Arc::new(LazyRefresher::new_with_claim_guard(
                LazyRefresherDeps {
                    google_config: Default::default(),
                    stores: stores.clone(),
                    aead: aead.clone(),
                    oauth_cfg: oauth_cfg.clone(),
                    clock: clock.clone(),
                },
                Uuid::new_v4(),
                None,
                CancellationToken::new(),
                claim_guard,
                scheduler.backend.clone(),
            ));
            let dynamic_view = Arc::new(DynamicViewHolder::new(
                DynamicViewBuilder::new(0)
                    .signer_factory(Arc::new(StubSignerFactory))
                    .principal_view(Arc::new(PrincipalView::from_db(&[], HashMap::new())))
                    .build(),
            ));
            let (subscription_quota_sink, quota_rx) = cc_lb_engine::SubscriptionQuotaSink::new();
            let dispatch = SchedulerDispatch::new(SchedulerDispatchDeps {
                backend: scheduler.backend.clone(),
                cache_keepalive_pusher: Arc::new(NoopKeepalivePusher),
                config: Config::default(),
                storage: storage_dyn,
                stores,
                aead: aead.clone(),
                oauth_cfg,
                runtime: Arc::new(
                    WasmtimeRuntime::new(HotEngineConfig::default()).expect("wasmtime runtime"),
                ),
                data_dir: dir.path().to_path_buf(),
                lazy_refresher: Some(lazy_refresher),
                subscription_quota_sink,
                subscription_quota_cache: Arc::new(SubscriptionQuotaCache::new()),
                cancel: CancellationToken::new(),
                replica_id: Some(Uuid::new_v4()),
                price_catalog: cc_lb_pricing::global_catalog().clone(),
                key_store: Arc::new(KeyStore::new(storage.clone())),
                limit_engine: LimitEngine::new(
                    Arc::new(KeyConcurrencyManager::new()),
                    clock.clone(),
                ),
                dynamic_view,
                keepalive_dispatcher: Arc::new(NoopKeepaliveDispatcher),
                event_bus: Arc::new(cc_lb_control::InMemoryBus::new()) as Arc<dyn RequestEventBus>,
                clock,
                anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
                    .expect("production Anthropic origin parses"),
                openai_org_api: cc_lb_control::openai_org_api::OpenAiOrgApi::production()
                    .expect("production OpenAI origin parses"),
            });
            Self {
                _dir: dir,
                storage,
                aead,
                dispatch,
                refresh_calls,
                _quota_rx: quota_rx,
            }
        }

        async fn create_xai_upstream(
            &self,
            base: Url,
            access_token: &str,
            refresh_token: &str,
            never_refresh: bool,
        ) -> UpstreamRecord {
            let id = Uuid::new_v4();
            let bundle = OAuthTokenBundle {
                access_token: access_token.to_owned(),
                refresh_token: refresh_token.to_owned(),
                expires_at_unix_secs: 1_900_000_000,
                refresh_token_expires_at_unix_secs: None,
                account_id: Some("xai-subject".to_owned()),
                project_id: None,
                oauth_profile: GeminiOAuthProfile::default(),
                scopes: Vec::new(),
                never_refresh,
                muse: None,
            };
            let tokens = EncryptedOAuthTokens::encrypt(self.aead.as_ref(), &bundle, id.as_bytes())
                .expect("encrypt xai credential");
            UpstreamStore::create(
                self.storage.as_ref(),
                UpstreamCreate {
                    vertex: None,
                    vertex_credential_type: None,
                    vertex_quota_project_id: None,
                    id,
                    name: format!("xai-unit-{id}"),
                    kind: UpstreamKind::XaiOauth,
                    base_url: Some(base),
                    api_key_ciphertext: None,
                    oauth_tokens: Some(cc_lb_storage_api::OAuthTokensCreate {
                        tokens,
                        never_refresh,
                    }),
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    api_key_access: None,
                },
            )
            .await
            .expect("create xai upstream")
        }
    }

    #[tokio::test]
    async fn poll_usage_with_records_populates_xai_records_when_credit_usage_percent_omitted() {
        let app = axum::Router::new().fallback(|request: axum::extract::Request| async move {
            let body = match request.uri().path_and_query().expect("target").as_str() {
                "/v1/settings" => json!({"subscription_tier_display": "SuperGrok Plus"}),
                "/v1/user?include=subscription" => json!({"subscriptionTier": "SuperGrokPlus"}),
                "/v1/billing?format=credits" => json!({
                    "config": {
                        "currentPeriod": {
                            "type": "USAGE_PERIOD_TYPE_WEEKLY",
                            "end": "2026-12-04T22:32:08.993+00:00"
                        }
                    }
                }),
                _ => {
                    return (
                        http::StatusCode::NOT_FOUND,
                        axum::Json(serde_json::Value::Null),
                    );
                }
            };
            (http::StatusCode::OK, axum::Json(body))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let fixture = XaiFixture::new().await;
        let upstream = fixture
            .create_xai_upstream(base, "xai-access-secret-1", "", true)
            .await;

        let (observation, records) = fixture
            .dispatch
            .poll_usage_with_records(upstream.id)
            .await
            .expect("poll_usage_with_records");
        assert!(matches!(
            observation,
            OAuthUsagePollObservation::Success {
                affected_main_quota_published: true,
                ..
            }
        ));
        assert_eq!(records.len(), 2);
        let weekly = records
            .iter()
            .find(|sample| sample.window == SubscriptionQuotaWindow::XaiWeekly)
            .expect("xai_weekly sample");
        assert_eq!(weekly.utilization, Some(0.0));
        assert_eq!(weekly.resets_at_unix_secs, Some(1_796_423_528));
        server.abort();
    }

    #[tokio::test]
    async fn poll_xai_subscription_respects_cancellation_token() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let entered_tx = entered.clone();
        let app = axum::Router::new().fallback(move || {
            let entered_tx = entered_tx.clone();
            async move {
                entered_tx.notify_waiters();
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                (http::StatusCode::OK, axum::Json(json!({})))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let fixture = XaiFixture::new().await;
        let upstream = fixture
            .create_xai_upstream(base, "xai-access-secret-cancel", "", true)
            .await;

        let cancel = fixture.dispatch.cancel.clone();
        tokio::spawn(async move {
            entered.notified().await;
            cancel.cancel();
        });
        let result = fixture.dispatch.poll_usage(upstream.id, None).await;
        assert!(
            result.is_err(),
            "expected cancellation error, got {result:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn poll_xai_subscription_refreshes_once_on_401_and_never_marks_reconnect_required() {
        let billing_auth_headers = Arc::new(Mutex::new(Vec::<String>::new()));
        let token_refresh_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let token_mode = Arc::new(std::sync::atomic::AtomicU8::new(0)); // 0 = ok, 1 = 400 invalid_grant
        let always_401 = Arc::new(AtomicBool::new(false));
        let app = axum::Router::new().fallback({
            let headers = billing_auth_headers.clone();
            let token_calls = token_refresh_calls.clone();
            let token_mode = token_mode.clone();
            let always_401 = always_401.clone();
            move |request: axum::extract::Request| {
                let headers = headers.clone();
                let token_calls = token_calls.clone();
                let token_mode = token_mode.clone();
                let always_401 = always_401.clone();
                async move {
                    if request.uri().path() == "/oauth/token" {
                        token_calls.fetch_add(1, Ordering::SeqCst);
                        if token_mode.load(Ordering::SeqCst) == 1 {
                            return (
                                http::StatusCode::BAD_REQUEST,
                                axum::Json(json!({
                                    "error": "invalid_grant",
                                    "error_description": "refresh token revoked"
                                })),
                            );
                        }
                        return (
                            http::StatusCode::OK,
                            axum::Json(json!({
                                "access_token": "refreshed-xai-access",
                                "refresh_token": "next-xai-refresh-token",
                                "expires_in": 3600
                            })),
                        );
                    }
                    let auth = request
                        .headers()
                        .get(http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    if request.uri().path() == "/v1/billing" {
                        headers.lock().unwrap().push(auth.clone());
                    }
                    if always_401.load(Ordering::SeqCst) || auth == "Bearer old-xai-access" {
                        return (
                            http::StatusCode::UNAUTHORIZED,
                            axum::Json(serde_json::Value::Null),
                        );
                    }
                    let body = match request.uri().path_and_query().expect("target").as_str() {
                        "/v1/settings" => json!({"subscription_tier_display": "SuperGrok Plus"}),
                        "/v1/user?include=subscription" => {
                            json!({"subscriptionTier": "SuperGrokPlus"})
                        }
                        "/v1/billing?format=credits" => json!({
                            "config": {
                                "creditUsagePercent": 25.0,
                                "currentPeriod": {
                                    "type": "USAGE_PERIOD_TYPE_MONTHLY",
                                    "end": "2026-12-04T22:32:08.993+00:00"
                                }
                            }
                        }),
                        _ => {
                            return (
                                http::StatusCode::NOT_FOUND,
                                axum::Json(serde_json::Value::Null),
                            );
                        }
                    };
                    (http::StatusCode::OK, axum::Json(body))
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let token_endpoint = base.join("oauth/token").unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let fixture = XaiFixture::new().await;
        let upstream = fixture
            .create_xai_upstream(base, "old-xai-access", "xai-refresh-token", false)
            .await;

        crate::scheduler_dispatch::http::with_xai_test_token_endpoint(token_endpoint, async {
            let (obs, records) = fixture
                .dispatch
                .poll_usage_with_records(upstream.id)
                .await
                .expect("poll after 1x refresh");
            assert!(matches!(
                obs,
                OAuthUsagePollObservation::Success {
                    affected_main_quota_published: true,
                    ..
                }
            ));
            assert_eq!(token_refresh_calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                billing_auth_headers.lock().unwrap().as_slice(),
                ["Bearer old-xai-access", "Bearer refreshed-xai-access"]
            );
            let monthly = records
                .iter()
                .find(|sample| sample.window == SubscriptionQuotaWindow::XaiMonthly)
                .unwrap();
            assert_eq!(monthly.utilization, Some(0.25));

            // Terminal 400 invalid_grant from the token endpoint during a billing 401
            // retry with an unexpired access token must NOT write `last_apply_error` or
            // disable otherwise-working inference eligibility.
            always_401.store(true, Ordering::SeqCst);
            token_mode.store(1, Ordering::SeqCst);
            let before = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
                .await
                .unwrap()
                .unwrap();
            let obs2 = fixture
                .dispatch
                .poll_usage(upstream.id, None)
                .await
                .expect("poll when billing returns 401 and refresh returns terminal 400");
            assert!(matches!(
                obs2,
                OAuthUsagePollObservation::StatusFailure { status: 401, .. }
            ));
            assert_eq!(token_refresh_calls.load(Ordering::SeqCst), 2);
            let stored = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.last_apply_error, None);
            assert_eq!(stored.oauth_token_generation, before.oauth_token_generation);
            assert_eq!(fixture.refresh_calls.load(Ordering::SeqCst), 0);
            assert!(should_poll_oauth_usage(&stored));
        })
        .await;

        server.abort();
    }

    #[tokio::test]
    async fn poll_xai_subscription_timeout_drops_poll_but_persists_rotated_auxiliary_refresh() {
        use tokio::sync::watch;

        let (entered_tx, mut entered_rx) = watch::channel(false);
        let (allow_tx, allow_rx) = watch::channel(false);
        let token_refresh_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app = axum::Router::new().fallback({
            let entered_tx = entered_tx.clone();
            let allow_rx = allow_rx.clone();
            let token_calls = token_refresh_calls.clone();
            move |request: axum::extract::Request| {
                let entered_tx = entered_tx.clone();
                let mut allow_rx = allow_rx.clone();
                let token_calls = token_calls.clone();
                async move {
                    if request.uri().path() == "/oauth/token" {
                        token_calls.fetch_add(1, Ordering::SeqCst);
                        entered_tx.send_replace(true);
                        let _ = allow_rx.wait_for(|&allowed| allowed).await;
                        return (
                            http::StatusCode::OK,
                            axum::Json(json!({
                                "access_token": "rotated-aux-access",
                                "refresh_token": "rotated-aux-refresh",
                                "token_type": "Bearer",
                                "expires_in": 3600
                            })),
                        );
                    }
                    if request.uri().path() == "/v1/billing" {
                        return (
                            http::StatusCode::UNAUTHORIZED,
                            axum::Json(serde_json::Value::Null),
                        );
                    }
                    (
                        http::StatusCode::OK,
                        axum::Json(json!({"subscription_tier_display": "SuperGrok Plus"})),
                    )
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let token_endpoint = base.join("oauth/token").unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let fixture = XaiFixture::new().await;
        let upstream = fixture
            .create_xai_upstream(base, "old-xai-access", "old-xai-refresh", false)
            .await;
        let starting_gen = upstream.oauth_token_generation;
        let lease_key = crate::refresh::oauth_refresh_lease_meta_key(upstream.id);
        let done = Arc::new(tokio::sync::Notify::new());

        crate::scheduler_dispatch::http::with_xai_test_token_endpoint(
            token_endpoint,
            crate::scheduler_dispatch::http::with_xai_test_aux_refresh_done(done.clone(), async {
                {
                    let mut poll_future = Box::pin(fixture.dispatch.poll_usage(upstream.id, None));
                    tokio::select! {
                        res = &mut poll_future => {
                            panic!("poll should still be awaiting /oauth/token response: {res:?}");
                        }
                        wait_res = tokio::time::timeout(
                            std::time::Duration::from_secs(2),
                            entered_rx.wait_for(|&entered| entered),
                        ) => {
                            wait_res
                                .expect("provider request enters within 2s")
                                .expect("entered watch stays open");
                        }
                    }
                    // Dropping `poll_future` here simulates the 60s singleton timeout cancelling
                    // `poll_xai_subscription` mid-token-exchange.
                }

                assert_eq!(token_refresh_calls.load(Ordering::SeqCst), 1);
                let held = fixture
                    .storage
                    .get_meta_value(&lease_key)
                    .await
                    .expect("read lease meta")
                    .expect("lease must remain held after poll future drops");
                assert!(held.starts_with(&format!("held:{starting_gen}:")));

                let done_wait = done.notified();
                allow_tx.send_replace(true);
                tokio::time::timeout(std::time::Duration::from_secs(2), done_wait)
                    .await
                    .expect("detached xAI auxiliary refresh completes after poll drop");
            }),
        )
        .await;

        let stored = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
            .await
            .expect("load rotated upstream")
            .expect("upstream exists");
        assert_eq!(stored.oauth_token_generation, starting_gen + 1);
        assert_eq!(stored.last_apply_error, None);
        let decrypted = decrypt_bundle(&stored, fixture.dispatch.aead.as_ref())
            .expect("decrypt rotated auxiliary credentials");
        assert_eq!(decrypted.access_token, "rotated-aux-access");
        assert_eq!(decrypted.refresh_token, "rotated-aux-refresh");
        assert_eq!(
            fixture
                .storage
                .get_meta_value(&lease_key)
                .await
                .expect("read lease after completion")
                .as_deref(),
            Some(format!("idle:{}", starting_gen + 1).as_str())
        );
        server.abort();
    }

    #[tokio::test]
    async fn poll_xai_subscription_warns_on_invalid_body_and_dropped_period_without_secrets() {
        let billing_body = Arc::new(Mutex::new("not-json".to_owned()));
        let app = axum::Router::new().fallback({
            let billing_body = billing_body.clone();
            move |request: axum::extract::Request| {
                let billing_body = billing_body.clone();
                async move {
                    if request.uri().path() == "/v1/billing" {
                        return (
                            http::StatusCode::OK,
                            [("content-type", "application/json")],
                            billing_body.lock().unwrap().clone(),
                        );
                    }
                    (
                        http::StatusCode::OK,
                        [("content-type", "application/json")],
                        "{}".to_owned(),
                    )
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let fixture = XaiFixture::new().await;
        let secret_token = "xai-access-secret-never-log-me";
        let upstream = fixture
            .create_xai_upstream(base, secret_token, "", true)
            .await;

        let logs = CapturedLogs::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .finish();
        let obs = fixture
            .dispatch
            .poll_usage(upstream.id, None)
            .with_subscriber(subscriber)
            .await
            .unwrap();
        assert!(matches!(
            obs,
            OAuthUsagePollObservation::NetworkFailure { .. }
        ));
        let invalid_log = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        assert!(invalid_log.contains(&upstream.id.to_string()));
        assert!(invalid_log.contains("invalid_body"));
        assert!(!invalid_log.contains(secret_token));

        *billing_body.lock().unwrap() = json!({
            "config": {
                "creditUsagePercent": null,
                "currentPeriod": {
                    "type": "USAGE_PERIOD_TYPE_WEEKLY",
                    "end": "2026-12-04T22:32:08.993+00:00"
                }
            }
        })
        .to_string();
        let logs2 = CapturedLogs::default();
        let writer2 = logs2.clone();
        let subscriber2 = tracing_subscriber::fmt()
            .with_writer(move || writer2.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .finish();
        let (obs2, records2) = fixture
            .dispatch
            .poll_usage_with_records(upstream.id)
            .with_subscriber(subscriber2)
            .await
            .unwrap();
        assert!(matches!(
            obs2,
            OAuthUsagePollObservation::Success {
                affected_main_quota_published: false,
                ..
            }
        ));
        assert!(records2.is_empty());
        let drop_log = String::from_utf8(logs2.0.lock().unwrap().clone()).unwrap();
        assert!(drop_log.contains(&upstream.id.to_string()));
        assert!(drop_log.contains("null_credit_usage_percent"));
        assert!(!drop_log.contains(secret_token));

        server.abort();
    }
}
