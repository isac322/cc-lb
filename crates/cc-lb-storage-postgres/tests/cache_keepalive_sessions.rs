use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use cc_lb_clock::SystemClock;
use cc_lb_storage_api::{
    CacheKeepaliveEnqueueState, CacheKeepaliveEvidenceRow, CacheKeepaliveHitRefreshRequest,
    CacheKeepaliveReplaceRequest, CacheKeepaliveSessionReadStore, CacheKeepaliveSessionStatus,
    CacheKeepaliveSessionStore, CacheKeepaliveTerminalReason, CacheTtl, MetaStore, RequestEvent,
    RequestEventStore, StorageError, cache_keepalive_job_key,
    cache_keepalive_legacy_order_meta_key, cache_keepalive_order_meta_key,
};
use cc_lb_storage_postgres::PostgresStorage;
use sqlx::PgPool;
use uuid::Uuid;

fn postgres_url() -> Option<String> {
    std::env::var("CI_POSTGRES_URL").ok()
}

fn order_counters(raw: String) -> (u64, u64) {
    let meta = cc_lb_storage_api::parse_keepalive_order_meta(Some(&raw)).unwrap();
    (meta.issued, meta.applied)
}

#[test]
fn cache_keepalive_postgres_conformance() {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return;
    };

    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async move { run_conformance(&url).await })
        .expect("cache keepalive postgres conformance");
}

#[tokio::test]
async fn an_unwanted_payload_is_not_uploaded() -> Result<()> {
    let Some(url) = postgres_url() else {
        return Ok(());
    };
    let isolated = crate::pg_test_support::IsolatedPg::create_templated(&url).await?;
    let pool = isolated.pool(1).await?;
    let storage = PostgresStorage::new(pool.clone(), Arc::new(SystemClock));
    let result: Result<()> = async {
        storage.initialize().await?;
        let mut generations = Vec::new();
        for key in ["replaced", "cancelled", "enqueued", "awaited"] {
            let row = storage
                .replace_from_real_request_fenced(&replace_request(key, b"", 100), None)
                .await?
                .expect("session row");
            generations.push((key, row.generation));
        }
        storage
            .replace_from_real_request_fenced(&replace_request("replaced", b"", 101), None)
            .await?;
        assert!(
            storage
                .mark_cache_keepalive_terminal(
                    "cancelled",
                    generations[1].1,
                    CacheKeepaliveTerminalReason::Cancelled,
                    None,
                    101,
                )
                .await?
        );
        assert!(
            storage
                .mark_cache_keepalive_enqueued("enqueued", generations[2].1, 101)
                .await?
        );
        generations.push(("missing", 1));
        // A statement trigger also fires for an update that matches no row.
        sqlx::raw_sql(
            "CREATE TABLE uploads (n bigint);
             CREATE FUNCTION count_upload() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN INSERT INTO uploads VALUES (1); RETURN NULL; END $$;
             CREATE TRIGGER count_upload AFTER UPDATE ON cache_keepalive_sessions
             FOR EACH STATEMENT EXECUTE FUNCTION count_upload();",
        )
        .execute(&pool)
        .await?;
        for (key, generation) in generations {
            let stored = storage
                .update_cache_keepalive_payload(key, generation, b"payload", 102)
                .await?;
            assert_eq!(stored, key == "awaited", "{key}");
        }
        let uploads: i64 = sqlx::query_scalar("SELECT count(*) FROM uploads")
            .fetch_one(&pool)
            .await?;
        assert_eq!(uploads, 1);
        Ok(())
    }
    .await;
    pool.close().await;
    isolated.drop().await?;
    result
}

#[tokio::test]
async fn large_payloads_preserve_generation_and_connection_reuse() -> Result<()> {
    let Some(url) = postgres_url() else {
        return Ok(());
    };
    let isolated = crate::pg_test_support::IsolatedPg::create_templated(&url).await?;
    let pool = isolated.pool(1).await?;
    let storage = PostgresStorage::new(pool.clone(), Arc::new(SystemClock));
    let result: Result<()> = async {
        storage.initialize().await?;
        let pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
            .fetch_one(&pool)
            .await?;
        const CUTOFF: usize = 64 * 1024;
        for len in [CUTOFF - 1, CUTOFF, CUTOFF + 1, 1024 * 1024 + 1] {
            let key = format!("large-{len}");
            let bytes = vec![0xa5; len];
            let request = replace_request(&key, &bytes, 100);
            let first = storage
                .replace_from_real_request_fenced(&request, None)
                .await?
                .unwrap();
            assert_eq!(first.encrypted_payload, bytes);
            let next = vec![0x5a; len];
            assert!(
                storage
                    .update_cache_keepalive_payload(&key, first.generation, &next, 101)
                    .await?
            );
            assert!(
                storage
                    .get_cache_keepalive_session_for_principal("other", &key)
                    .await?
                    .is_none()
            );
            let scoped = storage
                .get_cache_keepalive_session_for_principal(&request.principal_id, &key)
                .await?
                .unwrap();
            assert_eq!(scoped.encrypted_payload, next);
            let mut hit = CacheKeepaliveHitRefreshRequest {
                session_key_hash: key.clone(),
                generation: first.generation,
                cache_anchor_at_unix_secs: 150,
                run_at_unix_secs: 420,
                expires_at_unix_secs: 450,
                encrypted_payload: None,
                now_unix_secs: 151,
            };
            let renewed = storage.reschedule_after_cache_hit(&hit).await?.unwrap();
            assert_eq!(renewed.encrypted_payload, next);
            hit.encrypted_payload = Some(bytes.clone());
            assert!(storage.reschedule_after_cache_hit(&hit).await?.is_none());
            assert!(
                !storage
                    .update_cache_keepalive_payload(&key, first.generation, &bytes, 152)
                    .await?
            );
            assert_eq!(
                storage
                    .get_cache_keepalive_session(&key)
                    .await?
                    .unwrap()
                    .encrypted_payload,
                next
            );
            hit.generation = renewed.generation;
            assert_eq!(
                storage
                    .reschedule_after_cache_hit(&hit)
                    .await?
                    .unwrap()
                    .encrypted_payload,
                bytes
            );
            sqlx::query("UPDATE cache_keepalive_sessions SET config_snapshot = '{' WHERE session_key_hash = $1")
                .bind(&key)
                .execute(&pool)
                .await?;
            assert!(matches!(
                storage.get_cache_keepalive_session(&key).await,
                Err(StorageError::Corrupted { .. })
            ));
            assert_eq!(
                sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
                    .fetch_one(&pool)
                    .await?,
                pid
            );
        }
        Ok(())
    }
    .await;
    pool.close().await;
    isolated.drop().await?;
    result
}

#[tokio::test]
async fn completion_pair_rolls_back_both_counters_on_second_key_failure() -> Result<()> {
    let Some(url) = postgres_url() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    let result: Result<()> = async {
        storage.initialize().await?;
        let first = "pair-rollback-first";
        let first_meta = cache_keepalive_order_meta_key(first);
        let second = "pair-rollback-second";
        let second_meta = cache_keepalive_order_meta_key(second);
        let exhausted = format!("{}:0", u64::MAX);
        storage.put_meta_value(&second_meta, &exhausted).await?;
        assert!(matches!(
            storage
                .allocate_cache_keepalive_completion_pair(second, first, 100, 200)
                .await,
            Err(StorageError::Fatal { message })
                if message == "cache keepalive completion ticket overflow"
        ));
        assert_eq!(storage.get_meta_value(&first_meta).await?, None);
        assert_eq!(
            storage.get_meta_value(&second_meta).await?.as_deref(),
            Some(exhausted.as_str())
        );

        let original = storage
            .allocate_cache_keepalive_completion_ticket(first, 100, 200)
            .await?;
        let before = storage.get_meta_value(&first_meta).await?;
        storage.put_meta_value(&second_meta, "malformed").await?;
        assert!(
            storage
                .allocate_cache_keepalive_completion_pair(first, second, 101, 300)
                .await
                .is_err()
        );
        assert_eq!(storage.get_meta_value(&first_meta).await?, before);
        assert_eq!(
            storage.get_meta_value(&second_meta).await?.as_deref(),
            Some("malformed")
        );

        let (next, following) = storage
            .allocate_cache_keepalive_completion_pair(first, first, 102, 300)
            .await?
            .expect("PostgreSQL supports paired issuance");
        assert_eq!(next.epoch, original.epoch);
        assert_eq!(following.epoch, original.epoch);
        assert_eq!(next.sequence, original.sequence + 1);
        assert_eq!(following.sequence, original.sequence + 2);
        Ok(())
    }
    .await;
    fixture.drop_schema().await?;
    result
}

#[tokio::test]
async fn completion_pair_serializes_reverse_hot_keys_across_pools() -> Result<()> {
    let Some(url) = postgres_url() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let other_pool = fixture.isolated.pool(4).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    let result: Result<()> = async {
        storage.initialize().await?;
        let left = "pair-hot-left";
        let right = "pair-hot-right";
        let seed = storage
            .allocate_cache_keepalive_completion_ticket(left, 100, 400)
            .await?;
        let (right_start, left_start) = storage
            .allocate_cache_keepalive_completion_pair(right, left, 101, 400)
            .await?
            .expect("PostgreSQL supports paired issuance");
        assert_eq!(left_start.epoch, seed.epoch);
        assert_eq!(left_start.sequence, 2);
        assert_eq!(right_start.sequence, 1);

        const LANES: usize = 8;
        const ISSUANCES: usize = 8;
        let barrier = Arc::new(tokio::sync::Barrier::new(LANES));
        let mut tasks = tokio::task::JoinSet::new();
        for lane in 0..LANES {
            let pool = if lane.is_multiple_of(2) {
                &fixture.pool
            } else {
                &other_pool
            };
            let storage = PostgresStorage::new(pool.clone(), Arc::new(SystemClock));
            let barrier = barrier.clone();
            tasks.spawn(async move {
                barrier.wait().await;
                let mut sequences = Vec::with_capacity(ISSUANCES);
                for iteration in 0..ISSUANCES {
                    let reverse = (lane + iteration).is_multiple_of(2);
                    let (first, second) = if reverse {
                        (right, left)
                    } else {
                        (left, right)
                    };
                    let (a, b) = storage
                        .allocate_cache_keepalive_completion_pair(first, second, 102, 400)
                        .await?
                        .expect("PostgreSQL supports paired issuance");
                    let (l, r) = if reverse { (b, a) } else { (a, b) };
                    assert_eq!(l.epoch, left_start.epoch);
                    assert_eq!(r.epoch, right_start.epoch);
                    assert_eq!(l.sequence, r.sequence + 1);
                    sequences.push(r.sequence);
                }
                Ok::<_, StorageError>(sequences)
            });
        }
        let mut sequences = tokio::time::timeout(Duration::from_secs(10), async {
            let mut sequences = Vec::with_capacity(LANES * ISSUANCES);
            while let Some(result) = tasks.join_next().await {
                sequences.extend(result??);
            }
            Ok::<_, anyhow::Error>(sequences)
        })
        .await??;
        sequences.sort_unstable();
        assert!(sequences.into_iter().eq(2..=1 + (LANES * ISSUANCES) as u64));
        assert!(
            storage
                .replace_from_real_request_fenced(
                    &replace_request(right, b"superseded", 110),
                    Some(right_start),
                )
                .await?
                .is_none()
        );
        Ok(())
    }
    .await;
    other_pool.close().await;
    fixture.drop_schema().await?;
    result
}

