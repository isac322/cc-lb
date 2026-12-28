//! Subscription-preference router filter.
//!
//! For Gemini API-key survivors, prefer expected reads after all filters
//! have run. A template alone can break a sessionless Random tie.
//!
//! Selects at most one OAuth upstream per request via:
//!
//! 1. OAuth candidates use a strict tier ordering (KnownBase > PartialBase > Overage >
//!    UnknownProbe) that keeps the base plan strictly higher priority than the overage bucket.
//! 2. OpenAI uses shared windows; Gemini selects windows for the requested model family.
//! 3. Within the winning tier, deterministic cost-first-v2 selection. Candidates
//!    within five percent of the lowest known input cost use urgency, the raw five-hour
//!    pressure, the overage-only warning multiplier, upstream ID, and original position as
//!    stable tiebreaks. Base-tier warning signals remain observable but do not affect ranking.
//!
//! ## Design rationale
//!
//! ADR 0008 base pressure compares utilization with the target burn pace for
//! the time remaining before reset. Within the near-cost candidate set,
//! positive pressure ranks ahead of zero-pressure, on-pace candidates.
//! The candidate `plan_capacity_ratio` remains available as metadata for
//! analytics but does not affect pressure, tiering, or winner selection.
//!
//! ## Weekly pace gate for five-hour pressure
//!
//! The five-hour window refills inside the shared weekly window, so leaving a
//! five-hour window unused only forfeits quota when the weekly quota cannot be
//! consumed by the five-hour windows that still follow before the weekly
//! reset. One full five-hour window can never consume less than
//! `L5 / L7 = 1 / 33.6` of the weekly quota and still let the weekly quota
//! bind, so when the remaining shared weekly fraction is at most
//! `(T7 - T5) / L7` (usage at or ahead of linear weekly pace, measured to the
//! end of the current five-hour window) the five-hour pressure is not a real
//! use-it-or-lose-it loss and is suppressed to zero. The gate uses only the
//! snapshot and structural window lengths, with no plan-size or demand input.
//! When one five-hour window drains less than `L5 / L7` of the weekly quota,
//! weekly usage built by the account's own five-hour windows cannot reach
//! linear pace, so the gate stays open; only pre-loaded weekly usage (for
//! example after a plan change) on such plans can suppress a real five-hour
//! loss. It keeps the original pressure whenever the five-hour or shared
//! weekly snapshot is unusable (stale, missing, non-finite, or past reset).
//! A relevant model-scoped weekly window that is behind pace keeps the
//! pressure, but a model-scoped window never suppresses on its own because
//! its drain rate has no structural lower bound. The raw five-hour pressure
//! remains a tiebreak so suppressed candidates keep the current refill-order
//! spreading among otherwise equal peers.
//!
//! ## Windows
//!
//! Base: every non-missing shared quota window exposed by the upstream, plus
//! the matching model-scoped weekly window when present. `7d_fable` applies
//! only to the canonical model ID `claude-fable-5`; `7d_sonnet` and `7d_opus`
//! apply only to their matching model families. Absent quota kinds are not
//! synthesized into requirements. `unified` is not itself an exhaustion window; its
//! top-level flags enrich the overage assessment.
//!
//! ## Reset semantics
//!
//! - `7d_fable` uses the same `classify_base_snapshot` tier classification as
//!   `7d`.
//! - Its use-it-or-lose-it urgency contribution is zero unless the snapshot is
//!   fresh, has finite utilization, and has a future `resets_at`; the
//!   pressure-side reset gate enforces this independently of tier membership.
//! - Stale + `rejected` + future reset: hard negative (rejection still live).
//! - Stale + `rejected` + past reset: unknown (rejection expired).

use cc_lb_clock::{ClockHandle, SystemClock, unix_millis};
use cc_lb_domain::{
    BUILTIN_SUBSCRIPTION_PREFERENCE_ID, BUILTIN_SUBSCRIPTION_PREFERENCE_NAME, CachePricingSummary,
    Principal, SubscriptionQuotaCandidateSnapshot, SubscriptionQuotaDataState, UpstreamCandidate,
    UpstreamKind,
};
use cc_lb_routing::{FilterError, FilterOutput, FilterPlugin, RoutingContext};
use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

// -- Reason strings surfaced on FilterOutput.reason (log/audit surface). -----

pub(crate) const SUBSCRIPTION_ALIVE_REASON: &str = "keep:best_subscription_candidate";
pub(crate) const XAI_SOFT_DEMOTED_REASON: &str = "xai_subscription_meter_exhausted_soft_demoted";
pub(crate) const API_KEY_FALLBACK_REASON: &str = "keep:api_key_subscription_exhausted";
pub(crate) const NO_API_KEY_REASON: &str = "drop:subscription_exhausted_no_api_key";
pub(crate) const NO_SUBSCRIPTION_REASON: &str = "keep:no_subscription_candidates";
pub(crate) const NOT_APPLICABLE_REASON: &str = "keep:not_applicable_no_anthropic_candidates";
pub(crate) const SINGLE_CANDIDATE_PRESERVED_REASON: &str =
    "keep:single_candidate_preserved_subscription_exhausted";

// -- Window labels. ----------------------------------------------------------

pub(crate) const WINDOW_FIVE_HOUR: &str = "5h";
pub(crate) const WINDOW_SEVEN_DAY: &str = "7d";
pub(crate) const WINDOW_SEVEN_DAY_FABLE: &str = "7d_fable";
pub(crate) const WINDOW_SEVEN_DAY_SONNET: &str = "7d_sonnet";
pub(crate) const WINDOW_SEVEN_DAY_OPUS: &str = "7d_opus";
const WINDOW_GEMINI_FIVE_HOUR: &str = "gemini_5h";
const WINDOW_GEMINI_SEVEN_DAY: &str = "gemini_7d";
const WINDOW_THIRD_PARTY_FIVE_HOUR: &str = "third_party_5h";
const WINDOW_THIRD_PARTY_SEVEN_DAY: &str = "third_party_7d";
const WINDOW_XAI_WEEKLY: &str = "xai_weekly";
const WINDOW_XAI_MONTHLY: &str = "xai_monthly";
const WINDOW_MUSE_FIVE_HOUR: &str = "muse_5h";
const WINDOW_MUSE_WEEKLY: &str = "muse_7d";
pub(crate) const WINDOW_OVERAGE: &str = "overage";
pub(crate) const WINDOW_UNIFIED: &str = "unified";
pub(crate) const FABLE_MODEL: &str = "claude-fable-5";
const SONNET_MODEL_PREFIX: &str = "claude-sonnet-";
const OPUS_MODEL_PREFIX: &str = "claude-opus-";

// -- Algorithm constants. ---------------------------------------------------

/// Exponent retained by the v10 overage urgency formula.
pub(crate) const HEADROOM_EXPONENT: i32 = 2;

const FIVE_HOUR_WINDOW_LEN_SECS: u64 = 18_000;
const SEVEN_DAY_WINDOW_LEN_SECS: u64 = 604_800;
const THIRTY_DAY_WINDOW_LEN_SECS: u64 = 30 * 86_400;
const FIVE_HOUR_GAMMA: f64 = 1.0;
const SEVEN_DAY_GAMMA: f64 = 1.3;
const FIVE_HOUR_TARGET_FLOOR: f64 = 0.01;
const SEVEN_DAY_TARGET_FLOOR: f64 = 0.01;
const SMOOTHMAX_P: f64 = 6.0;
const SEVEN_DAY_SMOOTHMAX_WEIGHT: f64 = 1.0;

/// Guard below which aggregate urgency uses its neutral quota factor.
pub(crate) const EPSILON: f64 = 1e-12;

/// Nominal remaining-seconds denominator for overage-tier urgency. Anthropic
/// overage windows do not carry a reliable `resets_at`; billing rolls over on
/// the monthly boundary, so we use a fixed 30-day nominal.
pub(crate) const OVERAGE_REMAINING_NOMINAL_SECS: u64 = 30 * 86_400;

