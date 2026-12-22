mod api_key_usage;
mod cache_keepalive;
mod cron;
mod http;
mod limit_resets;
mod model_support;
mod muse_usage;
mod oauth;
mod outcomes;
mod storage;
mod time;
mod usage;
mod warmup;
mod watchdog;

use std::sync::Arc;

use cc_lb_aead::AeadService;
use cc_lb_clock::ClockHandle;
use cc_lb_config::{AnthropicOAuthConfig, Config};
use cc_lb_control::DynamicViewHolder;
use cc_lb_control::RequestEventBus;
use cc_lb_control::anthropic_api_key::AnthropicOrgApi;
use cc_lb_control::api_keys::key_store::KeyStore;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_control::openai_org_api::OpenAiOrgApi;
use cc_lb_engine::cache_keepalive::KeepaliveDispatcher;
use cc_lb_runtime_wasmtime::WasmtimeRuntime;
use cc_lb_scheduler::error::Result as SchedulerResult;
use cc_lb_scheduler::jobs::metadata_refresh::{
    CoreMetadataRefreshRunner, MetadataRefreshJobHandler,
};
use cc_lb_scheduler::retry::JobOutcome;
use cc_lb_scheduler::worker::{AdaptiveJob, SchedulerBackend, SchedulerCtx};
use cc_lb_storage_api::Storage;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cache_keepalive_enqueuer::CacheKeepaliveTaskPusher;
use crate::dynamic_view_builder::Stores;
use crate::refresh::LazyRefresher;
use crate::scheduler_dispatch::http::{JsonHttpClient, json_http_client};
use crate::scheduler_dispatch::outcomes::metadata_outcome;
use crate::subscription_quota_cache::SubscriptionQuotaCache;

pub(crate) struct SchedulerDispatchDeps {
    pub backend: SchedulerBackend,
    pub cache_keepalive_pusher: Arc<dyn CacheKeepaliveTaskPusher>,
    pub config: Config,
    pub storage: Arc<dyn Storage>,
    pub stores: Arc<Stores>,
    pub aead: Arc<AeadService>,
    pub oauth_cfg: Arc<AnthropicOAuthConfig>,
    pub runtime: Arc<WasmtimeRuntime>,
    pub data_dir: std::path::PathBuf,
    pub lazy_refresher: Option<Arc<LazyRefresher>>,
    pub subscription_quota_sink: cc_lb_engine::SubscriptionQuotaSink,
    pub subscription_quota_cache: Arc<SubscriptionQuotaCache>,
    pub cancel: CancellationToken,
    pub replica_id: Option<Uuid>,
    pub price_catalog: Arc<cc_lb_pricing::PriceCatalog>,
    pub key_store: Arc<KeyStore>,
    pub limit_engine: Arc<LimitEngine>,
    pub dynamic_view: Arc<DynamicViewHolder>,
    pub keepalive_dispatcher: Arc<dyn KeepaliveDispatcher>,
    pub event_bus: Arc<dyn RequestEventBus>,
    pub clock: ClockHandle,
    pub anthropic_org_api: AnthropicOrgApi,
    pub openai_org_api: OpenAiOrgApi,
}

#[derive(Clone)]
pub(super) struct SchedulerDispatch {
    pub(super) backend: SchedulerBackend,
    pub(super) cache_keepalive_pusher: Arc<dyn CacheKeepaliveTaskPusher>,
    pub(super) config: Arc<Config>,
    pub(super) storage: Arc<dyn Storage>,
    pub(super) stores: Arc<Stores>,
    pub(super) aead: Arc<AeadService>,
    pub(super) oauth_cfg: Arc<AnthropicOAuthConfig>,
    pub(super) runtime: Arc<WasmtimeRuntime>,
    pub(super) data_dir: Arc<std::path::PathBuf>,
    pub(super) lazy_refresher: Option<Arc<LazyRefresher>>,
    pub(super) subscription_quota_sink: cc_lb_engine::SubscriptionQuotaSink,
    pub(super) subscription_quota_cache: Arc<SubscriptionQuotaCache>,
    pub(super) cancel: CancellationToken,
    pub(super) replica_id: Option<Uuid>,
    pub(super) price_catalog: Arc<cc_lb_pricing::PriceCatalog>,
    pub(super) key_store: Arc<KeyStore>,
    pub(super) limit_engine: Arc<LimitEngine>,
    pub(super) http: JsonHttpClient,
    pub(super) dynamic_view: Arc<DynamicViewHolder>,
    pub(super) keepalive_dispatcher: Arc<dyn KeepaliveDispatcher>,
    pub(super) event_bus: Arc<dyn RequestEventBus>,
    pub(super) clock: ClockHandle,
    pub(super) anthropic_org_api: AnthropicOrgApi,
    pub(super) openai_org_api: OpenAiOrgApi,
    pub(super) oauth_usage_poll_rotation: Arc<parking_lot::Mutex<(Option<u64>, usize)>>,
    pub(super) xai_overlay_loader: Arc<cc_lb_pricing::XaiOverlayLoader>,
    wif_usage_tokens: Arc<api_key_usage::WifUsageTokens>,
    model_support_ticks: Arc<model_support::ModelSupportTicks>,
}