#[tokio::test]
async fn completion_pair_reads_legacy_floor_once_and_preserves_generation_fences() -> Result<()> {
    let Some(url) = postgres_url() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    let result: Result<()> = async {
        storage.initialize().await?;
        let left = "pair-legacy-left";
        let right = "pair-legacy-right";
        let legacy_key = cache_keepalive_legacy_order_meta_key(right);
        let legacy_epoch = Uuid::from_u128(7);
        let legacy = format!("v2:200:100:{legacy_epoch}:42:7");
        storage.put_meta_value(&legacy_key, &legacy).await?;

        let (right_early, left_early) = storage
            .allocate_cache_keepalive_completion_pair(right, left, 100, 200)
            .await?
            .expect("PostgreSQL supports paired issuance");
        assert_eq!(left_early.sequence, 1);
        assert_eq!(right_early.sequence, 43);
        assert_ne!(right_early.epoch, legacy_epoch);
        assert_eq!(
            storage
                .get_meta_value(&cache_keepalive_order_meta_key(right))
                .await?
                .map(order_counters),
            Some((43, 0))
        );
        assert_eq!(
            storage.get_meta_value(&legacy_key).await?.as_deref(),
            Some(legacy.as_str())
        );

        let mut generations = [0; 2];
        for ((key, ticket), generation) in [(left, left_early), (right, right_early)]
            .into_iter()
            .zip(&mut generations)
        {
            let initial = storage
                .replace_from_real_request_fenced(
                    &replace_request(key, b"initial", 110),
                    Some(ticket),
                )
                .await?
                .expect("first pair may seed sessions");
            *generation = initial.generation;
        }
        storage.put_meta_value(&legacy_key, "99:70").await?;
        let (left_latest, right_latest) = storage
            .allocate_cache_keepalive_completion_pair(left, right, 120, 300)
            .await?
            .expect("PostgreSQL supports paired issuance");

        for ((key, early, latest), generation) in [
            (left, left_early, left_latest),
            (right, right_early, right_latest),
        ]
        .into_iter()
        .zip(generations)
        {
            assert_eq!(latest.epoch, early.epoch);
            assert_eq!(latest.sequence, early.sequence + 1);
            assert_eq!(latest.valid_until_unix_secs, 300);
            let current = storage
                .replace_from_real_request_fenced(
                    &replace_request(key, b"current", 130),
                    Some(latest),
                )
                .await?
                .expect("latest ticket may replace the session");
            assert_eq!(current.generation, generation + 1);
            assert!(
                storage
                    .replace_from_real_request_fenced(
                        &replace_request(key, b"stale", 140),
                        Some(early),
                    )
                    .await?
                    .is_none()
            );
            assert!(
                !storage
                    .update_cache_keepalive_payload(key, generation, b"stale", 141)
                    .await?
            );
            assert_eq!(
                storage.get_cache_keepalive_session(key).await?,
                Some(current)
            );
        }
        assert_eq!(
            storage.get_meta_value(&legacy_key).await?.as_deref(),
            Some("99:70")
        );
        Ok(())
    }
    .await;
    fixture.drop_schema().await?;
    result
}

#[tokio::test]
async fn housekeeping_expires_order_metadata_after_request_lifetime() -> Result<()> {
    let Some(url) = postgres_url() else {
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        let key = "bounded-order";
        storage
            .allocate_cache_keepalive_completion_ticket(key, 100, 200)
            .await?;
        let meta_key = cc_lb_storage_api::cache_keepalive_order_meta_key(key);
        for cutoff in [100, 200] {
            storage.purge_cache_keepalive_expired(cutoff).await?;
            anyhow::ensure!(storage.get_meta_value(&meta_key).await?.is_some());
        }
        storage.purge_cache_keepalive_expired(201).await?;
        anyhow::ensure!(
            storage.get_meta_value(&meta_key).await?.is_none(),
            "orphan order metadata must expire after its request protection window"
        );
        Ok(())
    }
    .await;
    fixture.drop_schema().await?;
    result
}

#[tokio::test]
async fn housekeeping_retains_protected_order_counters_and_fails_closed_at_overflow() -> Result<()>
{
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    for stale_pending in [false, true] {
        let key = format!("retained-order-{stale_pending}");
        let request = replace_request(&key, b"expiring-payload", 100);
        storage
            .replace_from_real_request_fenced(&request, None)
            .await?;
        assert_eq!(
            storage
                .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                .await?
                .sequence,
            1
        );
        if stale_pending {
            assert_eq!(storage.purge_cache_keepalive_stale_pending(101).await?, 1);
        } else {
            assert_eq!(storage.purge_cache_keepalive_expired(401).await?, 1);
        }
        assert!(storage.get_cache_keepalive_session(&key).await?.is_none());
        assert_eq!(storage.purge_cache_keepalive_expired(1_000_000).await?, 0);
        assert_eq!(
            storage
                .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(&key))
                .await?
                .map(order_counters),
            Some((1, 0))
        );
        assert_eq!(
            storage
                .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                .await?
                .sequence,
            2
        );
    }
    let key = "retained-order-overflow";
    let order_key = cc_lb_storage_api::cache_keepalive_order_meta_key(key);
    let exhausted = format!("v2:10000000:100:{}:{}:7", Uuid::from_u128(7), u64::MAX);
    storage.put_meta_value(&order_key, &exhausted).await?;
    assert_eq!(storage.purge_cache_keepalive_expired(1_000_000).await?, 0);
    let allocation = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await;
    let retained = storage.get_meta_value(&order_key).await?;
    fixture.drop_schema().await?;
    assert!(matches!(
        allocation,
        Err(cc_lb_storage_api::StorageError::Fatal { message })
            if message == "cache keepalive completion ticket overflow"
    ));
    assert_eq!(retained, Some(exhausted));
    Ok(())
}

#[tokio::test]
async fn housekeeping_never_recycles_in_flight_request_owners() -> Result<()> {
    // QA: absent-row purge between processes, both completion kinds, an untouched
    // B-owner control, and unchanged marker/order metadata after a stale completion.
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let other_pool = fixture.isolated.pool(4).await?;
    let other = PostgresStorage::new(other_pool.clone(), Arc::new(SystemClock));
    let mut failures = Vec::new();
    for replacement in [false, true] {
        for stale_attempt in [false, true] {
            let key = format!("purge-owner-{replacement}-{stale_attempt}");
            let failed_start = storage
                .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                .await?;
            assert_eq!(failed_start.sequence, 1);
            assert!(
                !storage
                    .begin_cache_keepalive_request_fenced(&key, Some(failed_start), 100, 900)
                    .await?
            );
            let ticket_a = storage
                .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                .await?;
            assert_eq!(ticket_a.sequence, 2);
            assert!(
                !storage
                    .begin_cache_keepalive_request_fenced(&key, Some(ticket_a), 101, 901)
                    .await?
            );
            assert_eq!(other.purge_cache_keepalive_expired(102).await?, 0);
            let ticket_c = other
                .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                .await?;
            let mut completion = replace_request(&key, b"c-prefix", 103);
            let original = other
                .replace_from_real_request_fenced(&completion, Some(ticket_c))
                .await?
                .unwrap();
            let ticket_b = other
                .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                .await?;
            assert!(
                other
                    .begin_cache_keepalive_request_fenced(&key, Some(ticket_b), 104, 904)
                    .await?
            );
            let marker = other.get_cache_keepalive_session(&key).await?.unwrap();
            let order_key = cc_lb_storage_api::cache_keepalive_order_meta_key(&key);
            let order_before = other.get_meta_value(&order_key).await?;
            completion.cache_anchor_at_unix_secs = 110;
            completion.now_unix_secs = 111;
            completion.encrypted_payload = b"late-a".to_vec();
            if stale_attempt {
                let accepted = if replacement {
                    storage
                        .replace_from_real_request_fenced(&completion, Some(ticket_a))
                        .await?
                        .is_some()
                } else {
                    storage
                        .cancel_cache_keepalive_fenced(
                            &key,
                            Some(ticket_a),
                            110,
                            CacheKeepaliveTerminalReason::Cancelled,
                            Some("request_failed"),
                            111,
                        )
                        .await?
                };
                if accepted
                    || storage.get_cache_keepalive_session(&key).await?.as_ref() != Some(&marker)
                    || storage.get_meta_value(&order_key).await? != order_before
                {
                    failures.push(format!(
                        "replacement={replacement}: late A2 resolved B's marker; C={ticket_c:?}, B={ticket_b:?}"
                    ));
                    continue;
                }
            }
            // Healthy B completes using its original start ticket, not a new one.
            completion.encrypted_payload = b"healthy-b".to_vec();
            let accepted = if replacement {
                other
                    .replace_from_real_request_fenced(&completion, Some(ticket_b))
                    .await?
                    .is_some()
            } else {
                other
                    .cancel_cache_keepalive_fenced(
                        &key,
                        Some(ticket_b),
                        110,
                        CacheKeepaliveTerminalReason::Cancelled,
                        Some("user_turn_detected"),
                        111,
                    )
                    .await?
            };
            assert!(
                accepted,
                "B's original start ticket must remain authoritative"
            );
            let resolved = other.get_cache_keepalive_session(&key).await?.unwrap();
            assert_eq!(resolved.running_since_unix_secs, None);
            assert_eq!(
                resolved.generation,
                original.generation + u64::from(replacement)
            );
            assert_eq!(
                resolved.status,
                if replacement {
                    CacheKeepaliveSessionStatus::Active
                } else {
                    CacheKeepaliveSessionStatus::Terminal
                }
            );
            assert_eq!(
                resolved.encrypted_payload,
                if replacement {
                    b"healthy-b".to_vec()
                } else {
                    Vec::new()
                }
            );
            if ticket_c.sequence != 3 || ticket_b.sequence != 4 {
                failures.push(format!(
                    "replacement={replacement}, stale_attempt={stale_attempt}: ordering namespace recycled; C={ticket_c:?}, B={ticket_b:?}"
                ));
            }
        }
    }
    other_pool.close().await;
    fixture.drop_schema().await?;
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test]
async fn in_request_completion_requires_original_start_ticket() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let mut failures = Vec::new();
    for start_b in [105, 100] {
        for replacement in [false, true] {
            for fresh_completion_ticket in [true, false] {
                let key = format!("owner-{start_b}-{replacement}-{fresh_completion_ticket}");
                let seed = replace_request(&key, b"prefix", 90);
                let original = storage
                    .replace_from_real_request_fenced(&seed, None)
                    .await?
                    .expect("unfenced real-request replace returns session");
                let ticket_a = storage
                    .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                    .await?;
                assert!(
                    storage
                        .begin_cache_keepalive_request_fenced(&key, Some(ticket_a), 100, 900)
                        .await?
                );
                let ticket_b = storage
                    .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                    .await?;
                assert!(
                    storage
                        .begin_cache_keepalive_request_fenced(&key, Some(ticket_b), start_b, 905)
                        .await?
                );
                let marker = storage.get_cache_keepalive_session(&key).await?.unwrap();
                assert_eq!(marker.generation, original.generation);
                assert_eq!(marker.running_since_unix_secs, Some(start_b));
                let completion_ticket = if fresh_completion_ticket {
                    storage
                        .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
                        .await?
                } else {
                    ticket_a
                };
                // A first receives bytes at 110, after B starts; timestamps cannot identify B's owner.
                let mut completion = seed.clone();
                completion.cache_anchor_at_unix_secs = 110;
                completion.now_unix_secs = 111;
                completion.encrypted_payload = b"stale-a".to_vec();
                let order_key = cc_lb_storage_api::cache_keepalive_order_meta_key(&key);
                let order_before = storage.get_meta_value(&order_key).await?;
                let accepted = if replacement {
                    storage
                        .replace_from_real_request_fenced(&completion, Some(completion_ticket))
                        .await?
                        .is_some()
                } else {
                    storage
                        .cancel_cache_keepalive_fenced(
                            &key,
                            Some(completion_ticket),
                            110,
                            CacheKeepaliveTerminalReason::Cancelled,
                            Some("request_failed"),
                            111,
                        )
                        .await?
                };
                let after = storage.get_cache_keepalive_session(&key).await?.unwrap();
                if accepted || after != marker {
                    failures.push(format!("{key}: stale A resolved B's marker"));
                    continue;
                }
                assert_eq!(storage.get_meta_value(&order_key).await?, order_before);
                // Even allocation after B's start must leave B's original ticket authoritative.
                let healthy = if replacement {
                    completion.encrypted_payload = b"healthy-b".to_vec();
                    storage
                        .replace_from_real_request_fenced(&completion, Some(ticket_b))
                        .await?
                        .is_some()
                } else {
                    storage
                        .cancel_cache_keepalive_fenced(
                            &key,
                            Some(ticket_b),
                            110,
                            CacheKeepaliveTerminalReason::Cancelled,
                            Some("user_turn_detected"),
                            112,
                        )
                        .await?
                };
                if !healthy {
                    failures.push(format!("{key}: B's original start ticket was rejected"));
                    continue;
                }
                let resolved = storage.get_cache_keepalive_session(&key).await?.unwrap();
                assert_eq!(resolved.running_since_unix_secs, None);
                assert_eq!(
                    resolved.generation,
                    original.generation + u64::from(replacement)
                );
                assert_eq!(
                    resolved.status,
                    if replacement {
                        CacheKeepaliveSessionStatus::Active
                    } else {
                        CacheKeepaliveSessionStatus::Terminal
                    }
                );
                assert!(
                    !storage
                        .begin_cache_keepalive_request_fenced(&key, Some(ticket_b), 113, 910)
                        .await?
                );
            }
        }
    }
    for absent in [false, true] {
        let key = format!("compatibility-{absent}");
        let request = replace_request(&key, b"compatible", 100);
        if !absent {
            storage
                .replace_from_real_request_fenced(&request, None)
                .await?;
        }
        let ticket = storage
            .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
            .await?;
        if absent {
            assert!(
                !storage
                    .begin_cache_keepalive_request_fenced(&key, Some(ticket), 100, 900)
                    .await?
            );
        }
        // Without a marker, the original ticket can insert or replace using the ordinary fence.
        let completed = storage
            .replace_from_real_request_fenced(&request, Some(ticket))
            .await?
            .unwrap();
        assert_eq!(completed.generation, if absent { 1 } else { 2 });
        assert!(
            storage
                .replace_from_real_request_fenced(&request, Some(ticket))
                .await?
                .is_none()
        );
        assert!(
            !storage
                .cancel_cache_keepalive_fenced(
                    &key,
                    Some(ticket),
                    110,
                    CacheKeepaliveTerminalReason::Cancelled,
                    Some("request_failed"),
                    111
                )
                .await?
        );
        assert_eq!(
            storage.get_cache_keepalive_session(&key).await?.unwrap(),
            completed
        );
        let cancel_ticket = storage
            .allocate_cache_keepalive_completion_ticket(&key, 100, 10_000_000)
            .await?;
        assert!(
            storage
                .cancel_cache_keepalive_fenced(
                    &key,
                    Some(cancel_ticket),
                    110,
                    CacheKeepaliveTerminalReason::Cancelled,
                    Some("request_failed"),
                    111
                )
                .await?
        );
        assert!(
            !storage
                .cancel_cache_keepalive_fenced(
                    &key,
                    Some(cancel_ticket),
                    110,
                    CacheKeepaliveTerminalReason::Cancelled,
                    Some("request_failed"),
                    112
                )
                .await?
        );
    }
    let first = replace_request("competing-first-session", b"first", 110);
    let older = storage
        .allocate_cache_keepalive_completion_ticket(&first.session_key_hash, 100, 10_000_000)
        .await?;
    assert!(
        !storage
            .begin_cache_keepalive_request_fenced(&first.session_key_hash, Some(older), 100, 900)
            .await?
    );
    let newer = storage
        .allocate_cache_keepalive_completion_ticket(&first.session_key_hash, 100, 10_000_000)
        .await?;
    assert!(
        !storage
            .begin_cache_keepalive_request_fenced(&first.session_key_hash, Some(newer), 105, 905)
            .await?
    );
    assert!(
        storage
            .replace_from_real_request_fenced(&first, Some(older))
            .await?
            .is_none()
    );
    assert_eq!(
        storage
            .replace_from_real_request_fenced(&first, Some(newer))
            .await?
            .unwrap()
            .generation,
        1
    );
    fixture.drop_schema().await?;
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

