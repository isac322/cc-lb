use async_trait::async_trait;
use cc_lb_control::anthropic_metadata::{
    CEDAR_EMBER_FENCE_RECOVERY_AFTER_MILLIS, cedar_ember_epoch_meta_key,
    cedar_ember_fence_started_at_millis, settled_cedar_ember_epoch,
};
use cc_lb_control::openai_limit_resets::{
    OPENAI_LIMIT_RESET_FENCE_RECOVERY_AFTER_MILLIS, OpenAiLimitResetAuth,
    OpenAiLimitResetPollRecord, list_openai_limit_reset_credits, openai_limit_reset_epoch_meta_key,
    openai_limit_reset_fence_started_at_millis, openai_limit_reset_meta_key,
    openai_reset_window_observation, settled_openai_limit_reset_epoch,
};
use cc_lb_control::{LimitResetUsageRefresh, LimitResetUsageRefreshPort};
use cc_lb_quota::unified_observation_to_sample;
use cc_lb_scheduler::error::{Result as SchedulerResult, SchedulerError};
use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
use cc_lb_storage_api::{
    SubscriptionQuotaWindow, UpstreamRecord, UpstreamStore, WarmupLane, upstream::UpstreamKind,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    SchedulerDispatch,
    http::{decrypt_bundle, upstream_base_url},
    oauth::should_poll_oauth_usage,
    time::now_unix_millis,
    warmup::request::WarmupDispatchResult,
};

/// Captured before the provider GET, including before any 401 retry. A reset
/// or credential replacement invalidates the complete observation, not merely
/// its coupon metadata: otherwise a delayed pre-reset body can exhaust routing
/// again after the reset continuation published its new quota.
pub(super) struct UsagePollFence {
    epoch: Option<Uuid>,
    epoch_key: Option<String>,
}

impl SchedulerDispatch {
    pub(super) async fn capture_usage_poll_fence(
        &self,
        upstream: &UpstreamRecord,
    ) -> SchedulerResult<UsagePollFence> {
        let (key, recovery_after) = match upstream.kind {
            UpstreamKind::AnthropicOauth => (
                cedar_ember_epoch_meta_key(upstream.id),
                CEDAR_EMBER_FENCE_RECOVERY_AFTER_MILLIS,
            ),
            UpstreamKind::OpenaiOauth => (
                openai_limit_reset_epoch_meta_key(upstream.id),
                OPENAI_LIMIT_RESET_FENCE_RECOVERY_AFTER_MILLIS,
            ),
            _ => {
                return Ok(UsagePollFence {
                    epoch: None,
                    epoch_key: None,
                });
            }
        };
        let raw = self
            .storage
            .get_meta_value(&key)
            .await
            .map_err(super::storage::storage_scheduler_error)?;
        if let Some(epoch) = settled_epoch(upstream.kind, raw.as_deref()) {
            return Ok(UsagePollFence {
                epoch,
                epoch_key: Some(key),
            });
        }
        let started_at = raw.as_deref().and_then(|raw| match upstream.kind {
            UpstreamKind::AnthropicOauth => cedar_ember_fence_started_at_millis(raw),
            UpstreamKind::OpenaiOauth => openai_limit_reset_fence_started_at_millis(raw),
            _ => None,
        });
        if let Some(raw) = raw
            && started_at.is_some_and(|started| {
                now_unix_millis(&*self.clock).saturating_sub(started) >= recovery_after
            })
        {
            // Recover abandoned consumption fences, never replay consumption.
            let epoch = Uuid::new_v4();
            if self
                .storage
                .compare_and_put_meta_value(&key, Some(&raw), &epoch.to_string())
                .await
                .map_err(super::storage::storage_scheduler_error)?
            {
                return Ok(UsagePollFence {
                    epoch: Some(epoch),
                    epoch_key: Some(key),
                });
            }
        }
        Err(SchedulerError::Job(
            "limit reset epoch is not settled".to_owned(),
        ))
    }