/// Baseline overage urgency for candidates whose utilization we cannot read.
pub(crate) const OVERAGE_UNKNOWN_WEIGHT: f64 = 0.5;

pub(crate) const CACHE_COST_BASIS_VERSION: &str = "v1";
const OVERAGE_WARNING_MULTIPLIER: f64 = 0.20;

const COST_FIRST_FORMULA_VERSION: &str = "cost-first-v2";

// -- Config knobs (compiled defaults today; expose per-principal later). ----

struct FilterConfig {
    unknown_probe_enabled: bool,
    stale_rejected_without_reset_blocks: bool,
    hard_overage_block_wins: bool,
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            unknown_probe_enabled: true,
            stale_rejected_without_reset_blocks: true,
            hard_overage_block_wins: true,
        }
    }
}

// -- Public plugin type. ----------------------------------------------------

#[derive(Clone)]
pub struct SubscriptionPreferenceFilter {
    clock: ClockHandle,
}

impl fmt::Debug for SubscriptionPreferenceFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionPreferenceFilter")
            .finish_non_exhaustive()
    }
}

impl Default for SubscriptionPreferenceFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl SubscriptionPreferenceFilter {
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    pub fn with_clock(clock: ClockHandle) -> Self {
        Self { clock }
    }
}

impl FilterPlugin for SubscriptionPreferenceFilter {
    fn filter(
        &self,
        ctx: &RoutingContext,
        _principal: &Principal,
        candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        let config = FilterConfig::default();
        let now_unix_millis = u64::try_from(unix_millis(self.clock.now())).unwrap_or(u64::MAX);
        Ok(evaluate(ctx, candidates, &config, now_unix_millis))
    }

    fn preference_rank(&self, ctx: &cc_lb_routing::PreferenceContext<'_>) -> Option<(u32, u64)> {
        if let Some(score) = &ctx.candidate.cache_score
            && score.ambiguity_reason.as_deref() == Some("gemini_implicit_prefix_estimate")
            && score.predicted_cache_read_tokens > 0
        {
            return Some((score.predicted_cache_read_tokens, 0));
        }
        if !ctx.has_session_key && *ctx.strategy == cc_lb_domain::TerminalStrategy::Random {
            return ctx.placed_at_ms.map(|at| (0, at));
        }
        None
    }

    fn plugin_id(&self) -> Uuid {
        BUILTIN_SUBSCRIPTION_PREFERENCE_ID
    }

    fn plugin_name(&self) -> &str {
        BUILTIN_SUBSCRIPTION_PREFERENCE_NAME
    }
}

// -- Evaluation entry point. ------------------------------------------------