async fn append_evidence_filters_follow_ups_and_deduplicates_overlapping_cycles(
    storage: &PostgresStorage,
) -> Result<()> {
    let upstream_id = Uuid::from_u128(7);
    let cycle_id = Uuid::from_u128(8);
    let overlapping_cycle_id = Uuid::from_u128(9);
    let evidence =
        |id: &str, kind: &str, start: u64, cycle_id: Option<Uuid>| CacheKeepaliveEvidenceRow {
            session_key_hash: None,
            cycle_anchor_ms: None,
            evidence_id: id.to_owned(),
            cycle_id,
            evidence_kind: kind.to_owned(),
            request_start_ms: start,
            prefix_fingerprint: Some("fingerprint".to_owned()),
            prefix_hash: Some("prefix".to_owned()),
            prefix_policy_version: Some("policy".to_owned()),
            prefix_schema_version: Some("schema".to_owned()),
            principal_id: "principal".to_owned(),
            upstream_id,
            model: "model".to_owned(),
            ttl: CacheTtl::Ttl5m,
            hit_miss: Some("hit".to_owned()),
            cache_read_input_tokens: Some(1),
            gross_prompt_tokens: None,
            cost_micros: Some(1),
            request_ref: Some(id.to_owned()),
            event_ref: Some(id.to_owned()),
        };
    let mut invalid = evidence("invalid", "follow_up", 1_400, None);
    invalid.cache_read_input_tokens = Some(0);
    let mut unmatched = evidence("unmatched", "follow_up", 1_500, None);
    unmatched.prefix_hash = Some("other-prefix".to_owned());
    let cursor = storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 1,
                ts_ms: Some(1_000),
                event_id: Some("filtered-event".to_owned()),
                ..RequestEvent::default()
            },
            &[
                evidence("renewal", "renewal", 1_000, Some(cycle_id)),
                evidence(
                    "overlapping-renewal",
                    "renewal",
                    1_100,
                    Some(overlapping_cycle_id),
                ),
                evidence("first-follow-up", "follow_up", 1_200, None),
                evidence("second-follow-up", "follow_up", 1_300, None),
                invalid,
                unmatched,
            ],
        )
        .await?;
    assert!(cursor > 0);
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT evidence_id
         FROM cache_keepalive_evidence
         WHERE evidence_id IN ('first-follow-up', 'overlapping-renewal', 'renewal')
         ORDER BY evidence_id",
    )
    .fetch_all(storage.pool())
    .await?;
    assert_eq!(
        ids,
        vec!["first-follow-up", "overlapping-renewal", "renewal",]
    );
    sqlx::query(
        "DELETE FROM cache_keepalive_evidence
         WHERE evidence_id IN ('first-follow-up', 'overlapping-renewal', 'renewal')",
    )
    .execute(storage.pool())
    .await?;
    Ok(())
}
async fn append_evidence_deduplicates_follow_ups_across_sibling_renewals(
    storage: &PostgresStorage,
) -> Result<()> {
    let upstream_id = Uuid::from_u128(7);
    let cycle_id = Uuid::from_u128(80);
    let evidence = |id: &str, kind: &str, start: u64, prefix: &str| CacheKeepaliveEvidenceRow {
        session_key_hash: None,
        cycle_anchor_ms: None,
        evidence_id: id.to_owned(),
        cycle_id: (kind == "renewal").then_some(cycle_id),
        evidence_kind: kind.to_owned(),
        request_start_ms: start,
        prefix_fingerprint: Some("fingerprint".to_owned()),
        prefix_hash: Some(prefix.to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id,
        model: "model".to_owned(),
        ttl: CacheTtl::Ttl5m,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(1),
        gross_prompt_tokens: None,
        cost_micros: Some(1),
        request_ref: Some(id.to_owned()),
        event_ref: Some(id.to_owned()),
    };

    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 1,
                ts_ms: Some(1_000),
                event_id: Some("sibling-append-first-event".to_owned()),
                ..RequestEvent::default()
            },
            &[
                evidence("sibling-renewal-a", "renewal", 1_000, "prefix-a"),
                evidence("sibling-follow-up-a", "follow_up", 1_100, "prefix-a"),
            ],
        )
        .await?;
    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 2,
                ts_ms: Some(2_000),
                event_id: Some("sibling-append-second-event".to_owned()),
                ..RequestEvent::default()
            },
            &[
                evidence("sibling-renewal-b", "renewal", 1_050, "prefix-b"),
                evidence("sibling-follow-up-b", "follow_up", 1_200, "prefix-b"),
            ],
        )
        .await?;

    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT evidence_id
         FROM cache_keepalive_evidence
         WHERE evidence_id LIKE 'sibling-%'
         ORDER BY request_start_ms, evidence_id",
    )
    .fetch_all(storage.pool())
    .await?;
    assert_eq!(
        ids,
        vec![
            "sibling-renewal-a",
            "sibling-renewal-b",
            "sibling-follow-up-a",
        ]
    );
    sqlx::query("DELETE FROM cache_keepalive_evidence WHERE evidence_id LIKE 'sibling-%'")
        .execute(storage.pool())
        .await?;
    Ok(())
}

async fn append_evidence_rejects_duplicate_follow_up_with_long_lived_proof(
    storage: &PostgresStorage,
) -> Result<()> {
    let upstream_id = Uuid::from_u128(7);
    let cycle_id = Uuid::from_u128(82);
    let evidence = |id: &str, kind: &str, start: u64, prefix: &str| CacheKeepaliveEvidenceRow {
        session_key_hash: None,
        cycle_anchor_ms: None,
        evidence_id: id.to_owned(),
        cycle_id: (kind == "renewal").then_some(cycle_id),
        evidence_kind: kind.to_owned(),
        request_start_ms: start,
        prefix_fingerprint: Some("fingerprint".to_owned()),
        prefix_hash: Some(prefix.to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id,
        model: "model".to_owned(),
        ttl: CacheTtl::Ttl1h,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(1),
        gross_prompt_tokens: None,
        cost_micros: Some(1),
        request_ref: Some(id.to_owned()),
        event_ref: Some(id.to_owned()),
    };

    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 1,
                ts_ms: Some(3_300_001),
                event_id: Some("long-lived-anchor-event".to_owned()),
                ..RequestEvent::default()
            },
            &[evidence(
                "long-lived-renewal-a",
                "renewal",
                3_300_001,
                "prefix-a",
            )],
        )
        .await?;
    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 2,
                ts_ms: Some(3_400_000),
                event_id: Some("long-lived-proof-event".to_owned()),
                ..RequestEvent::default()
            },
            &[evidence(
                "long-lived-proof",
                "follow_up",
                3_400_000,
                "prefix-a",
            )],
        )
        .await?;
    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 3,
                ts_ms: Some(18_000_000),
                event_id: Some("long-lived-sibling-event".to_owned()),
                ..RequestEvent::default()
            },
            &[evidence(
                "long-lived-renewal-b",
                "renewal",
                18_000_000,
                "prefix-b",
            )],
        )
        .await?;
    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: 4,
                ts_ms: Some(21_500_000),
                event_id: Some("long-lived-duplicate-event".to_owned()),
                ..RequestEvent::default()
            },
            &[evidence(
                "long-lived-duplicate",
                "follow_up",
                21_500_000,
                "prefix-b",
            )],
        )
        .await?;

    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT evidence_id
         FROM cache_keepalive_evidence
         WHERE evidence_id LIKE 'long-lived-%'
         ORDER BY request_start_ms, evidence_id",
    )
    .fetch_all(storage.pool())
    .await?;
    assert_eq!(
        ids,
        vec![
            "long-lived-renewal-a",
            "long-lived-proof",
            "long-lived-renewal-b",
        ]
    );
    sqlx::query("DELETE FROM cache_keepalive_evidence WHERE evidence_id LIKE 'long-lived-%'")
        .execute(storage.pool())
        .await?;
    Ok(())
}

async fn append_evidence_waits_for_pair_advisory_lock(storage: &PostgresStorage) -> Result<()> {
    let upstream_id = Uuid::from_u128(7);
    let lock_key = format!("principal:{upstream_id}");
    let mut connection = storage.pool().acquire().await?;
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *connection)
        .await?;

    let cycle_id = Uuid::from_u128(83);
    let evidence = |id: &str, kind: &str, start: u64| CacheKeepaliveEvidenceRow {
        session_key_hash: None,
        cycle_anchor_ms: None,
        evidence_id: id.to_owned(),
        cycle_id: (kind == "renewal").then_some(cycle_id),
        evidence_kind: kind.to_owned(),
        request_start_ms: start,
        prefix_fingerprint: Some("fingerprint".to_owned()),
        prefix_hash: Some("prefix".to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id,
        model: "model".to_owned(),
        ttl: CacheTtl::Ttl5m,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(1),
        gross_prompt_tokens: None,
        cost_micros: Some(1),
        request_ref: Some(id.to_owned()),
        event_ref: Some(id.to_owned()),
    };
    let request_event = RequestEvent {
        ts: 1,
        ts_ms: Some(1_000),
        event_id: Some("advisory-lock-event".to_owned()),
        ..RequestEvent::default()
    };
    let evidence_rows = [
        evidence("advisory-lock-renewal", "renewal", 1_000),
        evidence("advisory-lock-follow-up", "follow_up", 1_100),
    ];
    let append = storage.append_request_event_with_evidence(&request_event, &evidence_rows);
    tokio::pin!(append);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut append)
            .await
            .is_err(),
        "append did not wait for the pair advisory lock"
    );

    sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *connection)
        .await?;
    append.await?;

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cache_keepalive_evidence
         WHERE evidence_id LIKE 'advisory-lock-%'",
    )
    .fetch_one(storage.pool())
    .await?;
    assert_eq!(count, 2);
    sqlx::query("DELETE FROM cache_keepalive_evidence WHERE evidence_id LIKE 'advisory-lock-%'")
        .execute(storage.pool())
        .await?;
    Ok(())
}

#[tokio::test]
async fn canonical_ttl_sql_matches_cache_ttl_seconds() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    for (persisted, ttl) in [
        ("5m", CacheTtl::Ttl5m),
        ("1h", CacheTtl::Ttl1h),
        ("30m", CacheTtl::Ttl30m),
        ("12h", CacheTtl::Ttl12h),
        ("unknown", CacheTtl::Ttl5m),
    ] {
        let millis: i64 = sqlx::query_scalar(concat!(
            "SELECT CAST(",
            cc_lb_storage_api::cache_keepalive_ttl_millis_sql!("r.ttl"),
            " AS BIGINT) FROM (SELECT $1::text AS ttl) AS r",
        ))
        .bind(persisted)
        .fetch_one(&fixture.pool)
        .await?;
        assert_eq!(millis as u64, ttl.as_secs() * 1000, "{persisted}");
    }
    fixture.drop_schema().await
}

