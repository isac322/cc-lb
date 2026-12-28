use std::collections::{HashMap, HashSet};

use cc_lb_oauth_protocol::refresh_requires_reconnect;
use cc_lb_scheduler::error::Result as SchedulerResult;
use cc_lb_scheduler::jobs::warmup::UpstreamWarmupJob;
use cc_lb_scheduler::worker::{
    ActiveAdaptiveTaskSummary, AdaptiveJob, PendingReconcileMode, ReconcileTaskOutcome,
    SchedulerPushTask, TaskStatus,
};
use cc_lb_storage_api::{
    UpstreamStore, WarmupAttemptListFilters, WarmupAttemptOutcome, WarmupAttemptRecord,
    WarmupAttemptTrigger, WarmupDispatchKind, WarmupLane, WarmupPermanentFailureReason,
};
use uuid::Uuid;

use crate::scheduler_dispatch::SchedulerDispatch;
use crate::scheduler_dispatch::http::decrypt_bundle;
use crate::scheduler_dispatch::storage::storage_scheduler_error;

use super::clock_secs_and_millis;
use super::quota::{
    WarmupQuotaPreflightDecision, quota_reconcile_decision_from_snapshots, warmup_preflight_reject,
};
use super::scheduling::next_warmup_task;

const WARMUP_KEY_PREFIX: &str = "adaptive:warmup";
const RECONCILE_DRIFT_TOLERANCE_SECS: u64 = 60;
const RECONCILE_IMMINENT_GRACE_SECS: u64 = 120;
const RECONCILE_POST_WARMUP_SETTLE_SECS: i64 = 120;
const RECONCILE_BUCKET_SECS: u64 = 120;
const RECONCILE_CONSECUTIVE_UNSTARTED_WINDOW_SECS: i64 = 5 * 60 * 60;
const RECONCILE_RECENT_ATTEMPTS_LIMIT: u32 = 3;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::scheduler_dispatch) struct WarmupReconcileStats {
    pub(in crate::scheduler_dispatch) expedited: usize,
    pub(in crate::scheduler_dispatch) rescheduled: usize,
    pub(in crate::scheduler_dispatch) suppressed: usize,
    pub(in crate::scheduler_dispatch) skipped_busy: usize,
}