fn evaluate(
    ctx: &RoutingContext,
    candidates: &[UpstreamCandidate],
    config: &FilterConfig,
    now_unix_millis: u64,
) -> FilterOutput {
    if !candidates.iter().any(|candidate| {
        cc_lb_domain::BUILTIN_SUBSCRIPTION_PREFERENCE_SUPPORTED_PROVIDERS
            .contains(&candidate.kind.provider())
    }) {
        return FilterOutput {
            kept_upstream_ids: candidates.iter().map(|c| c.upstream_id).collect(),
            reason: NOT_APPLICABLE_REASON.to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        };
    }
    let canonical_model = ctx.canonical_model_id.as_str();
    // Preserve the original Anthropic scope even for mixed-provider inputs.
    // Normal routing has already restricted candidates to the request provider.
    let anthropic_scope = candidates.iter().any(|candidate| {
        matches!(
            candidate.kind,
            UpstreamKind::AnthropicOauth | UpstreamKind::AnthropicApiKey
        )
    });
    let has_subscription = candidates.iter().any(|candidate| {
        in_provider_scope(candidate.kind, anthropic_scope)
            && candidate.kind.credential_kind() == cc_lb_domain::CredentialKind::Oauth
    });
    let has_api_key = candidates.iter().any(|candidate| {
        in_provider_scope(candidate.kind, anthropic_scope)
            && candidate.kind.credential_kind() == cc_lb_domain::CredentialKind::ApiKey
    });

    if !has_subscription {
        return FilterOutput {
            kept_upstream_ids: collect_api_keys(candidates, anthropic_scope),
            reason: if has_api_key {
                if anthropic_scope {
                    NO_SUBSCRIPTION_REASON
                } else {
                    API_KEY_FALLBACK_REASON
                }
            } else {
                NOT_APPLICABLE_REASON
            }
            .to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        };
    }

    let mut buckets: [Vec<Assessment<'_>>; 5] =
        [Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for (index, candidate) in candidates.iter().enumerate() {
        if !in_provider_scope(candidate.kind, anthropic_scope)
            || candidate.kind.credential_kind() != cc_lb_domain::CredentialKind::Oauth
        {
            continue;
        }
        let base_windows = subscription_base_windows(candidate.kind, canonical_model);
        if let Some(assessment) =
            assess_candidate(candidate, index, base_windows, config, now_unix_millis)
        {
            buckets[assessment.tier as usize].push(assessment);
        }
    }

    let all_assessments: Vec<cc_lb_routing_trace::CandidateUrgency> = buckets
        .iter()
        .flat_map(|bucket| {
            let max_cache_value_micros =
                max_positive_cache_value_micros(bucket, &ctx.cache_pricing);
            let native_read_baseline_tokens = native_observation_baseline_tokens(bucket);
            bucket.iter().map(move |a| {
                let cache_tokens = candidate_cache_read_tokens(a);
                let cache_value_micros =
                    candidate_cache_value_micros(a.candidate, &ctx.cache_pricing);
                let cache_ratio =
                    cache_value_ratio_within_bucket(cache_value_micros, max_cache_value_micros);
                let tier_urgency = a.tier_urgency();
                let estimated_input_cost_micros = estimate_candidate_input_cost_micros(
                    a.candidate,
                    &ctx.cache_pricing,
                    native_read_baseline_tokens,
                )
                .unwrap_or(0);
                let cache_savings_ratio = cache_read_savings_ratio(a.candidate, &ctx.cache_pricing);
                cc_lb_routing_trace::CandidateUrgency {
                    upstream_id: a.candidate.upstream_id,
                    tier: tier_to_plugin_api(a.tier),
                    quota_urgency: tier_urgency,
                    quota_urgency_5h: matches!(a.tier, Tier::KnownBase | Tier::PartialBase)
                        .then_some(a.quota_urgency_5h),
                    quota_urgency_7d: matches!(a.tier, Tier::KnownBase | Tier::PartialBase)
                        .then_some(a.quota_urgency_7d),
                    quota_urgency_combined: matches!(a.tier, Tier::KnownBase | Tier::PartialBase)
                        .then_some(a.quota_urgency_combined),
                    predicted_cache_read_tokens: cache_tokens,
                    predicted_cache_creation_tokens_5m: candidate_cache_creation_tokens_5m(a),
                    predicted_cache_creation_tokens_1h: candidate_cache_creation_tokens_1h(a),
                    predicted_uncached_input_tokens: candidate_uncached_input_tokens(a),
                    cache_ratio,
                    warning_multiplier: a.warning_multiplier,
                    cache_savings_ratio,
                    estimated_input_cost_micros,
                    cache_value_micros,
                    matched_v3_cache_key: a
                        .candidate
                        .cache_score
                        .as_ref()
                        .and_then(|score| score.matched_v3_cache_key.clone()),
                    matched_content_block_index: a
                        .candidate
                        .cache_score
                        .as_ref()
                        .and_then(|score| score.matched_content_block_index),
                    breakpoint_content_block_index: a
                        .candidate
                        .cache_score
                        .as_ref()
                        .and_then(|score| score.breakpoint_content_block_index),
                    lookback_distance: a
                        .candidate
                        .cache_score
                        .as_ref()
                        .and_then(|score| score.lookback_distance),
                    token_estimate_source: a
                        .candidate
                        .cache_score
                        .as_ref()
                        .and_then(|score| score.token_estimate_source.clone()),
                }
            })
        })
        .collect();

    for bucket in buckets.iter() {
        if bucket.is_empty() {
            continue;
        }
        let bucket_v3_cache_key = bucket_v3_cache_key(bucket, &ctx.cache_pricing);
        let selection = pick_within_tier(bucket, &ctx.cache_pricing);
        let formula_winner = selection.winner;
        let chosen_tier = tier_to_plugin_api(formula_winner.tier);
        let kept_upstream_id = formula_winner.candidate.upstream_id;

        let switch_gate_reason = if formula_winner.tier == Tier::SoftDemoted {
            XAI_SOFT_DEMOTED_REASON
        } else {
            "formula_winner"
        };
        let trace = cc_lb_routing_trace::SubscriptionPreferenceTrace {
            chosen_tier,
            candidates: all_assessments,
            formula_version: Some(COST_FIRST_FORMULA_VERSION.to_owned()),
            cache_cost_basis_version: Some(CACHE_COST_BASIS_VERSION.to_owned()),
            formula_winner_upstream_id: Some(formula_winner.candidate.upstream_id),
            kept_upstream_id: Some(kept_upstream_id),
            switch_gate_reason: Some(switch_gate_reason.to_owned()),
            bucket_v3_cache_key: bucket_v3_cache_key.map(str::to_owned),
        };
        return FilterOutput {
            kept_upstream_ids: vec![kept_upstream_id],
            reason: SUBSCRIPTION_ALIVE_REASON.to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: Some(trace),
        };
    }

    if has_api_key {
        FilterOutput {
            kept_upstream_ids: collect_api_keys(candidates, anthropic_scope),
            reason: API_KEY_FALLBACK_REASON.to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        }
    } else if let [only] = candidates
        && only.kind != UpstreamKind::XaiOauth
        // An exhausted Muse subscription serves no new generation before its
        // reset. Resource reads and deletes still reach the account that owns them.
        && (only.kind != UpstreamKind::MuseOauth || ctx.method != http::Method::POST)
    {
        // A set already reduced to one upstream (e.g. by hard upstream affinity) has no other
        // account to prefer; dropping it would only turn a pinned request into a local failure.
        FilterOutput {
            kept_upstream_ids: vec![only.upstream_id],
            reason: SINGLE_CANDIDATE_PRESERVED_REASON.to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        }
    } else {
        FilterOutput {
            kept_upstream_ids: Vec::new(),
            reason: NO_API_KEY_REASON.to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        }
    }
}

const BASE_WINDOWS: [&str; 2] = [WINDOW_FIVE_HOUR, WINDOW_SEVEN_DAY];
const FABLE_BASE_WINDOWS: [&str; 3] = [WINDOW_FIVE_HOUR, WINDOW_SEVEN_DAY, WINDOW_SEVEN_DAY_FABLE];
const SONNET_BASE_WINDOWS: [&str; 3] =
    [WINDOW_FIVE_HOUR, WINDOW_SEVEN_DAY, WINDOW_SEVEN_DAY_SONNET];
const OPUS_BASE_WINDOWS: [&str; 3] = [WINDOW_FIVE_HOUR, WINDOW_SEVEN_DAY, WINDOW_SEVEN_DAY_OPUS];
const GEMINI_BASE_WINDOWS: [&str; 2] = [WINDOW_GEMINI_FIVE_HOUR, WINDOW_GEMINI_SEVEN_DAY];
const THIRD_PARTY_BASE_WINDOWS: [&str; 2] =
    [WINDOW_THIRD_PARTY_FIVE_HOUR, WINDOW_THIRD_PARTY_SEVEN_DAY];
const XAI_BASE_WINDOWS: [&str; 2] = [WINDOW_XAI_WEEKLY, WINDOW_XAI_MONTHLY];
const MUSE_BASE_WINDOWS: [&str; 2] = [WINDOW_MUSE_FIVE_HOUR, WINDOW_MUSE_WEEKLY];

#[deny(clippy::wildcard_enum_match_arm)]
fn subscription_base_windows(kind: UpstreamKind, canonical_model: &str) -> &'static [&'static str] {
    match kind {
        UpstreamKind::AnthropicOauth => relevant_base_windows(canonical_model),
        UpstreamKind::OpenaiOauth => &BASE_WINDOWS,
        UpstreamKind::GeminiOauth if canonical_model.starts_with("gemini-") => &GEMINI_BASE_WINDOWS,
        UpstreamKind::GeminiOauth
            if canonical_model.starts_with("claude-")
                || canonical_model.starts_with("gpt-oss-") =>
        {
            &THIRD_PARTY_BASE_WINDOWS
        }
        UpstreamKind::XaiOauth => &XAI_BASE_WINDOWS,
        UpstreamKind::MuseOauth => &MUSE_BASE_WINDOWS,
        // Unidentified Gemini models and API-key kinds have no routable quota windows.
        UpstreamKind::GeminiOauth
        | UpstreamKind::AnthropicApiKey
        | UpstreamKind::OpenaiApiKey
        | UpstreamKind::GeminiApiKey
        | UpstreamKind::VertexApiKey
        | UpstreamKind::VertexCredential
        | UpstreamKind::XaiApiKey
        | UpstreamKind::MuseApiKey => &[],
    }
}

fn relevant_base_windows(canonical_model: &str) -> &'static [&'static str] {
    if canonical_model == FABLE_MODEL {
        &FABLE_BASE_WINDOWS
    } else if canonical_model.starts_with(SONNET_MODEL_PREFIX) {
        &SONNET_BASE_WINDOWS
    } else if canonical_model.starts_with(OPUS_MODEL_PREFIX) {
        &OPUS_BASE_WINDOWS
    } else {
        &BASE_WINDOWS
    }
}

/// Whether the filter's own assessment proves this OAuth candidate unusable
/// (base quota exhausted with no usable overage). Failover uses it so a
/// retry never revives an account the filter already knows is exhausted.
pub fn subscription_hard_blocked(
    canonical_model: &str,
    candidate: &UpstreamCandidate,
    now_unix_millis: u64,
) -> bool {
    candidate.kind.credential_kind() == cc_lb_domain::CredentialKind::Oauth
        && assess_candidate(
            candidate,
            0,
            subscription_base_windows(candidate.kind, canonical_model),
            &FilterConfig::default(),
            now_unix_millis,
        )
        .is_none()
}

/// Subscriptions that all ran out of quota.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExhaustedSubscriptionPool {
    /// Earliest known reset that gives one account its quota back. In the past
    /// when that reset is due and cc-lb still waits for the next quota reading.
    resets_at_unix_secs: Option<u64>,
}

impl ExhaustedSubscriptionPool {
    /// Seconds until the pool can serve again, or `None` when that is not known.
    pub fn reset_after_secs(self, now_unix_secs: u64) -> Option<u64> {
        self.resets_at_unix_secs?
            .checked_sub(now_unix_secs)
            .filter(|secs| *secs > 0)
    }

    /// Joins the results for two parts of one pool.
    pub fn join(left: Option<Self>, right: Option<Self>) -> Option<Self> {
        let (Some(a), Some(b)) = (left, right) else {
            return left.or(right);
        };
        Some(Self {
            resets_at_unix_secs: a
                .resets_at_unix_secs
                .into_iter()
                .chain(b.resets_at_unix_secs)
                .min(),
        })
    }
}

