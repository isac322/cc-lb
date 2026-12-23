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
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tokio_util::task::task_tracker::TaskTrackerToken;

use crate::cache_keepalive_enqueuer::{CacheKeepaliveTaskPusher, cache_keepalive_enqueue_error};

/// Memory held payloads may use before the oldest are stored early.
const MAX_HELD_BYTES: usize = 64 << 20;
/// Bounds the connections used when many held payloads fall due together, as
/// they do at shutdown.
const MAX_CONCURRENT_HELD_WRITES: usize = 4;

pub(crate) struct PayloadWrite {
    pub encrypted_payload: Vec<u8>,
    pub job: CacheKeepaliveJob,
    pub run_at_unix_secs: u64,
}

impl PayloadWrite {
    fn held_bytes(&self) -> usize {
        self.encrypted_payload.capacity() + size_of::<Self>()
    }
}

/// At most one payload per session. IDs increase, so the lowest is the oldest.
#[derive(Default)]
struct HeldPayloads {
    by_session: HashMap<String, (u64, PayloadWrite)>,
    bytes: usize,
    next_id: u64,
}

impl HeldPayloads {
    fn insert(&mut self, write: PayloadWrite) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.bytes += write.held_bytes();
        let session = write.job.session_key_hash.clone();
        if let Some((_, replaced)) = self.by_session.insert(session, (id, write)) {
            self.bytes -= replaced.held_bytes();
        }
        id
    }

    fn id(&self, session_key_hash: &str) -> Option<u64> {
        self.by_session.get(session_key_hash).map(|(id, _)| *id)
    }

    fn take(&mut self, session_key_hash: &str, id: u64) -> Option<PayloadWrite> {
        if self.id(session_key_hash)? != id {
            return None;
        }
        let (_, write) = self.by_session.remove(session_key_hash)?;
        self.bytes -= write.held_bytes();
        Some(write)
    }

    fn take_oldest(&mut self) -> Option<PayloadWrite> {
        let (session, id) = self
            .by_session
            .iter()
            .min_by_key(|(_, (id, _))| *id)
            .map(|(session, (id, _))| (session.clone(), *id))?;
        self.take(&session, id)
    }
}

