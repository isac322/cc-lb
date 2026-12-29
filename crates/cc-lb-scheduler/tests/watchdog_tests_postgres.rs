#![cfg(feature = "postgres")]

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::time::Duration;

use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
use cc_lb_scheduler::jobs::watchdog::{OAuthRefreshWatchdogTarget, run_oauth_refresh_watchdog};
use cc_lb_scheduler::worker::{
    ADAPTIVE_QUEUE, AdaptiveJob, PostgresSchedulerBackend, SchedulerBackend, SchedulerPushTask,
};
use futures_util::FutureExt as _;
use sqlx::postgres::PgPoolOptions;
use tokio::time::timeout;
use url::Url;
use uuid::Uuid;

const TICK_UNIX_SECS: u64 = 1_800_000_000;

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn postgres_oauth_refresh_watchdog_recovers_exhausted_failed_and_killed_same_generation_rows()
-> TestResult<()> {
    with_isolated_postgres(|pool, backend| {
        Box::pin(async move {
            for terminal_status in ["Failed", "Killed"] {
                let upstream_id = Uuid::new_v4();
                let target_expires = TICK_UNIX_SECS + 3_600;
                let generation = 3;
                let canonical_job =
                    OAuthRefreshJob::for_credential(upstream_id, generation, target_expires);
                let canonical_key =
                    canonical_job.generation_idempotency_key(generation, target_expires);
                let run_at = target_expires - 300;

                backend
                    .push_adaptive_task(SchedulerPushTask {
                        args: AdaptiveJob::OAuthRefresh(canonical_job.clone()),
                        idempotency_key: Some(canonical_key.clone()),
                        run_at_unix_secs: Some(run_at),
                        max_attempts: Some(5),
                    })
                    .await?;

                // Retryable Failed (attempts < max_attempts) must stay covered and not duplicate.
                sqlx::query(
                    "UPDATE apalis.jobs SET status = 'Failed', attempts = 2, max_attempts = 5 WHERE job_type = $1 AND idempotency_key = $2",
                )
                .bind(ADAPTIVE_QUEUE)
                .bind(&canonical_key)
                .execute(&pool)
                .await?;
                let target = OAuthRefreshWatchdogTarget {
                    upstream_id,
                    expected_generation: generation,
                    expected_expires_at_unix_secs: target_expires,
                    refresh_due_at_unix_secs: target_expires - 300,
                    is_anthropic_oauth: false,
                };
                let retryable =
                    run_oauth_refresh_watchdog(&backend, &[target], TICK_UNIX_SECS).await?;
                assert_eq!(retryable.seeded, 0);

                // Exhausted Failed or Killed at canonical key triggers distinct recovery row.
                let attempts = if terminal_status == "Failed" { 5 } else { 1 };
                sqlx::query(
                    "UPDATE apalis.jobs SET status = $1, attempts = $2, max_attempts = 5 WHERE job_type = $3 AND idempotency_key = $4",
                )
                .bind(terminal_status)
                .bind(attempts)
                .bind(ADAPTIVE_QUEUE)
                .bind(&canonical_key)
                .execute(&pool)
                .await?;

                let first = run_oauth_refresh_watchdog(&backend, &[target], TICK_UNIX_SECS).await?;
                assert_eq!(first.seeded, 1, "{terminal_status}: recovery must seed");
                assert_eq!(first.seeded_targets, vec![target]);

                let recovery_key_1 = canonical_job.watchdog_recovery_idempotency_key(
                    generation,
                    target_expires,
                    TICK_UNIX_SECS,
                );
                let row: (Vec<u8>, i64) = sqlx::query_as(
                    "SELECT job, EXTRACT(EPOCH FROM run_at)::BIGINT FROM apalis.jobs WHERE job_type = $1 AND idempotency_key = $2",
                )
                .bind(ADAPTIVE_QUEUE)
                .bind(&recovery_key_1)
                .fetch_one(&pool)
                .await?;
                let payload: serde_json::Value = serde_json::from_slice(&row.0)?;
                assert_eq!(
                    payload,
                    serde_json::to_value(AdaptiveJob::OAuthRefresh(canonical_job.clone()))?,
                );
                assert_eq!(u64::try_from(row.1)?, run_at);

                // Single-snapshot family helpers observe the active recovery row even while
                // the canonical row is terminal, including Running -> retryable Pending transitions.
                assert_eq!(
                    backend.adaptive_task_key_family_state(&canonical_key).await?,
                    cc_lb_scheduler::worker::AdaptiveTaskKeyState::Active
                );
                assert_eq!(
                    backend
                        .find_active_adaptive_key_in_family(&canonical_key)
                        .await?
                        .as_deref(),
                    Some(recovery_key_1.as_str())
                );

                // Subsequent tick sees the active recovery row and seeds nothing.
                let second =
                    run_oauth_refresh_watchdog(&backend, &[target], TICK_UNIX_SECS + 60).await?;
                assert_eq!(second.seeded, 0);

                // A recovery row that waits for its retry is reported as such, and still covers
                // the credential: the watchdog must not seed a second job beside it.
                sqlx::query(
                    "UPDATE apalis.jobs SET status = 'Pending', attempts = 1, max_attempts = 5, run_at = now() + interval '10 minutes' WHERE job_type = $1 AND idempotency_key = $2",
                )
                .bind(ADAPTIVE_QUEUE)
                .bind(&recovery_key_1)
                .execute(&pool)
                .await?;
                assert_eq!(
                    backend.adaptive_task_key_family_state(&recovery_key_1).await?,
                    cc_lb_scheduler::worker::AdaptiveTaskKeyState::RetryScheduled
                );
                let parked =
                    run_oauth_refresh_watchdog(&backend, &[target], TICK_UNIX_SECS + 90).await?;
                assert_eq!(parked.seeded, 0);

                // If the recovery row also exhausts, family becomes TerminalFailure and a later
                // tick seeds a new recovery row.
                sqlx::query(
                    "UPDATE apalis.jobs SET status = 'Failed', attempts = 5, max_attempts = 5 WHERE job_type = $1 AND idempotency_key = $2",
                )
                .bind(ADAPTIVE_QUEUE)
                .bind(&recovery_key_1)
                .execute(&pool)
                .await?;
                assert_eq!(
                    backend.adaptive_task_key_family_state(&canonical_key).await?,
                    cc_lb_scheduler::worker::AdaptiveTaskKeyState::TerminalFailure
                );
                let third =
                    run_oauth_refresh_watchdog(&backend, &[target], TICK_UNIX_SECS + 120).await?;
                assert_eq!(third.seeded, 1);

                let recovery_key_2 = canonical_job.watchdog_recovery_idempotency_key(
                    generation,
                    target_expires,
                    TICK_UNIX_SECS + 120,
                );
                let count2: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM apalis.jobs WHERE job_type = $1 AND idempotency_key = $2",
                )
                .bind(ADAPTIVE_QUEUE)
                .bind(&recovery_key_2)
                .fetch_one(&pool)
                .await?;
                assert_eq!(count2, 1);

                // Done recovery row takes precedence over Killed canonical sibling.
                sqlx::query(
                    "UPDATE apalis.jobs SET status = 'Done' WHERE job_type = $1 AND idempotency_key = $2",
                )
                .bind(ADAPTIVE_QUEUE)
                .bind(&recovery_key_2)
                .execute(&pool)
                .await?;
                assert_eq!(
                    backend.adaptive_task_key_family_state(&canonical_key).await?,
                    cc_lb_scheduler::worker::AdaptiveTaskKeyState::Done
                );
            }
            Ok(())
        })
    })
    .await
}