/// Reports whether quota is what keeps `candidates` from serving: every one is
/// hard-blocked, and at least one gets its quota back at a reset. A disabled
/// subscription never does, so it does not count as exhausted.
pub fn exhausted_subscription_pool(
    canonical_model: &str,
    candidates: &[UpstreamCandidate],
    now_unix_millis: u64,
) -> Option<ExhaustedSubscriptionPool> {
    if !candidates
        .iter()
        .all(|candidate| subscription_hard_blocked(canonical_model, candidate, now_unix_millis))
    {
        return None;
    }
    let now_secs = now_unix_millis / 1_000;
    candidates.iter().fold(None, |pool, candidate| {
        ExhaustedSubscriptionPool::join(
            pool,
            exhausted_candidate(canonical_model, candidate, now_secs),
        )
    })
}

fn exhausted_candidate(
    canonical_model: &str,
    candidate: &UpstreamCandidate,
    now_secs: u64,
) -> Option<ExhaustedSubscriptionPool> {
    let config = FilterConfig::default();
    let mut blocking = subscription_base_windows(candidate.kind, canonical_model)
        .iter()
        .filter_map(|window| find_snapshot(candidate, window))
        .filter(|snapshot| {
            classify_base_snapshot(candidate.kind, Some(*snapshot), now_secs, &config)
                == BaseSignal::HardNegative
        })
        .peekable();
    // Without a blocking window the overage state blocks, which has no reset.
    let mut resets_at_unix_secs = blocking.peek().and(Some(0));
    for snapshot in blocking {
        if snapshot.disabled_reason.is_some() {
            return None;
        }
        // The account serves again only after its last blocking window resets.
        resets_at_unix_secs = resets_at_unix_secs
            .zip(snapshot.resets_at_unix_secs)
            .map(|(latest, reset)| latest.max(reset));
    }
    Some(ExhaustedSubscriptionPool {
        resets_at_unix_secs,
    })
}

/// A full xAI meter lowers routing priority but the provider decides whether
/// the account can still spend credits. Use the same signals as the filter.
pub fn xai_subscription_depleted(candidate: &UpstreamCandidate, now_unix_millis: u64) -> bool {
    let config = FilterConfig::default();
    candidate.kind == UpstreamKind::XaiOauth
        && XAI_BASE_WINDOWS.iter().any(|window| {
            matches!(
                classify_base_snapshot(
                    candidate.kind,
                    find_snapshot(candidate, window),
                    now_unix_millis / 1_000,
                    &config
                ),
                BaseSignal::SoftDemoted
            )
        })
}

fn in_provider_scope(kind: UpstreamKind, anthropic_scope: bool) -> bool {
    !anthropic_scope || kind.provider() == cc_lb_domain::Provider::Anthropic
}

fn collect_api_keys(candidates: &[UpstreamCandidate], anthropic_scope: bool) -> Vec<Uuid> {
    candidates
        .iter()
        .filter(|candidate| {
            in_provider_scope(candidate.kind, anthropic_scope)
                && candidate.kind.credential_kind() == cc_lb_domain::CredentialKind::ApiKey
        })
        .map(|candidate| candidate.upstream_id)
        .collect()
}

// -- Tier & signal types. ---------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Tier {
    KnownBase = 0,
    PartialBase = 1,
    Overage = 2,
    UnknownProbe = 3,
    SoftDemoted = 4,
}

fn tier_to_plugin_api(tier: Tier) -> cc_lb_domain::SubscriptionTier {
    match tier {
        Tier::KnownBase => cc_lb_domain::SubscriptionTier::KnownBase,
        Tier::PartialBase => cc_lb_domain::SubscriptionTier::PartialBase,
        Tier::Overage => cc_lb_domain::SubscriptionTier::Overage,
        Tier::UnknownProbe | Tier::SoftDemoted => cc_lb_domain::SubscriptionTier::UnknownProbe,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BaseSignal {
    CurrentPositive,
    WarningPositive,
    SoftDemoted,
    HardNegative,
    Unknown,
}

struct OverageAssessment {
    ok: bool,
    base_exhausted_hint: bool,
    /// Fresh, finite utilization on the overage window (if present). Used
    /// for overage-tier urgency; `None` means "use OVERAGE_UNKNOWN_WEIGHT".
    fresh_overage_util: Option<f64>,
}

struct Assessment<'a> {
    candidate: &'a UpstreamCandidate,
    original_index: usize,
    tier: Tier,
    /// Five-hour pressure after the weekly pace gate; this is the value that
    /// feeds `quota_urgency_combined` and the trace.
    quota_urgency_5h: f64,
    /// Five-hour pressure before the weekly pace gate, used only as a
    /// selection tiebreak after effective urgency.
    five_hour_pressure_raw: f64,
    quota_urgency_7d: f64,
    quota_urgency_combined: f64,
    overage_urgency: f64,
    warning_multiplier: f64,
}

impl Assessment<'_> {
    const fn tier_urgency(&self) -> f64 {
        match self.tier {
            Tier::KnownBase | Tier::PartialBase => {
                debug_assert!(self.quota_urgency_combined + EPSILON >= self.quota_urgency_5h);
                debug_assert!(self.quota_urgency_combined + EPSILON >= self.quota_urgency_7d);
                self.quota_urgency_combined
            }
            Tier::Overage => self.overage_urgency,
            Tier::UnknownProbe | Tier::SoftDemoted => 0.0,
        }
    }
}

#[derive(Clone, Copy)]
struct BaseWindowPressureConfig {
    window_len_secs: u64,
    gamma: f64,
    target_floor: f64,
}

// -- Candidate assessment. --------------------------------------------------

fn assess_candidate<'a>(
    candidate: &'a UpstreamCandidate,
    original_index: usize,
    base_windows: &[&'static str],
    config: &FilterConfig,
    now_unix_millis: u64,
) -> Option<Assessment<'a>> {
    let now_secs = now_unix_millis / 1_000;

    let mut positive_count = 0u32;
    let mut warning_positive_count = 0u32;
    let mut soft_demoted_count = 0u32;
    let mut hard_negative_count = 0u32;
    let mut total = 0u32;
    let mut five_hour_pressure = 0.0f64;
    let mut shared_weekly_pressure = 0.0f64;
    let mut model_scoped_weekly_pressure = 0.0f64;
    for window in base_windows.iter().copied() {
        let snapshot = find_snapshot(candidate, window);
        // Explicit provider absence means this account has no constraint for
        // the window, including Anthropic accounts without a five-hour limit.
        // Missing or stale observations still participate as unknown windows.
        if snapshot.is_some_and(|snapshot| snapshot.state == SubscriptionQuotaDataState::Absent) {
            continue;
        }
        total += 1;
        let signal = classify_base_snapshot(candidate.kind, snapshot, now_secs, config);
        match signal {
            BaseSignal::CurrentPositive | BaseSignal::WarningPositive => {
                positive_count += 1;
                if signal == BaseSignal::WarningPositive {
                    warning_positive_count += 1;
                }
                match window {
                    WINDOW_FIVE_HOUR
                    | WINDOW_GEMINI_FIVE_HOUR
                    | WINDOW_THIRD_PARTY_FIVE_HOUR
                    | WINDOW_MUSE_FIVE_HOUR => {
                        five_hour_pressure = base_window_pressure(snapshot, now_secs);
                    }
                    WINDOW_SEVEN_DAY
                    | WINDOW_GEMINI_SEVEN_DAY
                    | WINDOW_THIRD_PARTY_SEVEN_DAY
                    | WINDOW_XAI_WEEKLY
                    | WINDOW_XAI_MONTHLY
                    | WINDOW_MUSE_WEEKLY => {
                        let pressure = base_window_pressure(snapshot, now_secs);
                        shared_weekly_pressure = if shared_weekly_pressure == 0.0 {
                            pressure
                        } else {
                            weekly_smoothmax(shared_weekly_pressure, pressure)
                        };
                    }
                    WINDOW_SEVEN_DAY_FABLE | WINDOW_SEVEN_DAY_SONNET | WINDOW_SEVEN_DAY_OPUS => {
                        model_scoped_weekly_pressure = base_window_pressure(snapshot, now_secs);
                    }
                    _ => {}
                }
            }
            BaseSignal::SoftDemoted => soft_demoted_count += 1,
            BaseSignal::HardNegative => hard_negative_count += 1,
            BaseSignal::Unknown => {}
        }
    }
    let five_hour_pressure_raw = five_hour_pressure;
    if !five_hour_pressure_can_forfeit_weekly_quota(candidate, base_windows, now_secs) {
        five_hour_pressure = 0.0;
    }
    let effective_weekly_pressure =
        weekly_smoothmax(shared_weekly_pressure, model_scoped_weekly_pressure);
    let base_urgency = weighted_smoothmax(five_hour_pressure, effective_weekly_pressure);

    let overage = assess_overage(candidate, config, now_unix_millis);
    let base_proven_blocked = hard_negative_count > 0 || overage.base_exhausted_hint;

    let (tier, quota_urgency_5h, quota_urgency_7d, quota_urgency_combined, overage_urgency) =
        if base_proven_blocked {
            if overage.ok {
                (
                    Tier::Overage,
                    0.0,
                    0.0,
                    0.0,
                    overage_urgency(overage.fresh_overage_util),
                )
            } else {
                return None;
            }
        } else if soft_demoted_count > 0 {
            (Tier::SoftDemoted, 0.0, 0.0, 0.0, 0.0)
        } else if positive_count == total && total > 0 {
            (
                Tier::KnownBase,
                five_hour_pressure,
                effective_weekly_pressure,
                base_urgency,
                0.0,
            )
        } else if positive_count > 0 {
            (
                Tier::PartialBase,
                five_hour_pressure,
                effective_weekly_pressure,
                base_urgency,
                0.0,
            )
        } else if config.unknown_probe_enabled {
            (Tier::UnknownProbe, 0.0, 0.0, 0.0, 0.0)
        } else {
            return None;
        };

    Some(Assessment {
        candidate,
        original_index,
        tier,
        quota_urgency_5h,
        five_hour_pressure_raw: if matches!(tier, Tier::KnownBase | Tier::PartialBase) {
            five_hour_pressure_raw
        } else {
            0.0
        },
        quota_urgency_7d,
        quota_urgency_combined,
        overage_urgency,
        warning_multiplier: if tier == Tier::Overage && warning_positive_count > 0 {
            OVERAGE_WARNING_MULTIPLIER
        } else {
            1.0
        },
    })
}

