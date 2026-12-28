use std::future::Future;
use std::pin::Pin;

use super::catch_panic_layer;
use apalis::layers::limit::ConcurrencyLimitLayer;
use apalis::layers::prometheus::PrometheusLayer;
use apalis::prelude::{WorkerBuilder as ApalisWorkerBuilder, WorkerError};
use tokio_util::sync::CancellationToken;

use crate::error::SchedulerError;
use crate::middleware::{OutcomePersistLayer, TraceparentLayer};
use crate::retry::RetryClass;

#[cfg(feature = "sqlite")]
use super::super::SqliteApalisStorage;
#[cfg(feature = "postgres")]
use super::super::backend::PostgresApalisStorage;
use super::super::dispatch::entity_job_handler;
use super::super::{ADAPTIVE_QUEUE, SchedulerBackend, SchedulerCtx};

type AdaptiveWorkerFuture = Pin<Box<dyn Future<Output = Result<(), WorkerError>> + Send>>;

pub struct AdaptiveWorker {
    run: Box<dyn FnOnce(CancellationToken) -> AdaptiveWorkerFuture + Send>,
}

impl AdaptiveWorker {
    pub async fn run_until_cancelled(self, cancel: CancellationToken) -> Result<(), WorkerError> {
        (self.run)(cancel).await
    }
}

pub(in crate::worker) fn build_backend_adaptive_worker(
    backend: &SchedulerBackend,
    ctx: SchedulerCtx,
) -> Result<AdaptiveWorker, SchedulerError> {
    let worker_instance_id = super::super::make_worker_instance_id(&*ctx.clock);
    let worker_name = super::super::next_worker_name(ADAPTIVE_QUEUE, &worker_instance_id);
    build_backend_adaptive_worker_named(backend, ctx, worker_name)
}

pub(in crate::worker) fn build_backend_adaptive_worker_named(
    backend: &SchedulerBackend,
    ctx: SchedulerCtx,
    worker_name: String,
) -> Result<AdaptiveWorker, SchedulerError> {
    match backend {
        #[cfg(feature = "sqlite")]
        SchedulerBackend::Sqlite(sqlite) => {
            let concurrency = ctx.config.entity_concurrency;
            Ok(build_sqlite_worker(
                sqlite.adaptive_storage(),
                ctx,
                worker_name,
                concurrency,
            ))
        }
        #[cfg(feature = "postgres")]
        SchedulerBackend::Postgres(postgres) => {
            let concurrency = ctx.config.entity_concurrency;
            Ok(build_postgres_worker(
                postgres.adaptive_worker_storage(),
                ctx,
                worker_name,
                concurrency,
            ))
        }
    }
}

/// Builds a worker bound to the dedicated `cache_keepalive` queue so keepalive
/// refreshes get an independent concurrency budget and cannot starve the
/// entity-job pool. The queue is a `job_type` namespace on the shared table
/// (no extra table/migration); only the storage handle differs from adaptive.
pub(in crate::worker) fn build_backend_keepalive_worker_named(
    backend: &SchedulerBackend,
    ctx: SchedulerCtx,
    worker_name: String,
) -> Result<AdaptiveWorker, SchedulerError> {
    match backend {
        #[cfg(feature = "sqlite")]
        SchedulerBackend::Sqlite(sqlite) => {
            let concurrency = ctx.config.keepalive_concurrency;
            let storage = sqlite.keepalive_storage();
            Ok(build_sqlite_worker(storage, ctx, worker_name, concurrency))
        }
        #[cfg(feature = "postgres")]
        SchedulerBackend::Postgres(postgres) => {
            let concurrency = ctx.config.keepalive_concurrency;
            let storage = postgres.keepalive_worker_storage();
            Ok(build_postgres_worker(
                storage,
                ctx,
                worker_name,
                concurrency,
            ))
        }
    }
}

#[cfg(feature = "sqlite")]
fn build_sqlite_worker(
    storage: SqliteApalisStorage,
    ctx: SchedulerCtx,
    worker_name: String,
    concurrency: usize,
) -> AdaptiveWorker {
    AdaptiveWorker {
        run: Box::new(move |cancel| {
            Box::pin(async move {
                let pool = storage.pool().clone();
                let persist_layer = OutcomePersistLayer::sqlite(pool, cancel.clone());
                let persist_drain = persist_layer.clone();
                let fatal_check = persist_layer.clone();
                let worker = ApalisWorkerBuilder::new(worker_name.clone())
                    .backend(persist_layer.wrap_storage(storage))
                    .data(ctx)
                    .layer(persist_layer)
                    .layer(TraceparentLayer::new().with_scheduler_metrics())
                    .layer(RetryClass::Adaptive.layer())
                    .layer(catch_panic_layer())
                    .layer(PrometheusLayer::default())
                    .layer(ConcurrencyLimitLayer::new(concurrency))
                    .build(entity_job_handler);
                let _heartbeat = fatal_check.spawn_heartbeat(worker_name);
                worker
                    .run_until(async move {
                        tokio::select! {
                            () = cancel.cancelled_owned() => {}
                            _ = persist_drain.wait_fatal_abort() => {}
                        }
                        persist_drain.wait_idle().await;
                        Ok::<(), WorkerError>(())
                    })
                    .await?;
                drop(_heartbeat);
                if let Some(reason) = fatal_check.fatal_abort_reason() {
                    return Err(WorkerError::BackendError(Box::new(SchedulerError::Job(
                        reason,
                    ))));
                }
                Ok(())
            })
        }),
    }
}

#[cfg(feature = "postgres")]
fn build_postgres_worker(
    storage: PostgresApalisStorage,
    ctx: SchedulerCtx,
    worker_name: String,
    concurrency: usize,
) -> AdaptiveWorker {
    AdaptiveWorker {
        run: Box::new(move |cancel| {
            Box::pin(async move {
                let pool = storage.inner().pool().clone();
                let persist_layer = OutcomePersistLayer::postgres(pool, cancel.clone());
                let persist_drain = persist_layer.clone();
                let fatal_check = persist_layer.clone();
                let worker = ApalisWorkerBuilder::new(worker_name.clone())
                    .backend(persist_layer.wrap_storage(storage))
                    .data(ctx)
                    .layer(persist_layer)
                    .layer(TraceparentLayer::new().with_scheduler_metrics())
                    .layer(RetryClass::Adaptive.layer())
                    .layer(catch_panic_layer())
                    .layer(PrometheusLayer::default())
                    .layer(ConcurrencyLimitLayer::new(concurrency))
                    .build(entity_job_handler);
                let _heartbeat = fatal_check.spawn_heartbeat(worker_name);
                worker
                    .run_until(async move {
                        tokio::select! {
                            () = cancel.cancelled_owned() => {}
                            _ = persist_drain.wait_fatal_abort() => {}
                        }
                        persist_drain.wait_idle().await;
                        Ok::<(), WorkerError>(())
                    })
                    .await?;
                drop(_heartbeat);
                if let Some(reason) = fatal_check.fatal_abort_reason() {
                    return Err(WorkerError::BackendError(Box::new(SchedulerError::Job(
                        reason,
                    ))));
                }
                Ok(())
            })
        }),
    }
}
