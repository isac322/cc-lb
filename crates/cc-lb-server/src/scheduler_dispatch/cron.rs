use std::time::Duration;

use cc_lb_clock::unix_secs;
use cc_lb_control::{SplitBridgePruneBudget, SplitBridgePruneCursor};
use cc_lb_pricing::{FetchedCatalog, LiteLlmLoader, LoaderError, XaiOverlayLoader};
use cc_lb_scheduler::error::Result as SchedulerResult;
use cc_lb_scheduler::jobs::apalis_housekeeping::{
    ApalisHousekeepingConfig, ApalisHousekeepingJob, ApalisHousekeepingJobHandler,
};
use cc_lb_scheduler::jobs::compat::handle_anthropic_compat_refresh_job_with_core_fetcher;
use cc_lb_scheduler::jobs::metadata_refresh::MetadataRefreshJob;
use cc_lb_scheduler::jobs::oauth_usage_poll::{
    NETWORK_FAILURE_STATUS, OAuthUsagePollCronJob, OAuthUsagePollObservation,
};
use cc_lb_scheduler::jobs::pool_quota_snapshot::PoolQuotaSnapshotCronJob;
use cc_lb_scheduler::jobs::price_catalog::{
    PriceCatalogOverlayLoader, PriceCatalogRefreshJob, PriceCatalogRefreshJobHandler,
    PriceCatalogRefreshJobResult, PriceCatalogRefreshStatus, XAI_PRICE_CATALOG_SOURCE,
};
use cc_lb_scheduler::jobs::prompt_cache_purge::PromptCacheObservationPurgeJobHandler;
use cc_lb_scheduler::jobs::upstream_affinity_purge::UpstreamAffinityPurgeJobHandler;
use cc_lb_scheduler::jobs::usage_prune::{
    UsagePruneJob, UsagePruneJobResult, handle_usage_prune_job,
};
use cc_lb_scheduler::jobs::usage_rollup::handle_usage_rollup_job;
use cc_lb_scheduler::jobs::watchdog::{
    OAuthRefreshWatchdogJob, WarmupWatchdogJob, WatchdogEntityKind, run_entity_watchdog,
    run_oauth_refresh_watchdog,
};
use cc_lb_scheduler::retry::JobOutcome;
use cc_lb_scheduler::state_stores::{
    AnthropicCompatEtagsStore, OAuthUsagePollCursorsStore, PriceCatalogVersionsStore,
};
use cc_lb_scheduler::worker::{CronJob, SchedulerBackend, SchedulerPushTask};
use cc_lb_storage_api::WarmupLane;
use uuid::Uuid;

use super::SchedulerDispatch;
use crate::scheduler_dispatch::oauth::OAuthUsagePollBatch;
use crate::scheduler_dispatch::outcomes::{
    apalis_housekeeping_outcome, price_catalog_outcome, prompt_cache_purge_outcome,
    upstream_affinity_purge_outcome, usage_prune_outcome, usage_rollup_outcome,
};
use crate::scheduler_dispatch::storage::{StorageHandle, storage_scheduler_error};

const SPLIT_BRIDGE_SWEEP_MAX_DELETES: usize = 64;
const SPLIT_BRIDGE_SWEEP_MAX_PAGES: usize = 4;
const SPLIT_BRIDGE_SWEEP_TIME_BUDGET: Duration = Duration::from_secs(10);
const SPLIT_BRIDGE_CONTINUATION_INSERT_RESERVE: Duration = Duration::from_secs(2);
const SPLIT_BRIDGE_CONTINUATION_INSERT_MAX_BUDGET: Duration = Duration::from_secs(5);
const SPLIT_BRIDGE_CONTINUATION_HARD_CAP: Duration = Duration::from_secs(15);
// Guarantee >=15s headroom below SINGLETON_TIMEOUT (60s) when running inline after housekeeping.
const SPLIT_BRIDGE_INLINE_HARD_CAP_FROM_START: Duration = Duration::from_secs(45);
const SPLIT_BRIDGE_CONTINUATION_DELAY_SECS: u64 = 5;
const SPLIT_BRIDGE_CONTINUATION_MAX_STEPS: u32 = 256;