/// Remaining ratio and seconds until reset for a snapshot that can drive
/// pressure: fresh, finite utilization, and a future `resets_at`.
fn usable_window(
    snapshot: Option<&SubscriptionQuotaCandidateSnapshot>,
    now_secs: u64,
) -> Option<(f64, u64)> {
    let snap = snapshot?;
    if snap.state != SubscriptionQuotaDataState::Fresh {
        return None;
    }
    let util = snap.utilization?;
    if !util.is_finite() {
        return None;
    }
    let resets_at = snap.resets_at_unix_secs?;
    if resets_at <= now_secs {
        return None;
    }
    Some((1.0 - util.clamp(0.0, 1.0), resets_at - now_secs))
}

/// Weekly pace gate (see module docs). Returns `false` only when the
/// five-hour and shared weekly snapshots are usable, the remaining shared
/// weekly fraction is at or below `(T7 - T5) / L7`, and every usable
/// model-scoped weekly window relevant to the request is also at or ahead of
/// that pace. Model-scoped windows can only keep the pressure, never suppress
/// it on their own.
fn five_hour_pressure_can_forfeit_weekly_quota(
    candidate: &UpstreamCandidate,
    base_windows: &[&'static str],
    now_secs: u64,
) -> bool {
    let (five_hour_window, seven_day_window) = if base_windows.contains(&WINDOW_GEMINI_FIVE_HOUR) {
        (WINDOW_GEMINI_FIVE_HOUR, WINDOW_GEMINI_SEVEN_DAY)
    } else if base_windows.contains(&WINDOW_THIRD_PARTY_FIVE_HOUR) {
        (WINDOW_THIRD_PARTY_FIVE_HOUR, WINDOW_THIRD_PARTY_SEVEN_DAY)
    } else if base_windows.contains(&WINDOW_MUSE_FIVE_HOUR) {
        (WINDOW_MUSE_FIVE_HOUR, WINDOW_MUSE_WEEKLY)
    } else {
        (WINDOW_FIVE_HOUR, WINDOW_SEVEN_DAY)
    };
    let Some((_, five_hour_secs)) =
        usable_window(find_snapshot(candidate, five_hour_window), now_secs)
    else {
        return true;
    };
    let behind_weekly_pace = |window: &str| {
        usable_window(find_snapshot(candidate, window), now_secs).map(
            |(remaining_ratio, weekly_secs)| {
                let secs_after_current_five_hour = weekly_secs.saturating_sub(five_hour_secs);
                remaining_ratio
                    > secs_after_current_five_hour as f64 / SEVEN_DAY_WINDOW_LEN_SECS as f64
            },
        )
    };
    match behind_weekly_pace(seven_day_window) {
        None | Some(true) => true,
        Some(false) => base_windows.iter().copied().any(|window| {
            matches!(
                window,
                WINDOW_SEVEN_DAY_FABLE | WINDOW_SEVEN_DAY_SONNET | WINDOW_SEVEN_DAY_OPUS
            ) && behind_weekly_pace(window) == Some(true)
        }),
    }
}

fn base_window_pressure(
    snapshot: Option<&SubscriptionQuotaCandidateSnapshot>,
    now_secs: u64,
) -> f64 {
    let Some(snap) = snapshot else {
        return 0.0;
    };
    let Some((remaining_ratio, secs_to_reset)) = usable_window(Some(snap), now_secs) else {
        return 0.0;
    };
    let Some(pressure_config) = base_window_pressure_config(snap.window.as_str()) else {
        return 0.0;
    };
    let time_ratio =
        (secs_to_reset as f64 / pressure_config.window_len_secs as f64).clamp(0.0, 1.0);
    pressure_from_ratios(remaining_ratio, time_ratio, pressure_config)
}

fn pressure_from_ratios(
    remaining_ratio: f64,
    time_ratio: f64,
    pressure_config: BaseWindowPressureConfig,
) -> f64 {
    let target = time_ratio
        .powf(pressure_config.gamma)
        .max(pressure_config.target_floor);
    (remaining_ratio / target).ln().max(0.0)
}

fn base_window_pressure_config(window: &str) -> Option<BaseWindowPressureConfig> {
    match window {
        WINDOW_FIVE_HOUR
        | WINDOW_GEMINI_FIVE_HOUR
        | WINDOW_THIRD_PARTY_FIVE_HOUR
        | WINDOW_MUSE_FIVE_HOUR => Some(BaseWindowPressureConfig {
            window_len_secs: FIVE_HOUR_WINDOW_LEN_SECS,
            gamma: FIVE_HOUR_GAMMA,
            target_floor: FIVE_HOUR_TARGET_FLOOR,
        }),
        WINDOW_SEVEN_DAY
        | WINDOW_GEMINI_SEVEN_DAY
        | WINDOW_THIRD_PARTY_SEVEN_DAY
        | WINDOW_SEVEN_DAY_FABLE
        | WINDOW_SEVEN_DAY_SONNET
        | WINDOW_SEVEN_DAY_OPUS
        | WINDOW_XAI_WEEKLY
        | WINDOW_MUSE_WEEKLY => Some(BaseWindowPressureConfig {
            window_len_secs: SEVEN_DAY_WINDOW_LEN_SECS,
            gamma: SEVEN_DAY_GAMMA,
            target_floor: SEVEN_DAY_TARGET_FLOOR,
        }),
        WINDOW_XAI_MONTHLY => Some(BaseWindowPressureConfig {
            window_len_secs: THIRTY_DAY_WINDOW_LEN_SECS,
            gamma: SEVEN_DAY_GAMMA,
            target_floor: SEVEN_DAY_TARGET_FLOOR,
        }),
        _ => None,
    }
}

fn weekly_smoothmax(shared_weekly_pressure: f64, model_scoped_weekly_pressure: f64) -> f64 {
    (shared_weekly_pressure.powf(SMOOTHMAX_P) + model_scoped_weekly_pressure.powf(SMOOTHMAX_P))
        .powf(1.0 / SMOOTHMAX_P)
}

fn weighted_smoothmax(five_hour_pressure: f64, seven_day_pressure: f64) -> f64 {
    (five_hour_pressure.powf(SMOOTHMAX_P)
        + (SEVEN_DAY_SMOOTHMAX_WEIGHT * seven_day_pressure).powf(SMOOTHMAX_P))
    .powf(1.0 / SMOOTHMAX_P)
}

fn overage_urgency(fresh_util: Option<f64>) -> f64 {
    match fresh_util {
        Some(u) if u.is_finite() => {
            let clamped = u.clamp(0.0, 1.0);
            let headroom = (1.0 - clamped).powi(HEADROOM_EXPONENT);
            headroom / (OVERAGE_REMAINING_NOMINAL_SECS as f64)
        }
        _ => OVERAGE_UNKNOWN_WEIGHT,
    }
}

fn classify_base_snapshot(
    kind: UpstreamKind,
    snapshot: Option<&SubscriptionQuotaCandidateSnapshot>,
    now_secs: u64,
    config: &FilterConfig,
) -> BaseSignal {
    let Some(snap) = snapshot else {
        return BaseSignal::Unknown;
    };
    // A missed poll cannot restore the weekly or monthly allowance.
    if kind == UpstreamKind::XaiOauth
        && matches!(
            snap.state,
            SubscriptionQuotaDataState::Fresh | SubscriptionQuotaDataState::Stale
        )
        && snap.disabled_reason.is_none()
        && snap.status.as_deref() != Some("rejected")
        && snap
            .utilization
            .is_some_and(|util| util.is_finite() && util >= 1.0)
    {
        return if snap
            .resets_at_unix_secs
            .is_some_and(|reset| reset <= now_secs)
        {
            BaseSignal::Unknown
        } else {
            BaseSignal::SoftDemoted
        };
    }
    // Meta restores the whole allowance at the reset, before the next poll sees it.
    if kind == UpstreamKind::MuseOauth
        && snap.state == SubscriptionQuotaDataState::Fresh
        && snap.disabled_reason.is_none()
        && snap
            .resets_at_unix_secs
            .is_some_and(|reset| reset <= now_secs)
    {
        return BaseSignal::Unknown;
    }
    match snap.state {
        SubscriptionQuotaDataState::Absent | SubscriptionQuotaDataState::Unobserved => {
            BaseSignal::Unknown
        }
        SubscriptionQuotaDataState::Fresh => {
            if snap.disabled_reason.is_some() {
                return BaseSignal::HardNegative;
            }
            if snap.status.as_deref() == Some("rejected") {
                return BaseSignal::HardNegative;
            }
            if let Some(util) = snap.utilization
                && util.is_finite()
                && util >= 1.0
            {
                return BaseSignal::HardNegative;
            }
            let allowed_surpassed_threshold = match (snap.utilization, snap.surpassed_threshold) {
                (Some(util), Some(threshold)) => {
                    util.is_finite() && threshold.is_finite() && util >= threshold
                }
                (Some(_), None) | (None, Some(_)) | (None, None) => false,
            };
            match snap.status.as_deref() {
                Some("rejected") => BaseSignal::HardNegative,
                Some("allowed_warning") => BaseSignal::WarningPositive,
                Some("allowed") if allowed_surpassed_threshold => BaseSignal::WarningPositive,
                Some("allowed") => BaseSignal::CurrentPositive,
                Some(_) | None => utilization_signal(snap.utilization),
            }
        }
        SubscriptionQuotaDataState::Stale => {
            let hard_negative = snap.disabled_reason.is_some()
                || snap
                    .utilization
                    .is_some_and(|util| util.is_finite() && util >= 1.0)
                || snap.status.as_deref() == Some("rejected");
            if !hard_negative {
                return BaseSignal::Unknown;
            }
            match snap.resets_at_unix_secs {
                Some(resets_at) if resets_at > now_secs => BaseSignal::HardNegative,
                Some(_) => BaseSignal::Unknown,
                None => {
                    if config.stale_rejected_without_reset_blocks {
                        BaseSignal::HardNegative
                    } else {
                        BaseSignal::Unknown
                    }
                }
            }
        }
    }
}

fn utilization_signal(util: Option<f64>) -> BaseSignal {
    match util {
        Some(u) if (0.0..1.0).contains(&u) => BaseSignal::CurrentPositive,
        _ => BaseSignal::Unknown,
    }
}

fn assess_overage(
    candidate: &UpstreamCandidate,
    config: &FilterConfig,
    now_unix_millis: u64,
) -> OverageAssessment {
    let overage_snap = find_snapshot(candidate, WINDOW_OVERAGE);
    let unified_snap = find_snapshot(candidate, WINDOW_UNIFIED);
    let fresh_overage_snap =
        overage_snap.filter(|snapshot| snapshot.state == SubscriptionQuotaDataState::Fresh);
    let fresh_unified_snap =
        unified_snap.filter(|snapshot| snapshot.state == SubscriptionQuotaDataState::Fresh);
    let fresh_snapshots = [fresh_overage_snap, fresh_unified_snap];
    let all_snapshots = [overage_snap, unified_snap];
    let codex = candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth
        && all_snapshots
            .iter()
            .flatten()
            .any(|snapshot| snapshot.credits.is_some());
    let credit_flag =
        |field, restrictive| select_credit_flag(all_snapshots, field, restrictive, now_unix_millis);
    let has_credits = credit_flag(
        |credits: &cc_lb_domain::SubscriptionQuotaCredits| {
            (credits.has_credits, credits.observations.has_credits)
        },
        false,
    );
    let unlimited = credit_flag(
        |credits: &cc_lb_domain::SubscriptionQuotaCredits| {
            (credits.unlimited, credits.observations.unlimited)
        },
        false,
    );
    let limit_reached = credit_flag(
        |credits: &cc_lb_domain::SubscriptionQuotaCredits| {
            (credits.limit_reached, credits.observations.limit_reached)
        },
        true,
    );
    let credit_available = has_credits == Some((true, true)) || unlimited == Some((true, true));

    let overage_status = fresh_overage_snap.and_then(|snapshot| snapshot.status.as_deref());
    let overage_util = fresh_overage_snap
        .and_then(|snapshot| snapshot.utilization)
        .filter(|utilization| utilization.is_finite());
    let overage_in_use = fresh_snapshots
        .iter()
        .flatten()
        .any(|snapshot| snapshot.overage_in_use == Some(true));
    let fallback_available = fresh_snapshots.iter().flatten().any(|snapshot| {
        snapshot.fallback_available == Some(true) && (!codex || snapshot.credits.is_none())
    }) || (codex && credit_available);
    let extra_usage_available = fresh_snapshots.iter().flatten().any(|snapshot| {
        snapshot.extra_usage_enabled == Some(true)
            && snapshot_extra_usage_remaining(snapshot).is_some_and(|remaining| remaining > 0.0)
    });

    let positive = matches!(overage_status, Some("allowed") | Some("allowed_warning"))
        || overage_util.is_some_and(|utilization| utilization < 1.0)
        || fallback_available
        || overage_in_use
        || extra_usage_available;

    let fallback_unavailable =
        all_snapshots.iter().flatten().any(|snapshot| {
            snapshot.fallback_available == Some(false) && (!codex || snapshot.credits.is_none())
        }) || (codex && has_credits.is_some_and(|(value, _)| !value) && !credit_available);
    let overage_status_blocked = overage_status == Some("rejected");
    let overage_util_blocked = overage_util.is_some_and(|utilization| utilization >= 1.0);
    let extra_usage_disabled = all_snapshots
        .iter()
        .flatten()
        .any(|snapshot| snapshot.extra_usage_enabled == Some(false));
    let extra_usage_exhausted = all_snapshots.iter().flatten().any(|snapshot| {
        snapshot.extra_usage_enabled == Some(true)
            && snapshot_extra_usage_remaining(snapshot).is_some_and(|remaining| remaining <= 0.0)
    });
    let credits_limit_reached = if codex {
        limit_reached.is_some_and(|(value, _)| value)
    } else {
        all_snapshots.iter().flatten().any(|snapshot| {
            snapshot
                .credits
                .as_ref()
                .is_some_and(|credits| credits.limit_reached == Some(true))
        })
    };
    let blocked = fallback_unavailable
        || credits_limit_reached
        || overage_status_blocked
        || overage_util_blocked
        || extra_usage_disabled
        || extra_usage_exhausted;

    let ok = if config.hard_overage_block_wins {
        positive && !blocked
    } else {
        positive
    };

    OverageAssessment {
        ok,
        base_exhausted_hint: overage_in_use,
        fresh_overage_util: overage_util,
    }
}

// Select explicit flags without cloning credit strings or allocating on routing.
// Missing legacy clocks tie conservatively; stale positives never admit traffic.
fn select_credit_flag(
    snapshots: [Option<&SubscriptionQuotaCandidateSnapshot>; 2],
    field: fn(
        &cc_lb_domain::SubscriptionQuotaCredits,
    ) -> (Option<bool>, Option<cc_lb_domain::CreditObservation>),
    restrictive: bool,
    now_unix_millis: u64,
) -> Option<(bool, bool)> {
    let mut selected: Option<(bool, cc_lb_domain::CreditObservation, bool)> = None;
    for snapshot in snapshots.into_iter().flatten() {
        if matches!(
            snapshot.state,
            SubscriptionQuotaDataState::Absent | SubscriptionQuotaDataState::Unobserved
        ) {
            continue;
        }
        let Some(credits) = snapshot.credits.as_ref() else {
            continue;
        };
        let (Some(value), observation) = field(credits) else {
            continue;
        };
        let evidence = observation.unwrap_or(cc_lb_domain::CreditObservation {
            observed_at_unix_millis: snapshot.observed_at_unix_millis.unwrap_or(0),
            source: if snapshot.source.as_deref() == Some("api") {
                cc_lb_domain::CreditSource::Api
            } else {
                cc_lb_domain::CreditSource::Header
            },
            request_order: None,
        });
        let fresh = observation.map_or(snapshot.state == SubscriptionQuotaDataState::Fresh, |o| {
            o.is_fresh(now_unix_millis, snapshot.max_staleness_secs)
        });
        if selected.is_none_or(|(current, at, _)| {
            evidence.recency(at).is_gt()
                || (evidence.recency(at).is_eq()
                    && (value == restrictive || current != restrictive))
        }) {
            selected = Some((value, evidence, fresh));
        }
    }
    selected.map(|(value, _, fresh)| (value, fresh))
}

fn snapshot_extra_usage_remaining(s: &SubscriptionQuotaCandidateSnapshot) -> Option<f64> {
    match (s.extra_usage_monthly_limit, s.extra_usage_used_credits) {
        (Some(limit), Some(used)) if limit.is_finite() && used.is_finite() => Some(limit - used),
        (Some(limit), None) if limit.is_finite() => Some(limit),
        _ => None,
    }
}

fn find_snapshot<'a>(
    candidate: &'a UpstreamCandidate,
    window: &str,
) -> Option<&'a SubscriptionQuotaCandidateSnapshot> {
    candidate
        .subscription_quotas
        .iter()
        .find(|s| s.window == window)
}