#[tokio::test]
async fn purge_expired_preserves_canonical_ttl_windows_and_deduplicates_siblings() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let start_ms = 1_000_000_i64;
    let mut expected = Vec::new();
    for (index, (ttl, within_ms, ttl_ms)) in [
        ("5m", 300_000_i64, 300_000_i64),
        ("1h", 3_600_000, 3_600_000),
        ("30m", 600_000, 1_800_000),
        ("12h", 7_200_000, 43_200_000),
        ("unknown", 300_000, 300_000),
    ]
    .into_iter()
    .enumerate()
    {
        for (case_index, (case, offset_ms)) in [
            ("within", within_ms),
            ("boundary", ttl_ms),
            ("beyond", ttl_ms + 1),
            ("equal-start", 0),
        ]
        .into_iter()
        .enumerate()
        {
            let cycle = Uuid::from_u128(100 + index as u128 * 4 + case_index as u128);
            let prefix_a = format!("{ttl}-{case}-a");
            let prefix_b = format!("{ttl}-{case}-b");
            for (suffix, kind, at, prefix) in [
                ("renewal-a", "renewal", start_ms, &prefix_a),
                ("renewal-b", "renewal", start_ms, &prefix_b),
                ("2-duplicate", "follow_up", start_ms + offset_ms, &prefix_b),
                ("10-earliest", "follow_up", start_ms + offset_ms, &prefix_a),
            ] {
                let id = format!("{ttl}-{case}-{suffix}");
                sqlx::query(
                    "INSERT INTO cache_keepalive_evidence
                     (evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_fingerprint,
                      prefix_hash, prefix_policy_version, prefix_schema_version, principal_id,
                      upstream_id, model, ttl, hit_miss, cache_read_input_tokens, cost_micros,
                      request_ref, event_ref, created_at_ms)
                     VALUES ($1, $2, $3, $4, 'fingerprint', $5, 'policy', 'schema', 'principal',
                             $6, 'model', $7, 'hit', 1, 1, $1, $1, $4)",
                )
                .bind(&id)
                .bind((kind == "renewal").then_some(cycle))
                .bind(kind)
                .bind(at)
                .bind(prefix)
                .bind(Uuid::from_u128(7))
                .bind(ttl)
                .execute(storage.pool())
                .await?;
                if kind == "renewal"
                    || (suffix == "10-earliest" && matches!(case, "within" | "boundary"))
                {
                    expected.push(id);
                }
            }
        }
    }
    let retained_from_ms: Option<i64> =
        sqlx::query_scalar("SELECT MIN(request_start_ms) FROM cache_keepalive_evidence")
            .fetch_one(storage.pool())
            .await?;
    assert_eq!(retained_from_ms, Some(start_ms));
    assert_eq!(
        storage.purge_cache_keepalive_expired(100_000).await?,
        0,
        "evidence pruning does not change the expired-session count"
    );
    let actual: Vec<String> =
        sqlx::query_scalar("SELECT evidence_id FROM cache_keepalive_evidence ORDER BY evidence_id")
            .fetch_all(storage.pool())
            .await?;
    expected.sort();
    fixture.drop_schema().await?;
    assert_eq!(
        actual, expected,
        "inclusive TTL windows retain only the earliest matching proof per cycle"
    );
    Ok(())
}

