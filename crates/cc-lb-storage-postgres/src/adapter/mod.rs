use std::sync::{Arc, Mutex, atomic::AtomicBool};

use cc_lb_clock::ClockHandle;
use cc_lb_storage_api::{
    ChangeEvent, GeminiCacheHint, ModelCooldownNotice, NotifierConnectionState, StorageError,
    StorageResult,
};
use chrono::{DateTime, TimeZone, Utc};
use sqlx::PgPool;

pub mod anthropic_compatibility_kv;
pub mod api_key_usage;
pub mod async_job_settlement;
pub mod audit;
pub mod background_index;
mod cache_keepalive_session_read_row;
pub mod cache_keepalive_session_reads;
pub mod cache_keepalive_sessions;
pub mod config_store;
pub mod federation;
mod live_cursor;
pub mod managed_keys;
pub mod meta;
pub mod notifier;
pub mod oauth_pkce;
pub mod organization_metadata;
pub mod plan_tiers;
pub mod plugin_registry;
pub mod pool_quota_history;
mod pool_quota_history_summary;
pub mod price_catalog;
pub mod principals;
pub mod prompt_cache_observation;
mod rbac;
mod request_event_list_row;
mod request_event_list_sql;
pub mod request_events;
pub mod retry;
pub mod upstream_affinity;
pub mod upstream_api_key;
mod upstream_api_key_stop;
pub mod upstream_health;
pub mod upstream_rate_limit;
pub mod upstream_subscription_metadata;
pub mod upstream_subscription_quota;
pub mod upstreams;
pub mod usage_rollups;
mod warmup_attempt_mapping;
pub mod warmup_attempts;
mod wif_recheck;

#[derive(Clone)]
pub struct PostgresStorage {
    pub(crate) pool: PgPool,
    pub(crate) listener_pool: PgPool,
    pub(crate) clock: ClockHandle,
    pub(crate) change_tx: tokio::sync::broadcast::Sender<ChangeEvent>,
    pub(crate) gemini_hint_tx: tokio::sync::broadcast::Sender<GeminiCacheHint>,
    pub(crate) model_cooldown_tx: tokio::sync::broadcast::Sender<ModelCooldownNotice>,
    pub(crate) notifier_running: Arc<AtomicBool>,
    /// The role may not read other sessions, so stop asking.
    pub(crate) foreign_xids_denied: Arc<AtomicBool>,
    pub(crate) live_cursor: Arc<Mutex<live_cursor::LiveCursor>>,
    pub(crate) notifier_connection_state: Arc<NotifierConnectionState>,
}

impl PostgresStorage {
    pub fn new(pool: PgPool, clock: ClockHandle) -> Self {
        Self::new_with_listener_pool(pool.clone(), pool, clock)
    }

    pub fn new_with_listener_pool(pool: PgPool, listener_pool: PgPool, clock: ClockHandle) -> Self {
        Self {
            pool,
            listener_pool,
            clock,
            change_tx: notifier::sender(),
            gemini_hint_tx: notifier::sender(),
            model_cooldown_tx: notifier::sender(),
            notifier_running: Arc::new(AtomicBool::new(false)),
            foreign_xids_denied: Arc::new(AtomicBool::new(false)),
            live_cursor: Arc::default(),
            notifier_connection_state: Arc::new(NotifierConnectionState::new_disconnected()),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

pub(crate) fn unix_secs_to_datetime(value: u64, field: &str) -> StorageResult<DateTime<Utc>> {
    let seconds = i64::try_from(value).map_err(|_| StorageError::Fatal {
        message: format!("{field} cannot be represented as postgres timestamptz"),
    })?;
    Utc.timestamp_opt(seconds, 0)
        .single()
        .ok_or_else(|| StorageError::Fatal {
            message: format!("{field} cannot be represented as postgres timestamptz"),
        })
}

pub(crate) fn unix_secs_to_datetime_opt(value: u64) -> Option<DateTime<Utc>> {
    i64::try_from(value)
        .ok()
        .and_then(|seconds| Utc.timestamp_opt(seconds, 0).single())
}

pub(crate) fn datetime_to_unix_secs(value: DateTime<Utc>, field: &str) -> StorageResult<u64> {
    u64::try_from(value.timestamp()).map_err(|_| StorageError::Corrupted {
        message: format!("{field} is before the unix epoch"),
    })
}

pub(crate) fn u64_to_i64(value: u64, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::Fatal {
        message: format!("{field} cannot be represented as bigint"),
    })
}

pub(crate) fn i64_to_u64(value: i64, field: &str) -> StorageResult<u64> {
    u64::try_from(value).map_err(|_| StorageError::Corrupted {
        message: format!("{field} is negative"),
    })
}

pub(crate) fn i32_to_u16(value: i32, field: &str) -> StorageResult<u16> {
    u16::try_from(value).map_err(|_| StorageError::Corrupted {
        message: format!("{field} is outside u16 range"),
    })
}

pub(crate) fn conflict(message: impl Into<String>) -> StorageError {
    StorageError::Conflict {
        message: message.into(),
    }
}