// -- Cost-first selection. ---------------------------------------------------

struct TierSelection<'a, 'b> {
    winner: &'b Assessment<'a>,
}

fn pick_within_tier<'a, 'b>(
    bucket: &'b [Assessment<'a>],
    pricing: &CachePricingSummary,
) -> TierSelection<'a, 'b> {
    debug_assert!(!bucket.is_empty());

    if bucket.len() == 1 {
        return TierSelection { winner: &bucket[0] };
    }

    let native_read_baseline_tokens = native_observation_baseline_tokens(bucket);
    let min_cost = bucket
        .iter()
        .filter_map(|assessment| {
            estimate_candidate_input_cost_micros(
                assessment.candidate,
                pricing,
                native_read_baseline_tokens,
            )
        })
        .min();

    let mut winner = CostFirstCandidate {
        assessment: &bucket[0],
        cost: None,
    };

    match min_cost {
        Some(min_cost) => {
            let mut found_near_cost_candidate = false;
            for assessment in bucket {
                let Some(cost) = estimate_candidate_input_cost_micros(
                    assessment.candidate,
                    pricing,
                    native_read_baseline_tokens,
                ) else {
                    continue;
                };
                if u128::from(cost) * 100 > u128::from(min_cost) * 105 {
                    continue;
                }

                let candidate = CostFirstCandidate {
                    assessment,
                    cost: Some(cost),
                };
                if !found_near_cost_candidate
                    || candidate.compare_for_winner(winner) == Ordering::Greater
                {
                    winner = candidate;
                    found_near_cost_candidate = true;
                }
            }
            debug_assert!(found_near_cost_candidate);
        }
        None => {
            for assessment in &bucket[1..] {
                let candidate = CostFirstCandidate {
                    assessment,
                    cost: None,
                };
                if candidate.compare_for_winner(winner) == Ordering::Greater {
                    winner = candidate;
                }
            }
        }
    }

    TierSelection {
        winner: winner.assessment,
    }
}

