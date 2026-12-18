use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use cc_lb_storage_api::{Storage, SubscriptionQuotaSample};
use tokio::sync::mpsc::Receiver;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub use cc_lb_engine::subscription_quota_events::{
    DEFAULT_SUBSCRIPTION_QUOTA_CHANNEL_CAPACITY, QueuedSubscriptionQuota,
    SubscriptionQuotaEnqueueError, SubscriptionQuotaSink,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionQuotaWriterConfig {
    pub batch_max_records: usize,
    pub flush_max_ms: u64,
}

impl Default for SubscriptionQuotaWriterConfig {
    fn default() -> Self {
        Self {
            batch_max_records: 256,
            flush_max_ms: 100,
        }
    }
}

pub fn start_subscription_quota_writer<Fut: Future<Output = ()> + Send + 'static>(
    storage: Arc<dyn Storage>,
    receiver: Receiver<QueuedSubscriptionQuota>,
    config: SubscriptionQuotaWriterConfig,
    cancel: CancellationToken,
    publish_oauth: impl Fn(uuid::Uuid, u64, Vec<SubscriptionQuotaSample>) -> Fut + Send + Sync + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        run_subscription_quota_writer(storage, receiver, config, cancel, publish_oauth).await;
    })
}

async fn run_subscription_quota_writer<Fut: Future<Output = ()>>(
    storage: Arc<dyn Storage>,
    mut receiver: Receiver<QueuedSubscriptionQuota>,
    config: SubscriptionQuotaWriterConfig,
    cancel: CancellationToken,
    publish_oauth: impl Fn(uuid::Uuid, u64, Vec<SubscriptionQuotaSample>) -> Fut,
) {
    let config = normalize_config(config);
    loop {
        let first = tokio::select! {
            _ = cancel.cancelled() => {
                let mut batch = Vec::new();
                drain_remaining(&mut receiver, &mut batch);
                flush_batch(&storage, batch, &publish_oauth).await;
                return;
            }
            record = receiver.recv() => record,
        };
        let Some(first) = first else {
            return;
        };

        let mut batch = Vec::with_capacity(config.batch_max_records);
        batch.push(first);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(config.flush_max_ms);
        let flush_sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(flush_sleep);

        while batch.len() < config.batch_max_records {
            let remaining = config.batch_max_records - batch.len();
            tokio::select! {
                _ = cancel.cancelled() => {
                    drain_remaining(&mut receiver, &mut batch);
                    flush_batch(&storage, batch, &publish_oauth).await;
                    return;
                }
                _ = &mut flush_sleep => break,
                count = receiver.recv_many(&mut batch, remaining) => {
                    if count == 0 {
                        flush_batch(&storage, batch, &publish_oauth).await;
                        return;
                    }
                }
            }
        }

        flush_batch(&storage, batch, &publish_oauth).await;
    }
}

fn normalize_config(config: SubscriptionQuotaWriterConfig) -> SubscriptionQuotaWriterConfig {
    SubscriptionQuotaWriterConfig {
        batch_max_records: config.batch_max_records.max(1),
        flush_max_ms: config.flush_max_ms.max(1),
    }
}

fn drain_remaining(
    receiver: &mut Receiver<QueuedSubscriptionQuota>,
    batch: &mut Vec<QueuedSubscriptionQuota>,
) {
    while let Ok(record) = receiver.try_recv() {
        batch.push(record);
    }
}

async fn flush_batch<Fut: Future<Output = ()>>(
    storage: &Arc<dyn Storage>,
    batch: Vec<QueuedSubscriptionQuota>,
    publish_oauth: &impl Fn(uuid::Uuid, u64, Vec<SubscriptionQuotaSample>) -> Fut,
) {
    if batch.is_empty() {
        return;
    }

    metrics::histogram!("subscription_quota_writer_batch_size").record(batch.len() as f64);
    let mut unfenced = Vec::new();
    let mut fenced = HashMap::<_, Vec<_>>::new();
    for entry in batch {
        if let Some(generation) = entry.oauth_token_generation {
            fenced
                .entry((entry.sample.upstream_id, generation))
                .or_default()
                .push(entry.sample);
        } else {
            unfenced.push(entry.sample);
        }
    }
    if !unfenced.is_empty()
        && let Err(error) = storage.record_subscription_quota_samples(&unfenced).await
    {
        metrics::counter!("subscription_quota_writer_error").increment(1);
        tracing::warn!(error = %error, batch_size = unfenced.len(), "subscription quota batch persistence failed");
    }
    for ((upstream_id, generation), records) in fenced {
        match storage
            .record_oauth_subscription_quota(upstream_id, generation, &records)
            .await
        {
            Ok(true) => publish_oauth(upstream_id, generation, records).await,
            Ok(false) => {}
            Err(error) => {
                metrics::counter!("subscription_quota_writer_error").increment(1);
                tracing::warn!(%error, %upstream_id, "OAuth subscription quota persistence failed");
            }
        }
    }
}
