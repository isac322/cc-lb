use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use cc_lb_clock::{Clock, SystemClock, unix_millis};
use cc_lb_control::{
    PromptCacheObservationEnqueueError, PromptCacheObservationSinkLike, gemini_cache::GeminiIndex,
};
use cc_lb_observability::{
    cache_observation_dropped_reason, inc_cache_observation_dropped,
    inc_cache_observation_write_failed,
};
use cc_lb_storage_api::{
    GeminiCacheHint, PromptCacheObservationRecord, PromptCacheObservationStore,
    ProviderPromptCacheObservationRecord,
};
use thiserror::Error;
use tokio::sync::broadcast;
use tokio::sync::mpsc::{self, Receiver, Sender, error::TrySendError};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_PROMPT_CACHE_OBSERVATION_CHANNEL_CAPACITY: usize = 4096;
const GEMINI_HINT_BATCH_SIZE: usize = 16;

#[derive(Debug)]
enum Observation {
    Anthropic(PromptCacheObservationRecord),
    Provider(ProviderPromptCacheObservationRecord),
}

#[derive(Clone, Debug)]
pub struct PromptCacheObservationSink {
    tx: Sender<Observation>,
    gemini_index: Arc<GeminiIndex>,
    gemini_tx: Option<Sender<GeminiCacheHint>>,
    dropped_counter: Arc<AtomicU64>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EnqueueError {
    #[error("prompt cache observation queue is full")]
    ChannelFull,
    #[error("prompt cache observation queue is closed")]
    ChannelClosed,
}

impl PromptCacheObservationSink {
    /// Spawns the writer task and returns the sink.
    pub fn new(
        store: Arc<dyn PromptCacheObservationStore + Send + Sync>,
        capacity: usize,
        store_kind: &'static str,
    ) -> (Self, JoinHandle<()>) {
        Self::new_with_cancel(store, capacity, store_kind, CancellationToken::new())
    }

    /// Spawns the writer task with a cancellation token that drains queued
    /// observations on shutdown even while sink clones remain alive. Ephemeral
    /// Gemini notifications are discarded rather than delaying the drain.
    pub fn new_with_cancel(
        store: Arc<dyn PromptCacheObservationStore + Send + Sync>,
        capacity: usize,
        store_kind: &'static str,
        cancel: CancellationToken,
    ) -> (Self, JoinHandle<()>) {
        let bounded_capacity = capacity.max(1);
        let (tx, rx) = mpsc::channel(bounded_capacity);
        let mut sink = Self {
            tx,
            gemini_index: Arc::default(),
            gemini_tx: None,
            dropped_counter: Arc::new(AtomicU64::new(0)),
        };

        let Some(incoming) = store.subscribe_gemini_hints() else {
            let writer = tokio::spawn(write_observations(rx, store, store_kind, cancel));
            return (sink, writer);
        };
        let (gemini_tx, outgoing) = mpsc::channel(bounded_capacity);
        sink.gemini_tx = Some(gemini_tx);
        let index = Arc::clone(&sink.gemini_index);
        let writer = tokio::spawn(async move {
            let durable = write_observations(rx, store.clone(), store_kind, cancel.clone());
            tokio::pin!(durable);
            // Keep all three futures under the one abortable writer handle. A
            // stalled publish must not delay peer hints or durable observations.
            tokio::select! {
                biased;
                () = cancel.cancelled() => {},
                () = &mut durable => return,
                () = async {
                    tokio::join!(
                        publish_gemini_hints(outgoing, store.as_ref(), store_kind),
                        receive_gemini_hints(incoming, &index, &SystemClock),
                    );
                } => {}
            }
            durable.await;
        });

        (sink, writer)
    }

