use cc_lb_domain::{Principal, UpstreamCandidate};
use cc_lb_routing_trace::SubscriptionPreferenceTrace;
use uuid::Uuid;

use crate::{PerCandidateReason, RoutingContext};

/// Filter plugin output containing upstream selection results and per-candidate reasons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterOutput {
    /// Upstream IDs that passed the filter.
    pub kept_upstream_ids: Vec<Uuid>,
    /// Human-readable reason for the filtering decision.
    pub reason: String,
    /// Per-candidate filtering reasons.
    pub per_candidate_reasons: Vec<PerCandidateReason>,
    /// Optional structured subscription-preference trace payload.
    pub subscription_preference: Option<SubscriptionPreferenceTrace>,
}

/// Filter plugin errors returned by [`FilterPlugin`].
#[derive(Debug)]
pub enum FilterError {
    /// Runtime error during filtering.
    Runtime {
        /// Redacted runtime error reason.
        reason: String,
    },
    /// Trap error from a crashed or invalid plugin.
    Trap {
        /// Redacted trap error reason.
        reason: String,
    },
    /// Wasmtime store/instance pool is temporarily saturated.
    PoolSaturated {
        /// Bounded saturation resource description.
        reason: String,
    },
}

impl std::fmt::Display for FilterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Runtime { reason } => write!(f, "filter runtime error: {reason}"),
            Self::Trap { reason } => write!(f, "filter trap error: {reason}"),
            Self::PoolSaturated { reason } => write!(f, "filter runtime saturated: {reason}"),
        }
    }
}

impl std::error::Error for FilterError {}

/// A survivor of every hard filter, eligible for a soft terminal preference.
pub struct PreferenceContext<'a> {
    /// Candidate including any available cache estimate.
    pub candidate: &'a UpstreamCandidate,
    /// Configured tie-breaker.
    pub strategy: &'a cc_lb_domain::TerminalStrategy,
    /// A session key was present even if its remembered upstream is unavailable.
    pub has_session_key: bool,
    /// Most recent placement of the shared template, if known.
    pub placed_at_ms: Option<u64>,
}

/// Filter plugin boundary for upstream candidate filtering and decision-making.
pub trait FilterPlugin: Send + Sync {
    /// Filters upstream candidates based on request and principal.
    fn filter(
        &self,
        ctx: &RoutingContext,
        principal: &Principal,
        candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError>;

    /// Rank a healthy survivor. The first plugin with any ranks wins.
    /// Higher pairs win lexicographically. Equal ranks use the terminal strategy.
    fn preference_rank(&self, _ctx: &PreferenceContext<'_>) -> Option<(u32, u64)> {
        None
    }

    /// Returns the stable plugin identifier.
    fn plugin_id(&self) -> Uuid;

    /// Returns the human-readable plugin name.
    fn plugin_name(&self) -> &str;
}