impl SchedulerDispatch {
    pub(super) async fn dispatch_singleton(&self, job: CronJob) -> SchedulerResult<JobOutcome> {
        match job {
            CronJob::UsageRollup(job) => {
                usage_rollup_outcome(handle_usage_rollup_job(job, self.storage.as_ref()).await)
            }
            CronJob::UsagePrune(job) => {
                let result = handle_usage_prune_job(
                    job,
                    &StorageHandle::new(self.storage.clone()),
                    self.config.request_event_retention_days,
                    self.clock.clone(),
                    cc_lb_control::api_keys::limit_engine::LimitEngine::durable_usage_writer_inactive_after_secs(),
                    cc_lb_control::api_keys::limit_engine::LimitEngine::durable_usage_retention_secs(),
                    cc_lb_control::api_keys::limit_engine::LimitEngine::durable_usage_compaction_batch_size(),
                )
                .await
                .map_err(storage_scheduler_error)?;
                if matches!(
                    result,
                    UsagePruneJobResult::Done {
                        has_more_api_key_usage_work: true,
                        ..
                    }
                ) {
                    let run_at = unix_secs(self.clock.now()).saturating_add(5);
                    let continuation = UsagePruneJob {
                        traceparent: None,
                        api_key_usage_continuation: true,
                    };
                    match self
                        .backend
                        .push_cron_task(SchedulerPushTask {
                            args: CronJob::UsagePrune(continuation),
                            idempotency_key: Some(format!("usage_prune_continuation:{run_at}")),
                            run_at_unix_secs: Some(run_at),
                            max_attempts: Some(3),
                        })
                        .await
                    {
                        Ok(()) | Err(cc_lb_scheduler::error::SchedulerError::Conflict(_)) => {}
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                "failed to schedule api_key_usage continuation prune task"
                            );
                            return Err(error);
                        }
                    }
                }
                usage_prune_outcome(result)
            }
            CronJob::PromptCachePurge(job) => prompt_cache_purge_outcome(
                PromptCacheObservationPurgeJobHandler::new(StorageHandle::new(
                    self.storage.clone(),
                ))
                .handle(job, unix_secs(self.clock.now()))
                .await,
            ),
            CronJob::UpstreamAffinityPurge(job) => upstream_affinity_purge_outcome(
                UpstreamAffinityPurgeJobHandler::new(StorageHandle::new(self.storage.clone()))
                    .handle(
                        job,
                        unix_secs(self.clock.now()),
                        self.config.upstream_affinity.ttl_secs(),
                        &self.cancel,
                    )
                    .await,
            ),
            CronJob::PriceCatalogRefresh(job) => self.dispatch_price_catalog(job).await,
            CronJob::ApalisHousekeeping(job) => {
                let now_unix_secs = unix_secs(self.clock.now());
                if let Some(cursor) = job.split_bridge_prune_cursor {
                    let overall_deadline =
                        tokio::time::Instant::now() + SPLIT_BRIDGE_CONTINUATION_HARD_CAP;
                    self.run_split_bridge_prune_pass(
                        now_unix_secs,
                        Some(cursor),
                        SPLIT_BRIDGE_SWEEP_TIME_BUDGET,
                        overall_deadline,
                        true,
                    )
                    .await?;
                    return Ok(JobOutcome::Done);
                }
                let started = tokio::time::Instant::now();
                let housekeeping_result = match &self.backend {
                    #[cfg(feature = "storage-sqlite")]
                    SchedulerBackend::Sqlite(sqlite) => {
                        let config =
                            ApalisHousekeepingConfig::new(self.config.scheduler.dlq_retention_days);
                        ApalisHousekeepingJobHandler::new(sqlite.pool().clone(), config)
                            .handle(job, now_unix_secs, self.storage.as_ref())
                            .await
                    }
                    #[cfg(feature = "storage-postgres")]
                    SchedulerBackend::Postgres(postgres) => {
                        let config =
                            ApalisHousekeepingConfig::new(self.config.scheduler.dlq_retention_days);
                        ApalisHousekeepingJobHandler::new(postgres.pool().clone(), config)
                            .handle(job, now_unix_secs, self.storage.as_ref())
                            .await
                    }
                };
                let overall_deadline = started + SPLIT_BRIDGE_INLINE_HARD_CAP_FROM_START;
                let remaining =
                    overall_deadline.saturating_duration_since(tokio::time::Instant::now());
                let sweep_budget = remaining
                    .saturating_sub(SPLIT_BRIDGE_CONTINUATION_INSERT_RESERVE)
                    .min(SPLIT_BRIDGE_SWEEP_TIME_BUDGET);
                let _ = self
                    .run_split_bridge_prune_pass(
                        now_unix_secs,
                        None,
                        sweep_budget,
                        overall_deadline,
                        false,
                    )
                    .await;
                apalis_housekeeping_outcome(housekeeping_result)
            }
            CronJob::WarmupWatchdog(job) => self.handle_warmup_watchdog(job).await,
            CronJob::OAuthRefreshWatchdog(job) => self.handle_oauth_refresh_watchdog(job).await,
            CronJob::OAuthUsagePoll(job) => {
                if job.upstream_id.is_none() {
                    self.model_support_ticks.oauth.notify_one();
                }
                self.handle_oauth_usage_poll(job).await
            }
            CronJob::AnthropicCompatRefresh(_) => self.dispatch_anthropic_compat().await,
            CronJob::PoolQuotaSnapshot(job) => self.handle_pool_quota_snapshot(job).await,
            CronJob::ApiKeyUsagePoll(job) => {
                if job.upstream_id.is_none() {
                    self.model_support_ticks.api_key.notify_one();
                }
                self.handle_api_key_usage_poll(job).await
            }
        }
    }

    async fn run_split_bridge_prune_pass(
        &self,
        now_unix_secs: u64,
        cursor: Option<SplitBridgePruneCursor>,
        sweep_budget: Duration,
        overall_deadline: tokio::time::Instant,
        propagate_errors: bool,
    ) -> SchedulerResult<()> {
        let report = match cc_lb_control::prune_expired_split_bridge_results_budgeted(
            self.storage.as_ref(),
            now_unix_secs,
            cursor,
            SplitBridgePruneBudget {
                max_deletes: SPLIT_BRIDGE_SWEEP_MAX_DELETES,
                max_pages: SPLIT_BRIDGE_SWEEP_MAX_PAGES,
                time_budget: sweep_budget,
            },
        )
        .await
        {
            Ok(report) => report,
            Err(error) => {
                if propagate_errors {
                    return Err(storage_scheduler_error(error));
                }
                tracing::warn!(%error, "split bridge expired result prune failed");
                return Ok(());
            }
        };
        if let Some(next_cursor) = report.next_cursor {
            if next_cursor.step > SPLIT_BRIDGE_CONTINUATION_MAX_STEPS {
                tracing::warn!(
                    step = next_cursor.step,
                    max_steps = SPLIT_BRIDGE_CONTINUATION_MAX_STEPS,
                    "split bridge prune continuation limit reached; deferring remaining entries to next housekeeping tick"
                );
                return Ok(());
            }
            let run_at =
                unix_secs(self.clock.now()).saturating_add(SPLIT_BRIDGE_CONTINUATION_DELAY_SECS);
            let continuation = ApalisHousekeepingJob {
                traceparent: None,
                split_bridge_prune_cursor: Some(next_cursor.clone()),
            };
            let insert_deadline = overall_deadline
                .min(tokio::time::Instant::now() + SPLIT_BRIDGE_CONTINUATION_INSERT_MAX_BUDGET);
            push_split_bridge_continuation_within(
                insert_deadline,
                propagate_errors,
                self.backend.push_cron_task(SchedulerPushTask {
                    args: CronJob::ApalisHousekeeping(continuation),
                    idempotency_key: Some(format!(
                        "split_bridge_prune_continuation:{run_at}:{}",
                        next_cursor.step
                    )),
                    run_at_unix_secs: Some(run_at),
                    max_attempts: Some(3),
                }),
            )
            .await?;
        }
        Ok(())
    }

    async fn handle_pool_quota_snapshot(
        &self,
        job: PoolQuotaSnapshotCronJob,
    ) -> SchedulerResult<JobOutcome> {
        use cc_lb_control::subscription_quotas::record_provider_pool_quota_snapshots_now;
        use cc_lb_storage_api::Provider;

        for provider in [
            Provider::Anthropic,
            Provider::Openai,
            Provider::Gemini,
            Provider::Xai,
            Provider::Muse,
        ] {
            if let Err(error) = record_provider_pool_quota_snapshots_now(
                self.storage.as_ref(),
                self.dynamic_view.as_ref(),
                self.aead.as_ref(),
                provider,
                &*self.clock,
            )
            .await
            {
                tracing::warn!(
                    tick_unix_secs = job.tick_unix_secs,
                    ?provider,
                    %error,
                    "provider pool quota snapshot persist failed",
                );
            }
        }

        Ok(JobOutcome::Done)
    }

    async fn handle_warmup_watchdog(&self, job: WarmupWatchdogJob) -> SchedulerResult<JobOutcome> {
        // Each lane is seeded independently: a failure listing or seeding one
        // lane must not starve the other.
        let mut first_error = None;
        let mut reconcile_ids = Vec::new();
        for lane in WarmupLane::ALL {
            let result = async {
                let upstream_ids = self.list_warmup_watchdog_upstream_ids(lane).await?;
                let stats = run_entity_watchdog(
                    &self.backend,
                    WatchdogEntityKind::for_warmup_lane(lane),
                    &upstream_ids,
                    job.tick_unix_secs,
                    unix_secs(self.clock.now()),
                )
                .await?;
                Ok::<_, cc_lb_scheduler::error::SchedulerError>((upstream_ids, stats))
            }
            .await;
            match result {
                Ok((upstream_ids, stats)) => {
                    tracing::info!(
                        tick_unix_secs = job.tick_unix_secs,
                        lane = lane.as_str(),
                        seeded = stats.seeded,
                        "warmup watchdog completed"
                    );
                    reconcile_ids.extend(upstream_ids);
                }
                Err(error) => {
                    tracing::warn!(
                        tick_unix_secs = job.tick_unix_secs,
                        lane = lane.as_str(),
                        %error,
                        "warmup watchdog failed"
                    );
                    first_error.get_or_insert(error);
                }
            }
        }
        if !reconcile_ids.is_empty()
            && let Err(error) = self
                .reconcile_warmup_schedules_batch(&reconcile_ids, true)
                .await
        {
            tracing::warn!(
                tick_unix_secs = job.tick_unix_secs,
                %error,
                "warmup watchdog schedule reconciliation failed"
            );
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(JobOutcome::Done),
        }
    }

    async fn handle_oauth_refresh_watchdog(
        &self,
        job: OAuthRefreshWatchdogJob,
    ) -> SchedulerResult<JobOutcome> {
        let targets = self.list_oauth_refresh_watchdog_targets().await?;
        let result =
            run_oauth_refresh_watchdog(&self.backend, &targets, job.tick_unix_secs).await?;
        let mut first_metadata_error = None;
        for target in &targets {
            if !target.is_anthropic_oauth {
                continue;
            }
            if let Err(error) = self
                .reconcile_metadata_refresh(
                    MetadataRefreshJob::new(target.upstream_id, target.expected_generation),
                    job.tick_unix_secs,
                )
                .await
            {
                tracing::warn!(
                    tick_unix_secs = job.tick_unix_secs,
                    upstream_id = %target.upstream_id,
                    generation = target.expected_generation,
                    %error,
                    "oauth refresh watchdog metadata reconciliation failed",
                );
                first_metadata_error.get_or_insert(error);
            }
        }
        if let Some(error) = first_metadata_error {
            return Err(error);
        }
        tracing::info!(
            tick_unix_secs = job.tick_unix_secs,
            seeded = result.seeded,
            "oauth refresh watchdog completed"
        );
        Ok(JobOutcome::Done)
    }

    async fn handle_oauth_usage_poll(
        &self,
        job: OAuthUsagePollCronJob,
    ) -> SchedulerResult<JobOutcome> {
        const OAUTH_USAGE_POLL_CONCURRENCY: usize = 8;
        use futures_util::StreamExt as _;

        let traceparent = job.traceparent.as_deref();
        if let Some(upstream_id) = job.upstream_id {
            let label = self
                .poll_and_record_oauth_usage(
                    upstream_id,
                    traceparent,
                    0,
                    &OAuthUsagePollBatch::default(),
                )
                .await?;
            if label == OAuthUsagePollOutcomeLabel::Success
                && let Err(error) = self
                    .reconcile_warmup_schedules_batch(&[upstream_id], false)
                    .await
            {
                tracing::warn!(%upstream_id, %error, "warmup reconcile after single oauth usage poll failed");
            }
            return Ok(JobOutcome::Done);
        }
        let mut upstream_ids = self.list_oauth_usage_poll_upstream_ids().await?;
        let total = upstream_ids.len();
        let poll_interval_secs = self
            .config
            .scheduler
            .recurring_jobs
            .get("oauth_usage_poll")
            .map(|cfg| cfg.interval_secs.max(1))
            .unwrap_or(60);
        let throttle_backoff_secs = poll_interval_secs.saturating_mul(2);
        rotate_oauth_usage_poll_ids(
            &mut upstream_ids,
            job.tick_unix_secs,
            poll_interval_secs,
            &self.oauth_usage_poll_rotation,
            OAUTH_USAGE_POLL_CONCURRENCY,
        );
        // Bound concurrent polls across upstreams (matching api_key_usage::POLL_CONCURRENCY)
        // while rotating the starting slice per tick so slow upstreams never starve the tail.
        let batch = &OAuthUsagePollBatch::default();
        let results: Vec<_> = futures_util::stream::iter(upstream_ids)
            .map(|upstream_id| async move {
                (
                    upstream_id,
                    self.poll_and_record_oauth_usage(
                        upstream_id,
                        traceparent,
                        throttle_backoff_secs,
                        batch,
                    )
                    .await,
                )
            })
            .buffer_unordered(OAUTH_USAGE_POLL_CONCURRENCY)
            .collect()
            .await;
        let mut stats = OAuthUsagePollTickStats::default();
        let mut succeeded_ids = Vec::new();
        for (upstream_id, result) in results {
            match result {
                Ok(label) => {
                    if label == OAuthUsagePollOutcomeLabel::Success {
                        succeeded_ids.push(upstream_id);
                    }
                    stats.record(label);
                }
                Err(error) => {
                    stats.handler_err += 1;
                    tracing::warn!(%upstream_id, %error, "oauth usage poll failed; skipping until next tick");
                }
            }
        }
        if !succeeded_ids.is_empty()
            && let Err(error) = self
                .reconcile_warmup_schedules_batch(&succeeded_ids, false)
                .await
        {
            tracing::warn!(
                tick_unix_secs = job.tick_unix_secs,
                %error,
                "warmup reconcile after oauth usage poll tick failed"
            );
        }
        tracing::info!(
            tick_unix_secs = job.tick_unix_secs,
            total,
            success = stats.success,
            throttled = stats.throttled,
            backed_off = stats.backed_off,
            status_failure = stats.status_failure,
            network_failure = stats.network_failure,
            skipped = stats.skipped,
            handler_err = stats.handler_err,
            "oauth usage poll tick complete"
        );
        Ok(JobOutcome::Done)
    }

    async fn poll_and_record_oauth_usage(
        &self,
        upstream_id: Uuid,
        traceparent: Option<&str>,
        throttle_backoff_secs: u64,
        batch: &OAuthUsagePollBatch,
    ) -> SchedulerResult<OAuthUsagePollOutcomeLabel> {
        if throttle_backoff_secs > 0
            && let Some(cursor) = self.read_oauth_usage_cursor(upstream_id).await
            && cursor.last_status == Some(429)
            && let Some(last_observed_at_unix_secs) = cursor.last_observed_at_unix_secs
            && unix_secs(self.clock.now()).saturating_sub(last_observed_at_unix_secs)
                < throttle_backoff_secs
        {
            return Ok(OAuthUsagePollOutcomeLabel::BackedOff);
        }
        let observation = self
            .poll_usage_in_batch(upstream_id, traceparent, batch)
            .await?;
        let label = OAuthUsagePollOutcomeLabel::from_observation(&observation);
        self.record_oauth_usage_observation(upstream_id, observation)
            .await?;
        Ok(label)
    }

    async fn read_oauth_usage_cursor(
        &self,
        upstream_id: Uuid,
    ) -> Option<cc_lb_scheduler::state_stores::OAuthUsagePollCursor> {
        let result = match &self.backend {
            #[cfg(feature = "storage-sqlite")]
            SchedulerBackend::Sqlite(sqlite) => {
                OAuthUsagePollCursorsStore::new(sqlite.pool().clone())
                    .read(upstream_id)
                    .await
            }
            #[cfg(feature = "storage-postgres")]
            SchedulerBackend::Postgres(postgres) => {
                OAuthUsagePollCursorsStore::with_scheduler_schema(postgres.pool().clone())
                    .read(upstream_id)
                    .await
            }
        };
        match result {
            Ok(cursor) => cursor,
            Err(error) => {
                tracing::warn!(
                    %upstream_id,
                    %error,
                    "oauth usage poll cursor read failed; polling anyway"
                );
                None
            }
        }
    }

    pub(super) async fn record_oauth_usage_observation(
        &self,
        upstream_id: Uuid,
        observation: OAuthUsagePollObservation,
    ) -> SchedulerResult<()> {
        let Some(update) = OAuthUsageCursorUpdate::from_observation(upstream_id, observation)
        else {
            return Ok(());
        };
        match &self.backend {
            #[cfg(feature = "storage-sqlite")]
            SchedulerBackend::Sqlite(sqlite) => {
                OAuthUsagePollCursorsStore::new(sqlite.pool().clone())
                    .record_attempt(
                        update.upstream_id,
                        update.observed_at_unix_secs,
                        update.status,
                    )
                    .await
            }
            #[cfg(feature = "storage-postgres")]
            SchedulerBackend::Postgres(postgres) => {
                OAuthUsagePollCursorsStore::with_scheduler_schema(postgres.pool().clone())
                    .record_attempt(
                        update.upstream_id,
                        update.observed_at_unix_secs,
                        update.status,
                    )
                    .await
            }
        }
    }

    async fn dispatch_anthropic_compat(&self) -> SchedulerResult<JobOutcome> {
        match &self.backend {
            #[cfg(feature = "storage-sqlite")]
            SchedulerBackend::Sqlite(sqlite) => {
                handle_anthropic_compat_refresh_job_with_core_fetcher(
                    &AnthropicCompatEtagsStore::new(sqlite.pool().clone()),
                    self.storage.as_ref(),
                    &self.cancel,
                    &*self.clock,
                )
                .await
            }
            #[cfg(feature = "storage-postgres")]
            SchedulerBackend::Postgres(postgres) => {
                handle_anthropic_compat_refresh_job_with_core_fetcher(
                    &AnthropicCompatEtagsStore::with_scheduler_schema(postgres.pool().clone()),
                    self.storage.as_ref(),
                    &self.cancel,
                    &*self.clock,
                )
                .await
            }
        }
    }

    async fn dispatch_price_catalog(
        &self,
        job: PriceCatalogRefreshJob,
    ) -> SchedulerResult<JobOutcome> {
        let now_unix_secs = unix_secs(self.clock.now());
        let xai_loader = self.xai_overlay_loader.as_ref();
        if job.source == XAI_PRICE_CATALOG_SOURCE {
            let result = self
                .dispatch_xai_price_overlay(xai_loader, job, now_unix_secs)
                .await;
            if matches!(
                result,
                PriceCatalogRefreshJobResult::Done {
                    status: PriceCatalogRefreshStatus::Applied,
                    ..
                }
            ) && let Err(error) = xai_loader.install_latest_local().await
            {
                tracing::warn!(%error, "failed to install freshly persisted xAI catalog overlay locally");
            }
            return price_catalog_outcome(result);
        }

        let traceparent = job.traceparent.clone();
        let loader = LiteLlmLoader::new(
            self.price_catalog.clone(),
            self.storage.clone(),
            self.config.price_catalog.url.clone(),
            self.config.price_catalog.cache_path.clone(),
            self.clock.clone(),
        );
        let base_result = match &self.backend {
            #[cfg(feature = "storage-sqlite")]
            SchedulerBackend::Sqlite(sqlite) => {
                PriceCatalogRefreshJobHandler::new(
                    PriceCatalogVersionsStore::new(sqlite.pool().clone()),
                    loader,
                )
                .handle(job, now_unix_secs)
                .await
            }
            #[cfg(feature = "storage-postgres")]
            SchedulerBackend::Postgres(postgres) => {
                PriceCatalogRefreshJobHandler::new(
                    PriceCatalogVersionsStore::with_scheduler_schema(postgres.pool().clone()),
                    loader,
                )
                .handle(job, now_unix_secs)
                .await
            }
        };
        if matches!(base_result, PriceCatalogRefreshJobResult::Retry { .. }) {
            return price_catalog_outcome(base_result);
        }

        let overlay_job = PriceCatalogRefreshJob {
            source: XAI_PRICE_CATALOG_SOURCE.to_owned(),
            traceparent,
        };
        let overlay_result = self
            .dispatch_xai_price_overlay(xai_loader, overlay_job, now_unix_secs)
            .await;
        if matches!(
            overlay_result,
            PriceCatalogRefreshJobResult::Done {
                status: PriceCatalogRefreshStatus::Applied,
                ..
            }
        ) && let Err(error) = xai_loader.install_latest_local().await
        {
            tracing::warn!(%error, "failed to install freshly persisted xAI catalog overlay locally");
        }
        price_catalog_outcome(overlay_result)
    }

    async fn dispatch_xai_price_overlay(
        &self,
        xai_loader: &XaiOverlayLoader,
        job: PriceCatalogRefreshJob,
        now_unix_secs: u64,
    ) -> PriceCatalogRefreshJobResult {
        let overlay_adapter = ServerXaiOverlayLoader {
            loader: xai_loader,
            storage: self.storage.as_ref(),
            aead: self.aead.as_ref(),
        };
        match &self.backend {
            #[cfg(feature = "storage-sqlite")]
            SchedulerBackend::Sqlite(sqlite) => {
                PriceCatalogRefreshJobHandler::new(
                    PriceCatalogVersionsStore::new(sqlite.pool().clone()),
                    overlay_adapter,
                )
                .handle_optional_overlay(job, now_unix_secs)
                .await
            }
            #[cfg(feature = "storage-postgres")]
            SchedulerBackend::Postgres(postgres) => {
                PriceCatalogRefreshJobHandler::new(
                    PriceCatalogVersionsStore::with_scheduler_schema(postgres.pool().clone()),
                    overlay_adapter,
                )
                .handle_optional_overlay(job, now_unix_secs)
                .await
            }
        }
    }
}

