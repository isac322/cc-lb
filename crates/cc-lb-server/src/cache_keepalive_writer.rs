//! Holds keep-alive payloads in memory before storing them.
//!
//! Most sessions send another request soon after a response, which makes the
//! payload just captured useless. Holding it briefly avoids storing megabytes
//! that nothing reads. The session row stays the source of truth: it is written
//! at once, and storing a held payload fails if any replica replaced or
//! cancelled that generation in the meantime.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_engine::cache_keepalive::CacheKeepaliveEnqueueError;
use cc_lb_scheduler::error::SchedulerError;
use cc_lb_scheduler::jobs::cache_keepalive::CacheKeepaliveJob;
use cc_lb_scheduler::worker::{AdaptiveJob, SchedulerPushTask};
use cc_lb_storage_api::{CacheKeepaliveSessionStore, CacheKeepaliveTerminalReason, Storage};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tokio_util::task::task_tracker::TaskTrackerToken;

use crate::cache_keepalive_enqueuer::{CacheKeepaliveTaskPusher, cache_keepalive_enqueue_error};

/// Memory held payloads may use before the oldest are stored early.
const MAX_HELD_BYTES: usize = 64 << 20;
/// Memory for every payload not yet stored: held, waiting for a write slot, or
/// being written. Payloads beyond it are dropped, so stalled storage cannot
/// exhaust the replica's memory.
const MAX_PENDING_BYTES: usize = 128 << 20;
/// Bounds the connections used when many held payloads fall due together, as
/// they do at shutdown.
const MAX_CONCURRENT_HELD_WRITES: usize = 4;

pub(crate) struct PayloadWrite {
    pub encrypted_payload: Vec<u8>,
    pub job: CacheKeepaliveJob,
    pub run_at_unix_secs: u64,
}

impl PayloadWrite {
    fn bytes(&self) -> usize {
        self.encrypted_payload.capacity() + size_of::<HeldPayload>()
    }
}

struct HeldPayload {
    id: u64,
    write: PayloadWrite,
    reservation: OwnedSemaphorePermit,
    /// Ends the hold early.
    release: CancellationToken,
    released: bool,
}

/// At most one payload per session. IDs increase, so the lowest is the oldest.
#[derive(Default)]
struct HeldPayloads {
    by_session: HashMap<String, HeldPayload>,
    /// Bytes of the payloads not yet released.
    unreleased_bytes: usize,
    next_id: u64,
}

impl HeldPayloads {
    /// Releases the oldest payloads when the rest exceed `MAX_HELD_BYTES`.
    fn insert(
        &mut self,
        write: PayloadWrite,
        reservation: OwnedSemaphorePermit,
        release: CancellationToken,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let session = write.job.session_key_hash.clone();
        if let Some(superseded) = self.id(&session) {
            self.take(&session, superseded);
        }
        self.unreleased_bytes += write.bytes();
        self.by_session.insert(
            session,
            HeldPayload {
                id,
                write,
                reservation,
                release,
                released: false,
            },
        );
        while self.unreleased_bytes > MAX_HELD_BYTES {
            let Some(oldest) = self
                .by_session
                .values_mut()
                .filter(|held| !held.released)
                .min_by_key(|held| held.id)
            else {
                break;
            };
            oldest.released = true;
            oldest.release.cancel();
            self.unreleased_bytes -= oldest.write.bytes();
        }
        id
    }

    fn id(&self, session_key_hash: &str) -> Option<u64> {
        self.by_session.get(session_key_hash).map(|held| held.id)
    }

    fn take(&mut self, session_key_hash: &str, id: u64) -> Option<HeldPayload> {
        if self.id(session_key_hash)? != id {
            return None;
        }
        let held = self.by_session.remove(session_key_hash)?;
        if !held.released {
            self.unreleased_bytes -= held.write.bytes();
        }
        Some(held)
    }
}

pub(crate) struct PayloadWriter {
    storage: Arc<dyn Storage>,
    pusher: Arc<dyn CacheKeepaliveTaskPusher>,
    clock: ClockHandle,
    max_hold: Duration,
    shutdown: CancellationToken,
    held: Mutex<HeldPayloads>,
    pending_bytes: Arc<Semaphore>,
    held_writes: Semaphore,
    tasks: TaskTracker,
}

impl PayloadWriter {
    pub(crate) fn new(
        storage: Arc<dyn Storage>,
        pusher: Arc<dyn CacheKeepaliveTaskPusher>,
        clock: ClockHandle,
        max_hold: Duration,
        shutdown: CancellationToken,
    ) -> Self {
        Self {
            storage,
            pusher,
            clock,
            max_hold,
            shutdown,
            held: Mutex::default(),
            pending_bytes: Arc::new(Semaphore::new(MAX_PENDING_BYTES)),
            held_writes: Semaphore::new(MAX_CONCURRENT_HELD_WRITES),
            tasks: TaskTracker::new(),
        }
    }

