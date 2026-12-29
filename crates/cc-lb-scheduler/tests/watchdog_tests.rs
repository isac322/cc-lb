#![cfg(all(feature = "sqlite", not(feature = "postgres")))]

use std::str::FromStr as _;
use std::sync::Arc;

use cc_lb_clock::SystemClock;
use cc_lb_scheduler::jobs::warmup::UpstreamWarmupJob;
use cc_lb_scheduler::jobs::watchdog::{WatchdogEntityKind, run_entity_watchdog};
use cc_lb_scheduler::worker::AdaptiveJob;
use cc_lb_scheduler::worker::{SchedulerBackend, SchedulerPushTask, SqliteSchedulerBackend};
use cc_lb_storage_api::WarmupLane;
use tempfile::TempDir;
use uuid::Uuid;

const TICK_UNIX_SECS: u64 = 1_800_000_000;
const RUN_AT_UNIX_SECS: u64 = 1_800_000_001;
const ALL_KINDS: [WatchdogEntityKind; 3] = [
    WatchdogEntityKind::Warmup,
    WatchdogEntityKind::WarmupThirdParty,
    WatchdogEntityKind::OAuthRefresh,
];

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn watchdog_seeds_only_when_primary_is_inactive() -> TestResult<()> {
    for kind in ALL_KINDS {
        for scenario in scenarios() {
            let fixture = Fixture::new().await?;
            let upstream_id = Uuid::new_v4();
            if let Some(existing) = scenario.existing {
                fixture
                    .insert_existing(
                        kind,
                        upstream_id,
                        existing,
                        scenario.attempts,
                        scenario.max_attempts,
                    )
                    .await?;
            }

            let stats = run_entity_watchdog(
                &fixture.backend,
                kind,
                &[upstream_id],
                TICK_UNIX_SECS,
                RUN_AT_UNIX_SECS,
            )
            .await?;

            let key = kind.bootstrap_key(upstream_id, TICK_UNIX_SECS);
            assert_eq!(
                stats.seeded, scenario.expected_seeded,
                "{kind:?} {:?}",
                scenario.existing
            );
            assert_eq!(
                fixture.count_key(&key).await?,
                i64::try_from(scenario.expected_seeded)?,
                "{kind:?} {:?}",
                scenario.existing
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn watchdog_concurrent_same_tick_uses_one_bootstrap_key() -> TestResult<()> {
    for kind in ALL_KINDS {
        let fixture = Fixture::new().await?;
        let upstream_id = Uuid::new_v4();
        let upstream_ids = [upstream_id];
        let first = run_entity_watchdog(
            &fixture.backend,
            kind,
            &upstream_ids,
            TICK_UNIX_SECS,
            RUN_AT_UNIX_SECS,
        );
        let second = run_entity_watchdog(
            &fixture.backend,
            kind,
            &upstream_ids,
            TICK_UNIX_SECS,
            RUN_AT_UNIX_SECS,
        );

        let (first, second) = tokio::join!(first, second);

        let total_seeded = first?.seeded + second?.seeded;
        let key = kind.bootstrap_key(upstream_id, TICK_UNIX_SECS);
        assert_eq!(total_seeded, 1, "{kind:?} concurrent seeded count");
        assert_eq!(fixture.count_key(&key).await?, 1, "{kind:?} bootstrap rows");
    }
    Ok(())
}

/// An active job of one warm-up lane must not hide a missing job of the other
/// lane for the same upstream.
#[tokio::test]
async fn warmup_lanes_are_seeded_independently() -> TestResult<()> {
    for (active, missing) in [
        (
            WatchdogEntityKind::Warmup,
            WatchdogEntityKind::WarmupThirdParty,
        ),
        (
            WatchdogEntityKind::WarmupThirdParty,
            WatchdogEntityKind::Warmup,
        ),
    ] {
        let fixture = Fixture::new().await?;
        let upstream_id = Uuid::new_v4();
        fixture
            .insert_existing(active, upstream_id, "Pending", 0, 5)
            .await?;

        let missing_stats = run_entity_watchdog(
            &fixture.backend,
            missing,
            &[upstream_id],
            TICK_UNIX_SECS,
            RUN_AT_UNIX_SECS,
        )
        .await?;
        let active_stats = run_entity_watchdog(
            &fixture.backend,
            active,
            &[upstream_id],
            TICK_UNIX_SECS,
            RUN_AT_UNIX_SECS,
        )
        .await?;

        assert_eq!(
            missing_stats.seeded, 1,
            "{missing:?} seeded beside {active:?}"
        );
        assert_eq!(active_stats.seeded, 0, "{active:?} already active");
        let seeded_key = missing.bootstrap_key(upstream_id, TICK_UNIX_SECS);
        assert_eq!(fixture.count_key(&seeded_key).await?, 1);
        let seeded_job = fixture.job_payload(&seeded_key).await?;
        assert_eq!(
            seeded_job,
            serde_json::to_value(entity_job(missing, upstream_id))?,
            "{missing:?} seeds its own lane"
        );
    }
    Ok(())
}

#[test]
fn warmup_bootstrap_keys_match_job_key_helpers() {
    let upstream_id = Uuid::new_v4();
    assert_eq!(
        WatchdogEntityKind::Warmup.bootstrap_key(upstream_id, TICK_UNIX_SECS),
        format!("adaptive:warmup:{upstream_id}:bootstrap:{TICK_UNIX_SECS}")
    );
    assert_eq!(
        WatchdogEntityKind::WarmupThirdParty.bootstrap_key(upstream_id, TICK_UNIX_SECS),
        format!("adaptive:warmup_third_party:{upstream_id}:bootstrap:{TICK_UNIX_SECS}")
    );
    assert_eq!(
        WatchdogEntityKind::WarmupThirdParty.bootstrap_key(upstream_id, TICK_UNIX_SECS),
        UpstreamWarmupJob::new_for_lane(upstream_id, TICK_UNIX_SECS, WarmupLane::ThirdParty)
            .bootstrap_idempotency_key(TICK_UNIX_SECS)
    );
    assert_eq!(
        WatchdogEntityKind::for_warmup_lane(WarmupLane::ThirdParty),
        WatchdogEntityKind::WarmupThirdParty
    );
}

#[derive(Clone, Copy)]
struct Scenario {
    existing: Option<&'static str>,
    attempts: i32,
    max_attempts: i32,
    expected_seeded: usize,
}

fn scenarios() -> [Scenario; 8] {
    [
        Scenario {
            existing: Some("Pending"),
            attempts: 0,
            max_attempts: 5,
            expected_seeded: 0,
        },
        Scenario {
            existing: Some("Queued"),
            attempts: 0,
            max_attempts: 5,
            expected_seeded: 0,
        },
        Scenario {
            existing: Some("Running"),
            attempts: 0,
            max_attempts: 5,
            expected_seeded: 0,
        },
        Scenario {
            existing: Some("Done"),
            attempts: 1,
            max_attempts: 5,
            expected_seeded: 1,
        },
        Scenario {
            existing: Some("Failed"),
            attempts: 2,
            max_attempts: 5,
            expected_seeded: 0,
        },
        Scenario {
            existing: Some("Failed"),
            attempts: 5,
            max_attempts: 5,
            expected_seeded: 1,
        },
        Scenario {
            existing: Some("Killed"),
            attempts: 1,
            max_attempts: 5,
            expected_seeded: 1,
        },
        Scenario {
            existing: None,
            attempts: 0,
            max_attempts: 5,
            expected_seeded: 1,
        },
    ]
}

struct Fixture {
    _dir: TempDir,
    pool: sqlx::SqlitePool,
    backend: SchedulerBackend,
}

impl Fixture {
    async fn new() -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let url = format!("sqlite://{}", dir.path().join("scheduler.sqlite").display());
        let options = sqlx::sqlite::SqliteConnectOptions::from_str(&url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        apalis_sqlite::SqliteStorage::setup(&pool).await?;
        cc_lb_scheduler::migrations::apply_post_setup_migrations(&pool).await?;
        let backend = SchedulerBackend::Sqlite(SqliteSchedulerBackend::new(
            pool.clone(),
            Arc::new(SystemClock),
        ));
        Ok(Self {
            _dir: dir,
            pool,
            backend,
        })
    }

    async fn insert_existing(
        &self,
        kind: WatchdogEntityKind,
        upstream_id: Uuid,
        status: &str,
        attempts: i32,
        max_attempts: i32,
    ) -> TestResult<()> {
        let key = kind.bootstrap_key(upstream_id, 1_700_000_000);
        let task = SchedulerPushTask {
            args: entity_job(kind, upstream_id),
            idempotency_key: Some(key.clone()),
            run_at_unix_secs: Some(RUN_AT_UNIX_SECS),
            max_attempts: None,
        };
        self.backend.push_adaptive_task(task).await?;
        sqlx::query(
            "UPDATE Jobs SET status = ?1, attempts = ?2, max_attempts = ?3 WHERE idempotency_key = ?4",
        )
        .bind(status)
        .bind(attempts)
        .bind(max_attempts)
        .bind(key)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn count_key(&self, key: &str) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT COUNT(*) FROM Jobs WHERE idempotency_key = ?1")
                .bind(key)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn job_payload(&self, key: &str) -> TestResult<serde_json::Value> {
        let bytes: Vec<u8> = sqlx::query_scalar("SELECT job FROM Jobs WHERE idempotency_key = ?1")
            .bind(key)
            .fetch_one(&self.pool)
            .await?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn entity_job(kind: WatchdogEntityKind, upstream_id: Uuid) -> AdaptiveJob {
    match kind.warmup_lane() {
        Some(lane) => AdaptiveJob::Warmup(UpstreamWarmupJob::new_for_lane(
            upstream_id,
            TICK_UNIX_SECS,
            lane,
        )),
        None => AdaptiveJob::OAuthRefresh(
            cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob::new(upstream_id),
        ),
    }
}

#[tokio::test]
async fn oauth_refresh_watchdog_ignores_obsolete_generation_job_and_seeds_current_successor()
-> TestResult<()> {
    use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
    use cc_lb_scheduler::jobs::watchdog::{OAuthRefreshWatchdogTarget, run_oauth_refresh_watchdog};

    let fixture = Fixture::new().await?;
    let upstream_id = Uuid::new_v4();
    let old_job = OAuthRefreshJob::for_credential(upstream_id, 1, 100);
    let old_key = old_job.generation_idempotency_key(1, 100);
    fixture
        .backend
        .push_adaptive_task(SchedulerPushTask {
            args: AdaptiveJob::OAuthRefresh(old_job),
            idempotency_key: Some(old_key),
            run_at_unix_secs: Some(RUN_AT_UNIX_SECS),
            max_attempts: None,
        })
        .await?;

    let target_expires = TICK_UNIX_SECS + 3600;
    let targets = [OAuthRefreshWatchdogTarget {
        upstream_id,
        expected_generation: 2,
        expected_expires_at_unix_secs: target_expires,
        refresh_due_at_unix_secs: target_expires - 300,
        is_anthropic_oauth: true,
    }];

    // Generation-1 job must NOT mask missing generation-2 successor.
    let first = run_oauth_refresh_watchdog(&fixture.backend, &targets, TICK_UNIX_SECS).await?;
    assert_eq!(first.seeded, 1);
    assert_eq!(first.seeded_targets, targets);

    let expected_key =
        OAuthRefreshJob::new(upstream_id).generation_idempotency_key(2, target_expires);
    assert_eq!(fixture.count_key(&expected_key).await?, 1);
    let run_at: i64 = sqlx::query_scalar("SELECT run_at FROM Jobs WHERE idempotency_key = ?1")
        .bind(&expected_key)
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(u64::try_from(run_at)?, target_expires - 300);

    // Subsequent watchdog run sees the active generation-2 successor and does not re-seed.
    let second =
        run_oauth_refresh_watchdog(&fixture.backend, &targets, TICK_UNIX_SECS + 60).await?;
    assert_eq!(second.seeded, 0);
    assert!(second.seeded_targets.is_empty());
    Ok(())
}

#[tokio::test]
async fn oauth_refresh_watchdog_recovers_exhausted_failed_and_killed_same_generation_rows()
-> TestResult<()> {
    use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
    use cc_lb_scheduler::jobs::watchdog::{OAuthRefreshWatchdogTarget, run_oauth_refresh_watchdog};

    for terminal_status in ["Failed", "Killed"] {
        let fixture = Fixture::new().await?;
        let upstream_id = Uuid::new_v4();
        let target_expires = TICK_UNIX_SECS + 3_600;
        let generation = 3;
        let canonical_job =
            OAuthRefreshJob::for_credential(upstream_id, generation, target_expires);
        let canonical_key = canonical_job.generation_idempotency_key(generation, target_expires);

        fixture
            .backend
            .push_adaptive_task(SchedulerPushTask {
                args: AdaptiveJob::OAuthRefresh(canonical_job.clone()),
                idempotency_key: Some(canonical_key.clone()),
                run_at_unix_secs: Some(target_expires - 300),
                max_attempts: Some(5),
            })
            .await?;

        // Retryable Failed (attempts < max_attempts) must remain covered and NOT re-seed.
        sqlx::query(
            "UPDATE Jobs SET status = 'Failed', attempts = 2, max_attempts = 5 WHERE idempotency_key = ?1",
        )
        .bind(&canonical_key)
        .execute(&fixture.pool)
        .await?;
        let target = OAuthRefreshWatchdogTarget {
            upstream_id,
            expected_generation: generation,
            expected_expires_at_unix_secs: target_expires,
            refresh_due_at_unix_secs: target_expires - 300,
            is_anthropic_oauth: false,
        };
        let retryable =
            run_oauth_refresh_watchdog(&fixture.backend, &[target], TICK_UNIX_SECS).await?;
        assert_eq!(
            retryable.seeded, 0,
            "{terminal_status}: retryable Failed should stay covered"
        );

        // Mark canonical row terminal (`Killed` or exhausted `Failed`).
        let attempts = if terminal_status == "Failed" { 5 } else { 1 };
        sqlx::query(
            "UPDATE Jobs SET status = ?1, attempts = ?2, max_attempts = 5 WHERE idempotency_key = ?3",
        )
        .bind(terminal_status)
        .bind(attempts)
        .bind(&canonical_key)
        .execute(&fixture.pool)
        .await?;

        let first = run_oauth_refresh_watchdog(&fixture.backend, &[target], TICK_UNIX_SECS).await?;
        assert_eq!(first.seeded, 1, "{terminal_status}: recovery must seed");
        assert_eq!(first.seeded_targets, vec![target]);

        let recovery_key_1 = canonical_job.watchdog_recovery_idempotency_key(
            generation,
            target_expires,
            TICK_UNIX_SECS,
        );
        assert_eq!(fixture.count_key(&recovery_key_1).await?, 1);
        let payload = fixture.job_payload(&recovery_key_1).await?;
        assert_eq!(
            payload,
            serde_json::to_value(AdaptiveJob::OAuthRefresh(canonical_job.clone()))?,
            "recovery job must retain generation and expiry fences"
        );
        let run_at: i64 = sqlx::query_scalar("SELECT run_at FROM Jobs WHERE idempotency_key = ?1")
            .bind(&recovery_key_1)
            .fetch_one(&fixture.pool)
            .await?;
        assert_eq!(u64::try_from(run_at)?, target_expires - 300);

        // Single-snapshot family helpers observe the active recovery row even while
        // the canonical row is terminal, and switch to Running/Pending reschedules seamlessly.
        assert_eq!(
            fixture
                .backend
                .adaptive_task_key_family_state(&canonical_key)
                .await?,
            cc_lb_scheduler::worker::AdaptiveTaskKeyState::Active
        );
        assert_eq!(
            fixture
                .backend
                .find_active_adaptive_key_in_family(&canonical_key)
                .await?
                .as_deref(),
            Some(recovery_key_1.as_str())
        );

        // Next tick sees the active recovery row and does NOT seed again.
        let second =
            run_oauth_refresh_watchdog(&fixture.backend, &[target], TICK_UNIX_SECS + 60).await?;
        assert_eq!(second.seeded, 0);

        // A recovery row that waits for its retry is reported as such, and still covers
        // the credential: the watchdog must not seed a second job beside it.
        sqlx::query(
            "UPDATE Jobs SET status = 'Pending', attempts = 1, max_attempts = 5, run_at = unixepoch() + 600 WHERE idempotency_key = ?1",
        )
        .bind(&recovery_key_1)
        .execute(&fixture.pool)
        .await?;
        assert_eq!(
            fixture
                .backend
                .adaptive_task_key_family_state(&recovery_key_1)
                .await?,
            cc_lb_scheduler::worker::AdaptiveTaskKeyState::RetryScheduled
        );
        let parked =
            run_oauth_refresh_watchdog(&fixture.backend, &[target], TICK_UNIX_SECS + 90).await?;
        assert_eq!(parked.seeded, 0);

        // If the first recovery row also exhausts, family becomes TerminalFailure and a later
        // tick seeds a fresh recovery row.
        sqlx::query(
            "UPDATE Jobs SET status = 'Failed', attempts = 5, max_attempts = 5 WHERE idempotency_key = ?1",
        )
        .bind(&recovery_key_1)
        .execute(&fixture.pool)
        .await?;
        assert_eq!(
            fixture
                .backend
                .adaptive_task_key_family_state(&canonical_key)
                .await?,
            cc_lb_scheduler::worker::AdaptiveTaskKeyState::TerminalFailure
        );
        let third =
            run_oauth_refresh_watchdog(&fixture.backend, &[target], TICK_UNIX_SECS + 120).await?;
        assert_eq!(third.seeded, 1);
        let recovery_key_2 = canonical_job.watchdog_recovery_idempotency_key(
            generation,
            target_expires,
            TICK_UNIX_SECS + 120,
        );
        assert_eq!(fixture.count_key(&recovery_key_2).await?, 1);

        // Marking recovery_key_2 Done promotes family state (`Active < Done < TerminalFailure` -> `Done`).
        sqlx::query("UPDATE Jobs SET status = 'Done' WHERE idempotency_key = ?1")
            .bind(&recovery_key_2)
            .execute(&fixture.pool)
            .await?;
        assert_eq!(
            fixture
                .backend
                .adaptive_task_key_family_state(&canonical_key)
                .await?,
            cc_lb_scheduler::worker::AdaptiveTaskKeyState::Done
        );
    }
    Ok(())
}

#[tokio::test]
async fn oauth_refresh_watchdog_seeds_beside_a_bridge_row_only_once_it_is_exhausted()
-> TestResult<()> {
    use cc_lb_scheduler::jobs::oauth_refresh::OAuthRefreshJob;
    use cc_lb_scheduler::jobs::watchdog::{OAuthRefreshWatchdogTarget, run_oauth_refresh_watchdog};

    let fixture = Fixture::new().await?;
    let target = OAuthRefreshWatchdogTarget {
        upstream_id: Uuid::new_v4(),
        expected_generation: 3,
        expected_expires_at_unix_secs: TICK_UNIX_SECS + 3_600,
        refresh_due_at_unix_secs: TICK_UNIX_SECS + 3_600 - 300,
        is_anthropic_oauth: false,
    };
    let job = OAuthRefreshJob::for_credential(
        target.upstream_id,
        target.expected_generation,
        target.expected_expires_at_unix_secs,
    );
    let canonical_key = job.generation_idempotency_key(
        target.expected_generation,
        target.expected_expires_at_unix_secs,
    );
    let bridge_key = format!("{canonical_key}:bridge:1");
    for (key, max_attempts) in [(&canonical_key, 5), (&bridge_key, 2)] {
        fixture
            .backend
            .push_adaptive_task(SchedulerPushTask {
                args: AdaptiveJob::OAuthRefresh(job.clone()),
                idempotency_key: Some(key.clone()),
                run_at_unix_secs: Some(TICK_UNIX_SECS),
                max_attempts: Some(max_attempts),
            })
            .await?;
    }
    sqlx::query("UPDATE Jobs SET status = 'Killed' WHERE idempotency_key = ?1")
        .bind(&canonical_key)
        .execute(&fixture.pool)
        .await?;

    for (status, attempts, seeded) in [
        ("Running", 1, 0),
        ("Pending", 1, 0),
        ("Failed", 1, 0),
        ("Failed", 2, 1),
    ] {
        sqlx::query(
            "UPDATE Jobs SET status = ?1, attempts = ?2, run_at = unixepoch() + 600 WHERE idempotency_key = ?3",
        )
        .bind(status)
        .bind(attempts)
        .bind(&bridge_key)
        .execute(&fixture.pool)
        .await?;
        let result =
            run_oauth_refresh_watchdog(&fixture.backend, &[target], TICK_UNIX_SECS).await?;
        assert_eq!(result.seeded, seeded, "{status} {attempts}");
    }
    Ok(())
}

#[tokio::test]
async fn watchdog_scans_keys_without_decoding_corrupt_unrelated_job_payload() -> TestResult<()> {
    let fixture = Fixture::new().await?;
    let active_upstream = Uuid::new_v4();
    let seeded_upstream = Uuid::new_v4();
    let active_key = WatchdogEntityKind::Warmup.bootstrap_key(active_upstream, TICK_UNIX_SECS);
    sqlx::query(
        "INSERT INTO Jobs (job, id, job_type, status, attempts, max_attempts, run_at, idempotency_key) \
         VALUES (?1, ?2, 'adaptive', 'Pending', 0, 5, 0, ?3)",
    )
    .bind(b"{corrupt-not-json".to_vec())
    .bind(ulid::Ulid::generate().to_string())
    .bind(&active_key)
    .execute(&fixture.pool)
    .await?;

    let stats = run_entity_watchdog(
        &fixture.backend,
        WatchdogEntityKind::Warmup,
        &[active_upstream, seeded_upstream],
        TICK_UNIX_SECS,
        RUN_AT_UNIX_SECS,
    )
    .await?;
    assert_eq!(stats.seeded, 1);
    assert_eq!(
        fixture
            .count_key(&WatchdogEntityKind::Warmup.bootstrap_key(seeded_upstream, TICK_UNIX_SECS))
            .await?,
        1
    );
    Ok(())
}
