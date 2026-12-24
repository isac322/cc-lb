use std::future::Future;
use std::sync::Arc;

use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_storage_api::{
    ApiKeyUsageBucketStore, ApiKeyUsageCompactionRun, AsyncJobSettlementStore, StorageResult,
    usage_pruner::{IntoUsagePrunerStorage, PruneResult, UsagePruner},
};
use serde::{Deserialize, Serialize};

/// Meta serves a job for 30 days after it finishes; the extra week covers the
/// time between creation and finish. A later poll finds no job to settle, so
/// removing a settled row cannot charge its job twice.
const ASYNC_JOB_RETENTION_SECS: u64 = 37 * 86_400;
const ASYNC_JOB_PRUNE_BATCH_SIZE: usize = 1_000;
const ASYNC_JOB_PRUNE_MAX_BATCHES: usize = 1_024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsagePruneJob {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traceparent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub api_key_usage_continuation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsagePruneJobResult {
    Done {
        result: PruneResult,
        api_key_usage_compaction: ApiKeyUsageCompactionRun,
        has_more_api_key_usage_work: bool,
    },
}

pub trait UsagePruneRunner {
    fn prune_async_jobs_created_before(
        &self,
        cutoff_unix_secs: i64,
        batch_size: usize,
    ) -> impl Future<Output = StorageResult<u64>> + Send + '_;

    fn prune_once_for_retention(
        &self,
        retention_days: u64,
        clock: ClockHandle,
    ) -> impl Future<Output = PruneResult> + Send + '_;

    fn compact_api_key_usage_buckets(
        &self,
        writer_inactive_after_secs: u64,
        retain_for_secs: u64,
        batch_size: usize,
    ) -> impl Future<Output = StorageResult<ApiKeyUsageCompactionRun>> + Send + '_;

    fn prune_expired_api_key_usage_flush_markers(
        &self,
        retain_for_secs: u64,
        batch_size: usize,
    ) -> impl Future<Output = StorageResult<u64>> + Send + '_ {
        let _ = (retain_for_secs, batch_size);
        std::future::ready(Ok(0))
    }
}

impl<Store> UsagePruneRunner for Arc<Store>
where
    Store: ApiKeyUsageBucketStore + AsyncJobSettlementStore + ?Sized,
    Arc<Store>: IntoUsagePrunerStorage + Clone + Send + Sync + 'static,
{
    async fn prune_async_jobs_created_before(
        &self,
        cutoff_unix_secs: i64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        AsyncJobSettlementStore::prune_async_jobs_created_before(
            self.as_ref(),
            cutoff_unix_secs,
            batch_size,
        )
        .await
    }

    async fn prune_once_for_retention(
        &self,
        retention_days: u64,
        clock: ClockHandle,
    ) -> PruneResult {
        let storage = Arc::clone(self);
        UsagePruner::new(storage, retention_days, clock)
            .prune_once()
            .await
    }

    async fn compact_api_key_usage_buckets(
        &self,
        writer_inactive_after_secs: u64,
        retain_for_secs: u64,
        batch_size: usize,
    ) -> StorageResult<ApiKeyUsageCompactionRun> {
        ApiKeyUsageBucketStore::compact_api_key_usage_buckets(
            self.as_ref(),
            writer_inactive_after_secs,
            retain_for_secs,
            batch_size,
        )
        .await
    }

    async fn prune_expired_api_key_usage_flush_markers(
        &self,
        retain_for_secs: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        ApiKeyUsageBucketStore::prune_expired_api_key_usage_flush_markers(
            self.as_ref(),
            retain_for_secs,
            batch_size,
        )
        .await
    }
}

/// A failure leaves the remaining rows for the next daily run.
async fn prune_expired_async_jobs<Runner>(runner: &Runner, now_unix_secs: u64) -> u64
where
    Runner: UsagePruneRunner + ?Sized,
{
    let cutoff =
        i64::try_from(now_unix_secs.saturating_sub(ASYNC_JOB_RETENTION_SECS)).unwrap_or(i64::MAX);
    let mut total = 0;
    for _ in 0..ASYNC_JOB_PRUNE_MAX_BATCHES {
        match runner
            .prune_async_jobs_created_before(cutoff, ASYNC_JOB_PRUNE_BATCH_SIZE)
            .await
        {
            Ok(removed) => {
                total += removed;
                if removed < ASYNC_JOB_PRUNE_BATCH_SIZE as u64 {
                    break;
                }
            }
            Err(error) => {
                tracing::warn!(%error, "failed to prune async job settlements");
                break;
            }
        }
        tokio::task::yield_now().await;
    }
    total
}