    /// Keeps `finish` waiting while the caller prepares a write.
    pub(crate) fn track(&self) -> TaskTrackerToken {
        self.tasks.token()
    }

    /// Stores the payload now or after a hold of at most half the time left
    /// until its renewal. During shutdown nothing is held. Never waits for the
    /// storage of other payloads.
    ///
    /// Callers must submit one session's generations in order. The engine holds
    /// the session's shard lock from replacing the session row to this call.
    pub(crate) async fn submit(
        self: &Arc<Self>,
        write: PayloadWrite,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        let session_key_hash = write.job.session_key_hash.clone();
        if let Some(superseded) = self.held_id(&session_key_hash) {
            self.discard(&session_key_hash, superseded);
        }
        let Some(reservation) = self.reserve(write.bytes()) else {
            return self.drop_over_limit(write).await;
        };
        let remaining = write
            .run_at_unix_secs
            .saturating_sub(unix_secs(self.clock.now()));
        let hold = self.max_hold.min(Duration::from_secs(remaining / 2));
        if hold.is_zero() || self.shutdown.is_cancelled() {
            return if self.store(write, reservation).await? {
                Ok(())
            } else {
                Err(cache_keepalive_enqueue_error(
                    "cache keepalive generation changed before payload update",
                ))
            };
        }

        let release = self.shutdown.child_token();
        let id = self.held().insert(write, reservation, release.clone());
        let this = Arc::clone(self);
        self.tasks.spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(hold) => {}
                () = release.cancelled() => {}
            }
            this.store_held(&session_key_hash, id).await;
        });
        Ok(())
    }

    /// A payload larger than the whole limit is accepted only on its own.
    fn reserve(&self, bytes: usize) -> Option<OwnedSemaphorePermit> {
        let permits = u32::try_from(bytes.min(MAX_PENDING_BYTES)).ok()?;
        Arc::clone(&self.pending_bytes)
            .try_acquire_many_owned(permits)
            .ok()
    }

    /// Ends the session's renewals instead of leaving a row without a job.
    async fn drop_over_limit(&self, write: PayloadWrite) -> Result<(), CacheKeepaliveEnqueueError> {
        const REASON: &str = "cache keepalive payload dropped: storage is too slow and the replica's pending payload limit is reached";
        let job = write.job;
        drop(write.encrypted_payload);
        CacheKeepaliveSessionStore::mark_cache_keepalive_terminal(
            self.storage.as_ref(),
            &job.session_key_hash,
            job.generation,
            CacheKeepaliveTerminalReason::DispatchError,
            Some(REASON),
            unix_secs(self.clock.now()),
        )
        .await
        .map_err(cache_keepalive_enqueue_error)?;
        Err(cache_keepalive_enqueue_error(REASON))
    }

    /// Identifies the payload currently held for a session. Read it before a
    /// cancellation so `discard` cannot drop a payload submitted after it.
    pub(crate) fn held_id(&self, session_key_hash: &str) -> Option<u64> {
        self.held().id(session_key_hash)
    }

    pub(crate) fn discard(&self, session_key_hash: &str, id: u64) {
        self.held().take(session_key_hash, id);
    }

    /// Waits for the writes that the shutdown token released.
    pub(crate) async fn finish(&self, budget: Duration) {
        self.tasks.close();
        if tokio::time::timeout(budget, self.tasks.wait())
            .await
            .is_err()
        {
            tracing::warn!(
                target: "cache_keepalive",
                unfinished = self.tasks.len(),
                "shutdown ended before every cache keepalive payload was stored; those sessions stop renewing until their next request"
            );
        }
    }

    fn held(&self) -> MutexGuard<'_, HeldPayloads> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Takes the payload only once it can be written, so a newer request can
    /// still discard it while it waits.
    async fn store_held(&self, session_key_hash: &str, id: u64) {
        let _permit = self.held_writes.acquire().await;
        let held = self.held().take(session_key_hash, id);
        let Some(HeldPayload {
            write, reservation, ..
        }) = held
        else {
            return;
        };
        // An expired session row can be deleted and recreated with the same
        // generation, which would then accept this payload.
        if unix_secs(self.clock.now()) >= write.job.expires_at_unix_secs {
            return;
        }
        let generation = write.job.generation;
        match self.store(write, reservation).await {
            Ok(true) => {}
            Ok(false) => tracing::debug!(
                target: "cache_keepalive",
                session_key_hash,
                generation,
                "held cache keepalive payload was superseded"
            ),
            Err(error) => tracing::warn!(
                target: "cache_keepalive",
                session_key_hash,
                generation,
                %error,
                "storing a held cache keepalive payload failed"
            ),
        }
    }

    /// Stores the payload and schedules its renewal. Returns `false` when the
    /// generation is no longer waiting for a payload.
    async fn store(
        &self,
        write: PayloadWrite,
        reservation: OwnedSemaphorePermit,
    ) -> Result<bool, CacheKeepaliveEnqueueError> {
        let PayloadWrite {
            encrypted_payload,
            job,
            run_at_unix_secs,
        } = write;
        let session_key_hash = job.session_key_hash.clone();
        let generation = job.generation;
        let now_unix_secs = unix_secs(self.clock.now());
        if !CacheKeepaliveSessionStore::update_cache_keepalive_payload(
            self.storage.as_ref(),
            &session_key_hash,
            generation,
            &encrypted_payload,
            now_unix_secs,
        )
        .await
        .map_err(cache_keepalive_enqueue_error)?
        {
            return Ok(false);
        }
        drop(encrypted_payload);
        drop(reservation);
        let idempotency_key = job.idempotency_key();
        let task = SchedulerPushTask {
            args: AdaptiveJob::CacheKeepalive(job),
            idempotency_key: Some(idempotency_key),
            run_at_unix_secs: Some(run_at_unix_secs),
            max_attempts: Some(1),
        };
        match self.pusher.push_cache_keepalive_task(task).await {
            Ok(()) | Err(SchedulerError::Conflict(_)) => {
                // If a worker claimed, rescheduled, or terminated this generation first,
                // the pending-only guard makes this producer mark a no-op.
                CacheKeepaliveSessionStore::mark_cache_keepalive_enqueued(
                    self.storage.as_ref(),
                    &session_key_hash,
                    generation,
                    now_unix_secs,
                )
                .await
                .map_err(cache_keepalive_enqueue_error)?;
                Ok(true)
            }
            Err(error) => {
                tracing::warn!(
                    target: "cache_keepalive",
                    %session_key_hash,
                    generation,
                    terminal_reason = CacheKeepaliveTerminalReason::DispatchError.as_str(),
                    error = %error,
                    "cache keepalive initial enqueue failed"
                );
                CacheKeepaliveSessionStore::mark_cache_keepalive_terminal(
                    self.storage.as_ref(),
                    &session_key_hash,
                    generation,
                    CacheKeepaliveTerminalReason::DispatchError,
                    Some(&error.to_string()),
                    now_unix_secs,
                )
                .await
                .map_err(cache_keepalive_enqueue_error)?;
                Err(cache_keepalive_enqueue_error(error))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(session: &str, generation: u64, bytes: usize) -> PayloadWrite {
        PayloadWrite {
            encrypted_payload: vec![0; bytes],
            job: CacheKeepaliveJob {
                session_key_hash: session.to_owned(),
                generation,
                principal_id: "principal".to_owned(),
                upstream_id: uuid::Uuid::nil(),
                ttl: cc_lb_storage_api::CacheTtl::Ttl5m,
                cache_anchor_at_unix_secs: 0,
                expires_at_unix_secs: 300,
                refresh_delay_secs: 270,
                max_refreshes: 1,
                max_total_duration_secs: 600,
                traceparent: None,
            },
            run_at_unix_secs: 270,
        }
    }

    struct ReportingPusher(tokio::sync::mpsc::UnboundedSender<String>);

    #[async_trait::async_trait]
    impl CacheKeepaliveTaskPusher for ReportingPusher {
        async fn push_cache_keepalive_task(
            &self,
            task: SchedulerPushTask<AdaptiveJob>,
        ) -> cc_lb_scheduler::error::Result<()> {
            let AdaptiveJob::CacheKeepalive(job) = task.args else {
                panic!("expected a cache keepalive job");
            };
            let _ = self.0.send(job.session_key_hash);
            Ok(())
        }
    }

    async fn session(storage: &dyn Storage, name: &str) {
        CacheKeepaliveSessionStore::replace_from_real_request_fenced(
            storage,
            &cc_lb_storage_api::CacheKeepaliveReplaceRequest {
                session_key_hash: name.to_owned(),
                principal_id: "principal".to_owned(),
                accounting_key_id: None,
                upstream_id: uuid::Uuid::nil(),
                cycle_id: uuid::Uuid::nil(),
                cache_anchor_at_unix_secs: 0,
                ttl: cc_lb_storage_api::CacheTtl::Ttl5m,
                run_at_unix_secs: 270,
                expires_at_unix_secs: 300,
                encrypted_payload: Vec::new(),
                display_reason: "test".to_owned(),
                config_snapshot: cc_lb_storage_api::CacheKeepaliveConfigSnapshot {
                    refresh_lead_time_5m_secs: 30,
                    refresh_lead_time_1h_secs: 300,
                    max_refreshes_per_session: 1,
                    max_total_duration_secs: 600,
                    snapshot_max_bytes: 524_288,
                },
                now_unix_secs: 0,
            },
            None,
        )
        .await
        .unwrap()
        .expect("session row");
    }

    struct WriterFixture {
        _dir: tempfile::TempDir,
        storage: Arc<dyn Storage>,
        clock: Arc<cc_lb_clock::TestClock>,
        pushed: tokio::sync::mpsc::UnboundedReceiver<String>,
        shutdown: CancellationToken,
        writer: Arc<PayloadWriter>,
    }

    async fn fixture() -> WriterFixture {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(0));
        let url = format!("sqlite://{}", dir.path().join("held.sqlite").display());
        let storage = cc_lb_storage_sqlite::open_sqlite(&url, clock.clone())
            .await
            .unwrap();
        let storage: Arc<dyn Storage> = Arc::new(storage);
        storage.initialize().await.unwrap();
        let (sender, pushed) = tokio::sync::mpsc::unbounded_channel();
        let shutdown = CancellationToken::new();
        let writer = Arc::new(PayloadWriter::new(
            Arc::clone(&storage),
            Arc::new(ReportingPusher(sender)),
            clock.clone(),
            Duration::from_secs(120),
            shutdown.clone(),
        ));
        WriterFixture {
            _dir: dir,
            storage,
            clock,
            pushed,
            shutdown,
            writer,
        }
    }

    async fn pushed(fixture: &mut WriterFixture) -> Option<String> {
        tokio::time::timeout(Duration::from_secs(10), fixture.pushed.recv())
            .await
            .expect("a renewal is scheduled")
    }

    #[tokio::test]
    async fn a_replaced_or_discarded_payload_frees_its_memory() {
        let fixture = fixture().await;
        for generation in 1..=2 {
            let write = write("a", generation, 1 << 20);
            fixture.writer.submit(write).await.unwrap();
        }
        let id = fixture.writer.held_id("a").unwrap();
        assert_eq!(
            fixture.writer.pending_bytes.available_permits(),
            MAX_PENDING_BYTES - write("a", 2, 1 << 20).bytes()
        );

        fixture.writer.discard("a", id);

        assert_eq!(fixture.writer.held().unreleased_bytes, 0);
        assert_eq!(
            fixture.writer.pending_bytes.available_permits(),
            MAX_PENDING_BYTES
        );
    }

    #[tokio::test]
    async fn stalled_storage_neither_blocks_callers_nor_exceeds_the_limit() {
        let mut fixture = fixture().await;
        // Two of these fit in the held limit and four in the pending limit.
        let bytes = (MAX_HELD_BYTES / 2) - 1_024;
        for name in ["a", "b", "c", "d", "e"] {
            session(fixture.storage.as_ref(), name).await;
        }
        let stalled = fixture
            .writer
            .held_writes
            .acquire_many(MAX_CONCURRENT_HELD_WRITES as u32)
            .await
            .unwrap();
        for name in ["a", "b", "c", "d"] {
            fixture.writer.submit(write(name, 1, bytes)).await.unwrap();
        }
        assert!(fixture.writer.submit(write("e", 1, bytes)).await.is_err());
        let dropped = fixture.storage.get_cache_keepalive_session("e").await;
        assert_eq!(
            dropped.unwrap().unwrap().terminal_reason,
            Some(CacheKeepaliveTerminalReason::DispatchError)
        );
        assert!(fixture.pushed.try_recv().is_err());

        // Once storage recovers, only the oldest are stored early.
        drop(stalled);
        let mut stored = [pushed(&mut fixture).await, pushed(&mut fixture).await];
        stored.sort();
        assert_eq!(stored, [Some("a".to_owned()), Some("b".to_owned())]);
        assert!(fixture.writer.held_id("c").is_some());
        assert!(fixture.writer.held_id("d").is_some());
    }

    #[tokio::test]
    async fn an_expired_payload_is_not_stored() {
        let mut fixture = fixture().await;
        session(fixture.storage.as_ref(), "a").await;
        fixture.writer.submit(write("a", 1, 10)).await.unwrap();

        fixture.clock.set_unix_secs(300);
        fixture.shutdown.cancel();
        fixture.writer.finish(Duration::from_secs(10)).await;

        assert!(fixture.pushed.try_recv().is_err());
        assert!(fixture.writer.held_id("a").is_none());
    }
}