#[tokio::test]
async fn purge_expired_protects_running_session_inserted_after_expiry_delete() -> Result<()> {
    let Some(url) = postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let fixture = Fixture::create(&url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    let result: Result<()> = async {
        storage
            .replace_from_real_request_fenced(&replace_request("expired", b"payload", 0), None)
            .await?;
        sqlx::query(
            "INSERT INTO cache_keepalive_evidence
             (evidence_id, evidence_kind, request_start_ms, principal_id, upstream_id,
              model, ttl, created_at_ms)
             VALUES ('unmatched', 'follow_up', 1000, 'principal', $1, 'model', '5m', 1000)",
        )
        .bind(Uuid::from_u128(7))
        .execute(storage.pool())
        .await?;
        sqlx::raw_sql(
            "CREATE FUNCTION notify_expiry_delete() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN
                     PERFORM pg_notify('evidence_expiry_committed', '');
                     RETURN NULL;
                 END;
             $$;
             CREATE TRIGGER notify_expiry_delete AFTER DELETE ON cache_keepalive_sessions
             FOR EACH STATEMENT EXECUTE FUNCTION notify_expiry_delete()",
        )
        .execute(storage.pool())
        .await?;
        let mut listener = sqlx::postgres::PgListener::connect_with(storage.pool()).await?;
        listener.listen("evidence_expiry_committed").await?;

        // Block the second purge statement until another connection commits a running
        // session. PostgreSQL delivers the notification only after the first commit.
        let mut writer = storage.pool().begin().await?;
        sqlx::query("LOCK TABLE meta IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *writer)
            .await?;
        let purge =
            async { Ok::<_, anyhow::Error>(storage.purge_cache_keepalive_expired(301).await?) };
        let replace = async {
            tokio::time::timeout(Duration::from_secs(5), listener.recv()).await??;
            sqlx::query(
                "INSERT INTO cache_keepalive_sessions
                 (session_key_hash, principal_id, upstream_id, generation, refresh_count,
                  first_scheduled_at, cache_anchor_at, run_at, ttl, status, enqueue_state,
                  current_job_key, encrypted_payload, expires_at, created_at, updated_at)
                 VALUES ('replacement', 'principal', $1, 1, 0, 301, 301, 301, '5m',
                         'active', 'running', 'job', decode('', 'hex'), 601, 301, 301)",
            )
            .bind(Uuid::from_u128(7))
            .execute(&mut *writer)
            .await?;
            writer.commit().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (expired, ()) = tokio::try_join!(purge, replace)?;
        assert_eq!(expired, 1);
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT evidence_id FROM cache_keepalive_evidence")
                .fetch_all(storage.pool())
                .await?;
        assert_eq!(ids, ["unmatched"]);
        Ok(())
    }
    .await;
    fixture.drop_schema().await?;
    result
}

async fn purge_expired_prunes_unmatched_and_invalid_follow_ups_without_changing_count(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "expired-evidence-session";
    let mut request = replace_request(key, b"payload", 0);
    request.cycle_id = Uuid::from_u128(8);
    let session = storage
        .replace_from_real_request_fenced(&request, None)
        .await?
        .expect("unfenced real-request replace returns session");
    storage
        .mark_cache_keepalive_enqueued(&session.session_key_hash, session.generation, 1)
        .await?;
    assert!(
        storage
            .claim_cache_keepalive_turn(&session.session_key_hash, session.generation, 2)
            .await?
    );
    let cycle_id = Uuid::from_u128(8);
    let zero_cycle_id = Uuid::from_u128(9);
    let null_cycle_id = Uuid::from_u128(10);
    for (id, cycle, kind, start, prefix_hash, read_tokens) in [
        (
            "renewal",
            Some(cycle_id),
            "renewal",
            1_000_i64,
            Some("prefix"),
            Some(1_i64),
        ),
        (
            "earliest",
            None,
            "follow_up",
            1_100,
            Some("prefix"),
            Some(1),
        ),
        ("later", None, "follow_up", 1_200, Some("prefix"), Some(1)),
        ("invalid", None, "follow_up", 1_300, Some("prefix"), Some(0)),
        (
            "zero-renewal",
            Some(zero_cycle_id),
            "renewal",
            2_000,
            Some("prefix"),
            Some(1),
        ),
        (
            "zero-only",
            None,
            "follow_up",
            2_100,
            Some("prefix"),
            Some(0),
        ),
        (
            "null-renewal",
            Some(null_cycle_id),
            "renewal",
            3_000,
            Some("prefix"),
            Some(1),
        ),
        ("null-only", None, "follow_up", 3_100, None, Some(1)),
    ] {
        sqlx::query(
            "INSERT INTO cache_keepalive_evidence
             (evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_fingerprint,
              prefix_hash, prefix_policy_version, prefix_schema_version, principal_id,
              upstream_id, model, ttl, hit_miss, cache_read_input_tokens, cost_micros,
              request_ref, event_ref, created_at_ms)
             VALUES ($1, $2, $3, $4, 'fingerprint', $5, 'policy', 'schema',
                     'principal', $6, 'model', '5m', 'hit', $7, 1, $1, $1, $4)",
        )
        .bind(id)
        .bind(cycle)
        .bind(kind)
        .bind(start)
        .bind(prefix_hash)
        .bind(Uuid::from_u128(7))
        .bind(read_tokens)
        .execute(storage.pool())
        .await?;
    }
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_evidence")
        .fetch_one(storage.pool())
        .await?;
    assert_eq!(storage.purge_cache_keepalive_expired(0).await?, 0);
    let protected: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cache_keepalive_evidence")
        .fetch_one(storage.pool())
        .await?;
    assert_eq!(protected, before);
    assert_eq!(storage.purge_cache_keepalive_expired(400).await?, 1);
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT evidence_id FROM cache_keepalive_evidence ORDER BY evidence_id")
            .fetch_all(storage.pool())
            .await?;
    assert_eq!(
        ids,
        vec!["earliest", "null-renewal", "renewal", "zero-renewal"]
    );
    Ok(())
}
async fn purge_expired_prunes_later_follow_up_across_sibling_renewals(
    storage: &PostgresStorage,
) -> Result<()> {
    let cycle_id = Uuid::from_u128(81);
    let mut request = replace_request("sibling-purge-session", b"payload", 0);
    request.cycle_id = cycle_id;
    let session = storage
        .replace_from_real_request_fenced(&request, None)
        .await?
        .expect("unfenced real-request replace returns session");
    storage
        .mark_cache_keepalive_enqueued(&session.session_key_hash, session.generation, 1)
        .await?;
    assert!(
        storage
            .claim_cache_keepalive_turn(&session.session_key_hash, session.generation, 2)
            .await?
    );

    for (id, kind, start, prefix_hash) in [
        ("sibling-purge-renewal-a", "renewal", 1_000_i64, "prefix-a"),
        ("sibling-purge-renewal-b", "renewal", 1_050, "prefix-b"),
        ("sibling-purge-earliest", "follow_up", 1_100, "prefix-a"),
        ("sibling-purge-later", "follow_up", 1_200, "prefix-b"),
    ] {
        sqlx::query(
            "INSERT INTO cache_keepalive_evidence
             (evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_fingerprint,
              prefix_hash, prefix_policy_version, prefix_schema_version, principal_id,
              upstream_id, model, ttl, hit_miss, cache_read_input_tokens, cost_micros,
              request_ref, event_ref, created_at_ms)
             VALUES ($1, $2, $3, $4, 'fingerprint', $5, 'policy', 'schema',
                     'principal', $6, 'model', '5m', 'hit', 1, 1, $1, $1, $4)",
        )
        .bind(id)
        .bind((kind == "renewal").then_some(cycle_id))
        .bind(kind)
        .bind(start)
        .bind(prefix_hash)
        .bind(Uuid::from_u128(7))
        .execute(storage.pool())
        .await?;
    }

    assert_eq!(storage.purge_cache_keepalive_expired(400).await?, 1);
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT evidence_id
         FROM cache_keepalive_evidence
         WHERE evidence_id LIKE 'sibling-purge-%'
         ORDER BY evidence_id",
    )
    .fetch_all(storage.pool())
    .await?;
    assert_eq!(
        ids,
        vec![
            "sibling-purge-earliest",
            "sibling-purge-renewal-a",
            "sibling-purge-renewal-b",
        ]
    );
    Ok(())
}

async fn purge_expired_preserves_follow_up_earliest_for_one_matching_cycle(
    storage: &PostgresStorage,
) -> Result<()> {
    let upstream_id = Uuid::from_u128(7);
    let cycle_one = Uuid::from_u128(83);
    let cycle_two = Uuid::from_u128(84);
    let mut request = replace_request("multi-cycle-purge-session", b"payload", 0);
    request.cycle_id = cycle_one;
    let session = storage
        .replace_from_real_request_fenced(&request, None)
        .await?
        .expect("unfenced real-request replace returns session");
    storage
        .mark_cache_keepalive_enqueued(&session.session_key_hash, session.generation, 1)
        .await?;
    assert!(
        storage
            .claim_cache_keepalive_turn(&session.session_key_hash, session.generation, 2)
            .await?
    );

    for (id, cycle, kind, start) in [
        (
            "multi-cycle-renewal-earlier",
            Some(cycle_two),
            "renewal",
            1_000_i64,
        ),
        ("multi-cycle-earlier-proof", None, "follow_up", 1_500),
        (
            "multi-cycle-renewal-later",
            Some(cycle_one),
            "renewal",
            2_000,
        ),
        ("multi-cycle-later-proof", None, "follow_up", 2_500),
        ("multi-cycle-claimed", None, "follow_up", 2_501),
    ] {
        sqlx::query(
            "INSERT INTO cache_keepalive_evidence
             (evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_fingerprint,
              prefix_hash, prefix_policy_version, prefix_schema_version, principal_id,
              upstream_id, model, ttl, hit_miss, cache_read_input_tokens, cost_micros,
              request_ref, event_ref, created_at_ms)
             VALUES ($1, $2, $3, $4, 'fingerprint', 'shared-prefix', 'policy', 'schema',
                     'principal', $5, 'model', '5m', 'hit', 1, 1, $1, $1, $4)",
        )
        .bind(id)
        .bind(cycle)
        .bind(kind)
        .bind(start)
        .bind(upstream_id)
        .execute(storage.pool())
        .await?;
    }

    assert_eq!(storage.purge_cache_keepalive_expired(400).await?, 1);
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT evidence_id
         FROM cache_keepalive_evidence
         WHERE evidence_id LIKE 'multi-cycle-%'
         ORDER BY request_start_ms, evidence_id",
    )
    .fetch_all(storage.pool())
    .await?;
    assert_eq!(
        ids,
        vec![
            "multi-cycle-renewal-earlier",
            "multi-cycle-earlier-proof",
            "multi-cycle-renewal-later",
            "multi-cycle-later-proof",
        ]
    );
    Ok(())
}

async fn run_conformance(url: &str) -> Result<()> {
    let fixture = Fixture::create(url).await?;
    let storage = PostgresStorage::new(fixture.pool.clone(), Arc::new(SystemClock));
    storage.initialize().await?;
    replace_from_real_request_fenced_persists_cycle_id_and_preserves_fences(&storage).await?;
    cancellation_causes_roundtrip_and_replacement_clears_them(&storage).await?;
    replace_from_real_request_bumps_generation_and_resets_counters(&storage).await?;
    replace_roundtrips_optional_accounting_key_id(&storage).await?;
    append_evidence_deduplicates_follow_ups_across_sibling_renewals(&storage).await?;
    append_evidence_rejects_duplicate_follow_up_with_long_lived_proof(&storage).await?;
    append_evidence_waits_for_pair_advisory_lock(&storage).await?;
    append_evidence_filters_follow_ups_and_deduplicates_overlapping_cycles(&storage).await?;
    purge_expired_prunes_unmatched_and_invalid_follow_ups_without_changing_count(&storage).await?;
    purge_expired_prunes_later_follow_up_across_sibling_renewals(&storage).await?;
    purge_expired_preserves_follow_up_earliest_for_one_matching_cycle(&storage).await?;
    update_payload_only_mutates_matching_pending_generation(&storage).await?;
    cache_hit_reschedule_preserves_duration_anchor_and_rejects_stale_generation(&storage).await?;
    conditional_enqueue_terminal_and_purge_are_generation_safe(&storage).await?;
    terminal_error_is_truncated_and_resets_running_enqueue_state(&storage).await?;
    recover_stale_running_requires_active_running_strictly_old_lease_and_scrubs_payload(&storage)
        .await?;
    purge_stale_pending_keeps_enqueued_work(&storage).await?;
    recover_stale_running_rejects_overflow_without_mutation(&storage).await?;
    purge_expired_uses_a_strict_cutoff_boundary(&storage).await?;
    purge_stale_pending_uses_strict_cutoff_and_state_predicates(&storage).await?;
    concurrent_recovery_counts_once_and_replacement_reschedule_preserve_latest_active_payload(
        &storage,
    )
    .await?;
    concurrent_replace_from_real_request_bumps_each_generation(&storage).await?;
    concurrent_hit_reschedule_allows_only_one_generation_cas(&storage).await?;
    concurrent_claim_allows_exactly_one_enqueued_generation_winner(&storage).await?;
    pending_claim_requires_payload_and_mark_cannot_overwrite_running(&storage).await?;
    ticketed_cancel_retires_generation_after_synthetic_refresh(&storage).await?;
    newer_ticket_replaces_terminal_generation_before_terminal_write_timestamp(&storage).await?;
    completion_tickets_preserve_active_anchor_and_legacy_timestamp_guards(&storage).await?;
    ticketed_completions_use_stable_logical_anchor_and_reject_slow_older_responses(&storage)
        .await?;

    fixture.drop_schema().await
}

async fn replace_from_real_request_fenced_persists_cycle_id_and_preserves_fences(
    storage: &PostgresStorage,
) -> Result<()> {
    let none_key = "fenced-cycle-id-none";
    let none_first_cycle_id = Uuid::from_u128(11);
    let none_second_cycle_id = Uuid::from_u128(12);
    let mut none_first_request = replace_request(none_key, b"fenced-none-first", 100);
    none_first_request.cycle_id = none_first_cycle_id;

    let none_first = storage
        .replace_from_real_request_fenced(&none_first_request, None)
        .await?
        .expect("fenced None fresh insert");
    assert_eq!(none_first.cycle_id, Some(none_first_cycle_id));
    assert_eq!(
        storage
            .get_cache_keepalive_session(none_key)
            .await?
            .expect("fenced None fresh session")
            .cycle_id,
        Some(none_first_cycle_id)
    );

    let mut none_stale_request = replace_request(none_key, b"fenced-none-stale", 99);
    none_stale_request.cycle_id = none_second_cycle_id;
    assert!(
        storage
            .replace_from_real_request_fenced(&none_stale_request, None)
            .await?
            .is_none()
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session(none_key)
            .await?
            .expect("fenced None session after stale request"),
        none_first
    );

    let mut none_replacement_request = replace_request(none_key, b"fenced-none-replacement", 101);
    none_replacement_request.cycle_id = none_second_cycle_id;
    let none_replacement = storage
        .replace_from_real_request_fenced(&none_replacement_request, None)
        .await?
        .expect("fenced None newer replacement");
    assert_eq!(none_replacement.generation, none_first.generation + 1);
    assert_eq!(none_replacement.cycle_id, Some(none_second_cycle_id));
    assert_eq!(
        storage
            .get_cache_keepalive_session(none_key)
            .await?
            .expect("fenced None replacement session"),
        none_replacement
    );

    let ticketed_key = "fenced-cycle-id-ticketed";
    let ticketed_first_cycle_id = Uuid::from_u128(21);
    let ticketed_second_cycle_id = Uuid::from_u128(22);
    let ticketed_first_ticket = storage
        .allocate_cache_keepalive_completion_ticket(ticketed_key, 100, 10_000_000)
        .await?;
    let mut ticketed_first_request = replace_request(ticketed_key, b"fenced-ticketed-first", 100);
    ticketed_first_request.cycle_id = ticketed_first_cycle_id;
    let ticketed_first = storage
        .replace_from_real_request_fenced(&ticketed_first_request, Some(ticketed_first_ticket))
        .await?
        .expect("fenced ticketed fresh insert");
    assert_eq!(ticketed_first.cycle_id, Some(ticketed_first_cycle_id));
    assert_eq!(
        storage
            .get_cache_keepalive_session(ticketed_key)
            .await?
            .expect("fenced ticketed fresh session")
            .cycle_id,
        Some(ticketed_first_cycle_id)
    );

    let mut ticketed_replay_request = replace_request(ticketed_key, b"fenced-ticketed-replay", 101);
    ticketed_replay_request.cycle_id = ticketed_second_cycle_id;
    assert!(
        storage
            .replace_from_real_request_fenced(
                &ticketed_replay_request,
                Some(ticketed_first_ticket),
            )
            .await?
            .is_none()
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session(ticketed_key)
            .await?
            .expect("fenced ticketed session after replay"),
        ticketed_first
    );
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(
                ticketed_key
            ))
            .await?
            .map(order_counters),
        Some((
            ticketed_first_ticket.sequence,
            ticketed_first_ticket.sequence
        ))
    );

    let ticketed_replacement_ticket = storage
        .allocate_cache_keepalive_completion_ticket(ticketed_key, 100, 10_000_000)
        .await?;
    let mut ticketed_stale_request = replace_request(ticketed_key, b"fenced-ticketed-stale", 99);
    ticketed_stale_request.cycle_id = ticketed_second_cycle_id;
    assert!(
        storage
            .replace_from_real_request_fenced(
                &ticketed_stale_request,
                Some(ticketed_replacement_ticket),
            )
            .await?
            .is_none()
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session(ticketed_key)
            .await?
            .expect("fenced ticketed session after stale request"),
        ticketed_first
    );
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(
                ticketed_key
            ))
            .await?
            .map(order_counters),
        Some((
            ticketed_replacement_ticket.sequence,
            ticketed_first_ticket.sequence
        ))
    );

    let mut ticketed_replacement_request =
        replace_request(ticketed_key, b"fenced-ticketed-replacement", 101);
    ticketed_replacement_request.cycle_id = ticketed_second_cycle_id;
    let ticketed_replacement = storage
        .replace_from_real_request_fenced(
            &ticketed_replacement_request,
            Some(ticketed_replacement_ticket),
        )
        .await?
        .expect("fenced ticketed newer replacement");
    assert_eq!(
        ticketed_replacement.generation,
        ticketed_first.generation + 1
    );
    assert_eq!(
        ticketed_replacement.cycle_id,
        Some(ticketed_second_cycle_id)
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session(ticketed_key)
            .await?
            .expect("fenced ticketed replacement session"),
        ticketed_replacement
    );
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(
                ticketed_key
            ))
            .await?
            .map(order_counters),
        Some((
            ticketed_replacement_ticket.sequence,
            ticketed_replacement_ticket.sequence
        ))
    );

    let healthy = storage
        .replace_from_real_request_fenced(&replace_request("fenced-healthy", b"healthy", 200), None)
        .await?
        .expect("unfenced real-request replace returns session");
    assert_eq!(healthy.cycle_id, Some(Uuid::nil()));
    Ok(())
}

