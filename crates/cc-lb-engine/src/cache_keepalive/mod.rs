//! Prompt-cache keep-alive scheduler.
//!
//! Owns per-session state that fires synthetic `max_tokens: 0` requests
//! against the same Anthropic upstream that served the original request,
//! so that a session's cache prefix stays warm past the 5 m / 1 h TTL
//! while an agent's tool-execution loop is still in progress.
//!
//! Enabled per principal via `PrincipalRecord::cache_keepalive`. See
//! `cc_lb_storage_api::CacheKeepaliveConfig`.

#[cfg(test)]
mod aead_compat;
mod classifier;
mod dispatcher;
mod display_reason;
mod lifecycle_glue;
mod metrics;
pub(crate) mod openai;
mod request_snapshot;
mod scheduler;
mod session_key;

pub use classifier::{HeuristicClassifier, TurnDecision};
pub use dispatcher::{AnthropicKeepaliveDispatcher, resolve_keepalive_url};
pub use lifecycle_glue::{
    CacheKeepaliveCancelRequest, CacheKeepaliveEnqueueError, CacheKeepaliveEnqueueRequest,
    CacheKeepaliveEnqueuer, CacheKeepaliveNotTrackedRequest,
};
pub(crate) use lifecycle_glue::{
    LifecycleKeepalive, LifecycleKeepaliveContext, RequestStartOrder, StreamingKeepaliveResponse,
    follow_up_session_key_hash,
};
pub(crate) use metrics::record_cancelled;
pub use metrics::{CancelReason, record_cancel_error, record_dispatch_skipped};
pub use request_snapshot::{PersistedRequestSnapshot, RequestSnapshot, SnapshotError};
pub use scheduler::{
    DispatchOutcome, KeepaliveDispatchContext, KeepaliveDispatcher, KeepaliveOpenaiPlanResolver,
    RenewalFinalization, RenewalUsage, ScheduleParams,
};
pub use session_key::SessionKey;
