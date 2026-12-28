pub mod audit;
pub mod auth;
pub mod cache_keepalive_view;
pub mod dashboard;
pub mod dashboard_routes;
mod event_search;
pub mod events;
pub mod events_detail_route;
pub mod events_routes;
mod oauth_pkce;
pub mod ports;
pub mod rbac;
mod response_cache;
pub mod routes;
pub mod settings;
#[cfg(feature = "embed-spa")]
mod static_assets;
pub mod subscription_quotas;
pub mod v1;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use cc_lb_aead::AeadService;
use cc_lb_config::Config;
use cc_lb_signer_anthropic_oauth::LazyRefreshHandle;

use cc_lb_clock::ClockHandle;
use cc_lb_control::RequestEventBus;
use cc_lb_control::anthropic_api_key::AnthropicOrgApi;
use cc_lb_control::{DynamicView, DynamicViewHolder, api_keys::key_store::KeyStore};
use cc_lb_domain::ReplicaIdentity;
use cc_lb_quota::UnifiedQuotaObservation;
use cc_lb_runtime_wasmtime::WasmtimeRuntime;
use cc_lb_storage_api::{
    Storage, UpstreamRecord, WarmupDispatchKind, WarmupLane, WarmupPermanentFailureReason,
    WarmupTransientFailureReason,
};

use crate::ports::{SplitManualWarmupPort, SubscriptionQuotaIngestionPort, WarmupPort};

pub use cc_lb_control::PostCommitTracker;
pub use ports::SplitManualWarmupError;
pub use ports::SplitManualWarmupPort as SplitManualWarmup;

pub(crate) use cc_lb_control::{
    LimitResetUsageRefresh, LimitResetUsageRefreshPort, WarmupWindowCheck, WarmupWindowVerifier,
};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum WarmupDialectDispatchErrorKind {
    Transient,
    Permanent,
}

#[derive(Debug, Clone)]
pub struct WarmupDialectDispatchError {
    pub kind: WarmupDialectDispatchErrorKind,
    pub detail: String,
}

impl WarmupDialectDispatchError {
    pub fn new(kind: WarmupDialectDispatchErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

#[derive(Debug)]
pub struct WarmupDialectDispatchOutcome {
    pub status: StatusCode,
    pub headers: HeaderMap,
}

#[derive(Debug)]
pub enum WarmupNativeDispatchOutcome {
    Response {
        status: StatusCode,
        dispatch_kind: WarmupDispatchKind,
        observations: Vec<UnifiedQuotaObservation>,
        error_detail: Option<String>,
    },
    TransientFailure {
        dispatch_kind: WarmupDispatchKind,
        reason: WarmupTransientFailureReason,
        status: StatusCode,
        error_detail: String,
    },
    PermanentFailure {
        dispatch_kind: WarmupDispatchKind,
        reason: WarmupPermanentFailureReason,
        status: StatusCode,
        error_detail: String,
    },
}

#[async_trait]
pub trait WarmupDialectDispatcher: Send + Sync {
    async fn dispatch_warmup_with_dialect(
        &self,
        runtime: &Arc<WasmtimeRuntime>,
        data_dir: &Path,
        upstream: &UpstreamRecord,
        lane: WarmupLane,
    ) -> Result<WarmupDialectDispatchOutcome, WarmupDialectDispatchError>;

    async fn dispatch_warmup_native(
        &self,
        upstream: &UpstreamRecord,
        lane: WarmupLane,
    ) -> Result<WarmupNativeDispatchOutcome, WarmupDialectDispatchError>;
}

#[async_trait]
pub trait DynamicViewRebinder: Send + Sync {
    async fn rebuild_dynamic_view(
        &self,
        current_generation: u64,
    ) -> anyhow::Result<Arc<DynamicView>>;
}

#[derive(Clone, Default)]
pub struct AdminPorts {
    /// Only the combined process can check the serving identity locally.
    pub local_wif_recheck: bool,
    pub warmup: Option<Arc<dyn WarmupPort>>,
    pub subscription_quota_ingestion: Option<Arc<dyn SubscriptionQuotaIngestionPort>>,
    pub replica_identity: Option<ReplicaIdentity>,
    pub split_manual_warmup: Option<Arc<dyn SplitManualWarmupPort>>,
}

#[derive(Clone, Debug, Default)]
pub struct StartupConfigOverrides {
    pub runtime_data_dir: Option<PathBuf>,
    pub split_mode_read_only_config: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdminBuildInfo {
    pub git_sha: &'static str,
    pub rustc: &'static str,
    pub profile: &'static str,
    pub target: &'static str,
}

#[derive(Clone)]
pub struct AdminState {
    pub build: AdminBuildInfo,
    pub config_path: Option<PathBuf>,
    pub startup_config_overrides: StartupConfigOverrides,
    pub storage: Option<Arc<dyn Storage>>,
    pub key_store: Option<Arc<KeyStore>>,
    pub aead: Arc<AeadService>,
    pub lifecycle: Option<AdminPorts>,
    pub lazy_refresher: Option<Arc<dyn LazyRefreshHandle>>,
    pub runtime: Option<Arc<WasmtimeRuntime>>,
    pub data_dir: Option<PathBuf>,
    pub warmup_dialect_dispatcher: Option<Arc<dyn WarmupDialectDispatcher>>,
    pub warmup_window_verifier: Option<Arc<dyn WarmupWindowVerifier>>,
    pub limit_reset_usage_refresh: Option<Arc<dyn LimitResetUsageRefreshPort>>,
    pub dynamic_view: Arc<DynamicViewHolder>,
    pub config: Arc<Config>,
    pub dynamic_view_rebinder: Option<Arc<dyn DynamicViewRebinder>>,
    pub scheduler: Option<cc_lb_scheduler::admin::SchedulerAdminHandle>,
    pub admin_auth: Arc<auth::AdminAuthenticator>,
    pub start_time: std::time::Instant,
    pub event_bus: Option<Arc<dyn RequestEventBus>>,
    pub storage_tail: tokio::sync::broadcast::Sender<Arc<events::StorageTailUpdate>>,
    pub clock: ClockHandle,
    /// Org Admin API origin and probe bounds for API-key upstreams.
    pub anthropic_org_api: AnthropicOrgApi,
    /// Tracks detached post-commit continuations for graceful shutdown drain.
    pub post_commit_tracker: cc_lb_control::PostCommitTracker,
}

pub fn router(state: AdminState) -> Router {
    routes::build_router(state)
}