/// Adapter bridging server upstream storage to [`XaiOverlayLoader`].
///
/// `fetch_and_fingerprint_from_upstreams` tries trusted `XaiApiKey` upstreams
/// (Tier 1) first, then falls back to decryptable non-reconnect-required
/// `XaiOauth` upstreams (Tier 2, pinned to `https://api.x.ai`). Overlay fetches
/// are read-only against `UpstreamStore::list`: they never record
/// `reconnect_required` or disable inference, and Tier-2-only `401`/`403`/`429`
/// responses return `Ok(None)` so `PriceCatalogRefreshJobHandler` finishes as
/// `Noop` instead of entering a 30s retry storm.
struct ServerXaiOverlayLoader<'a> {
    loader: &'a XaiOverlayLoader,
    storage: &'a dyn cc_lb_storage_api::Storage,
    aead: &'a cc_lb_aead::AeadService,
}

impl PriceCatalogOverlayLoader for ServerXaiOverlayLoader<'_> {
    async fn fetch_and_fingerprint(&self) -> Result<Option<FetchedCatalog>, LoaderError> {
        let mut upstreams = Vec::new();
        let mut after = None;
        loop {
            let page = cc_lb_storage_api::UpstreamStore::list(self.storage, after, 100)
                .await
                .map_err(|error| LoaderError::Storage(error.to_string()))?;
            if page.is_empty() {
                break;
            }
            after = page.last().map(|record| record.id);
            let page_len = page.len();
            upstreams.extend(
                page.into_iter()
                    .filter(|record| record.deleted_at_unix_secs.is_none()),
            );
            if page_len < 100 {
                break;
            }
        }
        self.loader
            .fetch_and_fingerprint_from_upstreams(&upstreams, self.aead)
            .await
    }

    async fn persist_overlay(&self, fetched: &FetchedCatalog) -> Result<(), LoaderError> {
        self.loader.persist_overlay(fetched).await
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct OAuthUsageCursorUpdate {
    upstream_id: Uuid,
    observed_at_unix_secs: u64,
    status: i32,
}

impl OAuthUsageCursorUpdate {
    fn from_observation(upstream_id: Uuid, observation: OAuthUsagePollObservation) -> Option<Self> {
        match observation {
            OAuthUsagePollObservation::Skip => None,
            OAuthUsagePollObservation::Success {
                observed_at_unix_secs,
                ..
            } => Some(Self {
                upstream_id,
                observed_at_unix_secs,
                status: 200,
            }),
            OAuthUsagePollObservation::Throttled {
                observed_at_unix_secs,
            } => Some(Self {
                upstream_id,
                observed_at_unix_secs,
                status: 429,
            }),
            OAuthUsagePollObservation::StatusFailure {
                observed_at_unix_secs,
                status,
            } => Some(Self {
                upstream_id,
                observed_at_unix_secs,
                status: i32::from(status),
            }),
            OAuthUsagePollObservation::NetworkFailure {
                observed_at_unix_secs,
            } => Some(Self {
                upstream_id,
                observed_at_unix_secs,
                status: NETWORK_FAILURE_STATUS,
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct OAuthUsagePollTickStats {
    success: usize,
    throttled: usize,
    backed_off: usize,
    status_failure: usize,
    network_failure: usize,
    skipped: usize,
    handler_err: usize,
}

impl OAuthUsagePollTickStats {
    fn record(&mut self, label: OAuthUsagePollOutcomeLabel) {
        match label {
            OAuthUsagePollOutcomeLabel::Success => self.success += 1,
            OAuthUsagePollOutcomeLabel::Throttled => self.throttled += 1,
            OAuthUsagePollOutcomeLabel::BackedOff => self.backed_off += 1,
            OAuthUsagePollOutcomeLabel::StatusFailure => self.status_failure += 1,
            OAuthUsagePollOutcomeLabel::NetworkFailure => self.network_failure += 1,
            OAuthUsagePollOutcomeLabel::Skipped => self.skipped += 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OAuthUsagePollOutcomeLabel {
    Success,
    Throttled,
    BackedOff,
    StatusFailure,
    NetworkFailure,
    Skipped,
}

impl OAuthUsagePollOutcomeLabel {
    fn from_observation(observation: &OAuthUsagePollObservation) -> Self {
        match observation {
            OAuthUsagePollObservation::Success { .. } => Self::Success,
            OAuthUsagePollObservation::Throttled { .. } => Self::Throttled,
            OAuthUsagePollObservation::StatusFailure { .. } => Self::StatusFailure,
            OAuthUsagePollObservation::NetworkFailure { .. } => Self::NetworkFailure,
            OAuthUsagePollObservation::Skip => Self::Skipped,
        }
    }
}

fn rotate_oauth_usage_poll_ids(
    upstream_ids: &mut [Uuid],
    tick_unix_secs: u64,
    interval_secs: u64,
    rotation_state: &parking_lot::Mutex<(Option<u64>, usize)>,
    concurrency: usize,
) {
    if upstream_ids.len() <= 1 || concurrency == 0 {
        return;
    }
    let tick_step = usize::try_from(tick_unix_secs / interval_secs.max(1)).unwrap_or(0);
    let same_tick_seq = {
        let mut guard = rotation_state.lock();
        if guard.0 == Some(tick_unix_secs) {
            guard.1 = guard.1.wrapping_add(1);
            guard.1
        } else {
            *guard = (Some(tick_unix_secs), 0);
            0
        }
    };
    let offset = tick_step
        .wrapping_add(same_tick_seq)
        .wrapping_mul(concurrency)
        % upstream_ids.len();
    upstream_ids.rotate_left(offset);
}

async fn push_split_bridge_continuation_within<F>(
    deadline: tokio::time::Instant,
    propagate_errors: bool,
    push_fut: F,
) -> SchedulerResult<()>
where
    F: std::future::Future<Output = SchedulerResult<()>>,
{
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
        if propagate_errors {
            return Err(cc_lb_scheduler::error::SchedulerError::JobTimeout {
                job_kind: "apalis_housekeeping",
                timeout: Duration::ZERO,
            });
        }
        tracing::warn!(
            "split bridge prune continuation budget exhausted before enqueue; deferring remaining entries to next housekeeping tick"
        );
        return Ok(());
    }
    match tokio::time::timeout_at(deadline, push_fut).await {
        Ok(Ok(())) | Ok(Err(cc_lb_scheduler::error::SchedulerError::Conflict(_))) => Ok(()),
        Ok(Err(error)) => {
            if propagate_errors {
                return Err(error);
            }
            tracing::warn!(%error, "failed to schedule split bridge prune continuation task");
            Ok(())
        }
        Err(_elapsed) => {
            if propagate_errors {
                return Err(cc_lb_scheduler::error::SchedulerError::JobTimeout {
                    job_kind: "apalis_housekeeping",
                    timeout: remaining,
                });
            }
            tracing::warn!(
                timeout_ms = remaining.as_millis(),
                "split bridge prune continuation insert timed out within housekeeping headroom; deferring remaining entries to next housekeeping tick"
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{push_split_bridge_continuation_within, rotate_oauth_usage_poll_ids};
    use cc_lb_scheduler::error::SchedulerError;
    use parking_lot::Mutex;
    use std::collections::HashSet;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};
    use std::time::Duration;
    use uuid::Uuid;

    struct PollCountingPending(Arc<AtomicUsize>);

    impl Future for PollCountingPending {
        type Output = cc_lb_scheduler::error::Result<()>;

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Poll::Pending
        }
    }

    #[tokio::test(start_paused = true)]
    async fn push_split_bridge_continuation_within_bounds_stalled_inserts_for_inline_and_continuation_passes()
     {
        let start = tokio::time::Instant::now();
        let polls = Arc::new(AtomicUsize::new(0));
        push_split_bridge_continuation_within(
            start + Duration::from_secs(2),
            false,
            PollCountingPending(Arc::clone(&polls)),
        )
        .await
        .expect("inline pass must swallow continuation insert timeout");
        assert!(start.elapsed() <= Duration::from_secs(2));
        assert!(polls.load(Ordering::SeqCst) > 0);

        let now = tokio::time::Instant::now();
        let zero_polls = Arc::new(AtomicUsize::new(0));
        push_split_bridge_continuation_within(
            now,
            false,
            PollCountingPending(Arc::clone(&zero_polls)),
        )
        .await
        .expect("exhausted inline pass must return Ok(()) without polling insert");
        assert_eq!(zero_polls.load(Ordering::SeqCst), 0);

        let cont_start = tokio::time::Instant::now();
        let cont_err = push_split_bridge_continuation_within(
            cont_start + Duration::from_secs(2),
            true,
            std::future::pending(),
        )
        .await
        .expect_err("standalone continuation pass must return JobTimeout on stalled insert");
        assert!(cont_start.elapsed() <= Duration::from_secs(2));
        assert!(matches!(
            cont_err,
            SchedulerError::JobTimeout {
                job_kind: "apalis_housekeeping",
                ..
            }
        ));

        for propagate_errors in [false, true] {
            push_split_bridge_continuation_within(
                tokio::time::Instant::now() + Duration::from_secs(2),
                propagate_errors,
                async { Err(SchedulerError::Conflict("duplicate".to_owned())) },
            )
            .await
            .expect("Conflict must be treated as already scheduled");
        }
    }

    #[test]
    fn oauth_usage_poll_rotation_advances_tail_upstreams_to_first_wave() {
        let ids: Vec<Uuid> = (1_u128..=17).map(Uuid::from_u128).collect();
        let state = Mutex::new((None, 0));
        let mut first_wave_seen = HashSet::new();

        for tick in [0_u64, 60, 120] {
            let mut slice = ids.clone();
            rotate_oauth_usage_poll_ids(&mut slice, tick, 60, &state, 8);
            first_wave_seen.extend(slice.iter().take(8).copied());
        }
        assert_eq!(
            first_wave_seen.len(),
            ids.len(),
            "all 17 upstreams must reach the first wave within ceil(17/8)=3 ticks"
        );

        let mut a = ids.clone();
        let mut b = ids.clone();
        let same_tick_state = Mutex::new((None, 0));
        rotate_oauth_usage_poll_ids(&mut a, 1_800_000_000, 60, &same_tick_state, 8);
        rotate_oauth_usage_poll_ids(&mut b, 1_800_000_000, 60, &same_tick_state, 8);
        assert_ne!(a[0], b[0]);
    }
}
