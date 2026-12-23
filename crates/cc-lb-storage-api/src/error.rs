use std::{error::Error, fmt};

use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginChainConflictReason {
    InvalidOrderGap,
    NeedsRebalance,
    SlotIsSingleton { existing_entry_id: Uuid },
    DuplicateBuiltinEntry { existing_entry_id: Uuid },
    RouterDepthExceeded { max_depth: usize },
    UnsupportedSlot,
}

impl fmt::Display for PluginChainConflictReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOrderGap => formatter.write_str("invalid_order_gap"),
            Self::NeedsRebalance => formatter.write_str("needs_rebalance"),
            Self::SlotIsSingleton { .. } => formatter.write_str("slot_is_singleton"),
            Self::DuplicateBuiltinEntry { .. } => formatter.write_str("duplicate_builtin_entry"),
            Self::RouterDepthExceeded { .. } => formatter.write_str("router_depth_exceeded"),
            Self::UnsupportedSlot => formatter.write_str("unsupported_slot"),
        }
    }
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("transient (retryable={retryable}): {source}")]
    Transient {
        retryable: bool,
        #[source]
        source: Box<dyn Error + Send + Sync + 'static>,
    },
    #[error("conflict: {message}")]
    Conflict { message: String },
    #[error("unavailable: {message}")]
    Unavailable { message: String },
    /// The query's own time limit ended it; a narrower query may succeed.
    #[error("query exceeded its time limit")]
    TimedOut,
    #[error("corrupted: {message}")]
    Corrupted { message: String },
    #[error("fatal: {message}")]
    Fatal { message: String },
    #[error("serialization: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("aead: {0}")]
    Aead(String),
    #[error("invalid input: {field} {reason}")]
    InvalidInput { field: String, reason: String },
    #[error("plugin registry conflict: {message}")]
    PluginRegistryConflict { message: String },
    #[error("plugin registry row is referenced by plugin chain: {id}")]
    PluginRegistryReferenced { id: String },
    #[error("stale plugin registry revision; current revision is {current}")]
    StalePluginRegistryRevision { current: u64 },
    #[error("plugin registry references changed")]
    StalePluginRegistryReferences,
    #[error("stale plugin chain revision; current revision is {current}")]
    StalePluginChainRevision { current: u64 },
    #[error("plugin chain conflict: {reason}")]
    PluginChainConflict { reason: PluginChainConflictReason },
    #[error("plugin registry entry not found: {id}")]
    PluginRegistryNotFound { id: Uuid },
    #[error("principal not found: {id}")]
    PrincipalNotFound { id: String },
}

impl StorageError {
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Transient {
                retryable: true,
                ..
            } | Self::Unavailable { .. }
        )
    }
}

pub type StorageResult<T> = Result<T, StorageError>;

impl From<crate::sparse_order::OrderError> for StorageError {
    fn from(error: crate::sparse_order::OrderError) -> Self {
        match error {
            crate::sparse_order::OrderError::UnknownBeforeEntry => Self::InvalidInput {
                field: "position".to_owned(),
                reason: "unknown_before_entry".to_owned(),
            },
            crate::sparse_order::OrderError::UnknownAfterEntry => Self::InvalidInput {
                field: "position".to_owned(),
                reason: "unknown_after_entry".to_owned(),
            },
            crate::sparse_order::OrderError::NeedsRebalance => Self::PluginChainConflict {
                reason: PluginChainConflictReason::NeedsRebalance,
            },
        }
    }
}
