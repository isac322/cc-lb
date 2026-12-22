use cc_lb_control::muse_subscription::{metadata_record, muse_quota_fence, quota_samples};
use cc_lb_scheduler::error::{Result as SchedulerResult, SchedulerError};
use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
use cc_lb_storage_api::{SubscriptionQuotaSample, SubscriptionQuotaSampleKind, UpstreamRecord};

use super::SchedulerDispatch;
use super::oauth::MuseExchangeOutcome;
use super::storage::storage_scheduler_error;
use super::time::now_unix_millis;

impl SchedulerDispatch {
    /// Meta reports subscription usage only in the key exchange. The exchange
    /// is idempotent, so the usual poll cadence runs it.
    pub(super) async fn poll_muse_subscription(
        &self,
        upstream: UpstreamRecord,
        records_out: Option<&mut Vec<SubscriptionQuotaSample>>,
    ) -> SchedulerResult<OAuthUsagePollObservation> {
        let poll_sequence = self.subscription_quota_cache.begin_poll();
        let outcome = self.exchange_muse_key(upstream).await?;
        let observed_at = now_unix_millis(&*self.clock);
        let observed_at_unix_secs = observed_at / 1_000;
        let (upstream, exchange) = match outcome {
            MuseExchangeOutcome::Exchanged { upstream, exchange } => (upstream, exchange),
            MuseExchangeOutcome::Unauthorized => {
                return Ok(OAuthUsagePollObservation::StatusFailure {
                    observed_at_unix_secs,
                    status: http::StatusCode::UNAUTHORIZED.as_u16(),
                });
            }
            MuseExchangeOutcome::Status(http::StatusCode::TOO_MANY_REQUESTS) => {
                return Ok(OAuthUsagePollObservation::Throttled {
                    observed_at_unix_secs,
                });
            }
            MuseExchangeOutcome::Status(status) => {
                return Ok(OAuthUsagePollObservation::StatusFailure {
                    observed_at_unix_secs,
                    status: status.as_u16(),
                });
            }
            MuseExchangeOutcome::Network => {
                return Ok(OAuthUsagePollObservation::NetworkFailure {
                    observed_at_unix_secs,
                });
            }
            MuseExchangeOutcome::Skip => return Ok(OAuthUsagePollObservation::Skip),
        };

        let previous = self
            .storage
            .get_upstream_subscription_metadata(upstream.id)
            .await
            .map_err(storage_scheduler_error)?;
        let (metadata, _) = metadata_record(
            upstream.id,
            upstream.oauth_token_generation,
            &exchange,
            previous.as_ref(),
            observed_at,
        );
        if previous.as_ref().is_none_or(|stored| {
            stored.observed_at_unix_millis <= metadata.observed_at_unix_millis
                && stored.raw_bootstrap != metadata.raw_bootstrap
        }) && let Err(error) = self
            .storage
            .compare_and_put_upstream_subscription_metadata(
                &metadata,
                upstream.oauth_token_generation,
                previous.as_ref(),
            )
            .await
        {
            tracing::warn!(upstream_id = %upstream.id, %error, "Muse subscription metadata write failed");
        }

        let samples = quota_samples(&exchange, observed_at, upstream.id);
        let mut affected_main_quota_published = false;
        if samples.is_empty() {
            tracing::warn!(
                upstream_id = %upstream.id,
                "Muse key exchange succeeded without a usable quota reading"
            );
        } else {
            if !self
                .storage
                .record_subscription_quota_poll(&samples, &muse_quota_fence(&upstream))
                .await
                .map_err(storage_scheduler_error)?
            {
                return Err(SchedulerError::Job(
                    "Muse usage poll identity changed before durable publication".to_owned(),
                ));
            }
            if !self
                .subscription_quota_cache
                .publish_oauth(
                    upstream.id,
                    upstream.oauth_token_generation,
                    Some(poll_sequence),
                    &samples,
                )
                .await
            {
                return Err(SchedulerError::Job(
                    "a newer credential or usage poll already published routing quota".to_owned(),
                ));
            }
            affected_main_quota_published = samples.iter().any(|sample| {
                sample.sample_kind != SubscriptionQuotaSampleKind::Absent
                    && sample.utilization.is_some()
            });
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
}