    fn try_enqueue<T>(&self, tx: &Sender<T>, observation: T) -> Result<(), EnqueueError> {
        match tx.try_send(observation) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.dropped_counter.fetch_add(1, Ordering::Relaxed);
                inc_cache_observation_dropped(cache_observation_dropped_reason::QUEUE_FULL);
                Err(EnqueueError::ChannelFull)
            }
            Err(TrySendError::Closed(_)) => {
                self.dropped_counter.fetch_add(1, Ordering::Relaxed);
                inc_cache_observation_dropped(cache_observation_dropped_reason::CHANNEL_CLOSED);
                Err(EnqueueError::ChannelClosed)
            }
        }
    }

    /// Non-blocking enqueue. On full channel, increments dropped_counter and returns Err.
    pub fn enqueue(&self, record: PromptCacheObservationRecord) -> Result<(), EnqueueError> {
        self.try_enqueue(&self.tx, Observation::Anthropic(record))
    }

    /// Non-blocking enqueue for provider-native cache observations.
    pub fn enqueue_provider(
        &self,
        record: ProviderPromptCacheObservationRecord,
    ) -> Result<(), EnqueueError> {
        self.try_enqueue(&self.tx, Observation::Provider(record))
    }

    /// Reads the dropped counter.
    pub fn dropped_total(&self) -> u64 {
        self.dropped_counter.load(Ordering::Relaxed)
    }
}

async fn write_observations(
    mut rx: Receiver<Observation>,
    store: Arc<dyn PromptCacheObservationStore + Send + Sync>,
    store_kind: &'static str,
    cancel: CancellationToken,
) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                drain_remaining(&mut rx, &store, store_kind).await;
                return;
            }
            observation = rx.recv() => match observation {
                Some(observation) => persist_observation(&store, store_kind, observation).await,
                None => return,
            }
        }
    }
}

async fn publish_gemini_hints(
    mut outgoing: Receiver<GeminiCacheHint>,
    store: &dyn PromptCacheObservationStore,
    store_kind: &'static str,
) {
    let mut batch = Vec::with_capacity(GEMINI_HINT_BATCH_SIZE);
    while outgoing.recv_many(&mut batch, GEMINI_HINT_BATCH_SIZE).await != 0 {
        if store.publish_gemini_hints(&batch).await.is_err() {
            inc_cache_observation_write_failed(store_kind);
        }
        batch.clear();
    }
}