impl SchedulerDispatch {
    /// Reconciles warm-up schedules for `upstream_ids` against the latest
    /// observed quota state using one indexed scan of active warm-up jobs.
    ///
    /// In steady state (when every lane already has one matching `Pending` job)
    /// this performs zero database writes and zero `warmup_attempts` reads.
    pub(in crate::scheduler_dispatch) async fn reconcile_warmup_schedules_batch(
        &self,
        upstream_ids: &[Uuid],
        hydrate_if_unknown: bool,
    ) -> SchedulerResult<WarmupReconcileStats> {
        let mut stats = WarmupReconcileStats::default();
        if upstream_ids.is_empty() {
            return Ok(stats);
        }
        let Some((now_unix_secs, now_unix_millis)) = clock_secs_and_millis(&*self.clock) else {
            return Ok(stats);
        };
        let Ok(now_u64) = u64::try_from(now_unix_secs) else {
            return Ok(stats);
        };
        let max_staleness_secs = self
            .dynamic_view
            .load()
            .subscription_quota_routing_max_staleness_secs;

        let active_rows = self
            .backend
            .list_active_adaptive_task_summaries_by_prefix(WARMUP_KEY_PREFIX)
            .await?;
        let mut active_by_lane: HashMap<(Uuid, WarmupLane), Vec<ActiveAdaptiveTaskSummary>> =
            HashMap::new();
        for row in active_rows {
            if let Some((lane, upstream_id)) =
                UpstreamWarmupJob::parse_lane_and_upstream_from_key(&row.idempotency_key)
            {
                active_by_lane
                    .entry((upstream_id, lane))
                    .or_default()
                    .push(row);
            }
        }

        let mut seen = HashSet::with_capacity(upstream_ids.len());
        for &upstream_id in upstream_ids {
            if !seen.insert(upstream_id) {
                continue;
            }
            let Some(upstream) = UpstreamStore::get_by_id(self.storage.as_ref(), upstream_id)
                .await
                .map_err(storage_scheduler_error)?
            else {
                continue;
            };
            if warmup_preflight_reject(&upstream).is_some()
                || refresh_requires_reconnect(upstream.last_apply_error.as_deref())
            {
                continue;
            }
            let lanes = WarmupLane::lanes_for_kind(upstream.kind);
            if lanes.is_empty() {
                continue;
            }
            let bundle = if lanes.iter().any(|lane| *lane != WarmupLane::Primary) {
                decrypt_bundle(&upstream, self.aead.as_ref()).ok()
            } else {
                None
            };
            let mut snapshots = self.subscription_quota_cache.snapshot_for_upstream_kind(
                upstream.id,
                cc_lb_control::subscription_quotas::domain_upstream_kind(upstream.kind),
                now_unix_millis,
                max_staleness_secs,
            );
            let mut hydrated = false;

            for &lane in lanes {
                if lane != WarmupLane::Primary
                    && !bundle
                        .as_ref()
                        .is_some_and(|bundle| lane.credential_supports(upstream.kind, bundle))
                {
                    continue;
                }
                let mut decision = quota_reconcile_decision_from_snapshots(
                    upstream.kind,
                    lane,
                    &snapshots,
                    now_unix_secs,
                );
                if hydrate_if_unknown
                    && decision == WarmupQuotaPreflightDecision::Unknown
                    && !hydrated
                {
                    hydrated = true;
                    if let Err(error) = self
                        .subscription_quota_cache
                        .hydrate_from_store_unless_raced(&self.stores, &[upstream.id])
                        .await
                    {
                        tracing::warn!(
                            target: "warmup",
                            upstream_id = %upstream.id,
                            %error,
                            "warmup reconcile quota hydration failed; keeping existing schedule",
                        );
                    } else {
                        snapshots = self.subscription_quota_cache.snapshot_for_upstream_kind(
                            upstream.id,
                            cc_lb_control::subscription_quotas::domain_upstream_kind(upstream.kind),
                            now_unix_millis,
                            max_staleness_secs,
                        );
                        decision = quota_reconcile_decision_from_snapshots(
                            upstream.kind,
                            lane,
                            &snapshots,
                            now_unix_secs,
                        );
                    }
                }

                let lane_tasks = active_by_lane
                    .get(&(upstream.id, lane))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let lane_prefix = UpstreamWarmupJob::lane_key_prefix(upstream.id, lane);

                match decision {
                    WarmupQuotaPreflightDecision::SendWarmup => {
                        if has_busy_or_imminent_task(lane_tasks, now_u64) {
                            stats.skipped_busy += 1;
                            continue;
                        }
                        let recent_attempts = match self
                            .storage
                            .list_warmup_attempts_for_upstream(
                                upstream.id,
                                WarmupAttemptListFilters {
                                    limit: Some(RECONCILE_RECENT_ATTEMPTS_LIMIT),
                                    before: None,
                                    since_unix_secs: None,
                                    status: None,
                                    lane: Some(lane),
                                },
                            )
                            .await
                        {
                            Ok(attempts) => attempts,
                            Err(error) => {
                                tracing::warn!(
                                    target: "warmup",
                                    upstream_id = %upstream.id,
                                    lane = lane.as_str(),
                                    %error,
                                    "warmup reconcile recent attempt lookup failed; deferring expedite",
                                );
                                stats.suppressed += 1;
                                continue;
                            }
                        };
                        let has_active_pending = lane_tasks
                            .iter()
                            .any(|task| task.status == TaskStatus::Pending);
                        if let Some(reason) = should_suppress_send_warmup_reconcile(
                            &recent_attempts,
                            upstream.revision,
                            now_unix_secs,
                            has_active_pending,
                        ) {
                            if reason == "consecutive_unstarted_cap" {
                                tracing::warn!(
                                    target: "warmup",
                                    upstream_id = %upstream.id,
                                    lane = lane.as_str(),
                                    action = "reconcile_suppressed",
                                    reason,
                                    "warmup remained unstarted after consecutive dispatched attempts; halting expedite",
                                );
                            }
                            stats.suppressed += 1;
                            continue;
                        }
                        let bucket = now_u64 / RECONCILE_BUCKET_SECS;
                        let job = UpstreamWarmupJob::new_for_lane(upstream.id, now_u64, lane);
                        let task = SchedulerPushTask {
                            args: AdaptiveJob::Warmup(job),
                            idempotency_key: Some(job.reconcile_idempotency_key(bucket)),
                            run_at_unix_secs: Some(now_u64),
                            max_attempts: None,
                        };
                        match self
                            .backend
                            .reconcile_pending_adaptive_task_for_prefix(
                                &lane_prefix,
                                task,
                                now_u64,
                                PendingReconcileMode::OnlyIfIdle,
                            )
                            .await?
                        {
                            ReconcileTaskOutcome::Reconciled {
                                active_key,
                                cancelled_pending,
                            } => {
                                stats.expedited += 1;
                                tracing::info!(
                                    target: "warmup",
                                    upstream_id = %upstream.id,
                                    lane = lane.as_str(),
                                    active_key = %active_key,
                                    cancelled_pending,
                                    action = "reconcile_expedited",
                                );
                            }
                            ReconcileTaskOutcome::SkippedBusy => {
                                stats.skipped_busy += 1;
                            }
                            ReconcileTaskOutcome::AlreadyScheduled => {}
                        }
                    }
                    WarmupQuotaPreflightDecision::ActiveWindow { cycle_key }
                    | WarmupQuotaPreflightDecision::SevenDayQuotaExhausted { cycle_key } => {
                        let Ok(cycle_key_u64) = u64::try_from(cycle_key) else {
                            continue;
                        };
                        // A poll can report the new window before the job for the
                        // reset that opened it has run. That job records the cycle
                        // and schedules the next one, so moving it loses the cycle.
                        if has_busy_or_imminent_task(lane_tasks, now_u64) {
                            stats.skipped_busy += 1;
                            continue;
                        }
                        let desired = next_warmup_task(upstream.id, cycle_key_u64, lane);
                        let desired_run_at = desired.run_at_unix_secs.unwrap_or(cycle_key_u64);
                        if lane_tasks.len() == 1
                            && lane_tasks[0].status == TaskStatus::Pending
                            && lane_tasks[0].attempts == 0
                            && lane_tasks[0].run_at_unix_secs.abs_diff(desired_run_at)
                                <= RECONCILE_DRIFT_TOLERANCE_SECS
                        {
                            continue;
                        }
                        match self
                            .backend
                            .reconcile_pending_adaptive_task_for_prefix(
                                &lane_prefix,
                                desired,
                                now_u64,
                                PendingReconcileMode::OnlyIfIdle,
                            )
                            .await?
                        {
                            ReconcileTaskOutcome::Reconciled {
                                active_key,
                                cancelled_pending,
                            } => {
                                stats.rescheduled += 1;
                                tracing::info!(
                                    target: "warmup",
                                    upstream_id = %upstream.id,
                                    lane = lane.as_str(),
                                    active_key = %active_key,
                                    desired_run_at,
                                    cancelled_pending,
                                    action = "reconcile_rescheduled",
                                );
                            }
                            ReconcileTaskOutcome::SkippedBusy => {
                                stats.skipped_busy += 1;
                            }
                            ReconcileTaskOutcome::AlreadyScheduled => {}
                        }
                    }
                    WarmupQuotaPreflightDecision::TargetsAbsent
                    | WarmupQuotaPreflightDecision::Unknown => {}
                }
            }
        }
        Ok(stats)
    }
}