pub(crate) fn build_scheduler_ctx(
    deps: SchedulerDispatchDeps,
) -> (
    SchedulerCtx,
    Arc<dyn cc_lb_control::LimitResetUsageRefreshPort>,
    Arc<dyn cc_lb_control::WarmupWindowVerifier>,
    impl Future<Output = ()> + Send + 'static,
) {
    let dispatch = SchedulerDispatch::new(deps);
    let ctx = SchedulerCtx::new(
        dispatch.config.scheduler.clone(),
        dispatch.clone().adaptive_dispatch(),
        dispatch.clone().cron_dispatch(),
        dispatch.clock.clone(),
    );
    let model_support_worker = dispatch.clone().run_model_support_refresh();
    (
        ctx,
        Arc::new(dispatch.clone()),
        Arc::new(dispatch),
        model_support_worker,
    )
}

impl SchedulerDispatch {
    fn new(deps: SchedulerDispatchDeps) -> Self {
        let xai_overlay_loader = Arc::new(cc_lb_pricing::XaiOverlayLoader::new(
            deps.price_catalog.clone(),
            deps.storage.clone(),
            deps.clock.clone(),
        ));
        Self {
            backend: deps.backend,
            cache_keepalive_pusher: deps.cache_keepalive_pusher,
            config: Arc::new(deps.config),
            storage: deps.storage,
            stores: deps.stores,
            aead: deps.aead,
            oauth_cfg: deps.oauth_cfg,
            runtime: deps.runtime,
            data_dir: Arc::new(deps.data_dir),
            lazy_refresher: deps.lazy_refresher,
            subscription_quota_sink: deps.subscription_quota_sink,
            subscription_quota_cache: deps.subscription_quota_cache,
            cancel: deps.cancel,
            replica_id: deps.replica_id,
            price_catalog: deps.price_catalog,
            key_store: deps.key_store,
            limit_engine: deps.limit_engine,
            http: json_http_client(),
            dynamic_view: deps.dynamic_view,
            keepalive_dispatcher: deps.keepalive_dispatcher,
            event_bus: deps.event_bus,
            clock: deps.clock,
            anthropic_org_api: deps.anthropic_org_api,
            openai_org_api: deps.openai_org_api,
            oauth_usage_poll_rotation: Arc::new(parking_lot::Mutex::new((None, 0))),
            xai_overlay_loader,
            wif_usage_tokens: Arc::new(api_key_usage::WifUsageTokens::default()),
            model_support_ticks: Arc::new(model_support::ModelSupportTicks::default()),
        }
    }

    fn adaptive_dispatch(self) -> cc_lb_scheduler::worker::AdaptiveDispatchFn {
        Arc::new(move |job| {
            let dispatch = self.clone();
            Box::pin(async move { dispatch.dispatch_entity(job).await })
        })
    }

    fn cron_dispatch(self) -> cc_lb_scheduler::worker::CronDispatchFn {
        Arc::new(move |job| {
            let dispatch = self.clone();
            Box::pin(async move { dispatch.dispatch_singleton(job).await })
        })
    }

    async fn dispatch_entity(&self, job: AdaptiveJob) -> SchedulerResult<JobOutcome> {
        match job {
            AdaptiveJob::Warmup(job) => self.dispatch_warmup(job).await,
            AdaptiveJob::ManualWarmup(job) => self.dispatch_manual_warmup(job).await,
            AdaptiveJob::OAuthRefresh(job) => self.dispatch_oauth_refresh(job).await,
            AdaptiveJob::OAuthUsageRefresh(job) => self.dispatch_oauth_usage_refresh(job).await,
            AdaptiveJob::MetadataRefresh(job) => {
                let runner = CoreMetadataRefreshRunner::with_client(
                    self.storage.clone(),
                    self.aead.clone(),
                    self.http.clone(),
                    self.cancel.clone(),
                    self.clock.clone(),
                );
                metadata_outcome(MetadataRefreshJobHandler::new(runner).handle(job).await?)
            }
            AdaptiveJob::CacheKeepalive(job) => self.dispatch_cache_keepalive(job).await,
        }
    }

    async fn dispatch_oauth_usage_refresh(
        &self,
        job: cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsageRefreshJob,
    ) -> SchedulerResult<JobOutcome> {
        let outcome = <Self as cc_lb_control::LimitResetUsageRefreshPort>::refresh_upstream_usage(
            self,
            job.upstream_id,
            &self.cancel,
        )
        .await;
        let now_unix_secs = cc_lb_clock::unix_secs(self.clock.now());
        cc_lb_control::record_oauth_usage_refresh_result(
            self.storage.as_ref(),
            job.upstream_id,
            now_unix_secs,
            cc_lb_control::OAuthUsageRefreshJobResult {
                nonce: job.nonce,
                outcome,
                expires_at_unix_secs: now_unix_secs
                    .saturating_add(cc_lb_control::SPLIT_BRIDGE_RESULT_TTL_SECS),
            },
        )
        .await
        .map_err(crate::scheduler_dispatch::storage::storage_scheduler_error)?;
        Ok(JobOutcome::Done)
    }
}

pub(crate) fn cache_keepalive_payload_aad(
    principal_id: &str,
    session_key_hash: &str,
    upstream_id: uuid::Uuid,
    generation: u64,
) -> Vec<u8> {
    format!(
        "cache_keepalive_snapshot:v1:{principal_id}:{session_key_hash}:{upstream_id}:{generation}"
    )
    .into_bytes()
}

#[cfg(test)]
#[path = "scheduler_dispatch_tests.rs"]
mod tests;
