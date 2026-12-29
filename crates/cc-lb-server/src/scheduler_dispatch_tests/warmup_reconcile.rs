//! End-to-end closed-loop warm-up schedule reconciliation tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cc_lb_aead::{
    AeadService, EncryptedOAuthTokens, GeminiOAuthProfile, MuseMintedKey, OAuthTokenBundle,
};
use cc_lb_clock::{Clock, TestClock, unix_secs};
use cc_lb_scheduler::jobs::warmup::{UpstreamWarmupJob, next_warmup_task};
use cc_lb_scheduler::jobs::watchdog::WarmupWatchdogJob;
use cc_lb_scheduler::worker::{AdaptiveJob, CronJob, Filter, SchedulerPushTask, TaskStatus};
use cc_lb_storage_api::upstream::{UpstreamCreate, UpstreamKind};
use cc_lb_storage_api::{
    OAuthTokensCreate, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
    SubscriptionQuotaSource, SubscriptionQuotaStatus, SubscriptionQuotaWindow, UpstreamStore,
    UpstreamWarmupAttemptStore, WarmupAttemptListFilters, WarmupAttemptOutcome,
    WarmupAttemptRecord, WarmupAttemptTrigger, WarmupDispatchKind, WarmupLane, WarmupSkipReason,
};
use http::StatusCode;
use uuid::Uuid;

use super::support::{FailingPusher, Fixture};

const FIVE_HOURS_SECS: u64 = 5 * 60 * 60;
const SEVEN_DAYS_SECS: u64 = 7 * 24 * 60 * 60;
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(6_000);

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs()
}

async fn create_oauth_upstream(
    fixture: &Fixture,
    kind: UpstreamKind,
    profile: GeminiOAuthProfile,
) -> Uuid {
    let unreachable = url::Url::parse("http://127.0.0.1:9/").expect("base URL parses");
    create_oauth_upstream_at(fixture, kind, profile, unreachable).await
}

async fn create_oauth_upstream_at(
    fixture: &Fixture,
    kind: UpstreamKind,
    profile: GeminiOAuthProfile,
    origin: url::Url,
) -> Uuid {
    let aead = AeadService::from_master_key([9; 32]);
    let id = Uuid::new_v4();
    let bundle = OAuthTokenBundle {
        access_token: "reconcile-access".to_owned(),
        refresh_token: "reconcile-refresh".to_owned(),
        expires_at_unix_secs: now_unix_secs() + 3_600,
        issued_at_unix_secs: None,
        refresh_token_expires_at_unix_secs: None,
        account_id: Some("reconcile-account".to_owned()),
        project_id: Some("reconcile-project".to_owned()),
        oauth_profile: profile,
        scopes: Vec::new(),
        never_refresh: false,
        muse: (kind == UpstreamKind::MuseOauth).then(|| MuseMintedKey {
            api_key: "LLM_1_test".to_owned(),
            minted_at_unix_secs: 1,
            api_origin: origin.as_str().trim_end_matches('/').to_owned(),
        }),
    };
    UpstreamStore::create(
        fixture.storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id,
            name: format!("reconcile-{id}"),
            kind,
            base_url: Some(origin),
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: EncryptedOAuthTokens::encrypt(&aead, &bundle, id.as_bytes())
                    .expect("encrypt credentials"),
                never_refresh: false,
            }),
            warmup_enabled: true,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("create oauth upstream");
    id
}

fn sample(
    upstream_id: Uuid,
    window: SubscriptionQuotaWindow,
    sample_kind: SubscriptionQuotaSampleKind,
    observed_at_unix_millis: u64,
    utilization: Option<f64>,
    resets_at_unix_secs: Option<u64>,
) -> SubscriptionQuotaSample {
    SubscriptionQuotaSample {
        upstream_id,
        window,
        source: SubscriptionQuotaSource::Api,
        sample_kind,
        observed_at_unix_millis,
        sample_id: Uuid::new_v4(),
        utilization,
        status: utilization.map(|u| {
            if u >= 1.0 {
                SubscriptionQuotaStatus::Rejected
            } else {
                SubscriptionQuotaStatus::Allowed
            }
        }),
        resets_at_unix_secs,
        surpassed_threshold: None,
        representative_claim: None,
        fallback_percentage: None,
        fallback_available: None,
        overage_in_use: None,
        overage_period_monthly_utilization: None,
        upgrade_paths: None,
        disabled_reason: None,
        extra_usage_enabled: None,
        extra_usage_monthly_limit: None,
        extra_usage_used_credits: None,
        credits: None,
        ingested_at_unix_millis: observed_at_unix_millis,
    }
}