pub async fn handle_usage_prune_job<Runner>(
    job: UsagePruneJob,
    runner: &Runner,
    usage_retention_days: u64,
    clock: ClockHandle,
    api_key_usage_writer_inactive_after_secs: u64,
    api_key_usage_retain_for_secs: u64,
    api_key_usage_compaction_batch_size: usize,
) -> StorageResult<UsagePruneJobResult>
where
    Runner: UsagePruneRunner + ?Sized,
{
    if let Some(traceparent) = job.traceparent.as_deref() {
        tracing::debug!(traceparent, "handling usage prune job");
    }
    // Independent of request-log retention: the ledger follows the provider's.
    let async_jobs_removed = if job.api_key_usage_continuation {
        0
    } else {
        prune_expired_async_jobs(runner, unix_secs(clock.now())).await
    };
    ::metrics::counter!(crate::scheduler_metrics::PRUNE_ROWS_REMOVED_TOTAL, "table" => "async_job_settlements")
        .increment(async_jobs_removed);
    let result = if job.api_key_usage_continuation {
        tracing::debug!("running continuation pass for API-key usage compaction/cleanup");
        PruneResult::default()
    } else if usage_retention_days == 0 {
        tracing::info!("general usage pruning skipped because retention is disabled");
        PruneResult::default()
    } else {
        runner
            .prune_once_for_retention(usage_retention_days, clock)
            .await
    };
    ::metrics::counter!(crate::scheduler_metrics::PRUNE_ROWS_REMOVED_TOTAL, "table" => "request_events")
        .increment(result.request_events_removed);
    ::metrics::counter!(crate::scheduler_metrics::PRUNE_ROWS_REMOVED_TOTAL, "table" => "audit_log")
        .increment(result.audit_log_removed);
    ::metrics::counter!(crate::scheduler_metrics::PRUNE_ROWS_REMOVED_TOTAL, "table" => "upstream_api_usage")
        .increment(result.upstream_api_usage_removed);
    let api_key_usage_compaction = runner
        .compact_api_key_usage_buckets(
            api_key_usage_writer_inactive_after_secs,
            api_key_usage_retain_for_secs,
            api_key_usage_compaction_batch_size,
        )
        .await?;
    let batch_cap = u64::try_from(api_key_usage_compaction_batch_size).unwrap_or(u64::MAX);
    let more_markers = if api_key_usage_compaction_batch_size == 0 {
        false
    } else {
        runner
            .prune_expired_api_key_usage_flush_markers(api_key_usage_retain_for_secs, 1)
            .await?
            > 0
    };
    let has_more_api_key_usage_work = more_markers
        || (api_key_usage_compaction_batch_size > 0
            && (api_key_usage_compaction.folded_rows >= batch_cap
                || api_key_usage_compaction.pruned_rows >= batch_cap));
    ::metrics::counter!(crate::scheduler_metrics::PRUNE_ROWS_REMOVED_TOTAL, "table" => "api_key_usage_buckets")
        .increment(api_key_usage_compaction.pruned_rows);
    ::metrics::counter!(crate::scheduler_metrics::API_KEY_USAGE_BUCKETS_FOLDED_TOTAL)
        .increment(api_key_usage_compaction.folded_rows);
    tracing::info!(
        request_events_removed = result.request_events_removed,
        audit_log_removed = result.audit_log_removed,
        upstream_api_usage_removed = result.upstream_api_usage_removed,
        async_jobs_removed,
        api_key_usage_buckets_folded = api_key_usage_compaction.folded_rows,
        api_key_usage_buckets_pruned = api_key_usage_compaction.pruned_rows,
        has_more_api_key_usage_work,
        continuation = job.api_key_usage_continuation,
        "usage prune job complete",
    );
    Ok(UsagePruneJobResult::Done {
        result,
        api_key_usage_compaction,
        has_more_api_key_usage_work,
    })
}

#[cfg(test)]
mod tests;