/// Read-token count on a bucket assessment. Collapses `None` cache_score and
/// `Some(0)` into zero because both mean "no cache-read benefit for this
/// request"; they tie under the max-in-bucket comparison and both produce
/// `cache_ratio = 0` when they are the only signal.
fn candidate_cache_read_tokens(assessment: &Assessment<'_>) -> u32 {
    assessment
        .candidate
        .cache_score
        .as_ref()
        .map_or(0, |score| score.predicted_cache_read_tokens)
}

fn candidate_cache_creation_tokens_5m(assessment: &Assessment<'_>) -> u32 {
    assessment
        .candidate
        .cache_score
        .as_ref()
        .map_or(0, |score| score.predicted_cache_creation_tokens_5m)
}

fn candidate_cache_creation_tokens_1h(assessment: &Assessment<'_>) -> u32 {
    assessment
        .candidate
        .cache_score
        .as_ref()
        .map_or(0, |score| score.predicted_cache_creation_tokens_1h)
}

fn candidate_uncached_input_tokens(assessment: &Assessment<'_>) -> u32 {
    assessment
        .candidate
        .cache_score
        .as_ref()
        .map_or(0, |score| score.predicted_uncached_input_tokens)
}

fn max_positive_cache_value_micros(
    bucket: &[Assessment<'_>],
    pricing: &CachePricingSummary,
) -> i64 {
    bucket
        .iter()
        .filter_map(|assessment| candidate_cache_value_micros(assessment.candidate, pricing))
        .filter(|value| *value > 0)
        .max()
        .unwrap_or(0)
}

fn bucket_v3_cache_key<'a>(
    bucket: &'a [Assessment<'_>],
    pricing: &CachePricingSummary,
) -> Option<&'a str> {
    bucket
        .iter()
        .filter_map(|assessment| {
            let cache_value_micros = candidate_cache_value_micros(assessment.candidate, pricing)?;
            if cache_value_micros <= 0 {
                return None;
            }
            let score = assessment.candidate.cache_score.as_ref()?;
            let cache_key = score.matched_v3_cache_key.as_deref()?;
            Some((
                cache_value_micros,
                score.predicted_cache_read_tokens,
                score.lookback_distance.unwrap_or(u32::MAX),
                assessment.candidate.upstream_id,
                cache_key,
            ))
        })
        .max_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| right.2.cmp(&left.2))
                .then_with(|| right.3.cmp(&left.3))
        })
        .map(|(_, _, _, _, cache_key)| cache_key)
}