fn task_is_busy_or_retrying(task: &ActiveAdaptiveTaskSummary) -> bool {
    matches!(task.status, TaskStatus::Queued | TaskStatus::Running)
        || (task.status == TaskStatus::Failed && task.attempts < task.max_attempts)
        || (task.status == TaskStatus::Pending && task.attempts > 0)
}

fn has_busy_or_imminent_task(tasks: &[ActiveAdaptiveTaskSummary], now_unix_secs: u64) -> bool {
    let imminent_cutoff = now_unix_secs.saturating_add(RECONCILE_IMMINENT_GRACE_SECS);
    tasks.iter().any(|task| {
        task_is_busy_or_retrying(task)
            || (task.status == TaskStatus::Pending && task.run_at_unix_secs <= imminent_cutoff)
    })
}

pub(super) fn should_suppress_send_warmup_reconcile(
    attempts: &[WarmupAttemptRecord],
    upstream_revision: u64,
    now_unix_secs: i64,
    has_active_pending: bool,
) -> Option<&'static str> {
    if let Some(latest) = attempts.first() {
        let is_dispatched = matches!(
            latest.dispatch_kind,
            Some(WarmupDispatchKind::Http | WarmupDispatchKind::DialectPlugin)
        );
        if (matches!(latest.outcome, WarmupAttemptOutcome::Success(_)) || is_dispatched)
            && now_unix_secs.saturating_sub(latest.attempted_at_unix_secs)
                < RECONCILE_POST_WARMUP_SETTLE_SECS
        {
            return Some("post_warmup_settle");
        }
        if matches!(
            latest.outcome,
            WarmupAttemptOutcome::PermanentFailure(WarmupPermanentFailureReason::WindowNotStarted)
        ) && has_active_pending
        {
            return Some("window_not_started_parked");
        }
        if matches!(latest.outcome, WarmupAttemptOutcome::PermanentFailure(_))
            && latest.upstream_spec_revision == i64::try_from(upstream_revision).unwrap_or(i64::MAX)
        {
            return Some("permanent_failure_same_revision");
        }
    }
    if attempts.len() >= 2
        && attempts.iter().take(2).all(|attempt| {
            attempt.trigger == WarmupAttemptTrigger::Scheduled
                && matches!(
                    attempt.dispatch_kind,
                    Some(WarmupDispatchKind::Http | WarmupDispatchKind::DialectPlugin)
                )
                && matches!(attempt.outcome, WarmupAttemptOutcome::Success(_))
                && now_unix_secs.saturating_sub(attempt.attempted_at_unix_secs)
                    < RECONCILE_CONSECUTIVE_UNSTARTED_WINDOW_SECS
        })
    {
        return Some("consecutive_unstarted_cap");
    }
    None
}