async fn pending_warmup_rows(
    fixture: &Fixture,
    upstream_id: Uuid,
) -> Vec<(WarmupLane, String, u64)> {
    fixture
        .backend
        .backend
        .list_adaptive_tasks(&Filter {
            status: Some(TaskStatus::Pending),
            page: 1,
            page_size: Some(20),
        })
        .await
        .expect("list pending")
        .into_iter()
        .filter_map(|task| match task.args {
            AdaptiveJob::Warmup(job) if job.upstream_id == upstream_id => Some((
                job.lane,
                task.idempotency_key.unwrap_or_default(),
                task.run_at_unix_secs,
            )),
            _ => None,
        })
        .collect()
}

/// Answers every request with `status` and counts them.
async fn refusing_provider(status: StatusCode) -> (url::Url, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let served = requests.clone();
    let app = axum::Router::new().fallback(move || {
        served.fetch_add(1, Ordering::SeqCst);
        async move { (status, "{}") }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let origin = format!("http://{}/", listener.local_addr().expect("address"));
    tokio::spawn(async move { axum::serve(listener, app).await.expect("server") });
    (url::Url::parse(&origin).expect("origin parses"), requests)
}

#[tokio::test]
async fn refused_warmup_waits_five_hours_before_the_next_request() {
    use SubscriptionQuotaSampleKind::{Absent, Sample};

    for (kind, status, five_hour) in [
        (UpstreamKind::AnthropicOauth, StatusCode::FORBIDDEN, Sample),
        // A plan without a five-hour window does not wait for the weekly one.
        (
            UpstreamKind::AnthropicOauth,
            StatusCode::UNAUTHORIZED,
            Absent,
        ),
        (UpstreamKind::OpenaiOauth, StatusCode::BAD_REQUEST, Sample),
        (UpstreamKind::GeminiOauth, StatusCode::NOT_FOUND, Sample),
        (UpstreamKind::MuseOauth, StatusCode::FORBIDDEN, Sample),
    ] {
        let case = format!("{kind:?} {status}");
        let (origin, requests) = refusing_provider(status).await;
        let now = now_unix_secs();
        let clock = Arc::new(TestClock::new_at_secs(now));
        let fixture = Fixture::new().await;
        let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
        dispatch.clock = clock.clone();
        let id =
            create_oauth_upstream_at(&fixture, kind, GeminiOAuthProfile::GeminiCli, origin).await;
        let report_idle_windows = |at_unix_secs: u64| {
            for (index, window) in WarmupLane::Primary.target_windows(kind).iter().enumerate() {
                let sample_kind = if index == 0 { five_hour } else { Sample };
                dispatch.subscription_quota_cache.upsert_observation(
                    id,
                    &sample(
                        id,
                        *window,
                        sample_kind,
                        at_unix_secs * 1_000,
                        (sample_kind == Sample).then_some(0.0),
                        None,
                    ),
                );
            }
        };
        report_idle_windows(now);

        dispatch
            .dispatch_warmup(UpstreamWarmupJob::new_for_lane(
                id,
                now,
                WarmupLane::Primary,
            ))
            .await
            .expect("dispatch");

        let attempts = fixture
            .storage
            .list_warmup_attempts_for_upstream(id, WarmupAttemptListFilters::default())
            .await
            .expect("attempts");
        assert_eq!(attempts.len(), 1, "{case}: {attempts:?}");
        assert_eq!(
            attempts[0].http_status,
            Some(i32::from(status.as_u16())),
            "{case}"
        );

        // The next tick still sees idle windows and must not send again.
        let tick = now + WATCHDOG_INTERVAL.as_secs();
        clock.advance(WATCHDOG_INTERVAL);
        report_idle_windows(tick);
        dispatch
            .dispatch_singleton(CronJob::WarmupWatchdog(WarmupWatchdogJob::new(tick)))
            .await
            .expect("watchdog");

        assert_eq!(requests.load(Ordering::SeqCst), 1, "{case}");
        let pending = pending_warmup_rows(&fixture, id).await;
        assert_eq!(pending.len(), 1, "{case}: {pending:?}");
        assert!(
            (now + FIVE_HOURS_SECS..now + FIVE_HOURS_SECS + 60).contains(&pending[0].2),
            "{case}: {pending:?}"
        );
    }
}

#[tokio::test]
async fn refused_warmup_keeps_a_job_scheduled_while_it_ran() {
    let (origin, requests) = refusing_provider(StatusCode::FORBIDDEN).await;
    let now = now_unix_secs();
    let fixture = Fixture::new().await;
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = Arc::new(TestClock::new_at_secs(now));
    let id = create_oauth_upstream_at(
        &fixture,
        UpstreamKind::AnthropicOauth,
        GeminiOAuthProfile::GeminiCli,
        origin,
    )
    .await;
    // A reconnect seeds an immediate job for the new credential.
    let job = UpstreamWarmupJob::new_for_lane(id, now, WarmupLane::Primary);
    let key = format!("adaptive:warmup:{id}:bootstrap:{now}");
    fixture
        .backend
        .backend
        .push_adaptive_task(SchedulerPushTask {
            args: AdaptiveJob::Warmup(job),
            idempotency_key: Some(key.clone()),
            run_at_unix_secs: Some(now),
            max_attempts: None,
        })
        .await
        .expect("push bootstrap");

    // The request of the old credential is refused only now.
    dispatch.dispatch_warmup(job).await.expect("dispatch");

    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        pending_warmup_rows(&fixture, id).await,
        [(WarmupLane::Primary, key, now)]
    );
}

#[tokio::test]
async fn muse_schedule_follows_the_cached_five_hour_and_weekly_windows() {
    use cc_lb_scheduler::retry::JobOutcome;

    let now = now_unix_secs();
    let weekly_reset = now + 86_400;
    // Five-hour reading, weekly use, and the run time the lane should end up with.
    let cases = [
        ("idle", (Some(0.0), None), 0.4, now),
        (
            "running",
            (Some(0.0), Some(now + FIVE_HOURS_SECS)),
            0.4,
            now + FIVE_HOURS_SECS,
        ),
        ("weekly limit", (Some(0.0), None), 1.0, weekly_reset),
    ];
    for (case, (utilization, reset), weekly_use, expected_run) in cases {
        let fixture = Fixture::new().await;
        let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
        dispatch.clock = Arc::new(TestClock::new_at_secs(now));
        let id = create_oauth_upstream(
            &fixture,
            UpstreamKind::MuseOauth,
            GeminiOAuthProfile::GeminiCli,
        )
        .await;
        for (window, utilization, reset) in [
            (SubscriptionQuotaWindow::MuseFiveHour, utilization, reset),
            (
                SubscriptionQuotaWindow::MuseWeekly,
                Some(weekly_use),
                Some(weekly_reset),
            ),
        ] {
            dispatch.subscription_quota_cache.upsert_observation(
                id,
                &sample(
                    id,
                    window,
                    SubscriptionQuotaSampleKind::Sample,
                    now * 1_000,
                    utilization,
                    reset,
                ),
            );
        }

        dispatch
            .reconcile_warmup_schedules_batch(&[id], false)
            .await
            .expect("reconcile");
        let pending = pending_warmup_rows(&fixture, id).await;
        assert_eq!(pending.len(), 1, "{case}: {pending:?}");
        assert!(
            (expected_run..expected_run + 60).contains(&pending[0].2),
            "{case}: {pending:?}"
        );

        if case == "idle" {
            continue;
        }
        // A job that is already due must not send while the window runs or the
        // weekly limit is used up.
        let outcome = dispatch
            .dispatch_warmup(UpstreamWarmupJob::new_for_lane(
                id,
                now,
                WarmupLane::Primary,
            ))
            .await
            .expect("dispatch");
        assert!(
            matches!(outcome, JobOutcome::Done | JobOutcome::Skip),
            "{case}: {outcome:?}"
        );
        let attempts = fixture
            .storage
            .list_warmup_attempts_for_upstream(id, WarmupAttemptListFilters::default())
            .await
            .expect("attempts");
        assert_eq!(attempts.len(), 1, "{case}");
        assert_eq!(
            attempts[0].dispatch_kind,
            Some(WarmupDispatchKind::NotDispatched),
            "{case}"
        );
    }
}

#[tokio::test]
async fn openai_out_of_band_reset_replaces_stale_future_task_with_immediate_reconcile() {
    let fixture = Fixture::new().await;
    let now = now_unix_secs();
    let clock = Arc::new(TestClock::new_at_secs(now));
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = clock.clone();

    let upstream_id = create_oauth_upstream(
        &fixture,
        UpstreamKind::OpenaiOauth,
        GeminiOAuthProfile::GeminiCli,
    )
    .await;
    // Prior attempt was SevenDayQuotaExhausted with a task parked 2 days out.
    let parked_reset = now + 2 * 86_400;
    fixture
        .backend
        .backend
        .push_adaptive_task(next_warmup_task(
            upstream_id,
            parked_reset,
            WarmupLane::Primary,
        ))
        .await
        .expect("push parked task");
    fixture
        .storage
        .insert_warmup_attempt(&WarmupAttemptRecord {
            id: Uuid::new_v4(),
            upstream_id,
            lane: WarmupLane::Primary,
            attempted_at_unix_secs: i64::try_from(now - 30).unwrap(),
            completed_at_unix_secs: Some(i64::try_from(now - 30).unwrap()),
            scheduled_for_unix_secs: i64::try_from(now - 30).unwrap(),
            trigger: WarmupAttemptTrigger::Scheduled,
            outcome: WarmupAttemptOutcome::Skipped(WarmupSkipReason::SevenDayQuotaExhausted),
            dispatch_kind: Some(WarmupDispatchKind::NotDispatched),
            http_status: None,
            cycle_key: Some(i64::try_from(parked_reset).unwrap()),
            expected_cycle_key: Some(i64::try_from(now - 30).unwrap()),
            idle_secs_since_prev_window: None,
            replica_id: None,
            lease_holder: None,
            upstream_spec_revision: 1,
            dialect_plugin_snapshot: None,
            error_detail: None,
        })
        .await
        .expect("insert exhausted skip");

    // Out-of-band reset arrives: 5h absent, 7d fresh 0% rolling window (reset = obs + 7d).
    let now_ms = unix_secs(clock.now()) * 1_000;
    dispatch.subscription_quota_cache.upsert_observation(
        upstream_id,
        &sample(
            upstream_id,
            SubscriptionQuotaWindow::FiveHour,
            SubscriptionQuotaSampleKind::Absent,
            now_ms,
            None,
            None,
        ),
    );
    dispatch.subscription_quota_cache.upsert_observation(
        upstream_id,
        &sample(
            upstream_id,
            SubscriptionQuotaWindow::SevenDay,
            SubscriptionQuotaSampleKind::Sample,
            now_ms,
            Some(0.0),
            Some(now + SEVEN_DAYS_SECS),
        ),
    );

    let stats = dispatch
        .reconcile_warmup_schedules_batch(&[upstream_id], false)
        .await
        .expect("reconcile batch");
    assert_eq!(stats.expedited, 1);

    let pending = pending_warmup_rows(&fixture, upstream_id).await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].0, WarmupLane::Primary);
    assert!(pending[0].1.contains(":reconcile:"), "key={}", pending[0].1);
    assert_eq!(pending[0].2, now);
}