fn cache_value_ratio_within_bucket(
    candidate_cache_value: Option<i64>,
    max_cache_value: i64,
) -> f64 {
    let Some(value) = candidate_cache_value else {
        return 0.0;
    };
    if max_cache_value <= 0 {
        0.0
    } else {
        ((value as f64) / (max_cache_value as f64)).clamp(-1.0, 1.0)
    }
}

fn native_observation_baseline_tokens(bucket: &[Assessment<'_>]) -> u32 {
    bucket
        .iter()
        .filter_map(|assessment| assessment.candidate.cache_score.as_ref())
        .filter(|score| is_native_observation(score))
        .map(|score| score.predicted_cache_read_tokens)
        .max()
        .unwrap_or(0)
}

fn estimate_candidate_input_cost_micros(
    candidate: &UpstreamCandidate,
    pricing: &CachePricingSummary,
    native_read_baseline_tokens: u32,
) -> Option<u64> {
    let score = candidate.cache_score.as_ref()?;
    if is_native_observation(score) {
        let (input_price, cache_read_price) = native_observation_rates(pricing)?;
        let baseline_cost = micros_for_tokens(native_read_baseline_tokens, input_price);
        let read_savings = micros_for_tokens(
            score.predicted_cache_read_tokens,
            input_price.saturating_sub(cache_read_price),
        );
        return Some(baseline_cost.saturating_sub(read_savings));
    }

    let input_price = pricing.input_micros_per_million?;
    let cache_creation_5m_price = pricing.cache_creation_5m_micros_per_million?;
    let cache_creation_1h_price = pricing.cache_creation_1h_micros_per_million?;
    let cache_read_price = pricing.cache_read_micros_per_million?;
    Some(
        micros_for_tokens(score.predicted_uncached_input_tokens, input_price)
            .saturating_add(micros_for_tokens(
                score.predicted_cache_creation_tokens_5m,
                cache_creation_5m_price,
            ))
            .saturating_add(micros_for_tokens(
                score.predicted_cache_creation_tokens_1h,
                cache_creation_1h_price,
            ))
            .saturating_add(micros_for_tokens(
                score.predicted_cache_read_tokens,
                cache_read_price,
            )),
    )
}

fn is_native_observation(score: &cc_lb_domain::CacheScore) -> bool {
    matches!(
        score.ambiguity_reason.as_deref(),
        Some("provider_native_observation" | "gemini_implicit_prefix_estimate")
    )
}

fn native_observation_rates(pricing: &CachePricingSummary) -> Option<(u64, u64)> {
    let native = pricing.native.as_ref()?;
    let input_price = native_rate_micros(
        native,
        cc_lb_domain::NativeCachePricingComponent::OrdinaryInput,
    )?;
    let cache_read_price = native_rate_micros(
        native,
        cc_lb_domain::NativeCachePricingComponent::CachedInputRead,
    )?;
    Some((input_price, cache_read_price))
}

fn native_rate_micros(
    pricing: &cc_lb_domain::NativeCachePricing,
    component: cc_lb_domain::NativeCachePricingComponent,
) -> Option<u64> {
    pricing.rates.iter().find_map(|rate| {
        (rate.component == component
            && rate.status == cc_lb_domain::NativeCachePricingStatus::Known)
            .then_some(rate.micros_per_million)
            .flatten()
    })
}

fn cache_read_savings_ratio(candidate: &UpstreamCandidate, pricing: &CachePricingSummary) -> f64 {
    let Some(score) = candidate.cache_score.as_ref() else {
        return 0.0;
    };
    let (input_price, read_price) = if is_native_observation(score) {
        let Some(rates) = native_observation_rates(pricing) else {
            return 0.0;
        };
        rates
    } else {
        let Some(input_price) = pricing.input_micros_per_million else {
            return 0.0;
        };
        let Some(read_price) = pricing.cache_read_micros_per_million else {
            return 0.0;
        };
        (input_price, read_price)
    };
    let cold_cost = micros_for_tokens(score.predicted_cache_read_tokens, input_price);
    if cold_cost == 0 {
        return 0.0;
    }
    let read_cost = micros_for_tokens(score.predicted_cache_read_tokens, read_price);
    cold_cost.saturating_sub(read_cost) as f64 / cold_cost as f64
}

fn candidate_cache_value_micros(
    candidate: &UpstreamCandidate,
    pricing: &CachePricingSummary,
) -> Option<i64> {
    let score = candidate.cache_score.as_ref()?;
    let (input_price, cache_read_price) = if is_native_observation(score) {
        native_observation_rates(pricing)?
    } else {
        (
            pricing.input_micros_per_million?,
            pricing.cache_read_micros_per_million?,
        )
    };

    let cold_read_cost = micros_for_tokens(score.predicted_cache_read_tokens, input_price);
    let cached_read_cost = micros_for_tokens(score.predicted_cache_read_tokens, cache_read_price);
    let read_savings = cold_read_cost.saturating_sub(cached_read_cost);
    if is_native_observation(score) {
        return Some(saturating_i128_to_i64(i128::from(read_savings)));
    }

    let cache_creation_5m_price = pricing.cache_creation_5m_micros_per_million?;
    let cache_creation_1h_price = pricing.cache_creation_1h_micros_per_million?;
    let create_cost = micros_for_tokens(
        score.predicted_cache_creation_tokens_5m,
        cache_creation_5m_price,
    )
    .saturating_add(micros_for_tokens(
        score.predicted_cache_creation_tokens_1h,
        cache_creation_1h_price,
    ));
    Some(saturating_i128_to_i64(
        i128::from(read_savings) - i128::from(create_cost),
    ))
}

fn saturating_i128_to_i64(value: i128) -> i64 {
    i64::try_from(value).unwrap_or(if value.is_negative() {
        i64::MIN
    } else {
        i64::MAX
    })
}

fn micros_for_tokens(tokens: u32, micros_per_million: u64) -> u64 {
    (u128::from(tokens) * u128::from(micros_per_million) / 1_000_000)
        .try_into()
        .unwrap_or(u64::MAX)
}

#[derive(Clone, Copy)]
struct CostFirstCandidate<'candidate, 'assessment> {
    assessment: &'assessment Assessment<'candidate>,
    cost: Option<u64>,
}

impl CostFirstCandidate<'_, '_> {
    fn compare_for_winner(self, other: Self) -> Ordering {
        // Cheapest warm owners are selected deterministically; only near-cost peers use urgency.
        let effective_urgency = self.assessment.tier_urgency() * self.assessment.warning_multiplier;
        let other_effective_urgency =
            other.assessment.tier_urgency() * other.assessment.warning_multiplier;
        effective_urgency
            .total_cmp(&other_effective_urgency)
            .then_with(|| {
                self.assessment
                    .five_hour_pressure_raw
                    .total_cmp(&other.assessment.five_hour_pressure_raw)
            })
            .then_with(|| {
                self.assessment
                    .warning_multiplier
                    .total_cmp(&other.assessment.warning_multiplier)
            })
            .then_with(|| match (self.cost, other.cost) {
                (Some(cost), Some(other_cost)) => other_cost.cmp(&cost),
                (None, None) => Ordering::Equal,
                (Some(_), None) => Ordering::Greater,
                (None, Some(_)) => Ordering::Less,
            })
            .then_with(|| {
                other
                    .assessment
                    .candidate
                    .upstream_id
                    .cmp(&self.assessment.candidate.upstream_id)
            })
            .then_with(|| {
                other
                    .assessment
                    .original_index
                    .cmp(&self.assessment.original_index)
            })
    }
}

#[cfg(test)]
mod tests;