pub(crate) struct PayloadWriter {
    storage: Arc<dyn Storage>,
    pusher: Arc<dyn CacheKeepaliveTaskPusher>,
    clock: ClockHandle,
    max_hold: Duration,
    shutdown: CancellationToken,
    held: Mutex<HeldPayloads>,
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
            held_writes: Semaphore::new(MAX_CONCURRENT_HELD_WRITES),
            tasks: TaskTracker::new(),
        }
    }

    /// Keeps `finish` waiting while the caller prepares a write.
    pub(crate) fn track(&self) -> TaskTrackerToken {
        self.tasks.token()
    }

    /// Stores the payload now or after a hold of at most half the time left
    /// until its renewal. During shutdown nothing is held.
    ///
    /// Callers must submit one session's generations in order.
    pub(crate) async fn submit(
        self: &Arc<Self>,
        write: PayloadWrite,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        let remaining = write
            .run_at_unix_secs
            .saturating_sub(unix_secs(self.clock.now()));
        let hold = self.max_hold.min(Duration::from_secs(remaining / 2));
        if hold.is_zero() || self.shutdown.is_cancelled() || write.held_bytes() > MAX_HELD_BYTES {
            return if self.store(write).await? {
                Ok(())
            } else {
                Err(cache_keepalive_enqueue_error(
                    "cache keepalive generation changed before payload update",
                ))
            };
        }

        let session_key_hash = write.job.session_key_hash.clone();
        let id = self.insert_with_room(write).await;
        let this = Arc::clone(self);
        self.tasks.spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(hold) => {}
                () = this.shutdown.cancelled() => {}
            }
            this.store_held(|held| held.take(&session_key_hash, id))
                .await;
        });
        Ok(())
    }

    /// Stores the oldest payloads until the new one fits, so callers wait when
    /// storage cannot keep up.
    async fn insert_with_room(&self, write: PayloadWrite) -> u64 {
        let session_key_hash = write.job.session_key_hash.clone();
        let bytes = write.held_bytes();
        if let Some(superseded) = self.held_id(&session_key_hash) {
            self.discard(&session_key_hash, superseded);
        }
        loop {
            {
                let mut held = self.held();
                if held.bytes + bytes <= MAX_HELD_BYTES {
                    return held.insert(write);
                }
            }
            self.store_held(|held| {
                (held.bytes + bytes > MAX_HELD_BYTES)
                    .then(|| held.take_oldest())
                    .flatten()
            })
            .await;
        }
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

    /// Takes a payload only once it can be written. Until then it counts
    /// toward the memory cap and a newer request can still discard it.
    async fn store_held(&self, take: impl FnOnce(&mut HeldPayloads) -> Option<PayloadWrite>) {
        let _permit = self.held_writes.acquire().await;
        let write = take(&mut self.held());
        let Some(write) = write else {
            return;
        };
        // An expired session row can be deleted and recreated with the same
        // generation, which would then accept this payload.
        if unix_secs(self.clock.now()) >= write.job.expires_at_unix_secs {
            return;
        }
        let session_key_hash = write.job.session_key_hash.clone();
        let generation = write.job.generation;
        match self.store(write).await {
            Ok(true) => {}
            Ok(false) => tracing::debug!(
                target: "cache_keepalive",
                %session_key_hash,
                generation,
                "held cache keepalive payload was superseded"
            ),
            Err(error) => tracing::warn!(
                target: "cache_keepalive",
                %session_key_hash,
                generation,
                %error,
                "storing a held cache keepalive payload failed"
            ),
        }
    }

    /// Stores the payload and schedules its renewal. Returns `false` when the
    /// generation is no longer waiting for a payload.
    async fn store(&self, write: PayloadWrite) -> Result<bool, CacheKeepaliveEnqueueError> {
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

    #[test]
    fn accounting_follows_replacement_and_removal() {
        let mut held = HeldPayloads::default();
        let first = held.insert(write("a", 1, 10_000));
        let second = held.insert(write("a", 2, 100));

        assert_eq!(held.bytes, write("a", 2, 100).held_bytes());
        assert!(held.take("a", first).is_none(), "a stale ID takes nothing");
        assert_eq!(held.take("a", second).unwrap().job.generation, 2);
        assert_eq!(held.bytes, 0);
    }

    /// Accepts payloads only when the test releases them.
    struct GatedPusher(Semaphore, tokio::sync::mpsc::UnboundedSender<String>);

    #[async_trait::async_trait]
    impl CacheKeepaliveTaskPusher for GatedPusher {
        async fn push_cache_keepalive_task(
            &self,
            task: SchedulerPushTask<AdaptiveJob>,
        ) -> cc_lb_scheduler::error::Result<()> {
            let AdaptiveJob::CacheKeepalive(job) = task.args else {
                panic!("expected a cache keepalive job");
            };
            let _ = self.1.send(job.session_key_hash);
            self.0.acquire().await.unwrap().forget();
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
        pusher: Arc<GatedPusher>,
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
        let pusher = Arc::new(GatedPusher(Semaphore::new(0), sender));
        let shutdown = CancellationToken::new();
        let writer = Arc::new(PayloadWriter::new(
            Arc::clone(&storage),
            pusher.clone(),
            clock.clone(),
            Duration::from_secs(120),
            shutdown.clone(),
        ));
        WriterFixture {
            _dir: dir,
            storage,
            clock,
            pusher,
            pushed,
            shutdown,
            writer,
        }
    }

    #[tokio::test]
    async fn payloads_waiting_for_slow_storage_stay_within_the_memory_cap() {
        let mut fixture = fixture().await;
        let bytes = MAX_HELD_BYTES / 4;
        for name in ["a", "b", "c", "d"] {
            session(fixture.storage.as_ref(), name).await;
        }
        for name in ["a", "b", "c"] {
            fixture.writer.submit(write(name, 1, bytes)).await.unwrap();
        }

        // The fourth payload does not fit until the oldest one is stored.
        let submit = tokio::spawn({
            let writer = Arc::clone(&fixture.writer);
            async move { writer.submit(write("d", 1, bytes)).await }
        });
        assert_eq!(fixture.pushed.recv().await.as_deref(), Some("a"));
        assert!(!submit.is_finished(), "the submitter waits for storage");
        assert!(fixture.writer.held().bytes <= MAX_HELD_BYTES);

        fixture.pusher.0.add_permits(4);
        submit.await.unwrap().unwrap();
        assert!(fixture.writer.held().bytes <= MAX_HELD_BYTES);
        assert_eq!(fixture.writer.held().by_session.len(), 3);
    }

    #[tokio::test]
    async fn an_expired_payload_is_not_stored() {
        let mut fixture = fixture().await;
        session(fixture.storage.as_ref(), "a").await;
        fixture.pusher.0.add_permits(1);
        fixture.writer.submit(write("a", 1, 10)).await.unwrap();

        fixture.clock.set_unix_secs(300);
        fixture.shutdown.cancel();
        fixture.writer.finish(Duration::from_secs(10)).await;

        assert!(fixture.pushed.try_recv().is_err());
        assert_eq!(fixture.writer.held().bytes, 0);
    }
}