#[tokio::test]
async fn gemini_lanes_reconcile_independently_for_rolling_and_resetless_idle_windows() {
    let fixture = Fixture::new().await;
    let now = now_unix_secs();
    let clock = Arc::new(TestClock::new_at_secs(now));
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = clock.clone();

    let upstream_id = create_oauth_upstream(
        &fixture,
        UpstreamKind::GeminiOauth,
        GeminiOAuthProfile::Antigravity,
    )
    .await;
    let parked_reset = now + 2 * 86_400;
    for lane in WarmupLane::ALL {
        fixture
            .backend
            .backend
            .push_adaptive_task(next_warmup_task(upstream_id, parked_reset, lane))
            .await
            .expect("push parked lane task");
    }

    let now_ms = now * 1_000;
    // Primary: rolling 5h idle window.
    dispatch.subscription_quota_cache.upsert_observation(
        upstream_id,
        &sample(
            upstream_id,
            SubscriptionQuotaWindow::GeminiFiveHour,
            SubscriptionQuotaSampleKind::Sample,
            now_ms,
            Some(0.0),
            Some(now + FIVE_HOURS_SECS),
        ),
    );
    // ThirdParty: reset-less 0% 5h idle window.
    dispatch.subscription_quota_cache.upsert_observation(
        upstream_id,
        &sample(
            upstream_id,
            SubscriptionQuotaWindow::ThirdPartyFiveHour,
            SubscriptionQuotaSampleKind::Sample,
            now_ms,
            Some(0.0),
            None,
        ),
    );

    let stats = dispatch
        .reconcile_warmup_schedules_batch(&[upstream_id], false)
        .await
        .expect("reconcile gemini lanes");
    assert_eq!(stats.expedited, 2);

    let pending = pending_warmup_rows(&fixture, upstream_id).await;
    assert_eq!(pending.len(), 2, "{pending:?}");
    for lane in WarmupLane::ALL {
        assert!(
            pending.iter().any(|(l, key, run_at)| *l == lane
                && key.contains(":reconcile:")
                && *run_at == now),
            "expected immediate reconcile task for {lane:?}: {pending:?}"
        );
    }
}