#[tokio::test]
async fn postgres_task_state_tells_a_scheduled_retry_from_active_work() -> TestResult<()> {
    use cc_lb_scheduler::worker::AdaptiveTaskKeyState::{
        self, Active, Done, Missing, RetryScheduled, TerminalFailure,
    };

    // (status, attempts, seconds until due), canonical row first, recovery rows after it.
    type Row = (&'static str, i32, i32);
    let families: [(&[Row], AdaptiveTaskKeyState); 15] = [
        (&[], Missing),
        (&[("Pending", 0, 600)], Active),
        (&[("Pending", 1, 600)], RetryScheduled),
        (&[("Pending", 1, -600)], Active),
        (&[("Queued", 1, 600)], Active),
        (&[("Running", 1, 600)], Active),
        (&[("Failed", 1, 600)], Active),
        (&[("Failed", 5, 600)], TerminalFailure),
        (&[("Killed", 1, 600)], TerminalFailure),
        (&[("Done", 1, 600)], Done),
        (&[("Pending", 1, 600), ("Running", 1, 0)], Active),
        (&[("Killed", 5, 0), ("Pending", 1, 600)], RetryScheduled),
        (&[("Done", 1, 0), ("Pending", 1, 600)], RetryScheduled),
        (&[("Killed", 5, 0), ("Done", 1, 0)], Done),
        (&[("Killed", 5, 0), ("Pending", 1, -600)], Active),
    ];
    with_isolated_postgres(move |pool, backend| {
        Box::pin(async move {
            for (recovery, (rows, expected)) in ["watchdog", "bridge"]
                .into_iter()
                .flat_map(|recovery| families.map(|family| (recovery, family)))
            {
                let base = format!("adaptive:oauth_refresh:{}:gen:1:exp:1", Uuid::new_v4());
                let mut last_key = base.clone();
                for (index, (status, attempts, due_in_secs)) in rows.iter().enumerate() {
                    let key = match index {
                        0 => base.clone(),
                        tick => format!("{base}:{recovery}:{tick}"),
                    };
                    last_key.clone_from(&key);
                    sqlx::query(
                        "INSERT INTO apalis.jobs (job, id, job_type, status, attempts, max_attempts, run_at, idempotency_key) \
                         VALUES ('null'::bytea, $1, $2, $3, $4, 5, now() + make_interval(secs => $5), $6)",
                    )
                    .bind(ulid::Ulid::generate().to_string())
                    .bind(ADAPTIVE_QUEUE)
                    .bind(status)
                    .bind(attempts)
                    .bind(f64::from(*due_in_secs))
                    .bind(&key)
                    .execute(&pool)
                    .await?;
                    assert_eq!(
                        backend.get_adaptive_task_statuses_by_key(&key).await?[0].retry_scheduled,
                        *status == "Pending" && *attempts > 0 && *due_in_secs > 0,
                        "{status} {attempts} {due_in_secs}"
                    );
                }
                for key in [&base, &last_key] {
                    assert_eq!(
                        backend.adaptive_task_key_family_state(key).await?,
                        expected,
                        "{recovery} {rows:?}"
                    );
                    assert_eq!(
                        backend.find_active_adaptive_key_in_family(key).await?,
                        matches!(expected, Active | RetryScheduled).then(|| last_key.clone()),
                        "{recovery} {rows:?}"
                    );
                }
                if rows.len() <= 1 {
                    assert_eq!(
                        backend.adaptive_task_key_state(&base).await?,
                        expected,
                        "{rows:?}"
                    );
                }
            }
            Ok(())
        })
    })
    .await
}

#[tokio::test]
async fn postgres_reconcile_pending_adaptive_task_parity() -> TestResult<()> {
    use cc_lb_scheduler::jobs::warmup::UpstreamWarmupJob;
    use cc_lb_scheduler::worker::{PendingReconcileMode, ReconcileTaskOutcome, TaskStatus};
    use cc_lb_storage_api::WarmupLane;

    with_isolated_postgres(|pool, backend| {
        Box::pin(async move {
            let upstream_id = Uuid::new_v4();
            let primary_prefix =
                UpstreamWarmupJob::lane_key_prefix(upstream_id, WarmupLane::Primary);
            let third_party_prefix =
                UpstreamWarmupJob::lane_key_prefix(upstream_id, WarmupLane::ThirdParty);
            let now = 1_800_000_000;
            let stale_job =
                UpstreamWarmupJob::new_for_lane(upstream_id, now + 100_000, WarmupLane::Primary);
            let stale_key = stale_job.idempotency_key(now + 100_000);
            let other_job =
                UpstreamWarmupJob::new_for_lane(upstream_id, now + 100_000, WarmupLane::ThirdParty);
            let other_key = other_job.idempotency_key(now + 100_000);

            backend
                .push_adaptive_task(SchedulerPushTask {
                    args: AdaptiveJob::Warmup(stale_job),
                    idempotency_key: Some(stale_key.clone()),
                    run_at_unix_secs: Some(now + 100_030),
                    max_attempts: None,
                })
                .await?;
            backend
                .push_adaptive_task(SchedulerPushTask {
                    args: AdaptiveJob::Warmup(other_job),
                    idempotency_key: Some(other_key.clone()),
                    run_at_unix_secs: Some(now + 100_030),
                    max_attempts: None,
                })
                .await?;

            let new_job = UpstreamWarmupJob::new_for_lane(upstream_id, now, WarmupLane::Primary);
            let new_key = new_job.reconcile_idempotency_key(now / 120);
            let reconciled = backend
                .reconcile_pending_adaptive_task_for_prefix(
                    &primary_prefix,
                    SchedulerPushTask {
                        args: AdaptiveJob::Warmup(new_job),
                        idempotency_key: Some(new_key.clone()),
                        run_at_unix_secs: Some(now),
                        max_attempts: None,
                    },
                    now,
                    PendingReconcileMode::OnlyIfIdle,
                )
                .await?;
            assert_eq!(
                reconciled,
                ReconcileTaskOutcome::Reconciled {
                    active_key: new_key.clone(),
                    cancelled_pending: 1,
                }
            );

            // Killed primary key conflict uses `:reconcile:{now}` fallback without aborting the tx.
            let revived = backend
                .reconcile_pending_adaptive_task_for_prefix(
                    &primary_prefix,
                    SchedulerPushTask {
                        args: AdaptiveJob::Warmup(stale_job),
                        idempotency_key: Some(stale_key.clone()),
                        run_at_unix_secs: Some(now + 500),
                        max_attempts: None,
                    },
                    now + 10,
                    PendingReconcileMode::OnlyIfIdle,
                )
                .await?;
            let revived_key = format!("{stale_key}:reconcile:{}", now + 10);
            assert_eq!(
                revived,
                ReconcileTaskOutcome::Reconciled {
                    active_key: revived_key.clone(),
                    cancelled_pending: 1,
                }
            );

            // Retry-backoff Pending row (attempts > 0) blocks OnlyIfIdle.
            sqlx::query(
                "UPDATE apalis.jobs SET status = 'Pending', attempts = 1 WHERE job_type = $1 AND idempotency_key = $2",
            )
            .bind(ADAPTIVE_QUEUE)
            .bind(&revived_key)
            .execute(&pool)
            .await?;
            let skipped_retry = backend
                .reconcile_pending_adaptive_task_for_prefix(
                    &primary_prefix,
                    SchedulerPushTask {
                        args: AdaptiveJob::Warmup(new_job),
                        idempotency_key: Some(new_job.idempotency_key(now + 600)),
                        run_at_unix_secs: Some(now + 630),
                        max_attempts: None,
                    },
                    now + 20,
                    PendingReconcileMode::OnlyIfIdle,
                )
                .await?;
            assert_eq!(skipped_retry, ReconcileTaskOutcome::SkippedBusy);

            // Running task causes OnlyIfIdle to return SkippedBusy and preserves Pending rows.
            sqlx::query(
                "UPDATE apalis.jobs SET status = 'Running' WHERE job_type = $1 AND idempotency_key = $2",
            )
            .bind(ADAPTIVE_QUEUE)
            .bind(&revived_key)
            .execute(&pool)
            .await?;
            let skipped = backend
                .reconcile_pending_adaptive_task_for_prefix(
                    &primary_prefix,
                    SchedulerPushTask {
                        args: AdaptiveJob::Warmup(new_job),
                        idempotency_key: Some(new_job.idempotency_key(now + 600)),
                        run_at_unix_secs: Some(now + 630),
                        max_attempts: None,
                    },
                    now + 20,
                    PendingReconcileMode::OnlyIfIdle,
                )
                .await?;
            assert_eq!(skipped, ReconcileTaskOutcome::SkippedBusy);

            let summaries = backend
                .list_active_adaptive_task_summaries_by_prefix("adaptive:warmup")
                .await?;
            assert_eq!(summaries.len(), 2);
            assert_eq!(
                backend
                    .cancel_pending_adaptive_tasks_by_prefix(&third_party_prefix)
                    .await?,
                1
            );
            assert_eq!(
                backend
                    .get_adaptive_task_statuses_by_key(&other_key)
                    .await?[0]
                    .status,
                TaskStatus::Killed
            );
            Ok(())
        })
    })
    .await
}

async fn with_isolated_postgres<F>(test: F) -> TestResult<()>
where
    F: FnOnce(
        sqlx::PgPool,
        SchedulerBackend,
    ) -> Pin<Box<dyn Future<Output = TestResult<()>> + Send>>,
{
    let database_url = std::env::var("CI_POSTGRES_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("DATABASE_URL")
                .ok()
                .filter(|value| !value.trim().is_empty())
        });
    let Some(admin_url) = database_url else {
        eprintln!("SKIP: CI_POSTGRES_URL or DATABASE_URL not set for watchdog_tests_postgres");
        return Ok(());
    };

    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await?;
    let database_name = format!("cclb_wdog_{}", Uuid::new_v4().simple());
    let mut target_url = Url::parse(&admin_url)?;
    target_url.set_path(&database_name);
    crate::common::create_postgres_database(&admin, &database_name, "CC_LB_PG_SCHED_TEMPLATE")
        .await?;

    let test_result = timeout(
        Duration::from_secs(30),
        AssertUnwindSafe(async {
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect(target_url.as_str())
                .await?;
            apalis_postgres::PostgresStorage::setup(&pool).await?;
            cc_lb_scheduler::migrations::apply_post_setup_migrations(&pool).await?;
            let backend = SchedulerBackend::Postgres(PostgresSchedulerBackend::new(pool.clone()));
            let res = test(pool.clone(), backend).await;
            pool.close().await;
            res
        })
        .catch_unwind(),
    )
    .await;

    let drop_res = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DROP DATABASE IF EXISTS "{database_name}" WITH (FORCE)"#
    )))
    .execute(&admin)
    .await;
    admin.close().await;

    let outcome = match test_result {
        Ok(Ok(inner)) => inner,
        Ok(Err(_panic)) => Err("watchdog_tests_postgres panicked".into()),
        Err(elapsed) => Err(Box::new(elapsed) as Box<dyn std::error::Error + Send + Sync>),
    };
    drop_res?;
    outcome
}