async fn replace_from_real_request_bumps_generation_and_resets_counters(
    storage: &PostgresStorage,
) -> Result<()> {
    let first = storage
        .replace_from_real_request_fenced(
            &replace_request("replace-session", b"ciphertext-one", 100),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    let second = storage
        .replace_from_real_request_fenced(
            &replace_request("replace-session", b"ciphertext-two", 200),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");

    assert_eq!(first.generation, 1);
    assert_eq!(second.generation, 2);
    assert_eq!(second.refresh_count, 0);
    assert_eq!(second.first_scheduled_at_unix_secs, 200);
    assert_eq!(second.cache_anchor_at_unix_secs, 200);
    assert_eq!(second.run_at_unix_secs, 470);
    assert_eq!(
        second.current_job_key,
        cache_keepalive_job_key("replace-session", 2)
    );
    assert_eq!(second.encrypted_payload, b"ciphertext-two");
    Ok(())
}

async fn replace_roundtrips_optional_accounting_key_id(storage: &PostgresStorage) -> Result<()> {
    let with_key = CacheKeepaliveReplaceRequest {
        accounting_key_id: Some("key-live-123".to_owned()),
        ..replace_request("keyed-session", b"ciphertext-with-key", 100)
    };
    let without_key = replace_request("unkeyed-session", b"ciphertext-without-key", 110);

    let with_key = storage
        .replace_from_real_request_fenced(&with_key, None)
        .await?
        .expect("unfenced real-request replace returns session");
    let without_key = storage
        .replace_from_real_request_fenced(&without_key, None)
        .await?
        .expect("unfenced real-request replace returns session");

    assert_eq!(with_key.accounting_key_id.as_deref(), Some("key-live-123"));
    assert_eq!(without_key.accounting_key_id, None);

    // This conformance suite shares one schema across steps. Terminalize these
    // sessions so they do not linger as active+pending rows and inflate the
    // global count asserted by purge_stale_pending_keeps_enqueued_work.
    for (session_key_hash, generation) in [
        ("keyed-session", with_key.generation),
        ("unkeyed-session", without_key.generation),
    ] {
        assert!(
            storage
                .mark_cache_keepalive_terminal(
                    session_key_hash,
                    generation,
                    CacheKeepaliveTerminalReason::Cancelled,
                    None,
                    120,
                )
                .await?
        );
    }
    Ok(())
}

async fn update_payload_only_mutates_matching_pending_generation(
    storage: &PostgresStorage,
) -> Result<()> {
    let record = storage
        .replace_from_real_request_fenced(
            &replace_request("payload-session", b"pending-placeholder", 100),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");

    assert!(
        !storage
            .update_cache_keepalive_payload("payload-session", record.generation + 1, b"stale", 101)
            .await?
    );
    assert!(
        storage
            .update_cache_keepalive_payload(
                "payload-session",
                record.generation,
                b"ciphertext",
                102
            )
            .await?
    );

    let updated = storage
        .get_cache_keepalive_session("payload-session")
        .await?
        .expect("row exists");
    assert_eq!(updated.encrypted_payload, b"ciphertext");
    assert_eq!(updated.enqueue_state, CacheKeepaliveEnqueueState::Pending);

    assert!(
        storage
            .mark_cache_keepalive_enqueued("payload-session", record.generation, 103)
            .await?
    );
    assert!(
        !storage
            .update_cache_keepalive_payload("payload-session", record.generation, b"late", 104)
            .await?
    );
    Ok(())
}

async fn cache_hit_reschedule_preserves_duration_anchor_and_rejects_stale_generation(
    storage: &PostgresStorage,
) -> Result<()> {
    let original = storage
        .replace_from_real_request_fenced(
            &replace_request("hit-session", b"ciphertext-one", 100),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");

    let stale = storage
        .reschedule_after_cache_hit(&CacheKeepaliveHitRefreshRequest {
            session_key_hash: "hit-session".to_owned(),
            generation: original.generation + 1,
            cache_anchor_at_unix_secs: 150,
            run_at_unix_secs: 420,
            expires_at_unix_secs: 450,
            encrypted_payload: None,
            now_unix_secs: 151,
        })
        .await?;
    assert!(stale.is_none());

    let updated = storage
        .reschedule_after_cache_hit(&CacheKeepaliveHitRefreshRequest {
            session_key_hash: "hit-session".to_owned(),
            generation: original.generation,
            cache_anchor_at_unix_secs: 150,
            run_at_unix_secs: 420,
            expires_at_unix_secs: 450,
            encrypted_payload: None,
            now_unix_secs: 151,
        })
        .await?
        .expect("row updated");

    assert_eq!(updated.generation, 2);
    assert_eq!(updated.refresh_count, 1);
    assert_eq!(updated.first_scheduled_at_unix_secs, 100);
    assert_eq!(updated.cache_anchor_at_unix_secs, 150);
    assert_eq!(updated.run_at_unix_secs, 420);
    assert_eq!(updated.encrypted_payload, b"ciphertext-one");
    let migrated = storage
        .reschedule_after_cache_hit(&CacheKeepaliveHitRefreshRequest {
            session_key_hash: "hit-session".to_owned(),
            generation: updated.generation,
            cache_anchor_at_unix_secs: 151,
            run_at_unix_secs: 421,
            expires_at_unix_secs: 451,
            encrypted_payload: Some(b"compressed-ciphertext".to_vec()),
            now_unix_secs: 152,
        })
        .await?
        .expect("row migrated");
    assert_eq!(migrated.generation, 3);
    assert_eq!(migrated.refresh_count, 2);
    assert_eq!(migrated.encrypted_payload, b"compressed-ciphertext");
    Ok(())
}

async fn conditional_enqueue_terminal_and_purge_are_generation_safe(
    storage: &PostgresStorage,
) -> Result<()> {
    let record = storage
        .replace_from_real_request_fenced(
            &replace_request("terminal-session", b"ciphertext", 50),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");

    assert!(
        storage
            .mark_cache_keepalive_enqueued("terminal-session", record.generation, 101)
            .await?
    );
    assert!(
        !storage
            .mark_cache_keepalive_terminal(
                "terminal-session",
                record.generation + 1,
                CacheKeepaliveTerminalReason::CacheMiss,
                None,
                102,
            )
            .await?
    );
    assert!(
        storage
            .mark_cache_keepalive_terminal(
                "terminal-session",
                record.generation,
                CacheKeepaliveTerminalReason::CacheMiss,
                None,
                102,
            )
            .await?
    );
    let terminal = storage
        .get_cache_keepalive_session("terminal-session")
        .await?
        .expect("terminal row exists");
    assert!(terminal.encrypted_payload.is_empty());
    assert_eq!(terminal.expires_at_unix_secs, 102 + 7 * 24 * 60 * 60);

    let removed = storage.purge_cache_keepalive_expired(351).await?;
    assert_eq!(removed, 0);
    assert!(
        storage
            .get_cache_keepalive_session("terminal-session")
            .await?
            .is_some()
    );
    sqlx::query(
        "UPDATE cache_keepalive_sessions SET expires_at = 350 WHERE session_key_hash = 'terminal-session'",
    )
    .execute(storage.pool())
    .await?;
    let removed = storage.purge_cache_keepalive_expired(351).await?;
    assert_eq!(removed, 1);
    assert!(
        storage
            .get_cache_keepalive_session("terminal-session")
            .await?
            .is_none()
    );
    Ok(())
}

async fn terminal_error_is_truncated_and_resets_running_enqueue_state(
    storage: &PostgresStorage,
) -> Result<()> {
    let record = storage
        .replace_from_real_request_fenced(
            &replace_request("terminal-error-session", b"ciphertext", 400),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    storage
        .mark_cache_keepalive_enqueued(&record.session_key_hash, record.generation, 401)
        .await?;
    storage
        .claim_cache_keepalive_turn(&record.session_key_hash, record.generation, 402)
        .await?;
    let error = "é".repeat(300);
    storage
        .mark_cache_keepalive_terminal(
            &record.session_key_hash,
            record.generation,
            CacheKeepaliveTerminalReason::DispatchError,
            Some(&error),
            403,
        )
        .await?;
    let terminal = storage
        .get_cache_keepalive_session(&record.session_key_hash)
        .await?
        .expect("terminal session exists");
    let persisted_error = terminal.error.as_deref().expect("terminal error exists");
    assert_eq!(persisted_error.len(), 512);
    assert_eq!(persisted_error.chars().count(), 256);
    assert_eq!(terminal.enqueue_state, CacheKeepaliveEnqueueState::Pending);

    let cancelled = storage
        .replace_from_real_request_fenced(
            &replace_request("cancelled-session", b"ciphertext", 410),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    storage
        .mark_cache_keepalive_enqueued(&cancelled.session_key_hash, cancelled.generation, 411)
        .await?;
    storage
        .claim_cache_keepalive_turn(&cancelled.session_key_hash, cancelled.generation, 412)
        .await?;
    storage
        .cancel_cache_keepalive_fenced(
            &cancelled.session_key_hash,
            None,
            410,
            CacheKeepaliveTerminalReason::Cancelled,
            None,
            413,
        )
        .await?;
    let cancelled = storage
        .get_cache_keepalive_session(&cancelled.session_key_hash)
        .await?
        .expect("cancelled session exists");
    assert_eq!(cancelled.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert_eq!(cancelled.error, None);

    let latest = storage
        .replace_from_real_request_fenced(
            &replace_request("latest-session", b"ciphertext", 420),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    storage
        .mark_cache_keepalive_enqueued(&latest.session_key_hash, latest.generation, 421)
        .await?;
    storage
        .claim_cache_keepalive_turn(&latest.session_key_hash, latest.generation, 422)
        .await?;
    storage
        .mark_cache_keepalive_terminal(
            &latest.session_key_hash,
            latest.generation,
            CacheKeepaliveTerminalReason::Cancelled,
            None,
            423,
        )
        .await?;
    let latest = storage
        .get_cache_keepalive_session(&latest.session_key_hash)
        .await?
        .expect("latest session exists");
    assert_eq!(latest.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert_eq!(latest.error, None);

    let active = storage
        .replace_from_real_request_fenced(
            &replace_request("reschedule-session", b"ciphertext", 430),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    sqlx::query(
        "UPDATE cache_keepalive_sessions SET error = $1 WHERE session_key_hash = $2 AND generation = $3",
    )
    .bind("stale error")
    .bind(&active.session_key_hash)
    .bind(i64::try_from(active.generation)?)
    .execute(storage.pool())
    .await?;
    let refreshed = storage
        .reschedule_after_cache_hit(&hit_request(&active.session_key_hash, active.generation))
        .await?
        .expect("rescheduled session exists");
    assert_eq!(refreshed.error, None);
    Ok(())
}

async fn recover_stale_running_requires_active_running_strictly_old_lease_and_scrubs_payload(
    storage: &PostgresStorage,
) -> Result<()> {
    let cutoff = 200;
    let now = 500;
    let mut before = Vec::new();

    for (key, status, enqueue_state, lease) in [
        ("stale-running", "active", "running", Some(199_i64)),
        ("exact-cutoff", "active", "running", Some(200)),
        ("fresh-running", "active", "running", Some(201)),
        ("null-lease", "active", "running", None),
        ("pending", "active", "pending", Some(199)),
        ("enqueued", "active", "enqueued", Some(199)),
        ("terminal", "terminal", "running", Some(199)),
    ] {
        let mut request = replace_request(key, b"ciphertext", 100);
        request.accounting_key_id = Some(format!("accounting-{key}"));
        storage
            .replace_from_real_request_fenced(&request, None)
            .await?;
        request.now_unix_secs = 101;
        storage
            .replace_from_real_request_fenced(&request, None)
            .await?;

        sqlx::query(
            "UPDATE cache_keepalive_sessions
             SET status = $1, enqueue_state = $2, running_since_unix_secs = $3, error = $4
             WHERE session_key_hash = $5",
        )
        .bind(status)
        .bind(enqueue_state)
        .bind(lease)
        .bind("previous error")
        .bind(key)
        .execute(storage.pool())
        .await?;
        before.push(
            storage
                .get_cache_keepalive_session(key)
                .await?
                .expect("seeded session exists"),
        );
    }

    let affected = storage
        .recover_cache_keepalive_stale_running(cutoff, now)
        .await?;
    assert!(
        affected >= 1,
        "the seeded stale running session must be recovered"
    );

    let mut expected = before.remove(0);
    let recovered = storage
        .get_cache_keepalive_session(&expected.session_key_hash)
        .await?
        .expect("recovered session remains persisted");
    assert_eq!(recovered.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(
        recovered.terminal_reason,
        Some(CacheKeepaliveTerminalReason::Stale)
    );
    assert_eq!(recovered.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert_eq!(
        recovered.error.as_deref(),
        Some("keepalive renewal timed out while running")
    );
    assert_eq!(recovered.running_since_unix_secs, None);
    assert!(recovered.encrypted_payload.is_empty());
    assert_eq!(recovered.updated_at_unix_secs, now);
    assert_eq!(recovered.generation, expected.generation);
    assert_eq!(recovered.current_job_key, expected.current_job_key);

    expected.status = CacheKeepaliveSessionStatus::Terminal;
    expected.terminal_reason = Some(CacheKeepaliveTerminalReason::Stale);
    expected.enqueue_state = CacheKeepaliveEnqueueState::Pending;
    expected.error = Some("keepalive renewal timed out while running".to_owned());
    expected.running_since_unix_secs = None;
    expected.encrypted_payload.clear();
    expected.updated_at_unix_secs = now;
    assert_eq!(recovered, expected, "unrelated session fields must survive");

    for control in before {
        let persisted = storage
            .get_cache_keepalive_session(&control.session_key_hash)
            .await?
            .expect("noncandidate remains persisted");
        assert_eq!(
            persisted, control,
            "noncandidates must retain their payload, identity, and all other fields"
        );
    }
    storage
        .recover_cache_keepalive_stale_running(cutoff, now + 1)
        .await?;

    for key in [
        "stale-running",
        "exact-cutoff",
        "fresh-running",
        "null-lease",
        "pending",
        "enqueued",
        "terminal",
    ] {
        sqlx::query("DELETE FROM cache_keepalive_sessions WHERE session_key_hash = $1")
            .bind(key)
            .execute(storage.pool())
            .await?;
    }
    Ok(())
}

async fn purge_stale_pending_keeps_enqueued_work(storage: &PostgresStorage) -> Result<()> {
    delete_sessions(storage, &["stale-pending", "old-enqueued"]).await?;
    let pending = storage
        .replace_from_real_request_fenced(
            &replace_request("stale-pending", b"ciphertext", 100),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    let enqueued = storage
        .replace_from_real_request_fenced(
            &replace_request("old-enqueued", b"ciphertext", 110),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    assert!(
        storage
            .mark_cache_keepalive_enqueued("old-enqueued", enqueued.generation, 111)
            .await?
    );

    let removed = storage.purge_cache_keepalive_stale_pending(112).await?;

    assert_eq!(pending.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    assert!(
        removed >= 1,
        "the seeded stale pending session must be purged"
    );
    assert!(
        storage
            .get_cache_keepalive_session("stale-pending")
            .await?
            .is_none()
    );
    assert!(
        storage
            .get_cache_keepalive_session("old-enqueued")
            .await?
            .is_some()
    );
    delete_sessions(storage, &["stale-pending", "old-enqueued"]).await
}

async fn delete_sessions(storage: &PostgresStorage, keys: &[&str]) -> Result<()> {
    for key in keys {
        sqlx::query("DELETE FROM cache_keepalive_sessions WHERE session_key_hash = $1")
            .bind(key)
            .execute(storage.pool())
            .await?;
    }
    Ok(())
}

async fn recover_stale_running_rejects_overflow_without_mutation(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "adapter-overflow";
    delete_sessions(storage, &[key]).await?;
    let record = storage
        .replace_from_real_request_fenced(&replace_request(key, b"overflow", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    assert!(
        storage
            .mark_cache_keepalive_enqueued(key, record.generation, 110)
            .await?
    );
    assert!(
        storage
            .claim_cache_keepalive_turn(key, record.generation, 150)
            .await?
    );
    let before = storage
        .get_cache_keepalive_session(key)
        .await?
        .expect("running session exists");

    for (cutoff, now) in [(200, u64::MAX), (u64::MAX, 500)] {
        assert!(
            storage
                .recover_cache_keepalive_stale_running(cutoff, now)
                .await
                .is_err(),
            "out-of-range recovery timestamp must be rejected"
        );
        assert_eq!(
            storage
                .get_cache_keepalive_session(key)
                .await?
                .expect("session remains"),
            before,
            "overflow rejection must not mutate persisted state"
        );
    }
    delete_sessions(storage, &[key]).await
}

async fn purge_expired_uses_a_strict_cutoff_boundary(storage: &PostgresStorage) -> Result<()> {
    let keys = [
        "adapter-expired-before",
        "adapter-expired-exact",
        "adapter-expired-future",
    ];
    delete_sessions(storage, &keys).await?;
    for (key, now) in [
        ("adapter-expired-before", 99),
        ("adapter-expired-exact", 100),
        ("adapter-expired-future", 101),
    ] {
        storage
            .replace_from_real_request_fenced(&replace_request(key, b"expiry", now), None)
            .await?;
    }

    let removed = storage.purge_cache_keepalive_expired(400).await?;
    assert!(
        removed >= 1,
        "the seeded before-cutoff session must be purged"
    );
    assert!(
        storage
            .get_cache_keepalive_session(keys[0])
            .await?
            .is_none()
    );
    assert!(
        storage
            .get_cache_keepalive_session(keys[1])
            .await?
            .is_some(),
        "expiry equal to cutoff must not be purged"
    );
    assert!(
        storage
            .get_cache_keepalive_session(keys[2])
            .await?
            .is_some()
    );
    let removed = storage.purge_cache_keepalive_expired(401).await?;
    assert!(
        removed >= 1,
        "the seeded exact-cutoff session must be purged after advancing the cutoff"
    );
    assert!(
        storage
            .get_cache_keepalive_session(keys[1])
            .await?
            .is_none()
    );
    assert!(
        storage
            .get_cache_keepalive_session(keys[2])
            .await?
            .is_some()
    );
    delete_sessions(storage, &keys).await
}

async fn purge_stale_pending_uses_strict_cutoff_and_state_predicates(
    storage: &PostgresStorage,
) -> Result<()> {
    let keys = [
        "adapter-pending-stale",
        "adapter-pending-exact",
        "adapter-running-old",
        "adapter-terminal-old",
        "adapter-enqueued-old",
    ];
    delete_sessions(storage, &keys).await?;
    for key in keys {
        storage
            .replace_from_real_request_fenced(&replace_request(key, b"pending", 100), None)
            .await?;
    }
    for (key, status, enqueue_state, lease, updated_at) in [
        ("adapter-pending-stale", "active", "pending", None, 199_i64),
        ("adapter-pending-exact", "active", "pending", None, 200_i64),
        (
            "adapter-running-old",
            "active",
            "running",
            Some(199_i64),
            199_i64,
        ),
        ("adapter-terminal-old", "terminal", "pending", None, 199_i64),
        ("adapter-enqueued-old", "active", "enqueued", None, 199_i64),
    ] {
        sqlx::query(
            "UPDATE cache_keepalive_sessions
             SET status = $1, enqueue_state = $2, running_since_unix_secs = $3, updated_at = $4
             WHERE session_key_hash = $5",
        )
        .bind(status)
        .bind(enqueue_state)
        .bind(lease)
        .bind(updated_at)
        .bind(key)
        .execute(storage.pool())
        .await?;
    }

    let removed = storage.purge_cache_keepalive_stale_pending(200).await?;
    assert!(
        removed >= 1,
        "the seeded stale pending session must be purged"
    );
    assert!(
        storage
            .get_cache_keepalive_session(keys[0])
            .await?
            .is_none()
    );
    for (key, expected_status, expected_enqueue_state) in [
        (
            "adapter-pending-exact",
            CacheKeepaliveSessionStatus::Active,
            CacheKeepaliveEnqueueState::Pending,
        ),
        (
            "adapter-running-old",
            CacheKeepaliveSessionStatus::Active,
            CacheKeepaliveEnqueueState::Running,
        ),
        (
            "adapter-terminal-old",
            CacheKeepaliveSessionStatus::Terminal,
            CacheKeepaliveEnqueueState::Pending,
        ),
        (
            "adapter-enqueued-old",
            CacheKeepaliveSessionStatus::Active,
            CacheKeepaliveEnqueueState::Enqueued,
        ),
    ] {
        let persisted = storage
            .get_cache_keepalive_session(key)
            .await?
            .expect("excluded state remains persisted");
        assert_eq!(persisted.status, expected_status);
        assert_eq!(persisted.enqueue_state, expected_enqueue_state);
    }
    delete_sessions(storage, &keys).await
}

async fn concurrent_recovery_counts_once_and_replacement_reschedule_preserve_latest_active_payload(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "adapter-concurrent-recovery";
    let latest_key = "adapter-latest-before-recovery";
    delete_sessions(storage, &[key, latest_key]).await?;
    let storage = Arc::new(storage.clone());
    let running = storage
        .replace_from_real_request_fenced(&replace_request(key, b"concurrent-running", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    assert!(
        storage
            .mark_cache_keepalive_enqueued(key, running.generation, 110)
            .await?
    );
    assert!(
        storage
            .claim_cache_keepalive_turn(key, running.generation, 150)
            .await?
    );
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let first = tokio::spawn({
        let storage = Arc::clone(&storage);
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            storage
                .recover_cache_keepalive_stale_running(200, 500)
                .await
        }
    });
    let second = tokio::spawn({
        let storage = Arc::clone(&storage);
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            storage
                .recover_cache_keepalive_stale_running(200, 500)
                .await
        }
    });
    let (first, second) = tokio::try_join!(first, second)?;
    let first = first?;
    let second = second?;
    assert!(
        first + second >= 1,
        "the seeded stale running session must be recovered"
    );
    let recovered = storage
        .get_cache_keepalive_session(key)
        .await?
        .expect("recovered concurrent session exists");
    assert_eq!(recovered.status, CacheKeepaliveSessionStatus::Terminal);
    assert!(recovered.encrypted_payload.is_empty());

    let previous = storage
        .replace_from_real_request_fenced(
            &replace_request(latest_key, b"previous-generation", 100),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    assert!(
        storage
            .mark_cache_keepalive_enqueued(latest_key, previous.generation, 110)
            .await?
    );
    assert!(
        storage
            .claim_cache_keepalive_turn(latest_key, previous.generation, 150)
            .await?
    );
    let latest = storage
        .replace_from_real_request_fenced(
            &replace_request(latest_key, b"latest-before-recovery", 600),
            None,
        )
        .await?
        .expect("unfenced real-request replace returns session");
    let refreshed = storage
        .reschedule_after_cache_hit(&CacheKeepaliveHitRefreshRequest {
            session_key_hash: latest_key.to_owned(),
            generation: latest.generation,
            cache_anchor_at_unix_secs: 650,
            run_at_unix_secs: 920,
            expires_at_unix_secs: 950,
            encrypted_payload: Some(b"latest-rescheduled-payload".to_vec()),
            now_unix_secs: 650,
        })
        .await?
        .expect("latest active generation remains");
    assert_eq!(refreshed.generation, latest.generation + 1);
    assert_eq!(refreshed.encrypted_payload, b"latest-rescheduled-payload");
    assert_eq!(refreshed.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(refreshed.enqueue_state, CacheKeepaliveEnqueueState::Pending);
    storage
        .recover_cache_keepalive_stale_running(700, 800)
        .await?;
    assert_eq!(
        storage
            .get_cache_keepalive_session(latest_key)
            .await?
            .expect("latest exists"),
        refreshed
    );
    delete_sessions(&storage, &[key, latest_key]).await
}

async fn concurrent_replace_from_real_request_bumps_each_generation(
    storage: &PostgresStorage,
) -> Result<()> {
    let session_key_hash = "concurrent-replace";
    let original = storage
        .replace_from_real_request_fenced(&replace_request(session_key_hash, b"init", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    assert_eq!(original.generation, 1);
    let barrier = Arc::new(tokio::sync::Barrier::new(2));

    let first = tokio::spawn({
        let storage = storage.clone();
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            storage
                .replace_from_real_request_fenced(
                    &replace_request(session_key_hash, b"first", 110),
                    None,
                )
                .await
        }
    });
    let second = tokio::spawn({
        let storage = storage.clone();
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            // Use the same cache_anchor_at as `first` because unfenced
            // `replace_from_real_request_fenced(..., None)` enforces
            // `cache_anchor_at <= EXCLUDED.cache_anchor_at` and rejects
            // older writes if a newer timestamp commits first.
            storage
                .replace_from_real_request_fenced(
                    &replace_request(session_key_hash, b"second", 110),
                    None,
                )
                .await
        }
    });

    let (first, second) = tokio::try_join!(first, second)?;
    let mut generations = vec![
        first?.expect("first session").generation,
        second?.expect("second session").generation,
    ];
    generations.sort_unstable();
    assert_eq!(generations, [2, 3]);
    let final_record = storage
        .get_cache_keepalive_session(session_key_hash)
        .await?
        .expect("row exists");
    assert_eq!(final_record.generation, 3);
    assert_eq!(
        final_record.current_job_key,
        cache_keepalive_job_key(session_key_hash, 3)
    );
    Ok(())
}

async fn concurrent_hit_reschedule_allows_only_one_generation_cas(
    storage: &PostgresStorage,
) -> Result<()> {
    let session_key_hash = "concurrent-hit-cas";
    let original = storage
        .replace_from_real_request_fenced(&replace_request(session_key_hash, b"init", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    let barrier = Arc::new(tokio::sync::Barrier::new(2));

    let first = tokio::spawn({
        let storage = storage.clone();
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            storage
                .reschedule_after_cache_hit(&hit_request(session_key_hash, original.generation))
                .await
        }
    });
    let second = tokio::spawn({
        let storage = storage.clone();
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            storage
                .reschedule_after_cache_hit(&hit_request(session_key_hash, original.generation))
                .await
        }
    });

    let (first, second) = tokio::try_join!(first, second)?;
    let first = first?;
    let second = second?;
    assert_eq!(first.is_some() as u8 + second.is_some() as u8, 1);
    let winner = first.or(second).expect("one CAS succeeds");
    assert_eq!(winner.generation, 2);
    let final_record = storage
        .get_cache_keepalive_session(session_key_hash)
        .await?
        .expect("row exists");
    assert_eq!(final_record.generation, 2);
    assert_eq!(final_record.refresh_count, 1);
    Ok(())
}

async fn pending_claim_requires_payload_and_mark_cannot_overwrite_running(
    storage: &PostgresStorage,
) -> Result<()> {
    let session_key_hash = "pending-claim-payload";
    let record = storage
        .replace_from_real_request_fenced(&replace_request(session_key_hash, b"", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    assert!(
        !storage
            .claim_cache_keepalive_turn(session_key_hash, record.generation, 101)
            .await?
    );
    assert!(
        storage
            .update_cache_keepalive_payload(
                session_key_hash,
                record.generation,
                b"ciphertext",
                102,
            )
            .await?
    );
    assert!(
        storage
            .claim_cache_keepalive_turn(session_key_hash, record.generation, 103)
            .await?
    );
    let claimed = storage
        .get_cache_keepalive_session(session_key_hash)
        .await?
        .expect("running session exists");
    assert_eq!(claimed.enqueue_state, CacheKeepaliveEnqueueState::Running);
    assert_eq!(claimed.running_since_unix_secs, Some(103));
    assert!(
        !storage
            .mark_cache_keepalive_enqueued(session_key_hash, record.generation, 104)
            .await?
    );
    let unchanged = storage
        .get_cache_keepalive_session(session_key_hash)
        .await?
        .expect("running session remains");
    assert_eq!(unchanged.enqueue_state, CacheKeepaliveEnqueueState::Running);
    assert_eq!(unchanged.running_since_unix_secs, Some(103));
    Ok(())
}

async fn concurrent_claim_allows_exactly_one_enqueued_generation_winner(
    storage: &PostgresStorage,
) -> Result<()> {
    let session_key_hash = "concurrent-claim-cas";
    let record = storage
        .replace_from_real_request_fenced(&replace_request(session_key_hash, b"init", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    assert!(
        storage
            .mark_cache_keepalive_enqueued(session_key_hash, record.generation, 101)
            .await?
    );
    let barrier = Arc::new(tokio::sync::Barrier::new(2));

    let first = tokio::spawn({
        let storage = storage.clone();
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            storage
                .claim_cache_keepalive_turn(session_key_hash, record.generation, 200)
                .await
        }
    });
    let second = tokio::spawn({
        let storage = storage.clone();
        let barrier = Arc::clone(&barrier);
        async move {
            barrier.wait().await;
            storage
                .claim_cache_keepalive_turn(session_key_hash, record.generation, 200)
                .await
        }
    });

    let (first, second) = tokio::try_join!(first, second)?;
    let first = first?;
    let second = second?;
    assert_eq!(u8::from(first) + u8::from(second), 1);

    let claimed = storage
        .get_cache_keepalive_session(session_key_hash)
        .await?
        .expect("session exists");
    assert_eq!(claimed.enqueue_state, CacheKeepaliveEnqueueState::Running);
    assert_eq!(claimed.running_since_unix_secs, Some(200));
    Ok(())
}

async fn ticketed_completions_use_stable_logical_anchor_and_reject_slow_older_responses(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "ticketed-stable-logical-anchor";
    let original = storage
        .replace_from_real_request_fenced(&replace_request(key, b"original-prefix", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    let replacement_ticket = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await?;
    let refreshed = storage
        .reschedule_after_cache_hit(&CacheKeepaliveHitRefreshRequest {
            session_key_hash: key.to_owned(),
            generation: original.generation,
            cache_anchor_at_unix_secs: 371,
            run_at_unix_secs: 641,
            expires_at_unix_secs: 671,
            encrypted_payload: None,
            now_unix_secs: 371,
        })
        .await?
        .expect("refreshed generation");
    assert_eq!(refreshed.first_scheduled_at_unix_secs, 100);
    let active = storage
        .replace_from_real_request_fenced(
            &replace_request(key, b"new-real-prefix", 370),
            Some(replacement_ticket),
        )
        .await?
        .expect("real logical anchor is newer despite older sliding anchor");
    assert_eq!(active.first_scheduled_at_unix_secs, 370);
    assert_eq!(active.cache_anchor_at_unix_secs, 370);
    assert_eq!(active.generation, refreshed.generation + 1);

    let cancel_ticket = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await?;
    assert!(
        !storage
            .cancel_cache_keepalive_fenced(
                key,
                Some(cancel_ticket),
                369,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                400,
            )
            .await?
    );
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(key))
            .await?
            .map(order_counters),
        Some((2, 1))
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session(key)
            .await?
            .expect("protected real generation exists"),
        active
    );
    assert!(
        storage
            .cancel_cache_keepalive_fenced(
                key,
                Some(cancel_ticket),
                372,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                400,
            )
            .await?
    );
    let terminal = storage
        .get_cache_keepalive_session(key)
        .await?
        .expect("logical cancellation fence exists");
    assert_eq!(terminal.first_scheduled_at_unix_secs, 372);
    assert_eq!(terminal.cache_anchor_at_unix_secs, 370);

    let newer_ticket = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await?;
    assert!(
        storage
            .replace_from_real_request_fenced(
                &replace_request(key, b"slow-old-prefix", 371),
                Some(newer_ticket),
            )
            .await?
            .is_none()
    );
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(key))
            .await?
            .map(order_counters),
        Some((3, 2))
    );
    let replacement = storage
        .replace_from_real_request_fenced(
            &replace_request(key, b"new-post-compaction-prefix", 373),
            Some(newer_ticket),
        )
        .await?
        .expect("newer logical anchor reactivates terminal state");
    assert_eq!(replacement.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(replacement.first_scheduled_at_unix_secs, 373);
    assert_eq!(replacement.generation, terminal.generation + 1);
    assert_eq!(replacement.encrypted_payload, b"new-post-compaction-prefix");
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(key))
            .await?
            .map(order_counters),
        Some((3, 3))
    );
    Ok(())
}

async fn ticketed_cancel_retires_generation_after_synthetic_refresh(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "ticketed-compaction-after-hit";
    let original = storage
        .replace_from_real_request_fenced(&replace_request(key, b"old-prefix", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    let ticket = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await?;
    assert_eq!(ticket.sequence, 1);
    let refreshed = storage
        .reschedule_after_cache_hit(&CacheKeepaliveHitRefreshRequest {
            session_key_hash: key.to_owned(),
            generation: original.generation,
            cache_anchor_at_unix_secs: 371,
            run_at_unix_secs: 641,
            expires_at_unix_secs: 671,
            encrypted_payload: None,
            now_unix_secs: 371,
        })
        .await?
        .expect("refreshed generation");

    assert!(
        storage
            .cancel_cache_keepalive_fenced(
                key,
                Some(ticket),
                370,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                400,
            )
            .await?
    );
    let terminal = storage
        .get_cache_keepalive_session(key)
        .await?
        .expect("terminal generation exists");
    assert_eq!(terminal.generation, refreshed.generation);
    assert_eq!(terminal.status, CacheKeepaliveSessionStatus::Terminal);
    assert_eq!(terminal.cache_anchor_at_unix_secs, 371);
    assert_eq!(terminal.first_scheduled_at_unix_secs, 370);
    assert_eq!(terminal.updated_at_unix_secs, 400);
    assert!(terminal.encrypted_payload.is_empty());
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(key))
            .await?
            .map(order_counters),
        Some((1, 1))
    );
    assert!(
        !storage
            .cancel_cache_keepalive_fenced(
                key,
                Some(ticket),
                401,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                401,
            )
            .await?
    );
    Ok(())
}

async fn newer_ticket_replaces_terminal_generation_before_terminal_write_timestamp(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "ticketed-post-compaction-completion";
    let original = storage
        .replace_from_real_request_fenced(&replace_request(key, b"old-prefix", 100), None)
        .await?
        .expect("unfenced real-request replace returns session");
    let cancelled_ticket = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await?;
    assert!(
        storage
            .cancel_cache_keepalive_fenced(
                key,
                Some(cancelled_ticket),
                100,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                103,
            )
            .await?
    );
    let newer_ticket = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await?;
    assert_eq!(newer_ticket.sequence, cancelled_ticket.sequence + 1);
    let active = storage
        .replace_from_real_request_fenced(
            &replace_request(key, b"post-compaction-prefix", 102),
            Some(newer_ticket),
        )
        .await?
        .expect("newer ticket supersedes terminal write timestamp");
    assert_eq!(active.generation, original.generation + 1);
    assert_eq!(active.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(active.cache_anchor_at_unix_secs, 102);
    assert_eq!(active.encrypted_payload, b"post-compaction-prefix");
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(key))
            .await?
            .map(order_counters),
        Some((2, 2))
    );
    assert!(
        storage
            .replace_from_real_request_fenced(
                &replace_request(key, b"obsolete-completion-prefix", 200),
                Some(cancelled_ticket),
            )
            .await?
            .is_none()
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session(key)
            .await?
            .expect("post-compaction generation exists"),
        active
    );
    Ok(())
}

async fn completion_tickets_preserve_active_anchor_and_legacy_timestamp_guards(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "ticketed-active-and-legacy-guards";
    let original = storage
        .replace_from_real_request_fenced(&replace_request(key, b"newer-active-prefix", 371), None)
        .await?
        .expect("unfenced real-request replace returns session");
    let ticket = storage
        .allocate_cache_keepalive_completion_ticket(key, 100, 10_000_000)
        .await?;
    for expected_ticket in [None, Some(ticket)] {
        assert!(
            storage
                .replace_from_real_request_fenced(
                    &replace_request(key, b"older-prefix", 370),
                    expected_ticket,
                )
                .await?
                .is_none()
        );
    }
    assert!(
        !storage
            .cancel_cache_keepalive_fenced(
                key,
                None,
                370,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                400,
            )
            .await?
    );
    assert_eq!(
        storage
            .get_cache_keepalive_session(key)
            .await?
            .expect("active generation exists"),
        original
    );
    assert_eq!(
        storage
            .get_meta_value(&cc_lb_storage_api::cache_keepalive_order_meta_key(key))
            .await?
            .map(order_counters),
        Some((1, 0))
    );
    assert!(
        storage
            .cancel_cache_keepalive_fenced(
                key,
                None,
                371,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                400,
            )
            .await?
    );
    assert!(
        storage
            .replace_from_real_request_fenced(
                &replace_request(key, b"stale-terminal-prefix", 399),
                None,
            )
            .await?
            .is_none()
    );
    assert!(
        storage
            .replace_from_real_request_fenced(
                &replace_request(key, b"older-logical-prefix", 370),
                Some(ticket),
            )
            .await?
            .is_none()
    );
    let replacement = storage
        .replace_from_real_request_fenced(
            &replace_request(key, b"logically-newer-prefix", 371),
            Some(ticket),
        )
        .await?
        .expect("same ticket can replace at the logical boundary");
    assert_eq!(replacement.generation, original.generation + 1);
    assert_eq!(replacement.status, CacheKeepaliveSessionStatus::Active);
    assert_eq!(replacement.encrypted_payload, b"logically-newer-prefix");
    Ok(())
}

fn replace_request(
    session_key_hash: &str,
    payload: &[u8],
    now: u64,
) -> CacheKeepaliveReplaceRequest {
    CacheKeepaliveReplaceRequest {
        session_key_hash: session_key_hash.to_owned(),
        principal_id: "principal".to_owned(),
        upstream_id: Uuid::from_u128(7),
        cycle_id: Uuid::nil(),
        ttl: CacheTtl::Ttl5m,
        cache_anchor_at_unix_secs: now,
        run_at_unix_secs: now + 270,
        expires_at_unix_secs: now + 300,
        encrypted_payload: payload.to_vec(),
        accounting_key_id: None,
        display_reason: "agent-in-turn".to_owned(),
        config_snapshot: cc_lb_storage_api::CacheKeepaliveConfigSnapshot {
            refresh_lead_time_5m_secs: 30,
            refresh_lead_time_1h_secs: 300,
            max_refreshes_per_session: 12,
            max_total_duration_secs: 14_400,
            snapshot_max_bytes: 524_288,
        },
        now_unix_secs: now,
    }
}

fn hit_request(session_key_hash: &str, generation: u64) -> CacheKeepaliveHitRefreshRequest {
    CacheKeepaliveHitRefreshRequest {
        session_key_hash: session_key_hash.to_owned(),
        generation,
        cache_anchor_at_unix_secs: 150,
        run_at_unix_secs: 420,
        expires_at_unix_secs: 450,
        encrypted_payload: None,
        now_unix_secs: 151,
    }
}

struct Fixture {
    isolated: crate::pg_test_support::IsolatedPg,
    pool: PgPool,
}

impl Fixture {
    async fn create(url: &str) -> Result<Self> {
        let isolated = crate::pg_test_support::IsolatedPg::create_templated(url).await?;
        let pool = match isolated.pool(4).await {
            Ok(pool) => pool,
            Err(error) => {
                let _ = isolated.drop().await;
                return Err(error);
            }
        };
        Ok(Self { isolated, pool })
    }

    async fn drop_schema(self) -> Result<()> {
        self.pool.close().await;
        self.isolated.drop().await
    }
}

async fn cancellation_causes_roundtrip_and_replacement_clears_them(
    storage: &PostgresStorage,
) -> Result<()> {
    let key = "cancel-cause-roundtrip";
    for (index, reason) in [
        None,
        Some("new_request"),
        Some("user_turn_detected"),
        Some("snapshot_too_large"),
        Some("cached_prefix_too_small"),
        Some("zero_token_renewal_unsupported"),
    ]
    .into_iter()
    .enumerate()
    {
        let now = 100 + index as u64 * 10;
        let active = storage
            .replace_from_real_request_fenced(&replace_request(key, b"prefix", now), None)
            .await?
            .expect("unfenced real-request replace returns session");
        assert_eq!(active.cancel_reason, None);
        assert!(
            storage
                .cancel_cache_keepalive_fenced(
                    key,
                    None,
                    now,
                    CacheKeepaliveTerminalReason::Cancelled,
                    reason,
                    now + 1
                )
                .await?
        );
        let terminal = storage
            .get_cache_keepalive_session(key)
            .await?
            .expect("session");
        assert_eq!(terminal.cancel_reason.as_deref(), reason);
        assert_eq!(
            terminal.terminal_reason,
            Some(CacheKeepaliveTerminalReason::Cancelled)
        );
        assert!(
            !storage
                .cancel_cache_keepalive_fenced(
                    key,
                    None,
                    now,
                    CacheKeepaliveTerminalReason::Cancelled,
                    Some("new_request"),
                    now + 2
                )
                .await?
        );
        assert_eq!(
            storage
                .get_cache_keepalive_session(key)
                .await?
                .expect("session")
                .cancel_reason
                .as_deref(),
            reason,
            "a stale cancellation cannot change the cause"
        );
    }
    Ok(())
}