#[tokio::test]
async fn poll_between_reset_and_due_warmup_keeps_the_cycle_on_record() {
    use cc_lb_storage_api::WarmupSuccessReason;

    let reset = now_unix_secs();
    let next_reset = reset + SEVEN_DAYS_SECS;
    // The provider's new window, and how the due job must record the cycle.
    let cases = [
        (
            0.0,
            WarmupAttemptOutcome::Success(WarmupSuccessReason::WindowAlreadyActive),
        ),
        (
            1.0,
            WarmupAttemptOutcome::Skipped(WarmupSkipReason::SevenDayQuotaExhausted),
        ),
    ];
    for (utilization, expected) in cases {
        let fixture = Fixture::new().await;
        let view = cc_lb_control::DynamicViewBuilder::from_view(&fixture.dynamic_view().load())
            .subscription_quota_routing_max_staleness_secs(1_800)
            .build();
        fixture.dynamic_view().store(view);
        let clock = Arc::new(TestClock::new_at_secs(reset + 5));
        let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
        dispatch.clock = clock.clone();
        let id = create_oauth_upstream(
            &fixture,
            UpstreamKind::AnthropicOauth,
            GeminiOAuthProfile::GeminiCli,
        )
        .await;
        let due = next_warmup_task(id, reset, WarmupLane::Primary);
        let due_at = due.run_at_unix_secs.expect("run time");
        fixture
            .backend
            .backend
            .push_adaptive_task(due)
            .await
            .expect("push due task");
        dispatch.subscription_quota_cache.upsert_observation(
            id,
            &sample(
                id,
                SubscriptionQuotaWindow::SevenDay,
                SubscriptionQuotaSampleKind::Sample,
                (reset + 5) * 1_000,
                Some(utilization),
                Some(next_reset),
            ),
        );

        dispatch
            .reconcile_warmup_schedules_batch(&[id], false)
            .await
            .expect("reconcile");
        let pending = pending_warmup_rows(&fixture, id).await;
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].2, due_at, "the due job moved: {pending:?}");

        clock.advance_secs(due_at - (reset + 5));
        dispatch
            .dispatch_warmup(UpstreamWarmupJob::new_for_lane(
                id,
                reset,
                WarmupLane::Primary,
            ))
            .await
            .expect("dispatch");
        let attempts = fixture
            .storage
            .list_warmup_attempts_for_upstream(id, WarmupAttemptListFilters::default())
            .await
            .expect("attempts");
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].outcome, expected);
        assert_eq!(
            attempts[0].dispatch_kind,
            Some(WarmupDispatchKind::NotDispatched)
        );
        let next = next_warmup_task(id, next_reset, WarmupLane::Primary);
        assert!(
            pending_warmup_rows(&fixture, id)
                .await
                .iter()
                .any(|row| Some(row.2) == next.run_at_unix_secs),
            "the next cycle must be scheduled"
        );
    }
}