async fn receive_gemini_hints(
    mut incoming: broadcast::Receiver<GeminiCacheHint>,
    index: &GeminiIndex,
    clock: &dyn Clock,
) {
    loop {
        match incoming.recv().await {
            Ok(hint) => {
                index.insert(hint, unix_millis(clock.now()) as u64);
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

async fn persist_observation(
    store: &Arc<dyn PromptCacheObservationStore + Send + Sync>,
    store_kind: &'static str,
    observation: Observation,
) {
    let result = match observation {
        Observation::Anthropic(record) => store.upsert_observation(&record).await,
        Observation::Provider(record) => store.upsert_provider_observation(&record).await,
    };
    if let Err(error) = result {
        inc_cache_observation_write_failed(store_kind);
        tracing::warn!(error = ?error, "prompt cache observation write failed");
    }
}

async fn drain_remaining(
    rx: &mut Receiver<Observation>,
    store: &Arc<dyn PromptCacheObservationStore + Send + Sync>,
    store_kind: &'static str,
) {
    rx.close();
    while let Some(observation) = rx.recv().await {
        persist_observation(store, store_kind, observation).await;
    }
}

fn enqueue_error(error: EnqueueError) -> PromptCacheObservationEnqueueError {
    match error {
        EnqueueError::ChannelFull => PromptCacheObservationEnqueueError::ChannelFull,
        EnqueueError::ChannelClosed => PromptCacheObservationEnqueueError::ChannelClosed,
    }
}

impl PromptCacheObservationSinkLike for PromptCacheObservationSink {
    fn gemini_index(&self) -> Option<&GeminiIndex> {
        Some(&self.gemini_index)
    }

    fn enqueue_gemini(
        &self,
        hint: GeminiCacheHint,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        // The engine already inserted this hint locally, even on SQLite.
        let Some(tx) = &self.gemini_tx else {
            return Ok(());
        };
        self.try_enqueue(tx, hint).map_err(enqueue_error)
    }

    fn enqueue(
        &self,
        record: PromptCacheObservationRecord,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        PromptCacheObservationSink::enqueue(self, record).map_err(enqueue_error)
    }

    fn enqueue_provider(
        &self,
        record: ProviderPromptCacheObservationRecord,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        PromptCacheObservationSink::enqueue_provider(self, record).map_err(enqueue_error)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, atomic::AtomicU64};
    use std::time::Duration;

    use async_trait::async_trait;
    use cc_lb_domain::TtlClass;
    use cc_lb_engine::lifecycle::HASH_SCHEMA_VERSION;
    use cc_lb_storage_api::{
        PromptCacheObservationRecord, ProviderPromptCacheObservationRecord, StorageResult,
    };
    use tokio::sync::{mpsc, oneshot};
    use uuid::Uuid;

    use super::*;

    #[derive(Clone, Default)]
    struct MockStore {
        records: Arc<Mutex<Vec<PromptCacheObservationRecord>>>,
        provider_records: Arc<Mutex<Vec<ProviderPromptCacheObservationRecord>>>,
    }

    #[async_trait]
    impl PromptCacheObservationStore for MockStore {
        async fn upsert_observation(
            &self,
            record: &PromptCacheObservationRecord,
        ) -> StorageResult<()> {
            self.records
                .lock()
                .expect("mock store lock")
                .push(record.clone());
            Ok(())
        }

        async fn upsert_provider_observation(
            &self,
            record: &ProviderPromptCacheObservationRecord,
        ) -> StorageResult<()> {
            self.provider_records
                .lock()
                .expect("mock provider store lock")
                .push(record.clone());
            Ok(())
        }
    }

    type Publication = (Vec<GeminiCacheHint>, oneshot::Sender<StorageResult<()>>);

    struct PeerStore {
        peers: broadcast::Sender<GeminiCacheHint>,
        published: Sender<Publication>,
        persisted: Sender<PromptCacheObservationRecord>,
    }

    #[async_trait]
    impl PromptCacheObservationStore for PeerStore {
        fn subscribe_gemini_hints(&self) -> Option<broadcast::Receiver<GeminiCacheHint>> {
            Some(self.peers.subscribe())
        }

        async fn publish_gemini_hints(&self, hints: &[GeminiCacheHint]) -> StorageResult<()> {
            let (finish, result) = oneshot::channel();
            self.published.try_send((hints.to_vec(), finish)).unwrap();
            result.await.expect("test controls the in-flight publish")
        }

        async fn upsert_observation(
            &self,
            record: &PromptCacheObservationRecord,
        ) -> StorageResult<()> {
            self.persisted.try_send(record.clone()).unwrap();
            Ok(())
        }
    }

    fn peer_store() -> (
        Arc<PeerStore>,
        Receiver<Publication>,
        Receiver<PromptCacheObservationRecord>,
    ) {
        let (published, batches) = mpsc::channel(1);
        let (persisted, records) = mpsc::channel(2);
        let store = PeerStore {
            peers: broadcast::channel(1).0,
            published,
            persisted,
        };
        (Arc::new(store), batches, records)
    }

    fn hint(id: u64) -> GeminiCacheHint {
        GeminiCacheHint {
            upstream_id: Uuid::from_u128(1),
            scope: format!("sha256:{:064x}", 1),
            prefix: format!("sha256:{id:064x}"),
            prompt_tokens: 8192,
            read_tokens: Some(4096),
            observed_at_ms: unix_millis(SystemClock.now()) as u64,
        }
    }

    async fn promptly<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(2), future)
            .await
            .expect("writer made no progress")
    }

    fn record(index: u64) -> PromptCacheObservationRecord {
        PromptCacheObservationRecord {
            upstream_id: Uuid::from_u128(0x1234_5678_90ab_cdef_1234_5678_90ab_cdef),
            canonical_model_id: "claude-sonnet-4-5-20250929".to_owned(),
            v3_prefix_key: format!("sha256:{index}"),
            ttl_class: TtlClass::Ephemeral5m,
            expires_at_unix_secs: 1_800 + index,
            last_observed_at_unix_secs: 1_500 + index,
            hash_schema_version: HASH_SCHEMA_VERSION,
            prefix_content_block_index: 0,
            estimated_prefix_tokens: 0,
            token_estimate_source: "local_tiktoken_v1".to_owned(),
        }
    }

    fn provider_record() -> ProviderPromptCacheObservationRecord {
        ProviderPromptCacheObservationRecord {
            upstream_id: Uuid::from_u128(7),
            provider: "openai".to_owned(),
            canonical_model_id: "gpt-5".to_owned(),
            mode: "implicit".to_owned(),
            isolation_scope: "org=o1".to_owned(),
            identity_hash: "sha256:identity".to_owned(),
            boundary: "minimum_input_tokens=1_024".to_owned(),
            evidence_source: "provider_usage_metadata".to_owned(),
            observed_cached_tokens: Some(256),
            observed_write_tokens: None,
            retention_secs: Some(1_800),
            expires_at_unix_secs: Some(1_800_001_800),
            last_observed_at_unix_secs: 1_800_000_000,
        }
    }

    #[tokio::test]
    async fn sqlite_shares_only_the_engine_inserted_hint_without_a_queue() {
        let store = Arc::new(MockStore::default());
        let (sink, writer) = PromptCacheObservationSink::new(store.clone(), 1, "sqlite");
        let local = hint(1);
        let now = local.observed_at_ms;
        let index = sink.gemini_index().unwrap();
        assert!(sink.gemini_tx.is_none());
        sink.enqueue_gemini(local.clone()).unwrap();
        assert_eq!(index.get(&local.scope, &local.prefix, now), None);
        index.insert(local.clone(), now);
        let shared = sink.clone();
        let stored = shared
            .gemini_index()
            .unwrap()
            .get(&local.scope, &local.prefix, now);
        assert_eq!(stored.as_deref(), Some(&local));
        drop(shared);
        drop(sink);
        promptly(writer).await.unwrap();
        assert!(store.records.lock().unwrap().is_empty());
        assert!(store.provider_records.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn gemini_publishes_ready_batches_of_at_most_sixteen_and_recovers_from_failure() {
        let (store, mut batches, _records) = peer_store();
        let (sink, writer) = PromptCacheObservationSink::new(store, 17, "postgres");
        let hints: Vec<_> = (0..17).map(hint).collect();
        // The current-thread runtime cannot poll the worker until the first await.
        for item in &hints {
            sink.enqueue_gemini(item.clone()).unwrap();
        }
        let (first, finish) = promptly(batches.recv()).await.unwrap();
        assert_eq!(first, hints[..16]);
        finish
            .send(Err(cc_lb_storage_api::StorageError::Unavailable {
                message: "notification failed".into(),
            }))
            .unwrap();
        let (last, finish) = promptly(batches.recv()).await.unwrap();
        assert_eq!(last, hints[16..]);
        finish.send(Ok(())).unwrap();
        let item = &hints[0];
        let index = sink.gemini_index().unwrap();
        assert_eq!(
            index.get(&item.scope, &item.prefix, item.observed_at_ms),
            None
        );
        drop(sink);
        promptly(writer).await.unwrap();
    }

    #[tokio::test]
    async fn gemini_pressure_does_not_block_durable_writes_or_peer_updates_and_cancel_drains() {
        let (store, mut batches, mut records) = peer_store();
        let cancel = CancellationToken::new();
        let (sink, writer) = PromptCacheObservationSink::new_with_cancel(
            store.clone(),
            1,
            "postgres",
            cancel.clone(),
        );
        sink.enqueue_gemini(hint(1)).unwrap();
        let (_, stalled) = promptly(batches.recv()).await.unwrap();
        sink.enqueue_gemini(hint(2)).unwrap();
        assert_eq!(
            sink.enqueue_gemini(hint(3)),
            Err(PromptCacheObservationEnqueueError::ChannelFull)
        );
        assert_eq!(sink.dropped_total(), 1);
        sink.enqueue(record(1)).unwrap();
        assert_eq!(promptly(records.recv()).await, Some(record(1)));

        // Overflow the one-slot broadcast before the worker can poll it.
        let remote = hint(5);
        store.peers.send(hint(4)).unwrap();
        store.peers.send(remote.clone()).unwrap();
        let index = sink.gemini_index().unwrap();
        let received = promptly(async {
            loop {
                let found = index.get(&remote.scope, &remote.prefix, remote.observed_at_ms);
                if found.is_some() {
                    break found;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert_eq!(received.as_deref(), Some(&remote));
        assert_eq!(sink.dropped_total(), 1, "peer hint was re-enqueued");

        sink.enqueue(record(2)).unwrap();
        cancel.cancel();
        promptly(writer).await.unwrap();
        assert_eq!(records.try_recv().unwrap(), record(2));
        assert!(stalled.is_closed());
        assert_eq!(store.peers.receiver_count(), 0);
        assert_eq!(
            sink.enqueue_gemini(hint(6)),
            Err(PromptCacheObservationEnqueueError::ChannelClosed)
        );
    }

    #[tokio::test]
    async fn last_sink_drop_and_writer_abort_both_release_stalled_publish_and_subscription() {
        for abort in [false, true] {
            let (store, mut batches, _records) = peer_store();
            let (sink, writer) = PromptCacheObservationSink::new(store.clone(), 1, "postgres");
            sink.enqueue_gemini(hint(1)).unwrap();
            let (_, stalled) = promptly(batches.recv()).await.unwrap();
            if abort {
                writer.abort();
                assert!(promptly(writer).await.unwrap_err().is_cancelled());
            } else {
                drop(sink);
                promptly(writer).await.unwrap();
            }
            assert!(stalled.is_closed());
            assert_eq!(store.peers.receiver_count(), 0);
        }
    }

    #[tokio::test]
    async fn closed_peer_channel_still_applies_the_last_hint_then_stops() {
        let (peers, incoming) = broadcast::channel(1);
        let remote = hint(1);
        let index = GeminiIndex::default();
        peers.send(remote.clone()).unwrap();
        drop(peers);
        promptly(receive_gemini_hints(incoming, &index, &SystemClock)).await;
        let received = index.get(&remote.scope, &remote.prefix, remote.observed_at_ms);
        assert_eq!(received.as_deref(), Some(&remote));
    }

    #[tokio::test]
    async fn overflow_drops_and_counts() {
        let (tx, rx) = mpsc::channel(2);
        let _rx = rx;
        let sink = PromptCacheObservationSink {
            tx,
            gemini_index: Arc::default(),
            gemini_tx: None,
            dropped_counter: Arc::new(AtomicU64::new(0)),
        };

        for index in 0..2 {
            sink.enqueue(record(index)).expect("record enqueued");
        }

        for index in 2..5 {
            assert_eq!(sink.enqueue(record(index)), Err(EnqueueError::ChannelFull));
        }

        assert_eq!(sink.dropped_total(), 3);
    }

    #[tokio::test]
    async fn writer_processes_records_into_store() {
        let store = MockStore::default();
        let records = Arc::clone(&store.records);
        let (sink, writer) = PromptCacheObservationSink::new(Arc::new(store), 8, "sqlite");

        for index in 0..3 {
            sink.enqueue(record(index)).expect("record enqueued");
        }

        drop(sink);
        promptly(writer).await.expect("writer exits cleanly");
        assert_eq!(records.lock().expect("mock store lock").len(), 3);
    }

    #[tokio::test]
    async fn writer_processes_provider_records_into_store() {
        let store = MockStore::default();
        let records = Arc::clone(&store.provider_records);
        let expected = provider_record();
        let (sink, writer) = PromptCacheObservationSink::new(Arc::new(store), 8, "sqlite");

        sink.enqueue_provider(expected.clone())
            .expect("provider record enqueued");

        drop(sink);
        promptly(writer).await.expect("writer exits cleanly");
        assert_eq!(
            records.lock().expect("mock provider store lock").as_slice(),
            &[expected]
        );
    }

    #[tokio::test]
    async fn closed_channel_returns_closed_error() {
        let (sink, writer) =
            PromptCacheObservationSink::new(Arc::new(MockStore::default()), 2, "sqlite");

        writer.abort();
        let _ = writer.await;

        assert_eq!(sink.enqueue(record(0)), Err(EnqueueError::ChannelClosed));
        assert_eq!(sink.dropped_total(), 1);
    }

    #[tokio::test]
    async fn writer_flushes_queued_observations_on_cancel_even_while_sink_clones_exist() {
        let store = MockStore::default();
        let records = Arc::clone(&store.records);
        let cancel = CancellationToken::new();
        let (sink, writer) = PromptCacheObservationSink::new_with_cancel(
            Arc::new(store),
            8,
            "sqlite",
            cancel.clone(),
        );
        let clone = sink.clone();

        for index in 0..3 {
            sink.enqueue(record(index)).expect("record enqueued");
        }
        cancel.cancel();

        tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .expect("writer exits promptly on cancel despite live sink clones")
            .expect("writer task joins cleanly");
        assert_eq!(records.lock().expect("mock store lock").len(), 3);
        assert_eq!(clone.enqueue(record(99)), Err(EnqueueError::ChannelClosed));
        drop((sink, clone));
    }
}