    pub(super) async fn validate_usage_poll_fence(
        &self,
        upstream: &UpstreamRecord,
        fence: &UsagePollFence,
    ) -> SchedulerResult<()> {
        let current = UpstreamStore::get_by_id(self.storage.as_ref(), upstream.id)
            .await
            .map_err(super::storage::storage_scheduler_error)?;
        if current.as_ref().is_none_or(|current| {
            current.kind != upstream.kind
                || current.deleted_at_unix_secs.is_some()
                || current.oauth_token_generation != upstream.oauth_token_generation
                || current.oauth_credential_fingerprint() != upstream.oauth_credential_fingerprint()
        }) {
            return Err(SchedulerError::Job(
                "usage poll credential changed before publication".to_owned(),
            ));
        }
        if let Some(key) = &fence.epoch_key {
            let raw = self
                .storage
                .get_meta_value(key)
                .await
                .map_err(super::storage::storage_scheduler_error)?;
            if settled_epoch(upstream.kind, raw.as_deref()) != Some(fence.epoch) {
                return Err(SchedulerError::Job(
                    "usage poll reset epoch changed before publication".to_owned(),
                ));
            }
        }
        Ok(())
    }

    pub(super) async fn publish_usage_poll(
        &self,
        upstream: &UpstreamRecord,
        fence: &UsagePollFence,
        sequence: u64,
        records: &[cc_lb_storage_api::SubscriptionQuotaSample],
    ) -> SchedulerResult<()> {
        let generation = upstream.oauth_token_generation;
        let stored = if let Some(epoch_key) = &fence.epoch_key {
            let publication = cc_lb_storage_api::SubscriptionQuotaPollFence {
                upstream_id: upstream.id,
                oauth_token_generation: upstream.oauth_token_generation,
                epoch_key: epoch_key.clone(),
                epoch_value: fence.epoch.map(|epoch| epoch.to_string()),
            };
            self.storage
                .record_subscription_quota_poll(records, &publication)
                .await
        } else {
            self.storage
                .record_oauth_subscription_quota(upstream.id, generation, records)
                .await
        }
        .map_err(super::storage::storage_scheduler_error)?;
        if !stored {
            return Err(SchedulerError::Job(
                "usage poll identity or reset epoch changed before durable publication".to_owned(),
            ));
        }
        let published = if matches!(
            upstream.kind,
            UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth
        ) {
            // Gemini orders each window by its own receipt time. A delayed
            // fallback can still carry useful raw meters for another group.
            let sequence = (upstream.kind == UpstreamKind::OpenaiOauth).then_some(sequence);
            self.subscription_quota_cache
                .publish_oauth(upstream.id, generation, sequence, records)
                .await
        } else {
            self.subscription_quota_cache
                .publish_poll(upstream.id, sequence, records)
        };
        if !published {
            return Err(SchedulerError::Job(
                "a newer credential or usage poll already published routing quota".to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) async fn publish_header_probe(
        &self,
        upstream: &UpstreamRecord,
        fence: &UsagePollFence,
        sequence: u64,
        records: &[cc_lb_storage_api::SubscriptionQuotaSample],
    ) -> SchedulerResult<()> {
        let Some(epoch_key) = &fence.epoch_key else {
            return Err(SchedulerError::Job(
                "missing reset epoch key for fenced header probe".to_owned(),
            ));
        };
        let publication = cc_lb_storage_api::SubscriptionQuotaPollFence {
            upstream_id: upstream.id,
            oauth_token_generation: upstream.oauth_token_generation,
            epoch_key: epoch_key.clone(),
            epoch_value: fence.epoch.map(|epoch| epoch.to_string()),
        };
        if !self
            .storage
            .record_subscription_quota_fenced_headers(records, &publication)
            .await
            .map_err(super::storage::storage_scheduler_error)?
        {
            return Err(SchedulerError::Job(
                "header probe identity or reset epoch changed before durable publication"
                    .to_owned(),
            ));
        }
        if !self
            .subscription_quota_cache
            .publish_poll(upstream.id, sequence, records)
        {
            return Err(SchedulerError::Job(
                "a newer quota poll already published routing quota".to_owned(),
            ));
        }
        Ok(())
    }

    pub(super) async fn probe_anthropic_quota_headers_after_reset(
        &self,
        upstream_id: Uuid,
    ) -> SchedulerResult<bool> {
        let Some(mut upstream) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream_id)
            .await
            .map_err(super::storage::storage_scheduler_error)?
        else {
            return Ok(false);
        };
        if upstream.kind != UpstreamKind::AnthropicOauth || !should_poll_oauth_usage(&upstream) {
            return Ok(false);
        }
        self.ensure_fresh_usage_token(&mut upstream).await?;
        if !should_poll_oauth_usage(&upstream) {
            return Ok(false);
        }
        let fence = self.capture_usage_poll_fence(&upstream).await?;
        let poll_sequence = self.subscription_quota_cache.begin_poll();

        let first = self
            .dispatch_warmup_request(&upstream, WarmupLane::Primary)
            .await;
        let (status, observations) = match first.result {
            WarmupDispatchResult::Response {
                status: http::StatusCode::UNAUTHORIZED,
                ..
            } => match self.force_refresh_usage_token(&mut upstream).await {
                Ok(true) => match self
                    .dispatch_warmup_request(&upstream, WarmupLane::Primary)
                    .await
                    .result
                {
                    WarmupDispatchResult::Response {
                        status,
                        observations,
                        ..
                    } => {
                        if status == http::StatusCode::UNAUTHORIZED {
                            self.record_reconnect_required(&upstream, "status_401")
                                .await?;
                            return Ok(false);
                        }
                        (status, observations)
                    }
                    WarmupDispatchResult::TransientFailure { reason, .. } => {
                        tracing::warn!(
                            %upstream_id,
                            ?reason,
                            "anthropic header probe retry failed transiently"
                        );
                        return Ok(false);
                    }
                    WarmupDispatchResult::PermanentFailure { reason, .. } => {
                        tracing::warn!(
                            %upstream_id,
                            ?reason,
                            "anthropic header probe retry failed permanently"
                        );
                        return Ok(false);
                    }
                },
                Ok(false) => {
                    tracing::warn!(
                        %upstream_id,
                        "anthropic header probe received 401 with no token refresher available"
                    );
                    return Ok(false);
                }
                Err(error) => {
                    tracing::warn!(
                        %upstream_id,
                        %error,
                        "anthropic header probe force-refresh failed"
                    );
                    return Ok(false);
                }
            },
            WarmupDispatchResult::Response {
                status,
                observations,
                ..
            } => (status, observations),
            WarmupDispatchResult::TransientFailure { reason, .. } => {
                tracing::warn!(
                    %upstream_id,
                    ?reason,
                    "anthropic header probe failed transiently"
                );
                return Ok(false);
            }
            WarmupDispatchResult::PermanentFailure { reason, .. } => {
                tracing::warn!(
                    %upstream_id,
                    ?reason,
                    "anthropic header probe failed permanently"
                );
                return Ok(false);
            }
        };

        if !status.is_success() && status != http::StatusCode::TOO_MANY_REQUESTS {
            tracing::warn!(
                %upstream_id,
                status = status.as_u16(),
                "anthropic header probe returned non-quota HTTP status"
            );
            return Ok(false);
        }

        let observed_at_unix_millis = now_unix_millis(&*self.clock);
        let records: Vec<_> = observations
            .into_iter()
            .map(|observation| {
                unified_observation_to_sample(upstream.id, observation, observed_at_unix_millis)
            })
            .collect();
        let has_main_quota = records.iter().any(|record| {
            matches!(
                record.window,
                SubscriptionQuotaWindow::FiveHour
                    | SubscriptionQuotaWindow::SevenDay
                    | SubscriptionQuotaWindow::SevenDayFable
            ) && (record.utilization.is_some() || record.status.is_some())
        });
        if !has_main_quota {
            tracing::warn!(
                %upstream_id,
                status = status.as_u16(),
                samples = records.len(),
                "anthropic header probe response carried no main quota observations"
            );
            return Ok(false);
        }

        self.validate_usage_poll_fence(&upstream, &fence).await?;
        self.publish_header_probe(&upstream, &fence, poll_sequence, &records)
            .await?;
        tracing::info!(
            %upstream_id,
            status = status.as_u16(),
            samples = records.len(),
            "post-claim anthropic header probe refreshed routing quota after 429"
        );
        Ok(true)
    }

    pub(super) async fn fetch_openai_reset_inventory(
        &self,
        upstream: &UpstreamRecord,
        fence: &UsagePollFence,
        usage_body: Option<&[u8]>,
    ) -> SchedulerResult<Option<OpenAiLimitResetPollRecord>> {
        if upstream.kind != UpstreamKind::OpenaiOauth {
            return Ok(None);
        }
        let bundle = decrypt_bundle(upstream, self.aead.as_ref())?;
        let Some(account_id) = bundle
            .account_id
            .filter(|id| !id.trim().is_empty())
            .or_else(|| cc_lb_oauth_protocol::account_id_from_access_token(&bundle.access_token))
        else {
            return Ok(None);
        };
        let summary =
            usage_body.and_then(|body| serde_json::from_slice::<serde_json::Value>(body).ok());
        if summary
            .as_ref()
            .and_then(|summary| summary.get("account_id"))
            .is_some_and(|observed| observed.as_str() != Some(account_id.as_str()))
        {
            return Err(SchedulerError::Job(
                "usage poll account identity mismatch".to_owned(),
            ));
        }
        let base = upstream_base_url(upstream)?;
        let inventory = match list_openai_limit_reset_credits(
            &self.http,
            &base,
            OpenAiLimitResetAuth {
                access_token: &bundle.access_token,
                account_id: &account_id,
                user_agent: "codex-cli",
            },
            &self.cancel,
        )
        .await
        {
            Ok(mut inventory) => {
                inventory.manual_redemption = Some(openai_reset_window_observation(
                    summary.as_ref().unwrap_or(&serde_json::Value::Null),
                    now_unix_millis(&*self.clock) / 1_000,
                ));
                // Applicability comes from this cycle's account-bound usage
                // response only when the inventory total agrees. A truncated
                // credit list is not the total and is never used to infer it.
                if let Some(summary) = summary
                    .as_ref()
                    .filter(|summary| {
                        summary
                            .get("account_id")
                            .and_then(serde_json::Value::as_str)
                            == Some(account_id.as_str())
                    })
                    .and_then(|summary| summary.get("rate_limit_reset_credits"))
                    && summary
                        .get("available_count")
                        .and_then(serde_json::Value::as_i64)
                        == Some(inventory.available_count)
                    && let Some(count) = summary
                        .get("applicable_available_count")
                        .and_then(serde_json::Value::as_i64)
                {
                    inventory.applicable_available_count = Some(count);
                }
                Some(inventory)
            }
            Err(error) => {
                tracing::warn!(upstream_id = %upstream.id, %error, "OpenAI reset inventory fetch failed");
                None
            }
        };
        Ok(Some(OpenAiLimitResetPollRecord {
            credential_fingerprint: upstream.oauth_credential_fingerprint().unwrap_or_default(),
            oauth_token_generation: upstream.oauth_token_generation,
            account_id,
            epoch: fence.epoch,
            observed_at_unix_millis: now_unix_millis(&*self.clock),
            inventory,
        }))
    }

    /// Usage and credit inventory have separate provider endpoints. A
    /// failed usage poll can still refresh inventory, but not quota.
    pub(super) async fn refresh_openai_reset_inventory_without_usage(
        &self,
        upstream: &UpstreamRecord,
        fence: &UsagePollFence,
    ) {
        if upstream.kind != UpstreamKind::OpenaiOauth {
            return;
        }
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {}
            () = async {
                if self.validate_usage_poll_fence(upstream, fence).await.is_err() {
                    return;
                }
                // A slow fallback must not replace an observation published during its GET.
                let key = openai_limit_reset_meta_key(upstream.id);
                let prior = match self.storage.get_meta_value(&key).await {
                    Ok(prior) => prior,
                    Err(error) => {
                        tracing::warn!(upstream_id = %upstream.id, %error, "OpenAI reset inventory read failed");
                        return;
                    }
                };
                let Ok(Some(record)) = self.fetch_openai_reset_inventory(upstream, fence, None).await
                else {
                    return;
                };
                // Two failed reads provide no evidence about previously observed inventory.
                if record.inventory.is_none() {
                    return;
                }
                let Some(value) = self.current_openai_inventory_payload(upstream, fence, &record).await
                else {
                    return;
                };
                if self.cancel.is_cancelled() {
                    return;
                }
                if let Err(error) = self
                    .storage
                    .compare_and_put_meta_value(&key, prior.as_deref(), &value)
                    .await
                {
                    tracing::warn!(upstream_id = %upstream.id, %error, "OpenAI reset inventory fallback write failed");
                }
            } => {}
        }
    }

    pub(super) async fn persist_openai_reset_inventory(
        &self,
        upstream: &UpstreamRecord,
        fence: &UsagePollFence,
        record: &OpenAiLimitResetPollRecord,
    ) {
        let Some(value) = self
            .current_openai_inventory_payload(upstream, fence, record)
            .await
        else {
            return;
        };
        if let Err(error) = self
            .storage
            .put_meta_value(&openai_limit_reset_meta_key(upstream.id), &value)
            .await
        {
            tracing::warn!(upstream_id = %upstream.id, %error, "OpenAI reset inventory write failed");
        }
    }

    async fn current_openai_inventory_payload(
        &self,
        upstream: &UpstreamRecord,
        fence: &UsagePollFence,
        record: &OpenAiLimitResetPollRecord,
    ) -> Option<String> {
        // Provider calls and quota publication may yield. Recheck the binding before writing.
        self.validate_usage_poll_fence(upstream, fence).await.ok()?;
        serde_json::to_string(record).ok()
    }
}

impl UsagePollFence {
    pub(super) fn epoch(&self) -> Option<Uuid> {
        self.epoch
    }
}

fn settled_epoch(kind: UpstreamKind, raw: Option<&str>) -> Option<Option<Uuid>> {
    match kind {
        UpstreamKind::AnthropicOauth => settled_cedar_ember_epoch(raw),
        UpstreamKind::OpenaiOauth => settled_openai_limit_reset_epoch(raw),
        _ => Some(None),
    }
}

#[async_trait]
impl LimitResetUsageRefreshPort for SchedulerDispatch {
    async fn refresh_upstream_usage(
        &self,
        upstream_id: Uuid,
        cancel: &CancellationToken,
    ) -> LimitResetUsageRefresh {
        // The caller owns a continuation token independent of the request.
        // Cloning dispatch reuses the actual targeted poll and routing cache,
        // without enqueueing fleet cron, warmup, or a second consume request.
        let mut dispatch = self.clone();
        dispatch.cancel = cancel.clone();
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::warn!(%upstream_id, "post-claim usage refresh cancelled");
                LimitResetUsageRefresh::Failed
            }
            result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                match dispatch.poll_usage(upstream_id, None).await {
                    Ok(OAuthUsagePollObservation::Success {
                        affected_main_quota_published: true,
                        ..
                    }) => LimitResetUsageRefresh::Refreshed,
                    Ok(OAuthUsagePollObservation::Success {
                        affected_main_quota_published: false,
                        ..
                    }) => {
                        tracing::warn!(
                            %upstream_id,
                            "post-claim usage poll succeeded without affected main quota observations"
                        );
                        LimitResetUsageRefresh::Failed
                    }
                    Ok(OAuthUsagePollObservation::Throttled {
                        observed_at_unix_secs,
                    }) => {
                        if let Err(error) = dispatch
                            .record_oauth_usage_observation(
                                upstream_id,
                                OAuthUsagePollObservation::Throttled {
                                    observed_at_unix_secs,
                                },
                            )
                            .await
                        {
                            tracing::warn!(
                                %upstream_id,
                                %error,
                                "failed to record post-claim 429 usage poll cursor"
                            );
                        }
                        match dispatch
                            .probe_anthropic_quota_headers_after_reset(upstream_id)
                            .await
                        {
                            Ok(true) => LimitResetUsageRefresh::Refreshed,
                            Ok(false) => {
                                tracing::warn!(
                                    %upstream_id,
                                    "post-claim usage poll throttled (429); fallback probe yielded no main quota headers"
                                );
                                LimitResetUsageRefresh::Failed
                            }
                            Err(error) => {
                                tracing::warn!(
                                    %upstream_id,
                                    %error,
                                    "post-claim usage poll throttled (429) and fallback probe failed"
                                );
                                LimitResetUsageRefresh::Failed
                            }
                        }
                    }
                    Ok(OAuthUsagePollObservation::StatusFailure { status, .. }) => {
                        tracing::warn!(
                            %upstream_id,
                            status,
                            "post-claim usage poll returned non-success status"
                        );
                        LimitResetUsageRefresh::Failed
                    }
                    Ok(OAuthUsagePollObservation::NetworkFailure { .. }) => {
                        tracing::warn!(
                            %upstream_id,
                            "post-claim usage poll failed due to network or credential error"
                        );
                        LimitResetUsageRefresh::Failed
                    }
                    Ok(OAuthUsagePollObservation::Skip) => LimitResetUsageRefresh::NotApplicable,
                    Err(error) => {
                        tracing::warn!(%upstream_id, %error, "post-claim usage poll handler errored");
                        LimitResetUsageRefresh::Failed
                    }
                }
            }) => match result {
                Ok(refresh) => refresh,
                Err(_) => {
                    tracing::warn!(%upstream_id, "post-claim usage refresh timed out");
                    LimitResetUsageRefresh::Failed
                }
            }
        }
    }
}