#[tokio::test]
async fn active_window_shift_reschedules_stale_future_task_and_steady_state_is_noop() {
    let fixture = Fixture::new().await;
    let now = now_unix_secs();
    let clock = Arc::new(TestClock::new_at_secs(now));
    let mut dispatch = fixture.dispatch(Arc::new(FailingPusher));
    dispatch.clock = clock.clone();

    let upstream_id = create_oauth_upstream(
        &fixture,
        UpstreamKind::OpenaiOauth,
        GeminiOAuthProfile::GeminiCli,
    )
    .await;
    // Stale job parked 2 days out; real traffic started a 5h window.
    let stale_reset = now + 2 * 86_400;
    let active_5h_reset = now + FIVE_HOURS_SECS - 300;
    fixture
        .backend
        .backend
        .push_adaptive_task(next_warmup_task(
            upstream_id,
            stale_reset,
            WarmupLane::Primary,
        ))
        .await
        .expect("push stale task");

    let now_ms = now * 1_000;
    dispatch.subscription_quota_cache.upsert_observation(
        upstream_id,
        &sample(
            upstream_id,
            SubscriptionQuotaWindow::FiveHour,
            SubscriptionQuotaSampleKind::Sample,
            now_ms,
            Some(0.05),
            Some(active_5h_reset),
        ),
    );
    dispatch.subscription_quota_cache.upsert_observation(
        upstream_id,
        &sample(
            upstream_id,
            SubscriptionQuotaWindow::SevenDay,
            SubscriptionQuotaSampleKind::Sample,
            now_ms,
            Some(0.01),
            Some(now + SEVEN_DAYS_SECS - 300),
        ),
    );

    let first = dispatch
        .reconcile_warmup_schedules_batch(&[upstream_id], false)
        .await
        .expect("first reconcile");
    assert_eq!(first.rescheduled, 1);

    let expected_task = next_warmup_task(upstream_id, active_5h_reset, WarmupLane::Primary);
    let pending = pending_warmup_rows(&fixture, upstream_id).await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].1, expected_task.idempotency_key.unwrap());
    assert_eq!(pending[0].2, expected_task.run_at_unix_secs.unwrap());

    // Steady-state second pass is a pure no-op.
    let second = dispatch
        .reconcile_warmup_schedules_batch(&[upstream_id], false)
        .await
        .expect("second reconcile");
    assert_eq!(second.expedited, 0);
    assert_eq!(second.rescheduled, 0);
    assert_eq!(second.skipped_busy, 0);
    assert_eq!(second.suppressed, 0);

    // Explicitly push a duplicate stale task to verify cleanup via lane prefix.
    let extra = UpstreamWarmupJob::new_for_lane(upstream_id, stale_reset + 10, WarmupLane::Primary);
    fixture
        .backend
        .backend
        .push_adaptive_task(SchedulerPushTask {
            args: AdaptiveJob::Warmup(extra),
            idempotency_key: Some(extra.idempotency_key(stale_reset + 10)),
            run_at_unix_secs: Some(stale_reset + 40),
            max_attempts: None,
        })
        .await
        .expect("push duplicate stale");
    let third = dispatch
        .reconcile_warmup_schedules_batch(&[upstream_id], false)
        .await
        .expect("third reconcile");
    assert_eq!(third.rescheduled, 1);
    assert_eq!(pending_warmup_rows(&fixture, upstream_id).await.len(), 1);
}
