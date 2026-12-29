use std::future::Future;
use std::time::Duration;

use cc_lb_aead::{EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_oauth_protocol::refresh_requires_reconnect;
use cc_lb_storage_api::UpstreamRecord;
use cc_lb_storage_api::upstream::UpstreamKind;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::Result;
use crate::jobs::metadata_refresh::MetadataRefreshJob;
use crate::middleware::TraceparentCarrier;
use crate::retry::JobOutcome;

mod repository;
pub use repository::OAuthRefreshUpstreams;

const DEFAULT_RETRY_DELAY_SECS: u64 = 30;

/// Expiry of a stored access token and when to refresh it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OAuthRefreshTimes {
    pub expires_at_unix_secs: u64,
    pub due_at_unix_secs: u64,
}

impl OAuthRefreshTimes {
    pub fn of(bundle: &OAuthTokenBundle) -> Self {
        Self {
            expires_at_unix_secs: bundle.expires_at_unix_secs,
            due_at_unix_secs: bundle.refresh_due_at_unix_secs(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OAuthRefreshJob {
    pub upstream_id: Uuid,
    pub traceparent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_expires_at_unix_secs: Option<u64>,
}

impl OAuthRefreshJob {
    pub const fn new(upstream_id: Uuid) -> Self {
        Self {
            upstream_id,
            traceparent: None,
            expected_generation: None,
            expected_expires_at_unix_secs: None,
        }
    }

    pub const fn for_credential(
        upstream_id: Uuid,
        expected_generation: u64,
        expected_expires_at_unix_secs: u64,
    ) -> Self {
        Self {
            upstream_id,
            traceparent: None,
            expected_generation: Some(expected_generation),
            expected_expires_at_unix_secs: Some(expected_expires_at_unix_secs),
        }
    }

    pub const fn with_expected_generation(upstream_id: Uuid, expected_generation: u64) -> Self {
        Self {
            upstream_id,
            traceparent: None,
            expected_generation: Some(expected_generation),
            expected_expires_at_unix_secs: None,
        }
    }

    pub fn idempotency_key(&self, expires_at_unix_secs: u64) -> String {
        format!(
            "adaptive:oauth_refresh:{}:{}",
            self.upstream_id, expires_at_unix_secs
        )
    }

    pub fn generation_idempotency_key(&self, generation: u64, expires_at_unix_secs: u64) -> String {
        format!(
            "{}:generation:{generation}",
            self.idempotency_key(expires_at_unix_secs)
        )
    }

    pub fn watchdog_recovery_idempotency_key(
        &self,
        generation: u64,
        expires_at_unix_secs: u64,
        tick_unix_secs: u64,
    ) -> String {
        format!(
            "{}:watchdog:{tick_unix_secs}",
            self.generation_idempotency_key(generation, expires_at_unix_secs)
        )
    }
}

impl TraceparentCarrier for OAuthRefreshJob {
    fn traceparent(&self) -> Option<&str> {
        self.traceparent.as_deref()
    }

    fn set_traceparent(&mut self, traceparent: Option<String>) {
        self.traceparent = traceparent;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OAuthRefreshConfig {
    pub retry_delay: Duration,
}

impl Default for OAuthRefreshConfig {
    fn default() -> Self {
        Self {
            retry_delay: Duration::from_secs(DEFAULT_RETRY_DELAY_SECS),
        }
    }
}

#[derive(Debug)]
pub struct RefreshedOAuthTokens {
    pub encrypted_tokens: EncryptedOAuthTokens,
    pub refresh_times: OAuthRefreshTimes,
}

/// Result of attempting a scheduled OAuth refresh.
#[derive(Debug)]
pub enum RefreshOutcome {
    Refreshed(RefreshedOAuthTokens),
    /// Credential is long-lived or requires reconnecting before another refresh.
    NotRefreshable,
}

#[derive(Clone, Debug)]
pub struct OAuthRefreshJobHandler<Upstreams> {
    upstreams: Upstreams,
    replica_id: Uuid,
    config: OAuthRefreshConfig,
}

impl<Upstreams> OAuthRefreshJobHandler<Upstreams> {
    pub fn new(upstreams: Upstreams, replica_id: Uuid) -> Self {
        Self {
            upstreams,
            replica_id,
            config: OAuthRefreshConfig::default(),
        }
    }

    pub const fn with_config(
        upstreams: Upstreams,
        replica_id: Uuid,
        config: OAuthRefreshConfig,
    ) -> Self {
        Self {
            upstreams,
            replica_id,
            config,
        }
    }
}

impl<Upstreams> OAuthRefreshJobHandler<Upstreams>
where
    Upstreams: OAuthRefreshUpstreams + Send + Sync,
{
    pub async fn handle<Refresh, Refreshed, Enqueue, Enqueued, Schedule, Scheduled>(
        &self,
        job: OAuthRefreshJob,
        _now_unix_secs: u64,
        refresh: Refresh,
        enqueue_metadata: Enqueue,
        schedule_next_refresh: Schedule,
    ) -> Result<JobOutcome>
    where
        Refresh: FnOnce(UpstreamRecord) -> Refreshed + Send,
        Refreshed: Future<Output = Result<RefreshOutcome>> + Send,
        Enqueue: FnOnce(MetadataRefreshJob) -> Enqueued + Send,
        Enqueued: Future<Output = Result<()>> + Send,
        Schedule: FnOnce(Uuid, OAuthRefreshTimes) -> Scheduled + Send,
        Scheduled: Future<Output = Result<()>> + Send,
    {
        let Some(upstream) = self.upstreams.get_by_id(job.upstream_id).await? else {
            return Ok(JobOutcome::Skip);
        };
        if !is_refreshable(&upstream) {
            return Ok(JobOutcome::Skip);
        }
        if job
            .expected_generation
            .is_some_and(|expected| upstream.oauth_token_generation != expected)
        {
            return Ok(JobOutcome::Skip);
        }

        let is_anthropic_oauth = upstream.kind == UpstreamKind::AnthropicOauth;
        match refresh(upstream).await {
            Ok(RefreshOutcome::Refreshed(refreshed)) => {
                let updated = match self
                    .upstreams
                    .complete_refresh(job.upstream_id, self.replica_id, refreshed.encrypted_tokens)
                    .await
                {
                    Ok(updated) => updated,
                    Err(error) => return Err(error),
                };
                let generation = updated.oauth_token_generation;
                if is_anthropic_oauth {
                    let mut metadata_job = MetadataRefreshJob::new(job.upstream_id, generation);
                    metadata_job.traceparent = job.traceparent;
                    enqueue_metadata(metadata_job).await?;
                }
                schedule_next_refresh(job.upstream_id, refreshed.refresh_times).await?;
                Ok(JobOutcome::Done)
            }
            Ok(RefreshOutcome::NotRefreshable) => Ok(JobOutcome::Skip),
            Err(error) => {
                tracing::warn!(upstream_id = %job.upstream_id, error = %error, "oauth refresh job failed");
                Ok(JobOutcome::Retry {
                    delay: Some(self.config.retry_delay),
                })
            }
        }
    }
}

/// `MuseOauth` is absent on purpose: Meta offers no refresh grant, and its key
/// is renewed by the key exchange instead.
fn is_refreshable(upstream: &UpstreamRecord) -> bool {
    matches!(
        upstream.kind,
        UpstreamKind::AnthropicOauth
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
    ) && upstream.deleted_at_unix_secs.is_none()
        && upstream.oauth_credentials.is_some()
        && !upstream.oauth_never_refresh
        && !refresh_requires_reconnect(upstream.last_apply_error.as_deref())
}
