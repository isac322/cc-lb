mod compat_realtime;
mod compat_request;
mod compat_response;
mod gemini_cache;
mod gemini_native;
mod protocol_codec;
pub(crate) use compat_request::CompatResponsePlan;
#[path = "realtime_websocket_lifecycle.rs"]
mod realtime_websocket_lifecycle;
pub(crate) use realtime_websocket_lifecycle::LiveReadmission;
pub use realtime_websocket_lifecycle::live_eligible;
mod cache;
pub(crate) mod identity;
pub(crate) use self::identity::ws_rate_limit_cooldown_secs;
#[cfg(test)]
pub(crate) use self::identity::{
    DEFAULT_WS_RATE_LIMIT_COOLDOWN_SECS, MAX_IDENTITY_VALUE_BYTES, WsRateLimitCooldownCache,
};
mod limits;
mod model_support;
mod muse_list;
pub(crate) mod routing;
mod streaming;
#[cfg(test)]
mod tests;
mod types;
mod vertex_location;
pub(crate) use vertex_location::LiveLocations;
pub use vertex_location::LiveRejection;

#[cfg(test)]
use self::cache::build_candidates_with_matches_for_bundles;
pub(crate) use self::cache::{
    KeepaliveScope, PromptCacheBundle, PromptCacheBundles, PromptCacheUsage, RequestCacheMetadata,
    SelectedCacheMatch, build_candidates_with_native_cache_for_bundles,
    decode_prompt_cache_observations_pure, prompt_cache_observation_context,
    prompt_cache_policy_for_upstream, publish_prompt_cache_observations,
    publish_prompt_cache_observations_with_usage,
};
pub use self::cache::{PromptCacheObservationContext, build_candidates};
use self::cache::{
    cache_pricing_summary_for_model_for_context_with_estimator, compat_service_tier_for_upstream,
    fetch_prompt_cache_warm_entries_for_bundles, fetch_provider_native_cache_scores,
    prompt_cache_token_scope, publish_provider_cache_observation,
    request_cache_metadata_from_value_with_analysis_for_capability,
    request_cache_metadata_from_value_with_routing_analysis,
};
use self::identity::{
    OpenaiSessionHintCache, is_openai_prewarm_request, request_identity_metadata,
};
use self::limits::{
    ActiveLimit, LimitRequest, admission_fanout_multiplier, admission_model_for_request,
    attach_limit_headers_from_engine, attach_limit_headers_from_record,
    estimate_routing_gross_prompt_tokens, extract_requested_max_tokens, limit_rejection_response,
    use_image_rates_for_admission,
};
pub(crate) use self::limits::{INPUT_ESTIMATE_MAX_BYTES, INPUT_ESTIMATE_MAX_NODES};
use self::routing::{
    FailoverReason, FailoverRouter, FilterPipelineFailure, FilterPipelineResult, RoutedUpstream,
    announce_attempt, default_base_url, emit_route_completed, execute_filter_pipeline,
    exhausted_pool, filter_codex_models_catalog, route_for_record, route_info_for_routed,
    storage_upstream_kind_label, terminal_candidates, upstream_for_record,
    upstream_kind_for_candidate,
};
pub use self::routing::{native_route_dialect, observe_rate_limits};
use self::streaming::{
    ANTHROPIC_PROVIDER_STATE_MARKER_PROBE_BYTES, ErrorBodyClass, MUSE_LIST_TOO_LONG_MESSAGE,
    MUSE_SINGLE_OWNER_AMBIGUOUS_MESSAGE, SINGLE_OWNER_AMBIGUOUS_MESSAGE,
    SSE_BUFFER_MAX_RETAINED_CAPACITY_BYTES, SSE_BUFFER_SMALL_EVENT_CAPACITY_FRACTION,
    SseDownstreamBoundaryTracker, UPSTREAM_AFFINITY_KEY_LIMIT_MESSAGE,
    UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE, UPSTREAM_AFFINITY_TARGET_INELIGIBLE_MESSAGE,
    UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE, UPSTREAM_BUFFERED_BODY_FAILED_MESSAGE,
    UPSTREAM_RESPONSE_BODY_ERROR_TYPE, UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
    UPSTREAM_RESPONSE_DECODE_ERROR_TYPE, UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE,
    UPSTREAM_RESPONSE_INCOMPLETE_ERROR_TYPE, UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
    UpstreamBodyDiagnostics, XAI_DEFERRED_IMAGE_UNSUPPORTED_MESSAGE,
    XAI_NO_HOST_ELIGIBLE_OWNER_MESSAGE, XAI_SINGLE_OWNER_AMBIGUOUS_MESSAGE,
    XAI_STORE_NO_HOST_ELIGIBLE_MESSAGE, affinity_stream_error, append_bounded_upstream_error_body,
    body_frame_with_heartbeat, classify_error_body, collect_error_response,
    decompression_output_budget_bytes, drive_with_activity_heartbeat, has_json_content_type,
    held_error_body_is_json, incomplete_sse_event_budget_bytes, is_semantic_content_frame,
    is_sse_response, is_upstream_response_decode_error, keepalive_http_end_is_terminal,
    make_stream_error_frame, maybe_emit_chunk_heartbeat, new_activity_heartbeat_interval,
    observe_sse_lifecycle_markers, observe_sse_terminal_event, response_from_collected,
    scrubbed_upstream_error_body, semantic_body_bytes, semantic_terminal_event_type,
    sse_bytes_may_carry_anthropic_provider_state, unsolicited_anthropic_sse_affinity_keys,
    upstream_end_after_message_stop_is_acceptable,
};
pub(crate) use self::streaming::{
    abnormal_stop_error_message, gemini_part_has_audio, keepalive_event_reaches_upstream_terminal,
    sse_event_completes_response,
};
use self::types::{
    AttemptFailure, AttemptRateLimit, AttemptResponse, ConcurrentAttemptFuture,
    ConcurrentAttemptInputs, FanoutAttemptResponse, GeminiOwner, LimitRejectionErr,
    LimitRejectionInfo, MultiOwnerAffinityMatch, RawPassthroughDialect, RequestAffinityFailure,
    RequestAffinityOutcome, RequestAffinityResolution, RequestBodyView, ResponseAffinityContext,
    ResponseBodyFuture, StreamItemWrites, aggregate_fanout_usage_counts,
    apply_prompt_cache_timings, bind_upstream_affinity_keys, body_cap_for_path,
    canonical_model_for_capability, db_principal_kind_as_str, duration_to_ms,
    gemini_model_from_path, header_snapshot_from, header_to_string, lifecycle_request_model,
    merge_fanout_directives, multipart_request_model, multipart_xai_image_body_value,
    next_request_id, principal_kind_lite, push_buffered_data, raw_passthrough_request,
    record_shape_internal_error, reduce_fanout, resolve_fanout_call_usage,
    response_start_unix_secs, responses_usage_value_to_counts, rewrite_json_request_body_headers,
    signer_error_kind, store_setup_timings, system_time_to_unix_millis, unix_now_ms,
    unsupported_operation_response,
};
pub(crate) use self::types::{AttemptTimings, DEFAULT_MAX_INPUT_ESTIMATE, RequestEventContext};
pub use self::types::{
    AuthLimitSubject, Body, DispatchError, HASH_SCHEMA_VERSION, LifecycleConfig,
    LimitCostEstimator, LimitSubjectProvider, ProxyError, RequestKind, UpstreamDispatch,
    is_multipart_operation,
};
pub(crate) use self::types::{to_usage_snapshot, usage_counts_to_pricing_slice};

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, hash_map::DefaultHasher};
use std::convert::Infallible;
use std::fmt::Write as _;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::body::Body as AxumBody;
use bytes::Bytes;
use cc_lb_config::UpstreamAffinityConfig;
#[cfg(test)]
use cc_lb_control::dynamic_view::DynamicViewBuilder;
use cc_lb_domain::{
    BUILTIN_SUBSCRIPTION_PREFERENCE_ID, CacheBreakpoint, CacheBreakpointSource,
    CacheLookbackPrefix, CachePricingSummary, CacheScore, CredentialKind, InternalError,
    InternalErrorKind, InternalErrorStage, NativeCachePricing, NativeCachePricingComponent,
    NativeCachePricingLifetime, NativeCachePricingProvider, NativeCachePricingRate,
    NativeCachePricingStatus, PrefixBytes, Principal, PrincipalKind, Provider, TerminalStrategy,
    TtlClass, Upstream, UpstreamCandidate, UpstreamKind as CandidateUpstreamKind, WarmCacheEntry,
    vertex_origin,
};
use cc_lb_quota::build_subscription_quota_samples;
use cc_lb_quota::rate_limit_headers::{
    parse_anthropic_rate_limit_headers, parse_openai_rate_limit_headers,
    parse_standard_rate_limit_headers,
};
use cc_lb_request_log::{
    HeaderSnapshot, RequestCacheBreakpoint, RequestCacheBreakpointSource,
    RequestCacheLookbackPrefix,
};
use cc_lb_routing::{FilterError, FilterOutput, FilterPlugin, RouteDecision};
use cc_lb_routing_trace::{RoutingTrace, StageDecision, TerminalDecision};
use cc_lb_storage_api::{
    API_KEY_STOP_FIRST_PROBE_DELAY_SECS, ApiKeyStopReason, AsyncJobRecord, AsyncJobSettlementStore,
    KeyStatus as StoredKeyStatus, PrincipalKind as DbPrincipalKind, PrincipalKindLite,
    PromptCacheObservationRecord, ProviderPromptCacheObservationRecord, StoredApiKeyRecord,
    UpstreamAffinityBinding, UpstreamAffinityKey, UpstreamAffinityKind, UpstreamAffinityStore,
    UpstreamRateLimitObservationRecord, UpstreamRecord,
    upstream::UpstreamKind as StorageUpstreamKind,
};
#[cfg(test)]
use cc_lb_upstream::{ApiKeyAwareSignerFactory, SignerFactory};
use cc_lb_upstream::{
    DialectError, DialectShapeContext, ResponseTransformDirective, ResponseTransformError,
    RetryDecision, ShapedRequest, ShapedRequestBuilder, SignedRequest, Signer, SignerError,
    SseEventTransformHook, TransformResponseRequest, UpstreamDialect, UpstreamError, shape_request,
    sign_request,
};
use http::header::{CONTENT_LENGTH, CONTENT_TYPE, LOCATION, RETRY_AFTER};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode};
use http_body::Body as _;
use http_body_util::BodyExt;
use rand::{RngExt, SeedableRng, rngs::StdRng};
#[cfg(test)]
use serde_json::json;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tracing::Instrument as _;
use url::Url;
use uuid::Uuid;

use crate::attempt_rail::{AttemptIntent, Reserved, ResponseAccountingGuard, Scoped};
use crate::body_io_timing::{BodyIoTiming, TimedBody, TimedResponseStream};
use crate::builtin_filters::subscription_preference::{
    ExhaustedSubscriptionPool, exhausted_subscription_pool, subscription_hard_blocked,
    xai_subscription_depleted,
};
use crate::completion_observer::{CompletionObserver, StreamCompletionLog, StreamLatency};
use crate::downstream_stream_drop_guard::{
    DownstreamStreamDropGuard, StreamTerminationAttribution,
};
#[cfg(test)]
use crate::error_format::anthropic_error_body;
use crate::error_format::{
    anthropic_error_response, provider_error_body, provider_error_body_with_retry_after,
    provider_error_response, provider_error_response_with_retry_after,
    subscription_pool_exhausted_message, subscription_pool_exhausted_response,
};
use crate::hop_by_hop::{strip_hop_by_hop, strip_ingress_proxy_headers_with_extra};
use crate::lifecycle::compat_request::{
    CompatResponseKind, PreparedCompatRequest, effective_policy, prepare_request,
    retain_api_key_candidates,
};
use crate::limit_input_estimate::estimate_anthropic_input;
use crate::model_resolution::{cache_threshold_tokens, canonical_model_id};
use crate::openai_compat::CompatReject;
#[cfg(test)]
use crate::prompt_cache_simulator::cacheable_breakpoint_prefix_keys;
use crate::prompt_cache_simulator::{
    PromptCacheAnalysisExecutor, PromptCacheAnalysisOutput, PromptCacheAnalysisTimings,
    PromptCachePolicy, RoutingPromptCacheAnalysisOutput, V3_TOKEN_ESTIMATE_SOURCE,
    V3PromptCacheBlockSource, analyze_v3_prompt_cache,
};
use crate::provider_cache;
use crate::provider_capability::{
    ProviderCapability, body_is_consistency_safe, canonical_gemini_model_id,
    classify as classify_provider_capability, query_requests_stream,
    unsupported_interaction_message,
};
use crate::provider_input_estimate::estimate_provider_input;
use crate::request_classification::codex::CodexRequestSignals;
use crate::request_context::{CodexBackendSurface, ProviderScope, RequestContext};
use crate::request_timing::{REQUEST_STAGE_TIMINGS, RequestStageTimings};
use crate::response_transform::{
    ComposedSseResponseTransformHook, GEMINI_OAUTH_RESPONSE_TRANSFORM, ResponseTransformContext,
    SseTransformOutcome, apply_buffered_transform_result, make_response_transform_error_frame,
    sanitize_downstream_response_headers, sanitize_downstream_stream_headers,
    sanitized_response_headers_for_plugin, transform_sse_event_frame, translate_vertex_response,
    unwrap_gemini_code_assist_body,
};
use crate::responses_websocket::{
    DeferredWebSocketLimitContext, PreparedWebSocketTurn, SignedWebSocketHandshake,
    WebSocketCandidate, WebSocketError, WebSocketErrorOrigin, WebSocketIngress,
    WebSocketPluginRequest, WsOwnerFailoverFallback, WsUnknownReasoningPlan,
};
use crate::sse_error_frame::{
    ResponsesSseErrorContext, make_provider_error_frame, make_responses_failed_frame,
};
use crate::subscription_quota_events::SubscriptionQuotaSink;
use crate::terminal_observer::{
    InternalFailure, LifecycleContext, StreamErrorClassification, StreamTerminationCause,
    TerminalClassification, UpstreamErrorCode, classify_stream_error, error_codes,
    numeric_attribute,
};
use crate::upstream_affinity::{
    OpenaiReasoningFailover, OpenaiReasoningPool, OpenaiResponseReferenceScope,
    ResponseAffinityKeys, SseAffinityExtractor, UpstreamAffinityExtractionError,
    collect_openai_pending_reasoning_digests, extract_muse_request_affinity_keys,
    extract_openai_reasoning_affinity_keys, extract_request_affinity_keys,
    extract_request_affinity_keys_with_scope, extract_response_affinity_keys,
    extract_response_affinity_keys_from_sse_event, extract_websocket_response_affinity_keys,
    gemini_cached_content_expiry, is_openai_codex_ws_previous_response_failover_eligible,
    is_openai_invalid_encrypted_content_http_error, is_openai_reasoning_owner_failover_eligible,
    is_openai_unknown_reasoning_only, live_frame_file_keys, names_custom_voice,
    openai_encrypted_state_digests_by_last_occurrence, openai_reasoning_owner_failover_mode,
    path_affinity_key, realtime_call_affinity_key, request_observes_response_affinity,
    required_previous_response_key, strip_openai_reasoning_encrypted_items,
};
use crate::usage_decoder::{UsageDecoder, decode_full_body};
#[cfg(test)]
use crate::usage_parser::accumulate_sse_usage;
use crate::usage_parser::{self, UsageCounts};
use cc_lb_clock::{Clock, ClockHandle, unix_millis, unix_secs};
use cc_lb_control::RequestEventBus;
use cc_lb_control::api_keys::builtin_authn::{AuthnSuccess, BuiltinAuthError, BuiltinAuthn};
use cc_lb_control::api_keys::limit_engine::{
    JobInput, LimitEngine, RejectReason, Reservation as LimitReservation, has_limit_kind,
};
use cc_lb_control::api_keys::principal_view::{
    PrincipalSpecCached, PrincipalStatus, PrincipalView, RouterPipelineCache,
};
use cc_lb_control::api_keys::types::{Limit, LimitKind};
use cc_lb_control::dynamic_view::{DynamicView, DynamicViewHolder};
use cc_lb_control::subscription_metadata_hook::{MetadataHookHandle, MetadataHookRequest};
use cc_lb_control::{
    PromptCacheObservationEnqueueError, PromptCacheObservationSinkLike, SubscriptionQuotaCacheLike,
};
use cc_lb_domain::ReplicaIdentity;
use cc_lb_observability::truncate_reason;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WebSocketTurnOwner {
    None,
    SessionHint(Uuid),
    PrewarmResponse(Uuid),
    Response(Uuid),
    SelectedForSend(Uuid),
}

pub struct Lifecycle {
    authn: Arc<BuiltinAuthn>,
    dynamic_view: Arc<DynamicViewHolder>,
    dispatcher: Arc<dyn UpstreamDispatch>,
    upstream_affinity_store: Option<Arc<dyn UpstreamAffinityStore>>,
    async_job_settlement_store: Option<Arc<dyn AsyncJobSettlementStore>>,
    config: LifecycleConfig,
    limit_engine: Option<Arc<LimitEngine>>,
    limit_subject_provider: Option<Arc<dyn LimitSubjectProvider>>,
    limit_cost_estimator: Option<Arc<dyn LimitCostEstimator>>,
    event_bus: Option<Arc<dyn RequestEventBus>>,
    subscription_quota_sink: Option<SubscriptionQuotaSink>,
    subscription_metadata_hook: Option<MetadataHookHandle>,
    subscription_quota_cache: Option<Arc<dyn SubscriptionQuotaCacheLike>>,
    cache_keepalive: crate::cache_keepalive::LifecycleKeepalive,
    openai_session_hint: OpenaiSessionHintCache,
    availability: Arc<crate::upstream_health::UpstreamAvailability>,
    prompt_cache_analysis_executor: PromptCacheAnalysisExecutor,
    completion_observer: Arc<CompletionObserver>,
    clock: ClockHandle,
    rng: Mutex<StdRng>,
}

fn is_openai_opaque_content_download(method: &Method, path: &str) -> bool {
    if method != Method::GET {
        return false;
    }
    let path_without_query = path.split('?').next().unwrap_or(path);
    let trimmed = path_without_query.trim_start_matches('/');
    let trimmed = trimmed.strip_prefix("openai/").unwrap_or(trimmed);
    let mut segments = trimmed.split('/');
    matches!(
        (
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
        ),
        (
            Some("v1"),
            Some("files" | "videos"),
            Some(resource_id),
            Some("content"),
            None
        ) if !resource_id.is_empty()
    )
}

enum HttpUnknownReasoningRecovery {
    None,
    Unestablished {
        unknown_keys: Vec<UpstreamAffinityKey>,
        mode: OpenaiReasoningFailover,
    },
    PendingOnOwner {
        pending_reasoning_digests: HashSet<[u8; 32]>,
    },
    PortablePeer,
}

const MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE: &str =
    "opaque request content resolves to multiple upstreams";
const INTERACTION_REFERENCE_UNKNOWN_MESSAGE: &str = "`previous_interaction_id` or `cached_content` \
     was not created through cc-lb with a key of this principal, or it has expired";
const INTERACTION_REFERENCES_CONFLICT_MESSAGE: &str = "the interaction, cached content, files and \
     voices that this request names belong to different upstreams";

fn recorded_openai_oauth(view: &DynamicView, id: Uuid) -> bool {
    view.upstreams_snapshot()
        .iter()
        .any(|record| record.id == id && record.kind == StorageUpstreamKind::OpenaiOauth)
}

/// An API-key stop on any reasoning owner never justifies stripping that
/// owner's encrypted reasoning: only a verbatim OAuth replay may replace it,
/// otherwise the owner-unavailable failure stands.
fn without_strip_for_key_stopped_owners(
    view: &DynamicView,
    owners: impl IntoIterator<Item = Uuid>,
    mode: Option<OpenaiReasoningFailover>,
) -> Option<OpenaiReasoningFailover> {
    let mode = mode?;
    let snapshot = view.upstreams_snapshot();
    let stopped = owners.into_iter().any(|id| {
        snapshot
            .iter()
            .any(|record| record.id == id && view.api_key_stops.is_blocked(record))
    });
    if !stopped {
        return Some(mode);
    }
    mode.preserves_on_oauth()
        .then_some(OpenaiReasoningFailover::OauthOnly)
}

fn stripped_reasoning_context(
    ctx: &RequestContext,
    original: &Value,
    only_digests: Option<&HashSet<[u8; 32]>>,
) -> Option<(RequestContext, Value)> {
    let stripped = strip_openai_reasoning_encrypted_items(original, only_digests)?;
    let mut rewritten = ctx.clone();
    rewritten.body_bytes = Bytes::from(serde_json::to_vec(&stripped).ok()?);
    if ctx.method != Method::GET {
        rewrite_json_request_body_headers(
            &mut rewritten.downstream_headers,
            rewritten.body_bytes.len(),
        );
    }
    Some((rewritten, stripped))
}

struct OpenaiReasoningReplacement {
    result: FilterPipelineResult,
    rewritten: Option<(RequestContext, Value)>,
    pre_filter_pool: Option<Vec<UpstreamCandidate>>,
}

#[allow(clippy::too_many_arguments)]
fn probe_openai_reasoning_replacement(
    filters: &[Arc<dyn FilterPlugin>],
    now_unix_millis: u64,
    ctx: &RequestContext,
    principal: &Principal,
    body: &Value,
    mut pool: Vec<UpstreamCandidate>,
    mode: OpenaiReasoningFailover,
    retain_pre_filter_pool: bool,
) -> Option<OpenaiReasoningReplacement> {
    let mut unsuccessful_verbatim = None;
    if mode.preserves_on_oauth() && !pool.is_empty() {
        let is_oauth =
            |candidate: &UpstreamCandidate| candidate.kind == CandidateUpstreamKind::OpenaiOauth;
        let oauth_pool = if pool.iter().all(is_oauth) {
            std::mem::take(&mut pool)
        } else {
            pool.extract_if(.., |candidate| is_oauth(candidate))
                .collect()
        };
        if !oauth_pool.is_empty() {
            let pre_filter_pool =
                (retain_pre_filter_pool && oauth_pool.len() > 1).then(|| oauth_pool.clone());
            let result =
                execute_filter_pipeline(filters, now_unix_millis, ctx, principal, oauth_pool);
            if result.failure.is_none() && !result.candidates.is_empty() {
                return Some(OpenaiReasoningReplacement {
                    result,
                    rewritten: None,
                    pre_filter_pool,
                });
            }
            unsuccessful_verbatim = Some(OpenaiReasoningReplacement {
                result,
                rewritten: None,
                pre_filter_pool: None,
            });
        }
    }
    if mode.stripped_pool().is_some()
        && !pool.is_empty()
        && let Some((rewritten, stripped)) = stripped_reasoning_context(ctx, body, None)
    {
        let pre_filter_pool = (retain_pre_filter_pool && pool.len() > 1).then(|| pool.clone());
        let mut result =
            execute_filter_pipeline(filters, now_unix_millis, &rewritten, principal, pool);
        if let Some(prior) = unsuccessful_verbatim {
            let mut errors = prior.result.internal_errors;
            errors.append(&mut result.internal_errors);
            result.internal_errors = errors;
            if result.candidates.is_empty() {
                result.failure = result.failure.or(prior.result.failure);
            }
        }
        return Some(OpenaiReasoningReplacement {
            result,
            rewritten: Some((rewritten, stripped)),
            pre_filter_pool,
        });
    }
    unsuccessful_verbatim
}

fn request_has_explicit_store_true(body: Option<&Value>) -> bool {
    body.and_then(|value| value.get("store"))
        .and_then(Value::as_bool)
        == Some(true)
}

struct ReconciledOwnerPlan {
    healthy_owners: Vec<(Uuid, u64)>,
    blocked_owners: Vec<(Uuid, u64)>,
    latest_owner: (Uuid, u64),
    pending_keys: Vec<UpstreamAffinityKey>,
    matched: Vec<(Uuid, UpstreamAffinityKey, u64, u64)>,
}

fn plan_reconciled_openai_reasoning_owners(
    multi: MultiOwnerAffinityMatch,
    body: &Value,
    candidates: &[UpstreamCandidate],
    is_blocked: impl Fn(&UpstreamCandidate) -> bool,
) -> ReconciledOwnerPlan {
    let digest_rank: HashMap<[u8; 32], usize> =
        openai_encrypted_state_digests_by_last_occurrence(body)
            .into_iter()
            .enumerate()
            .map(|(idx, digest)| (digest, idx))
            .collect();
    let mut best_by_owner: HashMap<Uuid, (usize, usize, u64)> = HashMap::new();
    for (matched_idx, (upstream_id, key, owner_epoch, _)) in multi.matched.iter().enumerate() {
        let rank = digest_rank.get(&key.value_sha256).copied().unwrap_or(0);
        best_by_owner
            .entry(*upstream_id)
            .and_modify(|entry| {
                if (rank, matched_idx) > (entry.0, entry.1) {
                    *entry = (rank, matched_idx, *owner_epoch);
                }
            })
            .or_insert((rank, matched_idx, *owner_epoch));
    }
    let mut ordered_owners: Vec<(Uuid, usize, usize, u64)> = best_by_owner
        .into_iter()
        .map(|(id, (rank, matched_idx, epoch))| (id, rank, matched_idx, epoch))
        .collect();
    ordered_owners.sort_unstable_by_key(|a| std::cmp::Reverse((a.1, a.2)));
    let distinct: Vec<(Uuid, u64)> = ordered_owners
        .into_iter()
        .map(|(id, _, _, epoch)| (id, epoch))
        .collect();
    let latest_owner = distinct[0];
    let mut healthy_owners = Vec::new();
    let mut blocked_owners = Vec::new();
    for &(id, epoch) in &distinct {
        if let Some(candidate) = candidates
            .iter()
            .find(|candidate| candidate.upstream_id == id)
        {
            if is_blocked(candidate) {
                blocked_owners.push((id, epoch));
            } else {
                healthy_owners.push((id, epoch));
            }
        }
    }
    ReconciledOwnerPlan {
        healthy_owners,
        blocked_owners,
        latest_owner,
        pending_keys: multi.pending_keys,
        matched: multi.matched,
    }
}

fn stale_digests_for_owner(
    matched: &[(Uuid, UpstreamAffinityKey, u64, u64)],
    chosen_owner: Uuid,
) -> HashSet<[u8; 32]> {
    matched
        .iter()
        .filter_map(|(upstream_id, key, _, _)| {
            (*upstream_id != chosen_owner).then_some(key.value_sha256)
        })
        .collect()
}

fn is_circuit_breaker_dispatch_failure(failure: &AttemptFailure) -> bool {
    matches!(
        failure,
        AttemptFailure::Dispatch(DispatchError::Transport { source })
            if source.is::<crate::circuit_breaker::BreakerError>()
    )
}

#[allow(clippy::too_many_arguments)]
fn try_http_failover<'v, 'a>(
    lifecycle: &Lifecycle,
    failover: &mut FailoverRouter<'v, 'a>,
    routed: &mut RoutedUpstream<'v>,
    ctx: &mut RequestContext,
    body_view: &mut RequestBodyView,
    request_affinity: &mut Option<RequestAffinityResolution>,
    pending_request_keys: &mut Vec<UpstreamAffinityKey>,
    unknown_reasoning_recovery: &mut HttpUnknownReasoningRecovery,
    single_unestablished_probe: &mut bool,
    reasoning_owner_failover: &mut Option<OpenaiReasoningFailover>,
    reason: FailoverReason,
) -> bool {
    if let Some(mode) = *reasoning_owner_failover {
        if mode.preserves_on_oauth()
            && let Some(next) =
                failover.next(lifecycle, routed, ctx, reason, OpenaiReasoningPool::Oauth)
        {
            *request_affinity = None;
            *unknown_reasoning_recovery = HttpUnknownReasoningRecovery::PortablePeer;
            *single_unestablished_probe = false;
            *routed = next;
            return true;
        }
        // Stripping owner items changes what the client sent; an API-key
        // stop on the owner is relayed instead.
        if reason.is_api_key_stop() {
            return false;
        }
        let Some(pool) = mode.stripped_pool() else {
            return false;
        };
        let Some((candidate_ctx, stripped)) = body_view
            .value()
            .and_then(|body| stripped_reasoning_context(ctx, body, None))
        else {
            return false;
        };
        let Some(next) = failover.next(lifecycle, routed, &candidate_ctx, reason, pool) else {
            return false;
        };
        let owner_id = request_affinity
            .as_ref()
            .map_or(routed.route.upstream_id, |affinity| {
                affinity.target_upstream_id
            });
        tracing::warn!(
            owner_upstream_id = %owner_id,
            to_upstream_id = %next.route.upstream_id,
            model = %candidate_ctx.canonical_model_id,
            reason = reason.as_str(),
            "failing over HTTP OpenAI encrypted reasoning request after stripping owner items on upstream failure"
        );
        *ctx = candidate_ctx;
        body_view.parsed = Ok(Arc::new(stripped));
        *request_affinity = None;
        pending_request_keys.clear();
        *unknown_reasoning_recovery = HttpUnknownReasoningRecovery::None;
        *single_unestablished_probe = false;
        *reasoning_owner_failover = None;
        *routed = next;
        return true;
    }
    let Some(next) = failover.next(lifecycle, routed, ctx, reason, OpenaiReasoningPool::Any) else {
        return false;
    };
    *routed = next;
    true
}

pub(crate) struct ResizedWebSocketDeferredLimit {
    pub(crate) cache_context: Option<PromptCacheObservationContext>,
    pub(crate) input_tokens_estimate: Option<i64>,
}

impl Lifecycle {
    pub fn new_with_dynamic_view(
        authn: Arc<BuiltinAuthn>,
        dynamic_view: Arc<DynamicViewHolder>,
        dispatcher: Arc<dyn UpstreamDispatch>,
        config: LifecycleConfig,
        clock: ClockHandle,
    ) -> Self {
        Self {
            authn,
            dynamic_view: Arc::clone(&dynamic_view),
            dispatcher,
            upstream_affinity_store: None,
            async_job_settlement_store: None,
            config,
            limit_engine: None,
            limit_subject_provider: None,
            limit_cost_estimator: None,
            event_bus: None,
            subscription_quota_sink: None,
            subscription_metadata_hook: None,
            subscription_quota_cache: None,
            cache_keepalive: crate::cache_keepalive::LifecycleKeepalive::new(
                None,
                Arc::clone(&dynamic_view),
            ),
            openai_session_hint: OpenaiSessionHintCache::default(),
            availability: Arc::new(crate::upstream_health::UpstreamAvailability::new(
                crate::upstream_health::UpstreamHealthConfig::default(),
                Arc::clone(&clock),
            )),
            prompt_cache_analysis_executor: PromptCacheAnalysisExecutor::default(),
            completion_observer: Arc::new(CompletionObserver::new()),
            clock,
            rng: Mutex::new(rand::make_rng()),
        }
    }

    pub fn with_cache_keepalive_enqueuer(
        mut self,
        enqueuer: Arc<dyn crate::cache_keepalive::CacheKeepaliveEnqueuer>,
    ) -> Self {
        self.cache_keepalive = self.cache_keepalive.with_enqueuer(enqueuer);
        self
    }

    pub fn with_upstream_affinity_store(mut self, store: Arc<dyn UpstreamAffinityStore>) -> Self {
        self.upstream_affinity_store = Some(store);
        self
    }

    pub fn with_async_job_settlement_store(
        mut self,
        store: Arc<dyn AsyncJobSettlementStore>,
    ) -> Self {
        self.async_job_settlement_store = Some(store);
        self
    }

    pub fn with_upstream_availability(
        mut self,
        availability: Arc<crate::upstream_health::UpstreamAvailability>,
    ) -> Self {
        self.availability = availability;
        self
    }

    pub fn upstream_availability(&self) -> &Arc<crate::upstream_health::UpstreamAvailability> {
        &self.availability
    }

    pub fn builtin_authn(&self) -> &Arc<BuiltinAuthn> {
        &self.authn
    }

    pub fn record_upstream_overload(
        &self,
        upstream_id: Uuid,
        retry_after: Option<std::time::Duration>,
        reason: crate::upstream_health::HealthDegradationReason,
    ) {
        self.availability
            .record_overload(upstream_id, retry_after, reason);
    }

    pub fn record_upstream_success(&self, upstream_id: Uuid) {
        self.availability.record_success(upstream_id);
    }

    pub fn record_upstream_success_with_epoch(
        &self,
        upstream_id: Uuid,
        observed_rate_limit_epoch: u64,
    ) {
        self.availability
            .record_success_with_rate_limit_epoch(upstream_id, observed_rate_limit_epoch);
    }

    pub(crate) fn is_upstream_degraded_or_rate_limited(
        &self,
        upstream_id: Uuid,
        now_unix_secs: u64,
        now_unix_millis: u64,
    ) -> bool {
        self.availability
            .is_rate_limited_at_secs(upstream_id, now_unix_secs)
            || self
                .availability
                .is_candidate_degraded(upstream_id, now_unix_millis)
    }

    pub(crate) fn is_upstream_not_healthy_or_rate_limited(
        &self,
        upstream_id: Uuid,
        now_unix_secs: u64,
        now_unix_millis: u64,
    ) -> bool {
        self.availability
            .is_rate_limited_at_secs(upstream_id, now_unix_secs)
            || !self
                .availability
                .is_candidate_healthy(upstream_id, now_unix_millis)
    }

    pub(crate) fn finish_attempt_overload(
        &self,
        upstream_id: Uuid,
        retry_after: Option<std::time::Duration>,
        reason: crate::upstream_health::HealthDegradationReason,
        probe_guard: &mut Option<crate::upstream_health::ProbeGuard>,
    ) {
        if let Some(guard) = probe_guard.take() {
            guard.record_overload(retry_after, reason);
        } else {
            self.availability
                .record_overload(upstream_id, retry_after, reason);
        }
    }

    pub(crate) fn finish_attempt_success(
        &self,
        upstream_id: Uuid,
        probe_guard: &mut Option<crate::upstream_health::ProbeGuard>,
        rate_limit: AttemptRateLimit,
    ) {
        rate_limit.clear_model(&self.availability);
        if let Some(guard) = probe_guard.take() {
            guard.record_success();
        } else {
            self.availability
                .record_success_with_rate_limit_epoch(upstream_id, rate_limit.epoch);
        }
    }

    fn record_attempt_dispatch_health_and_reason(
        &self,
        upstream_id: Uuid,
        failure: &AttemptFailure,
        probe_guard: &mut Option<crate::upstream_health::ProbeGuard>,
        in_panic_mode: bool,
    ) -> Option<FailoverReason> {
        match failure {
            AttemptFailure::Sign(_) => Some(FailoverReason::Sign),
            _ if is_circuit_breaker_dispatch_failure(failure) => Some(FailoverReason::CircuitOpen),
            AttemptFailure::Dispatch(DispatchError::Connect { .. }) => {
                self.finish_attempt_overload(
                    upstream_id,
                    None,
                    crate::upstream_health::HealthDegradationReason::ConnectFailed,
                    probe_guard,
                );
                (!in_panic_mode).then_some(FailoverReason::ConnectFailed)
            }
            AttemptFailure::Dispatch(DispatchError::BulkheadFull { retry_after }) => {
                self.finish_attempt_overload(
                    upstream_id,
                    Some(*retry_after),
                    crate::upstream_health::HealthDegradationReason::BulkheadFull,
                    probe_guard,
                );
                (!in_panic_mode).then_some(FailoverReason::BulkheadFull)
            }
            _ => None,
        }
    }

    fn collect_chat_fanout_attempts(
        &self,
        upstream_id: Uuid,
        results: Vec<Result<AttemptResponse, AttemptFailure>>,
        attempt_probe_guard: &mut Option<crate::upstream_health::ProbeGuard>,
        in_panic_mode: bool,
    ) -> Result<Vec<AttemptResponse>, (AttemptFailure, Option<FailoverReason>)> {
        let any_sibling_dispatched = results.iter().any(Result::is_ok);
        let mut attempts = Vec::with_capacity(results.len());
        for result in results {
            match result {
                Ok(attempt) => attempts.push(attempt),
                Err(failure) => {
                    let suppress_failover = in_panic_mode
                        || any_sibling_dispatched
                        || is_circuit_breaker_dispatch_failure(&failure);
                    let reason = self
                        .record_attempt_dispatch_health_and_reason(
                            upstream_id,
                            &failure,
                            attempt_probe_guard,
                            suppress_failover,
                        )
                        .filter(|_| !suppress_failover);
                    return Err((failure, reason));
                }
            }
        }
        Ok(attempts)
    }

    pub fn with_terminal_rng_seed(mut self, seed: [u8; 32]) -> Self {
        self.rng = Mutex::new(StdRng::from_seed(seed));
        self
    }

    pub(crate) fn record_ws_rate_limit_cooldown(
        &self,
        upstream_id: Uuid,
        payload: Option<&Value>,
        retry_after_secs: Option<u64>,
    ) {
        let now_unix_secs = unix_secs(self.clock.now());
        let cooldown_secs = ws_rate_limit_cooldown_secs(payload, retry_after_secs, now_unix_secs);
        self.availability
            .record_rate_limit(upstream_id, Duration::from_secs(cooldown_secs));
    }

    pub(crate) fn is_ws_rate_limited(&self, upstream_id: Uuid, now_unix_secs: u64) -> bool {
        self.availability
            .is_rate_limited_at_secs(upstream_id, now_unix_secs)
    }

    pub fn dynamic_view(&self) -> Arc<DynamicViewHolder> {
        Arc::clone(&self.dynamic_view)
    }

    pub(crate) fn now_unix_secs(&self) -> u64 {
        unix_secs(self.clock.now())
    }

    pub fn replica_identity(&self) -> Option<ReplicaIdentity> {
        self.config.replica_identity.clone()
    }

    pub fn event_bus(&self) -> Option<Arc<dyn RequestEventBus>> {
        self.event_bus.clone()
    }

    /// Drains accepted streaming completion observations and stops the dedicated worker.
    pub async fn shutdown(&self) {
        self.completion_observer.shutdown().await;
    }

    pub fn with_event_bus(mut self, bus: Arc<dyn RequestEventBus>) -> Self {
        self.event_bus = Some(bus);
        self
    }

    pub fn with_subscription_quota_sink(mut self, sink: SubscriptionQuotaSink) -> Self {
        self.subscription_quota_sink = Some(sink);
        self
    }

    pub fn with_subscription_metadata_hook(mut self, hook: MetadataHookHandle) -> Self {
        self.subscription_metadata_hook = Some(hook);
        self
    }

    pub async fn enqueue_metadata_refresh(
        &self,
        upstream_id: Uuid,
        credential_generation: u64,
        traceparent: Option<String>,
    ) {
        if let Some(hook) = &self.subscription_metadata_hook
            && let Err(error) = hook
                .enqueue(MetadataHookRequest {
                    upstream_id,
                    credential_generation,
                    traceparent,
                })
                .await
        {
            tracing::warn!(%error, %upstream_id, "metadata refresh enqueue failed");
        }
    }

    pub fn with_subscription_quota_cache(
        mut self,
        cache: Arc<dyn SubscriptionQuotaCacheLike>,
    ) -> Self {
        self.subscription_quota_cache = Some(cache);
        self
    }

    pub fn with_limit_engine(
        mut self,
        limit_engine: Arc<LimitEngine>,
        limit_subject_provider: Arc<dyn LimitSubjectProvider>,
    ) -> Self {
        self.limit_engine = Some(limit_engine);
        self.limit_subject_provider = Some(limit_subject_provider);
        self
    }

    pub fn with_limit_cost_estimator(mut self, estimator: Arc<dyn LimitCostEstimator>) -> Self {
        self.limit_cost_estimator = Some(estimator);
        self
    }

    fn select_terminal_upstream(
        &self,
        strategy: TerminalStrategy,
        candidates: &[UpstreamCandidate],
    ) -> TerminalDecision {
        let upstream_id = match strategy {
            TerminalStrategy::FirstPick => {
                candidates.first().map(|candidate| candidate.upstream_id)
            }
            TerminalStrategy::Random => {
                if candidates.is_empty() {
                    None
                } else {
                    let mut rng = self.rng.lock().expect("terminal rng lock");
                    let index = rng.random_range(..candidates.len());
                    Some(candidates[index].upstream_id)
                }
            }
        };

        TerminalDecision {
            upstream_id,
            strategy,
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn select_http_terminal(
        &self,
        filters: &[Arc<dyn FilterPlugin>],
        strategy: TerminalStrategy,
        candidates: &mut [UpstreamCandidate],
        gemini: &gemini_cache::Matches,
        has_session_key: bool,
        now_ms: u64,
        model_cooldowns: &HashMap<Uuid, u64>,
    ) -> TerminalDecision {
        if candidates.len() > 1 && (!gemini.scores.is_empty() || !gemini.templates.is_empty()) {
            // Each plugin ranks only the final survivors. Never mix unrelated
            // rank scales or let a preference remove another filter's fallback.
            for filter in filters {
                let mut best = None;
                let mut tied = 0;
                for i in 0..candidates.len() {
                    let candidate = &candidates[i];
                    let id = candidate.upstream_id;
                    let Some(rank) = filter.preference_rank(&cc_lb_routing::PreferenceContext {
                        candidate,
                        strategy: &strategy,
                        has_session_key,
                        placed_at_ms: gemini.templates.get(&id).copied(),
                    }) else {
                        continue;
                    };
                    if Some(rank) < best
                        || model_cooldowns.contains_key(&id)
                        || self.is_upstream_degraded_or_rate_limited(id, now_ms / 1000, now_ms)
                    {
                        continue;
                    }
                    if Some(rank) > best {
                        best = Some(rank);
                        tied = 0;
                    }
                    candidates.swap(tied, i);
                    tied += 1;
                }
                if tied > 0 {
                    return self.select_terminal_upstream(strategy, &candidates[..tied]);
                }
            }
        }
        self.select_terminal_upstream(strategy, candidates)
    }

    fn filter_pipeline_failure_response(
        &self,
        request_capability: ProviderCapability,
        terminal_strategy: TerminalStrategy,
        pipeline_result: &mut FilterPipelineResult,
        failure: FilterPipelineFailure,
        route_span: &tracing::Span,
        observer: Option<&LifecycleContext>,
    ) -> Response<Body> {
        if let Some(o) = observer {
            for error in pipeline_result.internal_errors.drain(..) {
                o.record_internal_error(error);
            }
        }
        let terminal_decision =
            self.select_terminal_upstream(terminal_strategy, &pipeline_result.candidates);
        route_span.record(
            "cc_lb.route.candidate_count",
            numeric_attribute(Some(0)).as_value(),
        );
        route_span.record("cc_lb.route.outcome", "error");
        route_span.record("otel.status_code", "ERROR");
        route_span.record("error.type", error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER);
        let (status, error_type, client_message, retry_after_secs) = if failure.is_pool_saturated()
        {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "overloaded_error",
                "plugin runtime saturated",
                Some(1_u64),
            )
        } else {
            (
                StatusCode::BAD_GATEWAY,
                "api_error",
                "routing filter plugin failed",
                None,
            )
        };
        if let Some(o) = observer {
            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                event_id: o.event_id().to_owned(),
                result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                routing_trace: Some(pipeline_result.routing_trace(terminal_decision)),
            });
            o.terminate_failure(InternalFailure {
                status,
                error_code: error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                error: failure.internal_error(),
            });
        }
        if let Some(retry_after_secs) = retry_after_secs {
            provider_error_response_with_retry_after(
                request_capability,
                status,
                error_type,
                client_message,
                None,
                retry_after_secs,
            )
        } else {
            provider_error_response(request_capability, status, error_type, client_message, None)
        }
    }

    async fn resolve_request_affinities_detailed(
        &self,
        keys: &[UpstreamAffinityKey],
        required_key: Option<&UpstreamAffinityKey>,
        view: &DynamicView,
    ) -> Result<RequestAffinityOutcome, RequestAffinityFailure> {
        if keys.is_empty() {
            return Ok(RequestAffinityOutcome::None);
        }
        let Some(store) = self.upstream_affinity_store.as_ref() else {
            return Err(RequestAffinityFailure {
                status: StatusCode::SERVICE_UNAVAILABLE,
                error_type: "api_error",
                message: UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
            });
        };
        let now_unix_secs = unix_secs(self.clock.now());
        let bindings = store
            .resolve_upstream_affinities(
                keys,
                now_unix_secs,
                self.config.upstream_affinity_ttl.as_secs(),
            )
            .await
            .map_err(|_| RequestAffinityFailure {
                status: StatusCode::SERVICE_UNAVAILABLE,
                error_type: "api_error",
                message: UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
            })?;
        let by_key: HashMap<&UpstreamAffinityKey, &UpstreamAffinityBinding> = bindings
            .iter()
            .map(|binding| (&binding.key, binding))
            .collect();
        let not_established = || RequestAffinityFailure {
            status: StatusCode::CONFLICT,
            error_type: "api_error",
            message: UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE,
        };
        if required_key.is_some_and(|key| !by_key.contains_key(key)) {
            return Err(not_established());
        }
        let mut matched = Vec::with_capacity(bindings.len().min(keys.len()));
        let mut pending_keys = Vec::new();
        let mut first_upstream_id = None;
        let mut multiple_owners = false;
        let mut owner_epoch = None;
        let mut xai_pin_only = false;
        let mut verified_xai_epoch = None;
        for key in keys {
            let Some(binding) = by_key.get(key) else {
                pending_keys.push(key.clone());
                continue;
            };
            if binding.key.provider == "xai" {
                if let Some(&team) = view.xai_replay_teams.get(&binding.upstream_id) {
                    let (verified_team, epoch) = *verified_xai_epoch.get_or_insert_with(|| {
                        (team, cc_lb_control::xai_subscription::replay_epoch(team))
                    });
                    // A legacy binding (epoch 0) predates team recording; it is
                    // attributed to the owner's current verified team. xAI
                    // ignores another team's reasoning instead of failing, so a
                    // wrong attribution cannot break the request.
                    if verified_team != team
                        || (binding.owner_epoch != 0 && epoch != binding.owner_epoch)
                    {
                        return Err(not_established());
                    }
                } else {
                    // Without the owner's current team there is no evidence
                    // that another subscription can read this transcript.
                    xai_pin_only = true;
                }
            }
            matched.push((
                binding.upstream_id,
                key.clone(),
                binding.owner_epoch,
                binding.observed_at_unix_secs,
            ));
            match first_upstream_id {
                Some(first) if first != binding.upstream_id => {
                    multiple_owners = true;
                }
                Some(_) => {}
                None => first_upstream_id = Some(binding.upstream_id),
            }
            owner_epoch = Some(binding.owner_epoch);
        }
        let target_upstream_id = first_upstream_id.ok_or_else(not_established)?;
        if multiple_owners {
            if xai_pin_only {
                return Err(not_established());
            }
            return Ok(RequestAffinityOutcome::MultipleOwners(
                MultiOwnerAffinityMatch {
                    matched,
                    pending_keys,
                },
            ));
        }
        Ok(RequestAffinityOutcome::Single(RequestAffinityResolution {
            target_upstream_id,
            owner_epoch: if xai_pin_only {
                0
            } else if let Some((_, epoch)) = verified_xai_epoch {
                epoch
            } else {
                owner_epoch.expect("resolved affinity has a matching binding")
            },
            pending_keys,
        }))
    }

    /// Finds the upstream that owns the Gemini resources in `keys`. `None`
    /// leaves routing free: nothing is named, or only files and voices whose
    /// owner is unknown.
    async fn resolve_gemini_owner(
        &self,
        _auth: &crate::Authenticated,
        keys: &[UpstreamAffinityKey],
    ) -> Result<Option<GeminiOwner>, RequestAffinityFailure> {
        gemini_owner(
            self.upstream_affinity_store.as_deref(),
            keys,
            unix_secs(self.clock.now()),
            self.config.upstream_affinity_ttl.as_secs(),
        )
        .await
    }

    /// Work that checks the files in a Live client frame against the upstream
    /// of `session`, or `None` when the frame names no file. Finish it before
    /// sending the frame. It borrows nothing, so the relay can serve the rest
    /// of the session meanwhile.
    pub fn resolve_live_frame_owner(
        &self,
        auth: &crate::Authenticated,
        session: &crate::realtime_websocket::RealtimeWebSocketSession,
        frame: &[u8],
    ) -> Option<impl Future<Output = Result<(), WebSocketError>> + Send + use<>> {
        let keys = live_frame_file_keys(frame, auth.principal_id());
        if keys.as_ref().is_ok_and(Vec::is_empty) {
            return None;
        }
        let store = self.upstream_affinity_store.clone();
        let now_unix_secs = unix_secs(self.clock.now());
        let ttl_secs = self.config.upstream_affinity_ttl.as_secs();
        let connected = GeminiOwner {
            upstream_id: session.candidate.upstream_id,
            owner_epoch: session.owner_epoch,
        };
        Some(async move {
            let keys = keys.map_err(|_| {
                WebSocketError::new(
                    400,
                    "invalid_request_error",
                    UPSTREAM_AFFINITY_KEY_LIMIT_MESSAGE,
                )
            })?;
            let owner = gemini_owner(store.as_deref(), &keys, now_unix_secs, ttl_secs)
                .await
                .map_err(|failure| failure.websocket_error())?;
            if owner.is_some_and(|owner| owner != connected) {
                return Err(WebSocketError::new(
                    409,
                    error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    UPSTREAM_AFFINITY_TARGET_INELIGIBLE_MESSAGE,
                ));
            }
            Ok(())
        })
    }

    async fn resolve_request_affinities(
        &self,
        keys: &[UpstreamAffinityKey],
    ) -> Result<Option<RequestAffinityResolution>, RequestAffinityFailure> {
        let view = self.dynamic_view.load();
        match self
            .resolve_request_affinities_detailed(keys, None, &view)
            .await?
        {
            RequestAffinityOutcome::None => Ok(None),
            RequestAffinityOutcome::Single(resolved) => Ok(Some(resolved)),
            RequestAffinityOutcome::MultipleOwners(_) => Err(RequestAffinityFailure {
                status: StatusCode::BAD_REQUEST,
                error_type: "invalid_request_error",
                message: MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE,
            }),
        }
    }

    fn grok_history_owner(
        view: &DynamicView,
        multi: &MultiOwnerAffinityMatch,
        last: &str,
    ) -> Option<RequestAffinityResolution> {
        if !multi.pending_keys.is_empty() {
            return None;
        }
        // Storage deduplicates by first occurrence. A, B, A still ends on A.
        let digest: [u8; 32] = Sha256::digest(last.as_bytes()).into();
        let (id, _, _, _) = multi
            .matched
            .iter()
            .find(|(_, key, _, _)| key.value_sha256 == digest)?;
        let team = view.xai_replay_teams.get(id)?;
        for (owner, _, _, _) in &multi.matched {
            if view.xai_replay_teams.get(owner) != Some(team)
                || !view.upstreams_snapshot().iter().any(|record| {
                    record.id == *owner && crate::xai::request::is_grok_subscription_record(record)
                })
            {
                return None;
            }
        }
        Some(RequestAffinityResolution {
            target_upstream_id: *id,
            owner_epoch: cc_lb_control::xai_subscription::replay_epoch(*team),
            pending_keys: Vec::new(),
        })
    }

    fn is_multi_owner_openai_reasoning_keys_only(
        matched: &[(Uuid, UpstreamAffinityKey, u64, u64)],
    ) -> bool {
        matched.iter().all(|(_, key, _, _)| {
            key.provider == "openai" && key.kind == UpstreamAffinityKind::OpenaiResponseId
        })
    }

    fn multi_owner_openai_reasoning_failover(
        &self,
        view: &DynamicView,
        capability: ProviderCapability,
        body: &Value,
        matched: &[(Uuid, UpstreamAffinityKey, u64, u64)],
    ) -> Option<OpenaiReasoningFailover> {
        if self.config.unavailable_openai_reasoning_owner
            != cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
            || !Self::is_multi_owner_openai_reasoning_keys_only(matched)
        {
            return None;
        }
        without_strip_for_key_stopped_owners(
            view,
            matched.iter().map(|(id, _, _, _)| *id),
            openai_reasoning_owner_failover_mode(
                capability,
                body,
                matched
                    .iter()
                    .all(|(id, _, _, _)| recorded_openai_oauth(view, *id)),
            ),
        )
    }

    fn unestablished_openai_reasoning_mode(
        &self,
        capability: ProviderCapability,
        body: &Value,
    ) -> Option<OpenaiReasoningFailover> {
        if self.config.unknown_openai_reasoning
            != cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
        {
            return None;
        }
        // An unbound item has no recorded credential kind. Use the
        // portable shape only after routing proves an OAuth-only pool.
        if self.config.unavailable_openai_reasoning_owner
            == cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
            && let Some(mode) = openai_reasoning_owner_failover_mode(capability, body, true)
            && mode.preserves_on_oauth()
        {
            Some(mode)
        } else {
            is_openai_unknown_reasoning_only(capability, body)
                .then_some(OpenaiReasoningFailover::Strip)
        }
    }

    fn is_multi_owner_openai_prewarm_reasoning_reconcilable(
        &self,
        capability: ProviderCapability,
        body: &Value,
        matched: &[(Uuid, UpstreamAffinityKey, u64, u64)],
    ) -> bool {
        self.config.unavailable_openai_reasoning_owner
            == cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
            && is_openai_codex_ws_previous_response_failover_eligible(capability, body)
            && Self::is_multi_owner_openai_reasoning_keys_only(matched)
    }

    /// Authenticate a request before doing anything else with it. Reads only
    /// headers: the body is not touched until the returned proof exists.
    pub async fn authenticate(
        &self,
        headers: &http::HeaderMap,
    ) -> Result<crate::authn_rail::Authenticated, BuiltinAuthError> {
        let view = self.dynamic_view.load();
        let span = tracing::info_span!(
            "proxy.authenticate",
            cc_lb.auth.outcome = tracing::field::Empty,
            cc_lb.auth.duration_ms = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
            error.type = tracing::field::Empty,
        );
        let result =
            crate::authn_rail::authenticate_first(&self.authn, headers, &view.principal_view)
                .instrument(span.clone())
                .await;
        match &result {
            Ok(auth) => {
                span.record("cc_lb.auth.outcome", "success");
                span.record(
                    "cc_lb.auth.duration_ms",
                    numeric_attribute(Some(auth.auth_ms())).as_value(),
                );
            }
            Err(_) => {
                span.record("cc_lb.auth.outcome", "error");
                span.record("otel.status_code", "ERROR");
                span.record("error.type", error_codes::AUTHENTICATION_FAILED);
            }
        }
        result
    }

    /// Build authentication metadata for a WebSocket turn from the proof and
    /// the current principal view, without touching the client body.
    pub(crate) fn websocket_auth_info(
        &self,
        auth: &crate::Authenticated,
    ) -> cc_lb_lifecycle::AuthInfo {
        let principal_kind = self
            .dynamic_view
            .load()
            .principal_view
            .get(auth.principal_id())
            .map(|cached| db_principal_kind_as_str(cached.principal_kind()).to_owned());
        cc_lb_lifecycle::AuthInfo {
            principal_id: auth.principal_id().to_owned(),
            key_id: auth.managed_api_key_id().map(str::to_owned),
            principal_kind,
            auth_ms: Some(auth.auth_ms()),
        }
    }

    /// Provider that owns a WebSocket route. Handlers may already have removed
    /// the scope prefix, so provider-specific paths are recognized without it.
    fn websocket_ingress_provider(path: &str) -> cc_lb_domain::Provider {
        let is_under = |prefixes: &[&str]| prefixes.iter().any(|prefix| path.starts_with(prefix));
        if is_under(&["/xai/"]) {
            cc_lb_domain::Provider::Xai
        } else if is_under(&["/muse/", "/v1/asr/", "/v1/voice/"]) {
            cc_lb_domain::Provider::Muse
        } else if is_under(&["/gemini/", "/ws/"]) {
            cc_lb_domain::Provider::Gemini
        } else {
            cc_lb_domain::Provider::Openai
        }
    }

    /// Allocate observation state without recording a successful upgrade as a turn.
    pub fn websocket_observer(&self, path: &str) -> (Option<LifecycleContext>, String) {
        self.websocket_observer_started_at(path, Instant::now())
    }

    pub(crate) fn websocket_observer_started_at(
        &self,
        path: &str,
        started: Instant,
    ) -> (Option<LifecycleContext>, String) {
        let request_id = next_request_id();
        let observer = self.event_bus.as_ref().map(|bus| {
            let observer = LifecycleContext::started_at(
                request_id.clone(),
                Arc::clone(bus),
                &self.clock,
                started,
            );
            observer.set_event_kind(cc_lb_request_log::RequestEventKind::from_path(path));
            observer.set_ingress_provider(Self::websocket_ingress_provider(path));
            observer
        });
        (observer, request_id)
    }

    /// Allocate a standalone observation context for local non-middleware proxy handlers.
    pub fn local_observer(&self, path: &str) -> Option<LifecycleContext> {
        self.websocket_observer(path).0
    }

    /// Record request start and full authentication success metadata for locally
    /// served endpoints that do not enter [`Self::handle`].
    pub fn record_local_auth_succeeded(
        &self,
        auth: &crate::authn_rail::Authenticated,
        observer: &LifecycleContext,
    ) {
        observer.emit_request_started(false);
        self.record_authentication_completed(auth, observer);
        observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::AuthCompleted {
            event_id: observer.event_id().to_owned(),
            result: Ok(self.websocket_auth_info(auth)),
        });
    }

    /// Queue an already-received provider frame; this never reads a client body
    /// or dispatches upstream. Connection ownership is checked by the gateway.
    /// `oauth_token_generation` is the generation the carrying connection was
    /// signed with, never the serving view's current generation.
    pub(crate) fn observe_websocket_quota_frame(
        &self,
        upstream_id: Uuid,
        frame: bytes::Bytes,
        event_id: Option<&str>,
        matched_response_id: Option<&str>,
        oauth_token_generation: Option<u64>,
    ) {
        if let Some(bus) = self.event_bus.as_ref() {
            bus.publish_lifecycle(
                cc_lb_lifecycle::LifecycleEvent::UpstreamQuotaFrameObserved {
                    event_id: event_id.unwrap_or_default().to_owned(),
                    upstream_id,
                    observed_at_unix_millis: self
                        .clock
                        .now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_millis() as u64)
                        .unwrap_or(0),
                    frame,
                    matched_response_id: matched_response_id.map(str::to_owned),
                    oauth_token_generation,
                },
            );
        }
    }

    pub fn reject_responses_websocket_authentication(
        &self,
        error: &BuiltinAuthError,
        path: &str,
    ) -> Response<Body> {
        self.reject_responses_websocket_authentication_for_provider(error, path, None)
    }

    pub fn reject_responses_websocket_authentication_for_provider(
        &self,
        error: &BuiltinAuthError,
        path: &str,
        provider: Option<cc_lb_domain::Provider>,
    ) -> Response<Body> {
        let (observer, _) = self.websocket_observer(path);
        if let Some(observer) = observer.as_ref() {
            if let Some(provider) = provider {
                observer.set_ingress_provider(provider);
            }
            observer.mark_authn_reached();
        }
        crate::authn_rail::reject_unauthenticated_for_route(
            error,
            &http::Method::GET,
            path,
            provider,
            observer.as_ref(),
        )
    }

    pub(crate) fn publish_websocket_provider_cache_observation(
        &self,
        context: &PromptCacheObservationContext,
        usage: &UsageCounts,
    ) {
        publish_provider_cache_observation(
            context,
            PromptCacheUsage::from(usage),
            unix_secs(self.clock.now()),
        );
    }

    /// Reject an xAI upgrade with no connection-eligible upstream. Model and
    /// routing filters still run when each turn is admitted.
    pub fn xai_responses_websocket_upgrade_rejection(
        &self,
        auth: &crate::Authenticated,
    ) -> Option<Response<Body>> {
        let view = self.dynamic_view.load();
        let allowed = view.principal_view.allowed_upstreams(auth.principal_id());
        if view.upstreams_snapshot().iter().any(|record| {
            record.enabled
                && record.deleted_at_unix_secs.is_none()
                && allowed.is_some_and(|ids| ids.is_empty() || ids.contains(&record.id))
                && Self::xai_responses_websocket_eligible(
                    upstream_kind_for_candidate(record.kind),
                    record.base_url.as_ref().and_then(Url::host_str),
                )
                && self::cache::upstream_credentials_routable(&view, record)
        }) {
            return None;
        }
        let code = error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER;
        let message = "no upstream candidates remain after routing filters";
        if let Some(observer) = self.local_observer("/xai/v1/responses") {
            observer.mark_authn_reached();
            observer.set_protocol(cc_lb_request_log::RequestProtocol::Websocket);
            self.record_local_auth_succeeded(auth, &observer);
            observer.terminate_failure(InternalFailure {
                status: StatusCode::SERVICE_UNAVAILABLE,
                error_code: code,
                error: InternalError {
                    stage: InternalErrorStage::Router,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(message.to_owned()),
                },
            });
        }
        Some(provider_error_response(
            ProviderCapability::XaiResponses,
            StatusCode::SERVICE_UNAVAILABLE,
            code,
            message,
            None,
        ))
    }

    fn xai_responses_websocket_eligible(
        kind: cc_lb_domain::UpstreamKind,
        host: Option<&str>,
    ) -> bool {
        crate::xai::request::xai_api_host_operation_eligible(kind, host)
    }

    fn xai_potential_external_resource_owners(
        view: &DynamicView,
        principal_id: &str,
        request_kind: RequestKind,
    ) -> Vec<Uuid> {
        let Some(allowed) = view.principal_view.allowed_upstreams(principal_id) else {
            return Vec::new();
        };
        let mut owners: Vec<Uuid> = view
            .upstreams_snapshot()
            .iter()
            .filter(|record| record.enabled)
            .filter(|record| record.deleted_at_unix_secs.is_none())
            .filter(|record| request_kind.eligible(record))
            .filter(|record| crate::xai::request::xai_record_host_eligible(record))
            .filter(|record| allowed.is_empty() || allowed.contains(&record.id))
            .map(|record| record.id)
            .collect();
        owners.sort_unstable();
        owners
    }

    pub(crate) fn is_xai_host_eligible_upstream(&self, upstream_id: Uuid) -> bool {
        let view = self.dynamic_view.load();
        view.upstreams_snapshot()
            .iter()
            .find(|record| {
                record.id == upstream_id && record.enabled && record.deleted_at_unix_secs.is_none()
            })
            .is_some_and(crate::xai::request::xai_record_api_host_eligible)
    }

    pub(crate) fn xai_websocket_upstream_kind(&self, upstream_id: Uuid) -> Option<&'static str> {
        let view = self.dynamic_view.load();
        view.upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id && record.kind.provider() == Provider::Xai)
            .map(|record| storage_upstream_kind_label(record.kind))
    }

    #[allow(clippy::too_many_arguments)]
    /// Route and reserve one logical Responses WebSocket turn.
    ///
    /// `codex_backend` selects the raw Codex backend surface; public
    /// Responses turns retain the compatibility transformations.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn prepare_websocket_turn_with_surface(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: Arc<Value>,
        owner: WebSocketTurnOwner,
        observer: Option<LifecycleContext>,
        request_id: &str,
        codex_backend: bool,
    ) -> Result<PreparedWebSocketTurn, WebSocketError> {
        self.prepare_websocket_turn_with_input_floor(
            auth,
            ingress,
            body,
            owner,
            observer,
            request_id,
            codex_backend,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_websocket_turn_with_input_floor(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: Arc<Value>,
        owner: WebSocketTurnOwner,
        observer: Option<LifecycleContext>,
        request_id: &str,
        codex_backend: bool,
        input_tokens_floor: Option<i64>,
    ) -> Result<PreparedWebSocketTurn, WebSocketError> {
        let empty_rate_limited = HashSet::new();
        self.prepare_websocket_turn_inner(
            auth,
            ingress,
            body,
            owner,
            observer,
            request_id,
            codex_backend,
            ProviderCapability::OpenaiResponses,
            false,
            false,
            &empty_rate_limited,
            input_tokens_floor,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    /// Route and reserve one logical Responses WebSocket turn with gateway
    /// session pinning context so indeterminate encrypted-reasoning turns can
    /// defer both normalization and limit estimation until candidate selection.
    pub(crate) async fn prepare_websocket_turn_with_surface_and_session(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: Arc<Value>,
        owner: WebSocketTurnOwner,
        observer: Option<LifecycleContext>,
        request_id: &str,
        codex_backend: bool,
        capability: ProviderCapability,
        session_unpinned: bool,
        other_turns_active: bool,
        session_rate_limited_upstreams: &HashSet<Uuid>,
    ) -> Result<PreparedWebSocketTurn, WebSocketError> {
        self.prepare_websocket_turn_inner(
            auth,
            ingress,
            body,
            owner,
            observer,
            request_id,
            codex_backend,
            capability,
            session_unpinned,
            other_turns_active,
            session_rate_limited_upstreams,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_websocket_turn_inner(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: Arc<Value>,
        owner: WebSocketTurnOwner,
        observer: Option<LifecycleContext>,
        request_id: &str,
        codex_backend: bool,
        capability: ProviderCapability,
        session_unpinned: bool,
        other_turns_active: bool,
        session_rate_limited_upstreams: &HashSet<Uuid>,
        input_tokens_floor: Option<i64>,
    ) -> Result<PreparedWebSocketTurn, WebSocketError> {
        let path = if capability == ProviderCapability::XaiResponses {
            "/xai/v1/responses"
        } else {
            "/v1/responses"
        };
        let span = tracing::info_span!(
            "proxy.responses_websocket.turn",
            cc_lb.request.id = request_id,
            cc_lb.event.id = observer.as_ref().map(|observer| observer.event_id()),
            gen_ai.response.id = tracing::field::Empty,
            cc_lb.responses.stream_id = tracing::field::Empty,
            cc_lb.responses.connection_id = tracing::field::Empty,
            cc_lb.upstream.id = tracing::field::Empty,
            gen_ai.request.model = tracing::field::Empty,
            gen_ai.request.stream = true,
            http.request.method = "GET",
            url.path = path,
        );
        let stream_span = tracing::info_span!(
            "proxy.response_stream",
            cc_lb.request.id = request_id,
            cc_lb.event.id = observer.as_ref().map(|observer| observer.event_id()),
            cc_lb.responses.stream_id = tracing::field::Empty,
            cc_lb.responses.connection_id = tracing::field::Empty,
            cc_lb.upstream.id = tracing::field::Empty,
            gen_ai.request.model = tracing::field::Empty,
            gen_ai.request.stream = true,
            transport = "websocket",
            otel.status_code = tracing::field::Empty,
            http.response.status_code = tracing::field::Empty,
            cc_lb.request.outcome = tracing::field::Empty,
            cc_lb.request.duration_ms = tracing::field::Empty,
            cc_lb.request.finalize_ms = tracing::field::Empty,
            cc_lb.request.unaccounted_ms = tracing::field::Empty,
            stream.outcome = tracing::field::Empty,
            error.cause = tracing::field::Empty,
            error.chain = tracing::field::Empty,
            error.io.kind = tracing::field::Empty,
            error.io.os_error = tracing::field::Empty,
            error.type = tracing::field::Empty,
            stream_first_output_ms = tracing::field::Empty,
            stream_last_output_ms = tracing::field::Empty,
            stream_event_count = tracing::field::Empty,
            stream_total_ms = tracing::field::Empty,
            stream_inter_output_avg_ms = tracing::field::Empty,
            provider_session_id = tracing::field::Empty,
            provider_connection_id = tracing::field::Empty,
            total_bytes = tracing::field::Empty,
        );
        if let Some(observer) = observer.as_ref() {
            observer.mark_authn_reached();
            observer.set_protocol(cc_lb_request_log::RequestProtocol::Websocket);
            observer.set_request_span(span.clone());
            observer.set_response_stream_span(stream_span.clone());
            observer.emit_request_started(true);
        }
        let mut setup_timings = cc_lb_lifecycle::RequestSetupTimings::default();
        let result: Result<PreparedWebSocketTurn, WebSocketError> = async {
            let view = self.dynamic_view.load();
            let cached = view
                .principal_view
                .get(auth.principal_id())
                .ok_or_else(|| {
                    WebSocketError::new(
                        403,
                        error_codes::PRINCIPAL_MISSING,
                        "authenticated principal is unavailable",
                    )
                })?;
            let principal = Principal {
                id: auth.principal_id().to_owned(),
                kind: PrincipalKind::InternalKey,
            };
            let cache_structure_started = Instant::now();
            let mut cache_metadata = request_cache_metadata_from_value_with_analysis_for_capability(
                ingress.headers,
                Some(body.as_ref()),
                None,
                Some(capability),
                None,
            );
            if let Some(observer) = observer.as_ref() {
                setup_timings.cache_structure_ms =
                    Some(cache_structure_started.elapsed().as_secs_f64() * 1_000.0);
                observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::ParseCompleted {
                    event_id: observer.event_id().to_owned(),
                    result: Ok(cc_lb_lifecycle::ParseInfo {
                        path: path.to_owned(),
                        method: "GET".to_owned(),
                        model: body.get("model").and_then(Value::as_str).map(str::to_owned),
                        stream: true,
                        body_bytes: ingress.frame.len() as u64,
                        thinking_budget_tokens: None,
                        reasoning_effort:
                            crate::responses_wire::reasoning_effort_from_responses_body(&body),
                        thinking_level: None,
                        cache_breakpoints: Vec::new(),
                        cache_prefix_hash: None,
                        thread_id: cache_metadata.thread_id.clone(),
                        observed_session_id: cache_metadata.observed_session_id.clone(),
                        request_kind: cache_metadata.request_kind.clone(),
                        claude_agent_id: cache_metadata.claude_agent_id.clone(),
                        claude_parent_agent_id: cache_metadata.claude_parent_agent_id.clone(),
                        parent_session_id: cache_metadata.parent_session_id.clone(),
                        client_app: cache_metadata.client_app.clone(),
                        session_id_source: cache_metadata.session_id_source.clone(),
                        harness_identity: cache_metadata.harness_identity.take().map(|id| *id),
                        message_id: None,
                        message_index: None,
                        message_count: None,
                        cache_control_message_indices: Vec::new(),
                        native_cache: cache_metadata.native_cache.clone(),
                        keepalive_session_key_hash:
                            crate::cache_keepalive::follow_up_session_key_hash(
                                &principal,
                                &cache_metadata,
                            ),
                    }),
                });
            }
            let route_started = Instant::now();
            let (
                ctx,
                mut pipeline_result,
                unknown_reasoning_plan,
                fallback_candidates,
                has_explicit_affinity,
                owner_failover_fallback,
                reconciled_body,
            ) = self
                .websocket_routing(
                    &view,
                    auth,
                    ingress,
                    body.as_ref(),
                    owner,
                    request_id.to_owned(),
                    codex_backend,
                    capability,
                    false,
                    session_unpinned,
                    other_turns_active,
                    session_rate_limited_upstreams,
                )
                .await
                .inspect_err(|error| {
                    if !error.is_local_admission_rejection()
                        && let Some(observer) = observer.as_ref()
                    {
                        observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                            event_id: observer.event_id().to_owned(),
                            result: Err(
                                if error.code == error_codes::ROUTER_PIPELINE_UNAVAILABLE {
                                    cc_lb_lifecycle::RouteFailure::RouterPipelineUnavailable
                                } else {
                                    cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter
                                },
                            ),
                            routing_trace: None,
                        });
                    }
                })?;
            let effective_body: Arc<Value> = match (&unknown_reasoning_plan, &reconciled_body) {
                (WsUnknownReasoningPlan::StrippedUpfront { body: stripped, .. }, _) => {
                    Arc::clone(stripped)
                }
                (_, Some((reconciled, _))) => Arc::clone(reconciled),
                _ => Arc::clone(&body),
            };
            if let Some(observer) = observer.as_ref() {
                for error in pipeline_result.internal_errors.drain(..) {
                    observer.record_internal_error(error);
                }
            }
            let terminal = self.select_terminal_upstream(
                cached.resolved_pipeline(None).terminal.clone(),
                &pipeline_result.candidates,
            );
            let selected_id = terminal.upstream_id.ok_or_else(|| {
                WebSocketError::new(
                    503,
                    error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                    "no eligible Responses upstream",
                )
            })?;
            let record = view
                .upstreams_snapshot()
                .iter()
                .find(|record| record.id == selected_id)
                .ok_or_else(|| {
                    WebSocketError::new(
                        502,
                        error_codes::ROUTE_NOT_CONFIGURED,
                        "selected upstream is unavailable",
                    )
                })?;
            let (route, base_url) = route_for_record(record, cached).map_err(|message| {
                WebSocketError::new(502, error_codes::ROUTE_NOT_CONFIGURED, message)
            })?;
            let routed = RoutedUpstream::new(
                record,
                route,
                base_url,
                &pipeline_result,
                terminal,
                None,
                duration_to_ms(route_started.elapsed()),
            );
            let model = effective_body
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let prompt_cache_observation_context = prompt_cache_observation_context(
                &view,
                selected_id,
                &ctx.canonical_model_id,
                &[],
                &HashSet::new(),
                None,
                cache::websocket_cache_observation(
                    capability,
                    effective_body.as_ref(),
                    &ctx,
                    ingress.headers,
                    record.kind,
                ),
            );
            span.record("gen_ai.request.model", model.as_str());
            span.record("cc_lb.upstream.id", tracing::field::display(selected_id));
            let route_info = route_info_for_routed(&routed, Some(&model));
            if let Some(observer) = observer.as_ref() {
                observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                    event_id: observer.event_id().to_owned(),
                    result: Ok(route_info.clone()),
                    routing_trace: route_info.routing_trace.clone(),
                });
            }
            let pricing_context =
                cc_lb_pricing::PricingContext::from_upstream_kind(record.kind, None);
            let is_deferred_unestablished = matches!(
                unknown_reasoning_plan,
                WsUnknownReasoningPlan::DeferredUnestablished { .. }
            );
            let (reservation, limit_subject, input_tokens_estimate) = if is_deferred_unestablished {
                let baseline_body = strip_openai_reasoning_encrypted_items(&body, None)
                    .map(Arc::new)
                    .unwrap_or_else(|| Arc::clone(&effective_body));
                self.reserve_websocket_limit_for_record(
                    &view.principal_view,
                    &ctx,
                    &principal,
                    record,
                    auth.success(),
                    pricing_context,
                    &baseline_body,
                    &routed.cache_bundle.cache_breakpoints,
                    observer.as_ref(),
                    input_tokens_floor,
                )
                .await?
            } else {
                self.reserve_websocket_limit_for_record(
                    &view.principal_view,
                    &ctx,
                    &principal,
                    record,
                    auth.success(),
                    pricing_context,
                    &effective_body,
                    &routed.cache_bundle.cache_breakpoints,
                    observer.as_ref(),
                    input_tokens_floor,
                )
                .await?
            };
            let deferred_limit_context = Some(DeferredWebSocketLimitContext::new(
                ctx,
                principal,
                routed.cache_bundle.cache_breakpoints.clone(),
                selected_id,
                limit_subject,
                is_deferred_unestablished,
            ));
            let explicit_store = body.get("store").and_then(Value::as_bool);
            let mut candidates =
                Vec::with_capacity(pipeline_result.candidates.len() + fallback_candidates.len());
            candidates.push(WebSocketCandidate {
                upstream_id: selected_id,
                upstream_name: record.name.clone(),
                socket_per_lane: record.kind == StorageUpstreamKind::OpenaiOauth,
                is_api_key: upstream_kind_for_candidate(record.kind).credential_kind()
                    == CredentialKind::ApiKey,
            });
            candidates.extend(
                pipeline_result
                    .candidates
                    .into_iter()
                    .chain(fallback_candidates)
                    .filter(|candidate| candidate.upstream_id != selected_id)
                    .map(|candidate| WebSocketCandidate {
                        upstream_id: candidate.upstream_id,
                        upstream_name: candidate.name,
                        socket_per_lane: candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth,
                        is_api_key: candidate.kind.credential_kind() == CredentialKind::ApiKey,
                    }),
            );
            Ok(PreparedWebSocketTurn {
                candidates,
                route_info,
                observer: observer.clone(),
                completion_observer: Arc::clone(&self.completion_observer),
                prompt_cache_observation_context,
                reservation,
                deferred_limit_context,
                limit_engine: self.limit_engine.clone(),
                oauth_compat: false,
                oauth_transport: record.kind == StorageUpstreamKind::OpenaiOauth,
                explicit_store,
                principal_id: auth.principal_id().to_owned(),
                key_id: auth.key_id().to_owned(),
                model,
                store: explicit_store.unwrap_or(record.kind != StorageUpstreamKind::OpenaiOauth),
                span: stream_span.clone(),
                setup_timings,
                request_id: request_id.to_owned(),
                unknown_reasoning_plan,
                has_explicit_affinity,
                owner_failover_fallback,
                reconciled_body,
                input_tokens_estimate,
            })
        }
        .instrument(span.clone())
        .await;
        if let (Err(error), Some(observer)) = (&result, observer.as_ref()) {
            observer.terminate_failure(InternalFailure {
                status: StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
                error_code: error.code,
                error: InternalError {
                    stage: if error.code == error_codes::PRINCIPAL_MISSING
                        || error.code == "principal_unavailable"
                    {
                        InternalErrorStage::Authn
                    } else if error.code == "invalid_request_error" {
                        InternalErrorStage::Ingress
                    } else {
                        InternalErrorStage::Router
                    },
                    kind: if error.status < 500 {
                        InternalErrorKind::InvalidInput
                    } else {
                        InternalErrorKind::Unavailable
                    },
                    message: Some(error.message.clone()),
                },
            });
        }
        result
    }

    pub(crate) fn record_openai_session_hint(
        &self,
        principal_id: &str,
        headers: &HeaderMap,
        body: &Value,
        upstream_id: Uuid,
    ) {
        self.record_provider_session_hint(
            Provider::Openai,
            ProviderCapability::OpenaiResponses,
            principal_id,
            headers,
            body,
            upstream_id,
        );
    }

    pub(crate) fn clear_openai_session_hint_if_matches(
        &self,
        principal_id: &str,
        headers: &HeaderMap,
        body: &Value,
        upstream_id: Uuid,
    ) {
        let session =
            identity::routing_session_id(headers, body, ProviderCapability::OpenaiResponses);
        for key in collect_provider_session_hint_keys(
            Provider::Openai,
            Some(body),
            headers,
            session.as_deref(),
        ) {
            self.openai_session_hint.clear_for_provider_if_matches(
                Provider::Openai,
                principal_id,
                &key,
                upstream_id,
            );
        }
    }

    pub(crate) fn record_xai_session_hint(
        &self,
        principal_id: &str,
        headers: &HeaderMap,
        body: &Value,
        upstream_id: Uuid,
    ) {
        self.record_provider_session_hint(
            Provider::Xai,
            ProviderCapability::XaiResponses,
            principal_id,
            headers,
            body,
            upstream_id,
        );
    }

    fn record_provider_session_hint(
        &self,
        provider: Provider,
        capability: ProviderCapability,
        principal_id: &str,
        headers: &HeaderMap,
        body: &Value,
        upstream_id: Uuid,
    ) {
        if provider == Provider::Openai && is_openai_prewarm_request(body) {
            return;
        }
        let now_unix_secs = unix_secs(self.clock.now());
        if let Some(cache_key) = crate::responses_wire::prompt_cache_key(body) {
            self.openai_session_hint.record_for_provider(
                provider,
                principal_id,
                cache_key,
                upstream_id,
                now_unix_secs,
            );
        }
        if provider == Provider::Xai
            && let Some(conv_id) =
                crate::lifecycle::identity::header_identity(headers, "x-grok-conv-id")
        {
            self.openai_session_hint.record_for_provider(
                provider,
                principal_id,
                &conv_id,
                upstream_id,
                now_unix_secs,
            );
        }
        if let Some(session_id) = identity::routing_session_id(headers, body, capability).as_deref()
        {
            self.openai_session_hint.record_for_provider(
                provider,
                principal_id,
                session_id,
                upstream_id,
                now_unix_secs,
            );
        }
    }

    fn record_provider_session_hint_keys(
        &self,
        provider: Provider,
        principal_id: &str,
        keys: &[String],
        upstream_id: Uuid,
    ) {
        if keys.is_empty() {
            return;
        }
        let now_unix_secs = unix_secs(self.clock.now());
        for key in keys {
            self.openai_session_hint.record_for_provider(
                provider,
                principal_id,
                key,
                upstream_id,
                now_unix_secs,
            );
        }
    }

    pub(crate) fn is_openai_oauth_upstream(&self, upstream_id: Uuid) -> Option<bool> {
        let view = self.dynamic_view.load();
        view.upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id)
            .map(|record| record.kind == StorageUpstreamKind::OpenaiOauth)
    }

    pub(crate) fn websocket_candidate_for_upstream(
        &self,
        upstream_id: Uuid,
        codex_backend: bool,
    ) -> Option<WebSocketCandidate> {
        let view = self.dynamic_view.load();
        let record = view.upstreams_snapshot().iter().find(|record| {
            record.id == upstream_id && record.enabled && record.deleted_at_unix_secs.is_none()
        })?;
        if !matches!(
            record.kind,
            StorageUpstreamKind::OpenaiApiKey | StorageUpstreamKind::OpenaiOauth
        ) {
            return None;
        }
        if codex_backend && record.kind != StorageUpstreamKind::OpenaiOauth {
            return None;
        }
        Some(WebSocketCandidate {
            upstream_id: record.id,
            upstream_name: record.name.clone(),
            socket_per_lane: record.kind == StorageUpstreamKind::OpenaiOauth,
            is_api_key: record.kind == StorageUpstreamKind::OpenaiApiKey,
        })
    }

    /// Recheck a retained connection against the current view without reserving again.
    #[cfg(test)]
    pub(crate) async fn validate_websocket_turn(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: &Value,
        upstream_id: Uuid,
        codex_backend: bool,
    ) -> Result<(), WebSocketError> {
        self.validate_websocket_turn_with_policy(
            auth,
            ingress,
            body,
            upstream_id,
            codex_backend,
            false,
            ProviderCapability::OpenaiResponses,
        )
        .await
    }

    /// Recheck a retained or fallback candidate against the current view.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn validate_websocket_turn_with_policy(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: &Value,
        upstream_id: Uuid,
        codex_backend: bool,
        reject_exhausted_subscription: bool,
        capability: ProviderCapability,
    ) -> Result<(), WebSocketError> {
        let view = self.dynamic_view.load();
        let empty_rate_limited = HashSet::new();
        self.websocket_routing(
            &view,
            auth,
            ingress,
            body,
            WebSocketTurnOwner::SelectedForSend(upstream_id),
            next_request_id(),
            codex_backend,
            capability,
            reject_exhausted_subscription,
            false,
            false,
            &empty_rate_limited,
        )
        .await
        .map(|_| ())
    }

    pub(crate) fn strip_ingress_headers_with_extra(
        &self,
        headers: &mut HeaderMap,
        extra: &[http::HeaderName],
    ) {
        let view = self.dynamic_view.load();
        strip_ingress_proxy_headers_with_extra(headers, view.principal_view.strip_proxy_headers());
        if !extra.is_empty() {
            strip_ingress_proxy_headers_with_extra(headers, extra);
        }
    }

    pub(crate) fn strip_configured_proxy_headers_from_ingress(
        &self,
        headers: &mut HeaderMap,
        provenance_headers: &HeaderMap,
        extra_sets: &[&[http::HeaderName]],
    ) {
        let view = self.dynamic_view.load();
        for name in view
            .principal_view
            .strip_proxy_headers()
            .iter()
            .chain(extra_sets.iter().flat_map(|set| set.iter()))
        {
            if !provenance_headers.contains_key(name) {
                continue;
            }
            let retained: Vec<http::HeaderValue> = headers
                .get_all(name)
                .iter()
                .filter(|val| {
                    !provenance_headers
                        .get_all(name)
                        .iter()
                        .any(|orig| orig == *val)
                })
                .cloned()
                .collect();
            headers.remove(name);
            for val in retained {
                headers.append(name.clone(), val);
            }
        }
    }

    fn build_websocket_request_context(
        ingress: WebSocketIngress<'_>,
        body: &Value,
        model: &str,
        request_id: String,
        codex_backend: bool,
        capability: ProviderCapability,
        extra_proxy_headers: &[http::HeaderName],
    ) -> (String, RequestContext, Option<String>) {
        let mut downstream_headers = ingress.headers.clone();
        strip_hop_by_hop(&mut downstream_headers);
        strip_ingress_proxy_headers_with_extra(&mut downstream_headers, extra_proxy_headers);
        let canonical_model = canonical_model_id(capability.provider(), model).to_owned();
        let service_tier = body.get("service_tier").and_then(Value::as_str);
        let observed_session_id =
            identity::routing_session_id(&downstream_headers, body, capability);
        let pricing_context = match capability.provider() {
            Provider::Xai => cc_lb_pricing::PricingContext::Xai,
            Provider::Muse => cc_lb_pricing::PricingContext::Muse,
            Provider::Anthropic | Provider::Openai | Provider::Gemini => {
                cc_lb_pricing::PricingContext::Api
            }
        };
        let cache_pricing = cache_pricing_summary_for_model_for_context_with_estimator(
            cc_lb_pricing::global_catalog(),
            &canonical_model,
            service_tier,
            pricing_context,
            || {
                estimate_routing_gross_prompt_tokens(
                    Some(body),
                    &canonical_model,
                    Some(capability),
                    &[],
                )
            },
        );
        let ctx = RequestContext::builder()
            .request_id(request_id)
            .thread_id(observed_session_id.clone())
            .downstream_headers(downstream_headers)
            .method(http::Method::GET)
            .provider_scope(Some(capability.provider()))
            .codex_backend(codex_backend)
            .path("/v1/responses".to_owned())
            .query(ingress.query.map(str::to_owned))
            .body_bytes(ingress.frame.clone())
            .canonical_model_id(canonical_model.clone())
            .requested_service_tier(service_tier.map(str::to_owned))
            .cache_pricing(cache_pricing)
            .build();
        (canonical_model, ctx, observed_session_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_ordered_ws_fallback_candidates(
        &self,
        view: &DynamicView,
        filters: &[Arc<dyn cc_lb_routing::FilterPlugin>],
        terminal_strategy: TerminalStrategy,
        ctx: &RequestContext,
        principal: &Principal,
        pool: &[UpstreamCandidate],
        eligibility: &model_support::Eligibility,
        initially_excluded: &[Uuid],
        has_sub_pref: bool,
        now_unix_millis: u64,
        codex_backend: bool,
        reserve_api_key_fallbacks: bool,
    ) -> Result<Vec<UpstreamCandidate>, self::routing::FilterPipelineFailure> {
        const MAX_WS_FALLBACK_CANDIDATES: usize = 16;
        let now_unix_secs = now_unix_millis / 1_000;
        let mut fallback_candidates = Vec::new();
        let mut excluded = initially_excluded.to_vec();
        while fallback_candidates.len() < MAX_WS_FALLBACK_CANDIDATES {
            let mut remaining: Vec<UpstreamCandidate> = pool
                .iter()
                .filter(|candidate| !excluded.contains(&candidate.upstream_id))
                .cloned()
                .collect();
            if remaining.is_empty() {
                break;
            }
            let before_len = remaining.len();
            let pre_narrow = eligibility
                .prefer(&mut remaining, |c| {
                    !has_sub_pref
                        || !subscription_hard_blocked(&ctx.canonical_model_id, c, now_unix_millis)
                })
                .unwrap_or_else(|| remaining.clone());
            let remaining = self::routing::apply_codex_model_tier_soft_prefer(
                view,
                remaining,
                ctx.canonical_model_id.as_str(),
                ctx.requested_service_tier.as_deref(),
                now_unix_secs,
                |candidate| {
                    !has_sub_pref
                        || !subscription_hard_blocked(
                            ctx.canonical_model_id.as_str(),
                            candidate,
                            now_unix_millis,
                        )
                },
            );
            let narrowed = remaining.len() < before_len;
            let mut next_result =
                execute_filter_pipeline(filters, now_unix_millis, ctx, principal, remaining);
            if narrowed && next_result.failure.is_none() && next_result.candidates.is_empty() {
                next_result =
                    execute_filter_pipeline(filters, now_unix_millis, ctx, principal, pre_narrow);
            }
            if let Some(failure) = next_result.failure {
                return Err(failure);
            }
            let terminal =
                self.select_terminal_upstream(terminal_strategy.clone(), &next_result.candidates);
            let Some(next_id) = terminal.upstream_id else {
                break;
            };
            let Some(next_candidate) = next_result
                .candidates
                .into_iter()
                .find(|candidate| candidate.upstream_id == next_id)
            else {
                break;
            };
            if has_sub_pref
                && subscription_hard_blocked(
                    ctx.canonical_model_id.as_str(),
                    &next_candidate,
                    now_unix_millis,
                )
            {
                break;
            }
            excluded.push(next_id);
            fallback_candidates.push(next_candidate);
        }
        if !codex_backend && reserve_api_key_fallbacks {
            const MIN_WS_API_KEY_CANDIDATES: usize = 4;
            let mut api_key_candidates = fallback_candidates
                .iter()
                .filter(|candidate| candidate.kind.credential_kind() == CredentialKind::ApiKey)
                .count();
            while api_key_candidates < MIN_WS_API_KEY_CANDIDATES {
                let remaining_api_keys: Vec<UpstreamCandidate> = pool
                    .iter()
                    .filter(|candidate| {
                        !excluded.contains(&candidate.upstream_id)
                            && candidate.kind.credential_kind() == CredentialKind::ApiKey
                    })
                    .cloned()
                    .collect();
                if remaining_api_keys.is_empty() {
                    break;
                }
                let next_result = execute_filter_pipeline(
                    filters,
                    now_unix_millis,
                    ctx,
                    principal,
                    remaining_api_keys,
                );
                if let Some(failure) = next_result.failure {
                    return Err(failure);
                }
                let terminal = self
                    .select_terminal_upstream(terminal_strategy.clone(), &next_result.candidates);
                let Some(next_id) = terminal.upstream_id else {
                    break;
                };
                let Some(next_candidate) = next_result
                    .candidates
                    .into_iter()
                    .find(|candidate| candidate.upstream_id == next_id)
                else {
                    break;
                };
                excluded.push(next_id);
                fallback_candidates.push(next_candidate);
                api_key_candidates += 1;
            }
        }
        Ok(fallback_candidates)
    }

    /// Returns whether a Codex backend WebSocket turn carrying `previous_response_id`
    /// (`store != true`) has at least one healthy non-exhausted replacement OAuth upstream.
    ///
    /// When `require_owner_exhausted` is true (admission-time check), also verifies
    /// that `owner_upstream_id` is currently rate-limited, removed, or quota-blocked.
    pub(crate) async fn has_healthy_codex_ws_replacement(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: &Value,
        owner_upstream_id: Uuid,
        excluded_upstreams: &HashSet<Uuid>,
        require_owner_exhausted: bool,
    ) -> bool {
        use cc_lb_control::api_keys::principal_view::PrincipalStatus;
        if self.config.unavailable_openai_reasoning_owner
            != cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
            || !is_openai_codex_ws_previous_response_failover_eligible(
                ProviderCapability::OpenaiResponses,
                body,
            )
        {
            return false;
        }
        if self.config.unknown_openai_reasoning
            == cc_lb_domain::UnknownOpenaiReasoningPolicy::FailClosed
        {
            let Ok(reasoning_keys) = extract_openai_reasoning_affinity_keys(
                ProviderCapability::OpenaiResponses,
                body,
                auth.principal_id(),
            ) else {
                return false;
            };
            if !reasoning_keys.is_empty() {
                let Ok(Some(resolved)) = self.resolve_request_affinities(&reasoning_keys).await
                else {
                    return false;
                };
                if !resolved.pending_keys.is_empty() {
                    return false;
                }
            }
        }
        let view = self.dynamic_view.load();
        if view.principal_view.principal_status(auth.principal_id()) != PrincipalStatus::Active {
            return false;
        }
        let Some(cached) = view.principal_view.get(auth.principal_id()) else {
            return false;
        };
        let pipeline = cached.resolved_pipeline(None);
        if pipeline.instantiation_error.is_some() {
            return false;
        }
        let Some(model) = body
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
        else {
            return false;
        };
        if !view
            .principal_view
            .is_model_allowed(auth.principal_id(), model)
        {
            return false;
        }
        let (canonical_model, ctx, _) = Self::build_websocket_request_context(
            ingress,
            body,
            model,
            next_request_id(),
            true,
            ProviderCapability::OpenaiResponses,
            view.principal_view.strip_proxy_headers(),
        );
        let principal = Principal {
            id: auth.principal_id().to_owned(),
            kind: PrincipalKind::InternalKey,
        };
        let mut candidates = build_candidates_with_native_cache_for_bundles(
            &view,
            auth.principal_id(),
            RequestKind::OpenaiResponses,
            &[],
            &HashMap::new(),
            None,
            &HashMap::new(),
            &*self.clock,
        )
        .0;
        candidates.retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth);
        let filters = pipeline.filters_for(cc_lb_domain::Provider::Openai);
        let has_sub_pref = filters
            .iter()
            .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID);
        let now_unix_millis =
            u64::try_from(cc_lb_clock::unix_millis(self.clock.now())).unwrap_or(u64::MAX);
        let now_unix_secs = now_unix_millis / 1_000;
        if require_owner_exhausted {
            let owner_healthy = !excluded_upstreams.contains(&owner_upstream_id)
                && !self.is_upstream_degraded_or_rate_limited(
                    owner_upstream_id,
                    now_unix_secs,
                    now_unix_millis,
                )
                && candidates
                    .iter()
                    .find(|candidate| candidate.upstream_id == owner_upstream_id)
                    .is_some_and(|owner| {
                        !has_sub_pref
                            || !subscription_hard_blocked(
                                canonical_model.as_str(),
                                owner,
                                now_unix_millis,
                            )
                    });
            if owner_healthy {
                return false;
            }
        }
        candidates.retain(|candidate| {
            candidate.upstream_id != owner_upstream_id
                && !excluded_upstreams.contains(&candidate.upstream_id)
                && !self.is_upstream_degraded_or_rate_limited(
                    candidate.upstream_id,
                    now_unix_secs,
                    now_unix_millis,
                )
                && (!has_sub_pref
                    || !subscription_hard_blocked(
                        canonical_model.as_str(),
                        candidate,
                        now_unix_millis,
                    ))
        });
        if candidates.is_empty() {
            return false;
        }
        let filtered =
            execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, candidates);
        filtered.failure.is_none() && !filtered.candidates.is_empty()
    }

    /// Re-filter WebSocket failover candidates against the current dynamic view,
    /// quota state, and credential-family constraints.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn filter_available_ws_owner_failover_candidates(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: &Value,
        candidates: &[WebSocketCandidate],
        codex_backend: bool,
        requires_api_key: bool,
        reasoning_pool: OpenaiReasoningPool,
        excluded_upstreams: &HashSet<Uuid>,
    ) -> Vec<WebSocketCandidate> {
        use cc_lb_control::api_keys::principal_view::PrincipalStatus;
        if candidates.is_empty() {
            return Vec::new();
        }
        let view = self.dynamic_view.load();
        if view.principal_view.principal_status(auth.principal_id()) != PrincipalStatus::Active {
            return Vec::new();
        }
        let Some(cached) = view.principal_view.get(auth.principal_id()) else {
            return Vec::new();
        };
        let pipeline = cached.resolved_pipeline(None);
        if pipeline.instantiation_error.is_some() {
            return Vec::new();
        }
        let Some(model) = body
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
        else {
            return Vec::new();
        };
        let (canonical_model, ctx, _) = Self::build_websocket_request_context(
            ingress,
            body,
            model,
            next_request_id(),
            codex_backend,
            ProviderCapability::OpenaiResponses,
            view.principal_view.strip_proxy_headers(),
        );
        let principal = Principal {
            id: auth.principal_id().to_owned(),
            kind: PrincipalKind::InternalKey,
        };
        let allowed_ids: HashSet<Uuid> = candidates
            .iter()
            .map(|candidate| candidate.upstream_id)
            .filter(|id| !excluded_upstreams.contains(id))
            .collect();
        if allowed_ids.is_empty() {
            return Vec::new();
        }
        let native_cache = provider_cache::analyze(
            ProviderCapability::OpenaiResponses,
            body,
            &canonical_model,
            ingress.headers,
        );
        let native_cache_scores = fetch_provider_native_cache_scores(
            &view,
            &principal.id,
            RequestKind::OpenaiResponses,
            &canonical_model,
            native_cache.as_ref(),
            &*self.clock,
        )
        .await;
        let mut pool = build_candidates_with_native_cache_for_bundles(
            &view,
            auth.principal_id(),
            RequestKind::OpenaiResponses,
            &[],
            &HashMap::new(),
            None,
            &native_cache_scores,
            &*self.clock,
        )
        .0;
        pool.retain(|candidate| {
            allowed_ids.contains(&candidate.upstream_id)
                && reasoning_pool.contains(candidate.kind == CandidateUpstreamKind::OpenaiOauth)
        });
        let compat_requires_api_key = !codex_backend
            && !compat_request::api_key_only_features(
                Some(body),
                ProviderCapability::OpenaiResponses,
            )
            .is_empty();
        let effective_requires_api_key = requires_api_key || compat_requires_api_key;
        if codex_backend {
            pool.retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth);
        } else if effective_requires_api_key {
            pool.retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey);
        }
        let filters = pipeline.filters_for(cc_lb_domain::Provider::Openai);
        let has_sub_pref = filters
            .iter()
            .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID);
        let now_unix_millis =
            u64::try_from(cc_lb_clock::unix_millis(self.clock.now())).unwrap_or(u64::MAX);
        let now_unix_secs = now_unix_millis / 1_000;
        let eligibility =
            model_support::Eligibility::filter(&view, &ctx, Some(body), &mut pool, now_unix_secs);
        pool.retain(|candidate| {
            !self.is_ws_rate_limited(candidate.upstream_id, now_unix_secs)
                && (!has_sub_pref
                    || !subscription_hard_blocked(
                        canonical_model.as_str(),
                        candidate,
                        now_unix_millis,
                    ))
        });
        if pool.is_empty() {
            return Vec::new();
        }
        let Ok(ordered) = self.collect_ordered_ws_fallback_candidates(
            &view,
            filters,
            pipeline.terminal.clone(),
            &ctx,
            &principal,
            &pool,
            &eligibility,
            &[],
            has_sub_pref,
            now_unix_millis,
            codex_backend,
            !codex_backend && !effective_requires_api_key,
        ) else {
            return Vec::new();
        };
        ordered
            .into_iter()
            .map(|candidate| WebSocketCandidate {
                upstream_id: candidate.upstream_id,
                upstream_name: candidate.name,
                socket_per_lane: candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth,
                is_api_key: candidate.kind.credential_kind() == CredentialKind::ApiKey,
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    async fn reserve_websocket_limit_for_record(
        &self,
        principal_view: &PrincipalView,
        ctx: &RequestContext,
        principal: &Principal,
        record: &UpstreamRecord,
        authn_success: &AuthnSuccess,
        pricing_context: cc_lb_pricing::PricingContext,
        effective_body: &Arc<Value>,
        cache_breakpoints: &[CacheBreakpoint],
        observer: Option<&LifecycleContext>,
        input_tokens_floor: Option<i64>,
    ) -> Result<
        (
            Option<LimitReservation>,
            Option<AuthLimitSubject>,
            Option<i64>,
        ),
        WebSocketError,
    > {
        let body_view = RequestBodyView {
            parsed: Ok(Arc::clone(effective_body)),
            json_parse_ms: 0.0,
            body_len: 0,
        };
        let capability = if record.kind.provider() == Provider::Xai {
            ProviderCapability::XaiResponses
        } else {
            ProviderCapability::OpenaiResponses
        };
        let reserve_started = Instant::now();
        let mut active_limit = match self
            .reserve_limit(
                principal_view,
                ctx,
                principal,
                record,
                authn_success,
                pricing_context,
                false,
                None,
                || {
                    let mut req = body_view.limit_request(
                        &ctx.canonical_model_id,
                        Some(capability),
                        cache_breakpoints,
                        true,
                    );
                    if let Some(floor) = input_tokens_floor {
                        req.input_tokens_estimate = req.input_tokens_estimate.max(floor);
                    }
                    req
                },
            )
            .await
        {
            Ok(limit) => limit,
            Err(err) => {
                return Err(Self::limit_rejection_to_ws_error(observer, err));
            }
        };
        let reservation = active_limit
            .as_mut()
            .and_then(|limit| limit.reservation.take());
        let reservation_id = reservation
            .as_ref()
            .map(|reservation| reservation.id().to_owned())
            .unwrap_or_default();
        let input_tokens_estimate = active_limit
            .as_ref()
            .map(|limit| limit.request.input_tokens_estimate)
            .or(input_tokens_floor);
        if let Some(observer) = observer {
            if let Some(engine) = self.limit_engine.as_ref()
                && !reservation_id.is_empty()
            {
                observer.attach_limit_reservation(Arc::clone(engine), reservation_id.clone());
            }
            observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                event_id: observer.event_id().to_owned(),
                decision: cc_lb_lifecycle::LimitDecisionKind::Reserved {
                    reservation_id,
                    amount: active_limit.as_ref().map_or(0, |limit| {
                        limit.request.max_tokens.unwrap_or(0).max(0) as u64
                    }),
                    limit_reserve_ms: Some(duration_to_ms(reserve_started.elapsed())),
                },
            });
        }
        let limit_subject = active_limit.map(|limit| limit.subject);
        Ok((reservation, limit_subject, input_tokens_estimate))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resize_websocket_deferred_limit(
        &self,
        auth: &crate::Authenticated,
        headers: &HeaderMap,
        deferred: &DeferredWebSocketLimitContext,
        upstream_id: Uuid,
        effective_body: &Arc<Value>,
        reservation_id: Option<&str>,
        observer: Option<&LifecycleContext>,
    ) -> Result<ResizedWebSocketDeferredLimit, WebSocketError> {
        let view = self.dynamic_view.load();
        let record = view
            .upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id)
            .ok_or_else(|| {
                WebSocketError::new(
                    502,
                    error_codes::ROUTE_NOT_CONFIGURED,
                    "selected upstream is unavailable",
                )
            })?;
        let capability = if record.kind.provider() == Provider::Xai {
            ProviderCapability::XaiResponses
        } else {
            ProviderCapability::OpenaiResponses
        };
        let cache_context = prompt_cache_observation_context(
            &view,
            upstream_id,
            &deferred.ctx.canonical_model_id,
            &[],
            &HashSet::new(),
            None,
            cache::websocket_cache_observation(
                capability,
                effective_body.as_ref(),
                &deferred.ctx,
                headers,
                record.kind,
            ),
        );
        let (Some(limit_engine), Some(subject_provider), Some(reservation_id)) = (
            self.limit_engine.as_ref(),
            self.limit_subject_provider.as_ref(),
            reservation_id,
        ) else {
            return Ok(ResizedWebSocketDeferredLimit {
                cache_context,
                input_tokens_estimate: None,
            });
        };
        let subject = match deferred.limit_subject.as_ref() {
            Some(bound) => {
                subject_provider
                    .revalidate_limit_subject(bound, &deferred.principal, auth.success())
                    .await
            }
            None => {
                subject_provider
                    .limit_subject(&deferred.ctx, &deferred.principal, auth.success())
                    .await
            }
        }
        .ok_or_else(|| {
            WebSocketError::new(
                401,
                "authentication_error",
                "The limit subject for the queued response is no longer valid",
            )
        })?;
        let body_view = RequestBodyView {
            parsed: Ok(Arc::clone(effective_body)),
            json_parse_ms: 0.0,
            body_len: 0,
        };
        let limit_request = body_view.limit_request(
            &deferred.ctx.canonical_model_id,
            Some(capability),
            &deferred.cache_breakpoints,
            true,
        );
        let pricing_context = cc_lb_pricing::PricingContext::from_upstream_kind(record.kind, None);
        let (max_input_estimate, _sent_service_tier, _fanout_multiplier, cost_estimate) = self
            .compute_limit_reservation_inputs(
                &deferred.ctx,
                record,
                &limit_request,
                pricing_context,
                false,
                true,
            );
        match limit_engine.resize_reservation_estimates_by_id(
            &view.principal_view,
            &subject.record,
            &subject.principal_id,
            reservation_id,
            &limit_request.model,
            limit_request.max_tokens,
            max_input_estimate,
            cost_estimate,
        ) {
            Ok(true) => Ok(ResizedWebSocketDeferredLimit {
                cache_context,
                input_tokens_estimate: Some(limit_request.input_tokens_estimate),
            }),
            Ok(false) => Err(WebSocketError::new(
                503,
                "reservation_expired",
                "The queued response reservation is no longer active",
            )),
            Err(reason) => Err(Self::limit_rejection_to_ws_error(
                observer,
                Self::build_limit_rejection_err(
                    &view.principal_view,
                    limit_engine.as_ref(),
                    &deferred.ctx,
                    &subject,
                    record,
                    &limit_request,
                    reason,
                ),
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn websocket_routing(
        &self,
        view: &DynamicView,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        body: &Value,
        owner: WebSocketTurnOwner,
        request_id: String,
        codex_backend: bool,
        capability: ProviderCapability,
        reject_exhausted_subscription: bool,
        session_unpinned: bool,
        other_turns_active: bool,
        session_rate_limited_upstreams: &HashSet<Uuid>,
    ) -> Result<
        (
            RequestContext,
            FilterPipelineResult,
            WsUnknownReasoningPlan,
            Vec<UpstreamCandidate>,
            bool,
            Option<WsOwnerFailoverFallback>,
            Option<(Arc<Value>, Bytes)>,
        ),
        WebSocketError,
    > {
        use cc_lb_control::api_keys::principal_view::PrincipalStatus;
        enum WsUnknownReasoningRecovery {
            None,
            Unestablished {
                mode: OpenaiReasoningFailover,
            },
            StrippedOwnerFailover {
                body: Arc<Value>,
                frame: Bytes,
                requires_api_key: bool,
            },
            PortableOwner {
                retry_digests: Option<HashSet<[u8; 32]>>,
                pending_keys: Vec<UpstreamAffinityKey>,
                replacement: bool,
            },
            Pending {
                pending_digests: HashSet<[u8; 32]>,
                pending_keys: Vec<UpstreamAffinityKey>,
            },
        }
        if view.principal_view.principal_status(auth.principal_id()) != PrincipalStatus::Active {
            return Err(WebSocketError::new(
                403,
                "principal_unavailable",
                "authenticated principal is unavailable",
            ));
        }
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
            .ok_or_else(|| {
                WebSocketError::new(
                    400,
                    "invalid_request_error",
                    "response.create requires a model",
                )
            })?;
        if !view
            .principal_view
            .is_model_allowed(auth.principal_id(), model)
        {
            return Err(WebSocketError::new(
                403,
                error_codes::MODEL_NOT_ALLOWED,
                "model is not allowed for this principal",
            )
            .with_origin(WebSocketErrorOrigin::LocalPolicyOrValidation));
        }
        let is_openai = capability == ProviderCapability::OpenaiResponses;
        let has_connection_owner = matches!(
            owner,
            WebSocketTurnOwner::Response(_)
                | WebSocketTurnOwner::PrewarmResponse(_)
                | WebSocketTurnOwner::SelectedForSend(_)
        );
        let keys = extract_request_affinity_keys_with_scope(
            capability,
            body,
            auth.principal_id(),
            if is_openai && has_connection_owner {
                OpenaiResponseReferenceScope::ConnectionLocal
            } else {
                OpenaiResponseReferenceScope::Durable
            },
        )
        .map_err(|_| {
            WebSocketError::new(
                400,
                "invalid_request_error",
                UPSTREAM_AFFINITY_KEY_LIMIT_MESSAGE,
            )
        })?;
        let has_previous = body
            .get("previous_response_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty());
        let mut recovery = WsUnknownReasoningRecovery::None;
        let mut multi_owner_reasoning = None;
        // Revalidation must check the actual dispatched upstream against the
        // current owner records without treating this stateless body as a
        // connection-local previous_response_id.
        let portable_send_target = if is_openai
            && !has_previous
            && self.config.unavailable_openai_reasoning_owner
                == cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
            && let WebSocketTurnOwner::SelectedForSend(selected) = owner
            && recorded_openai_oauth(view, selected)
        {
            Some(selected)
        } else {
            None
        };
        let mut reconciled_body: Option<(Arc<Value>, Bytes)> = None;
        let required_key = required_previous_response_key(capability, Some(body), &keys);
        let mut affinity = match self
            .resolve_request_affinities_detailed(&keys, required_key, view)
            .await
        {
            Ok(RequestAffinityOutcome::None) => None,
            Ok(RequestAffinityOutcome::Single(resolved))
                if portable_send_target.is_some_and(|id| id != resolved.target_upstream_id)
                    && (self.config.unknown_openai_reasoning
                        != cc_lb_domain::UnknownOpenaiReasoningPolicy::FailClosed
                        || resolved.pending_keys.is_empty())
                    && without_strip_for_key_stopped_owners(
                        view,
                        [resolved.target_upstream_id],
                        openai_reasoning_owner_failover_mode(
                            capability,
                            body,
                            recorded_openai_oauth(view, resolved.target_upstream_id),
                        ),
                    )
                    .is_some_and(OpenaiReasoningFailover::preserves_on_oauth) =>
            {
                None
            }
            Ok(RequestAffinityOutcome::Single(resolved)) => {
                if is_openai
                    && self.config.unknown_openai_reasoning
                        == cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
                    && !has_previous
                {
                    let pending_digests = collect_openai_pending_reasoning_digests(
                        ProviderCapability::OpenaiResponses,
                        body,
                        &resolved.pending_keys,
                    );
                    if !pending_digests.is_empty() {
                        recovery = WsUnknownReasoningRecovery::Pending {
                            pending_digests,
                            pending_keys: resolved.pending_keys.clone(),
                        };
                    }
                }
                Some(resolved)
            }
            Ok(RequestAffinityOutcome::MultipleOwners(multi)) => {
                let mode = if is_openai && !has_previous {
                    self.multi_owner_openai_reasoning_failover(
                        view,
                        capability,
                        body,
                        &multi.matched,
                    )
                } else {
                    None
                };
                if mode.is_some_and(OpenaiReasoningFailover::preserves_on_oauth)
                    && portable_send_target.is_some_and(|id| {
                        self.config.unknown_openai_reasoning
                            != cc_lb_domain::UnknownOpenaiReasoningPolicy::FailClosed
                            || multi.pending_keys.is_empty()
                            || multi.matched.iter().any(|(owner, _, _, _)| *owner == id)
                    })
                {
                    None
                } else if let Some(mode) = mode.filter(|_| !has_connection_owner).or_else(|| {
                    (is_openai
                        && codex_backend
                        && matches!(owner, WebSocketTurnOwner::PrewarmResponse(_))
                        && self.is_multi_owner_openai_prewarm_reasoning_reconcilable(
                            capability,
                            body,
                            &multi.matched,
                        ))
                    .then(|| {
                        without_strip_for_key_stopped_owners(
                            view,
                            multi.matched.iter().map(|(id, _, _, _)| *id),
                            Some(OpenaiReasoningFailover::Strip),
                        )
                    })
                    .flatten()
                }) {
                    multi_owner_reasoning = Some((multi, mode));
                    None
                } else {
                    return Err(WebSocketError::new(
                        400,
                        error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                        MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE,
                    ));
                }
            }
            Err(failure) => {
                if !is_openai {
                    return Err(WebSocketError::new(
                        failure.status.as_u16(),
                        error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                        failure.message,
                    ));
                }
                let allowed_upstreams = view.principal_view.allowed_upstreams(auth.principal_id());
                let mut has_openai_oauth = false;
                let mut has_openai_api_key = false;
                for record in view.upstreams_snapshot().iter().filter(|record| {
                    record.enabled
                        && allowed_upstreams.is_none_or(|allowed| {
                            allowed.is_empty() || allowed.contains(&record.id)
                        })
                }) {
                    match record.kind {
                        StorageUpstreamKind::OpenaiOauth => has_openai_oauth = true,
                        StorageUpstreamKind::OpenaiApiKey => has_openai_api_key = true,
                        _ => {}
                    }
                }
                let oauth_only = has_openai_oauth && (codex_backend || !has_openai_api_key);
                let not_established = failure.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE;
                if !has_connection_owner && has_previous && oauth_only && not_established {
                    return Err(WebSocketError::new(
                        400,
                        "previous_response_not_found",
                        "The previous response is not available on this connection",
                    ));
                }
                if not_established
                    && let Some(mode) = self.unestablished_openai_reasoning_mode(capability, body)
                {
                    recovery = WsUnknownReasoningRecovery::Unestablished { mode };
                    None
                } else {
                    return Err(WebSocketError::new(
                        failure.status.as_u16(),
                        error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                        failure.message,
                    ));
                }
            }
        };
        let mut target = match (
            owner,
            affinity
                .as_ref()
                .map(|affinity| affinity.target_upstream_id),
        ) {
            (
                WebSocketTurnOwner::Response(owner_id)
                | WebSocketTurnOwner::SelectedForSend(owner_id),
                Some(affinity_id),
            ) if owner_id != affinity_id => {
                return Err(WebSocketError::new(
                    400,
                    error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    "provider state belongs to a different upstream",
                ));
            }
            (WebSocketTurnOwner::PrewarmResponse(owner_id), Some(affinity_id))
                if owner_id != affinity_id =>
            {
                return Err(WebSocketError::new(
                    400,
                    "previous_response_not_found",
                    "The previous response is not available on this connection",
                ));
            }
            (
                WebSocketTurnOwner::Response(owner_id)
                | WebSocketTurnOwner::PrewarmResponse(owner_id)
                | WebSocketTurnOwner::SelectedForSend(owner_id),
                _,
            ) => Some(owner_id),
            (WebSocketTurnOwner::SessionHint(_), Some(affinity_id)) => Some(affinity_id),
            (WebSocketTurnOwner::SessionHint(hint_id), None) => Some(hint_id),
            (WebSocketTurnOwner::None, affinity_id) => affinity_id,
        };
        let mut xai_single_owner = false;
        let xai_facts = crate::xai::request::inspect_xai_request_with_raw_bytes(
            capability,
            Some(body),
            Some(ingress.frame),
        );
        if capability == ProviderCapability::XaiResponses
            && affinity.is_none()
            && xai_facts.has_external_resource_ref()
        {
            let potential_owners = Self::xai_potential_external_resource_owners(
                view,
                auth.principal_id(),
                RequestKind::XaiResponses,
            );
            if potential_owners.is_empty() {
                return Err(WebSocketError::new(
                    503,
                    error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                    XAI_NO_HOST_ELIGIBLE_OWNER_MESSAGE,
                ));
            }
            if potential_owners.len() > 1 {
                return Err(WebSocketError::new(
                    409,
                    error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    XAI_SINGLE_OWNER_AMBIGUOUS_MESSAGE,
                ));
            }
            let sole_owner = potential_owners[0];
            // Soft session hints yield to mandatory single-owner external resource pins;
            // only an already-bound live connection owner rejects a conflicting resource.
            if let (
                WebSocketTurnOwner::Response(existing_owner)
                | WebSocketTurnOwner::PrewarmResponse(existing_owner)
                | WebSocketTurnOwner::SelectedForSend(existing_owner),
                Some(existing_target),
            ) = (owner, target)
                && (existing_owner != sole_owner || existing_target != sole_owner)
            {
                return Err(WebSocketError::new(
                    409,
                    error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    "connected upstream differs from the xAI external resource owner",
                ));
            }
            target = Some(sole_owner);
            xai_single_owner = true;
        }
        let cached = view
            .principal_view
            .get(auth.principal_id())
            .ok_or_else(|| {
                WebSocketError::new(
                    403,
                    error_codes::PRINCIPAL_MISSING,
                    "authenticated principal is unavailable",
                )
            })?;
        let pipeline = cached.resolved_pipeline(None);
        if let Some(error) = pipeline.instantiation_error.as_deref() {
            return Err(WebSocketError::new(
                502,
                error_codes::ROUTER_PIPELINE_UNAVAILABLE,
                error,
            ));
        }
        let (canonical_model, mut ctx, observed_session_id) = Self::build_websocket_request_context(
            ingress,
            body,
            model,
            request_id,
            codex_backend,
            capability,
            view.principal_view.strip_proxy_headers(),
        );
        ctx.openai_oauth_compat = Some(effective_policy(
            &self.config.openai_oauth_compat,
            cached.openai_oauth_compat(),
        ));
        let principal = Principal {
            id: auth.principal_id().to_owned(),
            kind: PrincipalKind::InternalKey,
        };
        let native_cache =
            provider_cache::analyze(capability, body, &canonical_model, ingress.headers);
        let request_kind = RequestKind::from(capability);
        let native_cache_scores = fetch_provider_native_cache_scores(
            view,
            &principal.id,
            request_kind,
            &canonical_model,
            native_cache.as_ref(),
            &*self.clock,
        )
        .await;
        let mut candidates = build_candidates_with_native_cache_for_bundles(
            view,
            auth.principal_id(),
            request_kind,
            &[],
            &HashMap::new(),
            None,
            &native_cache_scores,
            &*self.clock,
        )
        .0;
        if codex_backend {
            candidates
                .retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth);
        }
        if !is_openai {
            if xai_facts.has_external_resource_ref() {
                candidates.retain(crate::xai::request::xai_candidate_host_eligible);
            } else {
                candidates.retain(|candidate| {
                    let base_url = candidate
                        .base_url
                        .as_deref()
                        .and_then(|url| Url::parse(url).ok());
                    Self::xai_responses_websocket_eligible(
                        candidate.kind,
                        base_url.as_ref().and_then(Url::host_str),
                    )
                });
            }
        }
        let filters = pipeline.filters_for(capability.provider());
        let has_sub_pref = filters
            .iter()
            .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID);
        let now_unix_millis =
            u64::try_from(cc_lb_clock::unix_millis(self.clock.now())).unwrap_or(u64::MAX);
        let now_unix_secs = now_unix_millis / 1_000;
        let eligibility = model_support::Eligibility::filter(
            view,
            &ctx,
            Some(body),
            &mut candidates,
            now_unix_secs,
        );
        let is_prewarm = is_openai && is_openai_prewarm_request(body);
        let is_candidate_blocked = |candidate: &UpstreamCandidate| {
            session_rate_limited_upstreams.contains(&candidate.upstream_id)
                || if is_prewarm {
                    self.is_upstream_not_healthy_or_rate_limited(
                        candidate.upstream_id,
                        now_unix_secs,
                        now_unix_millis,
                    )
                } else {
                    self.is_upstream_degraded_or_rate_limited(
                        candidate.upstream_id,
                        now_unix_secs,
                        now_unix_millis,
                    )
                }
                || (has_sub_pref
                    && subscription_hard_blocked(
                        canonical_model.as_str(),
                        candidate,
                        now_unix_millis,
                    ))
        };
        let compat_requires_api_key = is_openai
            && !codex_backend
            && !compat_request::api_key_only_features(Some(body), capability).is_empty();
        let oauth_only_unestablished_pool = matches!(
            &recovery,
            WsUnknownReasoningRecovery::Unestablished { mode }
                if mode.preserves_on_oauth()
        ) && !compat_requires_api_key
            && !candidates.is_empty()
            && candidates
                .iter()
                .all(|candidate| candidate.kind == CandidateUpstreamKind::OpenaiOauth);
        if !oauth_only_unestablished_pool
            && matches!(
                &recovery,
                WsUnknownReasoningRecovery::Unestablished {
                    mode: OpenaiReasoningFailover::OauthOnly,
                }
            )
        {
            return Err(WebSocketError::new(
                409,
                error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE,
            ));
        }
        let explicit_store_true = !codex_backend && request_has_explicit_store_true(Some(body));
        let websocket_filter_error = |failure: &self::routing::FilterPipelineFailure| {
            WebSocketError::new(
                if failure.is_pool_saturated() {
                    503
                } else {
                    502
                },
                if failure.is_pool_saturated() {
                    "overloaded_error"
                } else {
                    "api_error"
                },
                failure.message().to_owned(),
            )
        };
        let mut precomputed_ws_result: Option<FilterPipelineResult> = None;
        let mut upfront_owner_failover_applied = false;
        let mut pre_filter_candidates: Option<Vec<UpstreamCandidate>> = None;
        let mut reconcile_requires_api_key_pin = false;
        if let Some((multi, mode)) = multi_owner_reasoning.take() {
            let multi_owner_has_api_key = explicit_store_true
                && multi.matched.iter().any(|(uid, _, _, _)| {
                    view.upstreams_snapshot()
                        .iter()
                        .find(|record| record.id == *uid)
                        .is_none_or(|record| record.kind == StorageUpstreamKind::OpenaiApiKey)
                });
            let reconcile_requires_api_key = compat_requires_api_key || multi_owner_has_api_key;
            reconcile_requires_api_key_pin = reconcile_requires_api_key;
            let api_key_pool: Vec<UpstreamCandidate>;
            let owner_check_pool: &[UpstreamCandidate] = if reconcile_requires_api_key {
                api_key_pool = candidates
                    .iter()
                    .filter(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey)
                    .cloned()
                    .collect();
                &api_key_pool
            } else {
                &candidates
            };
            let plan = plan_reconciled_openai_reasoning_owners(
                multi,
                body,
                owner_check_pool,
                is_candidate_blocked,
            );
            let mut probe_errors = Vec::new();
            let mut last_probe_failure: Option<self::routing::FilterPipelineFailure> = None;

            for &(owner_id, owner_epoch) in &plan.healthy_owners {
                let Some(owner_candidate) = owner_check_pool
                    .iter()
                    .find(|candidate| candidate.upstream_id == owner_id)
                else {
                    continue;
                };
                let stale = stale_digests_for_owner(&plan.matched, owner_id);
                let preserve = mode.preserves_on_oauth();
                let rewrite = if preserve {
                    None
                } else {
                    let Some(rewrite) = stripped_reasoning_context(&ctx, body, Some(&stale)) else {
                        continue;
                    };
                    Some(rewrite)
                };
                let mut probe_result = execute_filter_pipeline(
                    filters,
                    now_unix_millis,
                    rewrite.as_ref().map_or(&ctx, |(ctx, _)| ctx),
                    &principal,
                    vec![owner_candidate.clone()],
                );
                if let Some(failure) = probe_result.failure.take() {
                    probe_errors.append(&mut probe_result.internal_errors);
                    last_probe_failure.get_or_insert(failure);
                    continue;
                }
                probe_result
                    .candidates
                    .retain(|candidate| candidate.upstream_id == owner_id);
                if probe_result.candidates.is_empty() {
                    probe_errors.append(&mut probe_result.internal_errors);
                    continue;
                }
                if let WebSocketTurnOwner::PrewarmResponse(prewarm_owner) = owner
                    && owner_id != prewarm_owner
                {
                    return Err(WebSocketError::new(
                        400,
                        "previous_response_not_found",
                        "The previous response is not available on this connection",
                    ));
                }
                let resolved = RequestAffinityResolution {
                    target_upstream_id: owner_id,
                    owner_epoch,
                    pending_keys: plan.pending_keys.clone(),
                };
                let hybrid = self.config.unknown_openai_reasoning
                    == cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
                    && !has_previous;
                let pending_digests = if hybrid {
                    collect_openai_pending_reasoning_digests(
                        capability,
                        body,
                        &resolved.pending_keys,
                    )
                } else {
                    HashSet::new()
                };
                if let Some((probe_ctx, stripped)) = rewrite {
                    reconciled_body = Some((Arc::new(stripped), probe_ctx.body_bytes.clone()));
                    ctx = probe_ctx;
                    if !pending_digests.is_empty() {
                        recovery = WsUnknownReasoningRecovery::Pending {
                            pending_digests,
                            pending_keys: resolved.pending_keys.clone(),
                        };
                    }
                } else {
                    let mut retry_digests = stale;
                    retry_digests.extend(pending_digests);
                    recovery = WsUnknownReasoningRecovery::PortableOwner {
                        retry_digests: Some(retry_digests),
                        pending_keys: if hybrid {
                            resolved.pending_keys.clone()
                        } else {
                            Vec::new()
                        },
                        replacement: false,
                    };
                }
                tracing::warn!(
                    chosen_upstream_id = %resolved.target_upstream_id,
                    preserved = preserve,
                    model = %ctx.canonical_model_id,
                    "reconciled multi-owner WebSocket OpenAI encrypted reasoning turn"
                );
                target = Some(owner_id);
                affinity = Some(resolved);
                if !probe_errors.is_empty() {
                    let mut combined = std::mem::take(&mut probe_errors);
                    combined.append(&mut probe_result.internal_errors);
                    probe_result.internal_errors = combined;
                }
                precomputed_ws_result = Some(probe_result);
                break;
            }

            let allow_all_stripped_fallback = self.config.unknown_openai_reasoning
                != cc_lb_domain::UnknownOpenaiReasoningPolicy::FailClosed
                || plan.pending_keys.is_empty();
            if precomputed_ws_result.is_none() && allow_all_stripped_fallback {
                let healthy_matched_ids: HashSet<Uuid> =
                    plan.healthy_owners.iter().map(|(id, _)| *id).collect();
                let replacement_pool: Vec<UpstreamCandidate> = owner_check_pool
                    .iter()
                    .filter(|candidate| {
                        !is_candidate_blocked(candidate)
                            && !healthy_matched_ids.contains(&candidate.upstream_id)
                            && !matches!(
                                owner,
                                WebSocketTurnOwner::PrewarmResponse(prewarm_owner)
                                    if candidate.upstream_id == prewarm_owner
                            )
                    })
                    .cloned()
                    .collect();
                if let Some(OpenaiReasoningReplacement {
                    result: mut fallback_result,
                    rewritten,
                    pre_filter_pool,
                }) = probe_openai_reasoning_replacement(
                    filters,
                    now_unix_millis,
                    &ctx,
                    &principal,
                    body,
                    replacement_pool,
                    mode,
                    has_sub_pref,
                ) {
                    if let Some(failure) = fallback_result.failure.take() {
                        probe_errors.append(&mut fallback_result.internal_errors);
                        last_probe_failure.get_or_insert(failure);
                    } else if !fallback_result.candidates.is_empty() {
                        if matches!(owner, WebSocketTurnOwner::PrewarmResponse(_)) {
                            return Err(WebSocketError::new(
                                400,
                                "previous_response_not_found",
                                "The previous response is not available on this connection",
                            ));
                        }
                        if let Some(pool) = pre_filter_pool {
                            pre_filter_candidates = Some(pool);
                        }
                        if !probe_errors.is_empty() {
                            let mut combined = std::mem::take(&mut probe_errors);
                            combined.append(&mut fallback_result.internal_errors);
                            fallback_result.internal_errors = combined;
                        }
                        precomputed_ws_result = Some(fallback_result);
                        affinity = None;
                        target = None;
                        reconciled_body = None;
                        upfront_owner_failover_applied = true;
                        recovery = if let Some((fallback_ctx, stripped)) = rewritten {
                            let frame = fallback_ctx.body_bytes.clone();
                            ctx = fallback_ctx;
                            WsUnknownReasoningRecovery::StrippedOwnerFailover {
                                body: Arc::new(stripped),
                                frame,
                                requires_api_key: reconcile_requires_api_key,
                            }
                        } else {
                            WsUnknownReasoningRecovery::PortableOwner {
                                retry_digests: None,
                                pending_keys: plan.pending_keys.clone(),
                                replacement: true,
                            }
                        };
                        tracing::warn!(
                            owner_upstream_id = %plan.latest_owner.0,
                            owner_quota_or_rate_limited = true,
                            model = %ctx.canonical_model_id,
                            "failing over WebSocket OpenAI encrypted reasoning turn from unavailable owners"
                        );
                    } else {
                        probe_errors.append(&mut fallback_result.internal_errors);
                    }
                }
            }

            if precomputed_ws_result.is_none() {
                if let WebSocketTurnOwner::PrewarmResponse(prewarm_owner) = owner {
                    if let Some(prewarm_candidate) = owner_check_pool
                        .iter()
                        .find(|candidate| candidate.upstream_id == prewarm_owner)
                    {
                        let stale = stale_digests_for_owner(&plan.matched, prewarm_owner);
                        if let Some(stripped) =
                            strip_openai_reasoning_encrypted_items(body, Some(&stale))
                            && let Ok(bytes) = serde_json::to_vec(&stripped)
                        {
                            let stripped_frame = Bytes::from(bytes);
                            let mut probe_ctx = ctx.clone();
                            probe_ctx.body_bytes = stripped_frame.clone();
                            let mut probe_result = execute_filter_pipeline(
                                filters,
                                now_unix_millis,
                                &probe_ctx,
                                &principal,
                                vec![prewarm_candidate.clone()],
                            );
                            if let Some(failure) = probe_result.failure.take() {
                                probe_errors.append(&mut probe_result.internal_errors);
                                last_probe_failure.get_or_insert(failure);
                            } else {
                                probe_result
                                    .candidates
                                    .retain(|candidate| candidate.upstream_id == prewarm_owner);
                                if probe_result.candidates.is_empty() {
                                    probe_errors.append(&mut probe_result.internal_errors);
                                } else {
                                    let stripped_count = stale.len();
                                    let matched_epoch = plan
                                        .blocked_owners
                                        .iter()
                                        .chain(plan.healthy_owners.iter())
                                        .find(|(id, _)| *id == prewarm_owner)
                                        .map(|(_, epoch)| *epoch);
                                    let resolved = matched_epoch.map(|owner_epoch| {
                                        RequestAffinityResolution {
                                            target_upstream_id: prewarm_owner,
                                            owner_epoch,
                                            pending_keys: plan.pending_keys.clone(),
                                        }
                                    });
                                    ctx = probe_ctx;
                                    if self.config.unknown_openai_reasoning
                                        == cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
                                        && !has_previous
                                        && !plan.pending_keys.is_empty()
                                    {
                                        let pending_digests =
                                            collect_openai_pending_reasoning_digests(
                                                ProviderCapability::OpenaiResponses,
                                                &stripped,
                                                &plan.pending_keys,
                                            );
                                        if !pending_digests.is_empty() {
                                            recovery = WsUnknownReasoningRecovery::Pending {
                                                pending_digests,
                                                pending_keys: plan.pending_keys.clone(),
                                            };
                                        }
                                    }
                                    tracing::warn!(
                                        chosen_upstream_id = %prewarm_owner,
                                        stripped_item_count = stripped_count,
                                        model = %ctx.canonical_model_id,
                                        "reconciled multi-owner WebSocket prewarm turn onto prewarm owner"
                                    );
                                    target = Some(prewarm_owner);
                                    affinity = resolved;
                                    reconciled_body = Some((Arc::new(stripped), stripped_frame));
                                    if !probe_errors.is_empty() {
                                        let mut combined = std::mem::take(&mut probe_errors);
                                        combined.append(&mut probe_result.internal_errors);
                                        probe_result.internal_errors = combined;
                                    }
                                    precomputed_ws_result = Some(probe_result);
                                }
                            }
                        }
                    }
                } else {
                    for &(owner_id, owner_epoch) in &plan.blocked_owners {
                        let Some(owner_candidate) = owner_check_pool
                            .iter()
                            .find(|candidate| candidate.upstream_id == owner_id)
                        else {
                            continue;
                        };
                        let stale = stale_digests_for_owner(&plan.matched, owner_id);
                        let preserve = mode.preserves_on_oauth();
                        let rewrite = if preserve {
                            None
                        } else {
                            let Some(rewrite) =
                                stripped_reasoning_context(&ctx, body, Some(&stale))
                            else {
                                continue;
                            };
                            Some(rewrite)
                        };
                        let mut probe_result = execute_filter_pipeline(
                            filters,
                            now_unix_millis,
                            rewrite.as_ref().map_or(&ctx, |(ctx, _)| ctx),
                            &principal,
                            vec![owner_candidate.clone()],
                        );
                        if let Some(failure) = probe_result.failure.take() {
                            probe_errors.append(&mut probe_result.internal_errors);
                            last_probe_failure.get_or_insert(failure);
                            continue;
                        }
                        probe_result
                            .candidates
                            .retain(|candidate| candidate.upstream_id == owner_id);
                        if probe_result.candidates.is_empty() {
                            probe_errors.append(&mut probe_result.internal_errors);
                            continue;
                        }
                        let resolved = RequestAffinityResolution {
                            target_upstream_id: owner_id,
                            owner_epoch,
                            pending_keys: plan.pending_keys.clone(),
                        };
                        let hybrid = self.config.unknown_openai_reasoning
                            == cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
                            && !has_previous;
                        let pending_digests = if hybrid {
                            collect_openai_pending_reasoning_digests(
                                capability,
                                body,
                                &resolved.pending_keys,
                            )
                        } else {
                            HashSet::new()
                        };
                        if let Some((probe_ctx, stripped)) = rewrite {
                            reconciled_body =
                                Some((Arc::new(stripped), probe_ctx.body_bytes.clone()));
                            ctx = probe_ctx;
                            if !pending_digests.is_empty() {
                                recovery = WsUnknownReasoningRecovery::Pending {
                                    pending_digests,
                                    pending_keys: resolved.pending_keys.clone(),
                                };
                            }
                        } else {
                            let mut retry_digests = stale;
                            retry_digests.extend(pending_digests);
                            recovery = WsUnknownReasoningRecovery::PortableOwner {
                                retry_digests: Some(retry_digests),
                                pending_keys: if hybrid {
                                    resolved.pending_keys.clone()
                                } else {
                                    Vec::new()
                                },
                                replacement: false,
                            };
                        }
                        tracing::warn!(
                            chosen_upstream_id = %resolved.target_upstream_id,
                            preserved = preserve,
                            model = %ctx.canonical_model_id,
                            "reconciled multi-owner WebSocket OpenAI encrypted reasoning turn"
                        );
                        target = Some(owner_id);
                        affinity = Some(resolved);
                        if !probe_errors.is_empty() {
                            let mut combined = std::mem::take(&mut probe_errors);
                            combined.append(&mut probe_result.internal_errors);
                            probe_result.internal_errors = combined;
                        }
                        precomputed_ws_result = Some(probe_result);
                        break;
                    }
                }
            }

            if precomputed_ws_result.is_none() {
                if let Some(failure) = last_probe_failure {
                    return Err(websocket_filter_error(&failure));
                }
                if let WebSocketTurnOwner::PrewarmResponse(prewarm_owner) = owner {
                    target = Some(prewarm_owner);
                    let matched_epoch = plan
                        .blocked_owners
                        .iter()
                        .chain(plan.healthy_owners.iter())
                        .find(|(id, _)| *id == prewarm_owner)
                        .map(|(_, epoch)| *epoch);
                    affinity = matched_epoch.map(|owner_epoch| RequestAffinityResolution {
                        target_upstream_id: prewarm_owner,
                        owner_epoch,
                        pending_keys: plan.pending_keys.clone(),
                    });
                } else {
                    target = Some(plan.latest_owner.0);
                    affinity = Some(RequestAffinityResolution {
                        target_upstream_id: plan.latest_owner.0,
                        owner_epoch: plan.latest_owner.1,
                        pending_keys: plan.pending_keys,
                    });
                }
                precomputed_ws_result = Some(FilterPipelineResult {
                    candidates: Vec::new(),
                    internal_errors: probe_errors,
                    failure: None,
                    stages: Vec::new(),
                });
            }
        }
        let active_body_arc = reconciled_body
            .as_ref()
            .map(|(stripped, _)| Arc::clone(stripped));
        let active_body: &Value = active_body_arc.as_deref().unwrap_or(body);
        // A shape plugin may still rewrite what a subscription refuses.
        if precomputed_ws_result.is_none()
            && affinity.is_none()
            && !has_connection_owner
            && let Some(pool) = exhausted_pool(
                filters,
                &ctx.method,
                &ctx.canonical_model_id,
                &candidates,
                now_unix_millis,
            )
            && (!is_openai
                || codex_backend
                || candidates
                    .iter()
                    .any(|candidate| cached.resolved_dialect(candidate.upstream_id).is_some())
                || self
                    .normalize_oauth_websocket_frame(cached, ingress.frame, Cow::Borrowed(body))
                    .is_ok())
        {
            return Err(WebSocketError::subscription_pool_exhausted(
                capability.provider(),
                pool,
                now_unix_secs,
            ));
        }
        // Unchained session hints exist to keep an OAuth WS connection warm,
        // not as hard state affinity; yield onto a healthy replacement when
        // the hinted upstream is unavailable, rate-limited, or quota-exhausted.
        if precomputed_ws_result.is_none()
            && affinity.is_none()
            && let WebSocketTurnOwner::SessionHint(hint_id) = owner
        {
            let hint_blocked = candidates
                .iter()
                .find(|candidate| candidate.upstream_id == hint_id)
                .is_none_or(is_candidate_blocked);
            let has_healthy_replacement = candidates.iter().any(|candidate| {
                candidate.upstream_id != hint_id
                    && (!compat_requires_api_key
                        || candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey)
                    && !is_candidate_blocked(candidate)
            });
            if hint_blocked && has_healthy_replacement {
                target = None;
                candidates.retain(|candidate| {
                    candidate.upstream_id != hint_id
                        && !session_rate_limited_upstreams.contains(&candidate.upstream_id)
                });
            }
        }
        if precomputed_ws_result.is_none()
            && affinity.is_none()
            && target.is_none()
            && (!session_rate_limited_upstreams.is_empty()
                || !self.availability.is_fast_all_healthy())
        {
            let has_non_rate_limited = candidates.iter().any(|candidate| {
                (!compat_requires_api_key
                    || candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey)
                    && !is_candidate_blocked(candidate)
            });
            if has_non_rate_limited {
                candidates.retain(|candidate| {
                    !session_rate_limited_upstreams.contains(&candidate.upstream_id)
                        && !if is_prewarm {
                            self.is_upstream_not_healthy_or_rate_limited(
                                candidate.upstream_id,
                                now_unix_secs,
                                now_unix_millis,
                            )
                        } else {
                            self.is_upstream_degraded_or_rate_limited(
                                candidate.upstream_id,
                                now_unix_secs,
                                now_unix_millis,
                            )
                        }
                });
            } else if !self.availability.is_fast_all_healthy() {
                candidates = self
                    .availability
                    .partition_candidates_with_probe_policy(
                        candidates,
                        |c| c.upstream_id,
                        !is_prewarm,
                    )
                    .selected;
            }
        }
        let unestablished_fallback_pool =
            (matches!(recovery, WsUnknownReasoningRecovery::Unestablished { .. })
                && affinity.is_none()
                && !has_connection_owner
                && candidates.len() > 1
                && (oauth_only_unestablished_pool
                    || (target.is_none()
                        && self.config.unavailable_openai_reasoning_owner
                            == cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
                        && is_openai_reasoning_owner_failover_eligible(
                            ProviderCapability::OpenaiResponses,
                            active_body,
                        ))))
            .then(|| {
                let mut pool = candidates.clone();
                pool.retain(|candidate| {
                    !self.is_ws_rate_limited(candidate.upstream_id, now_unix_secs)
                });
                if compat_requires_api_key {
                    pool.retain(|candidate| {
                        candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey
                    });
                }
                pool
            });
        let owner_failover_pool = if is_openai
            && !has_connection_owner
            && let Some(ref resolved_affinity) = affinity
            && self.config.unavailable_openai_reasoning_owner
                == cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
            && (self.config.unknown_openai_reasoning
                != cc_lb_domain::UnknownOpenaiReasoningPolicy::FailClosed
                || resolved_affinity.pending_keys.is_empty())
            && let Some(mode) = without_strip_for_key_stopped_owners(
                view,
                [resolved_affinity.target_upstream_id],
                openai_reasoning_owner_failover_mode(
                    ProviderCapability::OpenaiResponses,
                    active_body,
                    recorded_openai_oauth(view, resolved_affinity.target_upstream_id),
                ),
            ) {
            let owner_is_api_key = explicit_store_true
                && view
                    .upstreams_snapshot()
                    .iter()
                    .find(|record| record.id == resolved_affinity.target_upstream_id)
                    .is_none_or(|record| record.kind == StorageUpstreamKind::OpenaiApiKey);
            let requires_api_key =
                compat_requires_api_key || reconcile_requires_api_key_pin || owner_is_api_key;
            let mut pool = candidates.clone();
            pool.retain(|candidate| {
                candidate.upstream_id != resolved_affinity.target_upstream_id
                    && !session_rate_limited_upstreams.contains(&candidate.upstream_id)
                    && !self.is_ws_rate_limited(candidate.upstream_id, now_unix_secs)
            });
            if requires_api_key {
                pool.retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey);
            } else if let WebSocketTurnOwner::SessionHint(hint_id) = owner
                && hint_id != resolved_affinity.target_upstream_id
                && pool.iter().any(|candidate| {
                    candidate.upstream_id == hint_id && !is_candidate_blocked(candidate)
                })
            {
                pool.retain(|candidate| candidate.upstream_id == hint_id);
            }
            Some((
                resolved_affinity.target_upstream_id,
                pool,
                requires_api_key,
                mode,
            ))
        } else {
            None
        };
        if precomputed_ws_result.is_none()
            && let Some(target) = target
        {
            candidates.retain(|candidate| candidate.upstream_id == target);
        }
        let is_xai_ws = capability == ProviderCapability::XaiResponses;
        let prewarm_hint_id = if precomputed_ws_result.is_none()
            && target.is_none()
            && ((is_openai && is_openai_prewarm_request(active_body)) || is_xai_ws)
        {
            let now_unix_secs = unix_secs(self.clock.now());
            let ttl_secs = self.config.upstream_affinity_ttl.as_secs();
            let provider = capability.provider();
            let hint_keys = collect_provider_session_hint_keys(
                provider,
                Some(active_body),
                &ctx.downstream_headers,
                observed_session_id.as_deref(),
            );
            hint_keys
                .iter()
                .find_map(|key| {
                    self.openai_session_hint.lookup_for_provider(
                        provider,
                        auth.principal_id(),
                        key,
                        now_unix_secs,
                        ttl_secs,
                    )
                })
                .filter(|hint_id| {
                    candidates.iter().any(|candidate| {
                        candidate.upstream_id == *hint_id && !is_candidate_blocked(candidate)
                    })
                })
        } else {
            None
        };
        if precomputed_ws_result.is_none()
            && target.is_none()
            && candidates.len() > 1
            && (has_sub_pref || prewarm_hint_id.is_some() || is_openai)
        {
            pre_filter_candidates = Some(candidates.clone());
        }
        let mut ws_soft_prefer_fallback = if precomputed_ws_result.is_none() && target.is_none() {
            eligibility.prefer(&mut candidates, |candidate| {
                !is_candidate_blocked(candidate)
            })
        } else {
            None
        };
        if precomputed_ws_result.is_none() && target.is_none() && is_openai {
            let before_len = candidates.len();
            let pre_narrow = candidates.clone();
            candidates = self::routing::apply_codex_model_tier_soft_prefer(
                view,
                candidates,
                ctx.canonical_model_id.as_str(),
                ctx.requested_service_tier.as_deref(),
                now_unix_secs,
                |candidate| !is_candidate_blocked(candidate),
            );
            if candidates.len() < before_len {
                ws_soft_prefer_fallback.get_or_insert(pre_narrow);
            }
        }
        let mut result = if let Some(precomputed) = precomputed_ws_result.take() {
            precomputed
        } else if let Some(hint_id) = prewarm_hint_id {
            let hinted: Vec<UpstreamCandidate> = candidates
                .iter()
                .filter(|candidate| candidate.upstream_id == hint_id)
                .cloned()
                .collect();
            let hinted_result =
                execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, hinted);
            if let Some(ref failure) = hinted_result.failure {
                return Err(websocket_filter_error(failure));
            }
            if !hinted_result.candidates.is_empty()
                && !is_candidate_blocked(&hinted_result.candidates[0])
            {
                hinted_result
            } else {
                execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, candidates)
            }
        } else {
            execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, candidates)
        };
        if result.failure.is_none()
            && result.candidates.is_empty()
            && let Some(full_pool) = ws_soft_prefer_fallback
        {
            result = execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, full_pool);
        }
        if let Some(ref failure) = result.failure {
            return Err(websocket_filter_error(failure));
        }
        if let Some(target) = target {
            result
                .candidates
                .retain(|candidate| candidate.upstream_id == target);
        }
        let owner_quota_or_rate_limited = affinity.as_ref().is_some_and(|resolved_affinity| {
            result.candidates.len() == 1
                && result.candidates[0].upstream_id == resolved_affinity.target_upstream_id
                && is_candidate_blocked(&result.candidates[0])
        });
        let mut deferred_owner_failover_pool = owner_failover_pool;
        if (result.candidates.is_empty() || owner_quota_or_rate_limited)
            && let Some((owner_id, mut fallback_pool, requires_api_key, mode)) =
                deferred_owner_failover_pool.take()
        {
            if has_sub_pref {
                fallback_pool.retain(|candidate| {
                    !subscription_hard_blocked(
                        ctx.canonical_model_id.as_str(),
                        candidate,
                        now_unix_millis,
                    )
                });
            }
            let retain_fallback_pool = has_sub_pref
                && (requires_api_key
                    || matches!(owner, WebSocketTurnOwner::None)
                    || matches!(owner, WebSocketTurnOwner::SessionHint(hint_id) if hint_id == owner_id));
            if let Some(OpenaiReasoningReplacement {
                result: mut fallback_result,
                rewritten,
                pre_filter_pool,
            }) = probe_openai_reasoning_replacement(
                filters,
                now_unix_millis,
                &ctx,
                &principal,
                active_body,
                fallback_pool,
                mode,
                retain_fallback_pool,
            ) {
                if let Some(ref failure) = fallback_result.failure {
                    if result.candidates.is_empty() {
                        return Err(websocket_filter_error(failure));
                    }
                } else if !fallback_result.candidates.is_empty() {
                    if let Some(pool) = pre_filter_pool {
                        pre_filter_candidates = Some(pool);
                    }
                    if !result.internal_errors.is_empty() {
                        let mut combined = std::mem::take(&mut result.internal_errors);
                        combined.append(&mut fallback_result.internal_errors);
                        fallback_result.internal_errors = combined;
                    }
                    result = fallback_result;
                    let prior_affinity = affinity.take();
                    target = None;
                    reconciled_body = None;
                    upfront_owner_failover_applied = true;
                    recovery = if let Some((fallback_ctx, stripped)) = rewritten {
                        let frame = fallback_ctx.body_bytes.clone();
                        ctx = fallback_ctx;
                        WsUnknownReasoningRecovery::StrippedOwnerFailover {
                            body: Arc::new(stripped),
                            frame,
                            requires_api_key,
                        }
                    } else {
                        WsUnknownReasoningRecovery::PortableOwner {
                            retry_digests: None,
                            pending_keys: prior_affinity.map_or_else(Vec::new, |a| a.pending_keys),
                            replacement: true,
                        }
                    };
                    tracing::warn!(
                        owner_upstream_id = %owner_id,
                        owner_quota_or_rate_limited,
                        model = %ctx.canonical_model_id,
                        "failing over WebSocket OpenAI encrypted reasoning turn from unavailable owner"
                    );
                }
            }
        }
        if result.candidates.is_empty() {
            return Err(WebSocketError::new(
                if target.is_some() { 409 } else { 503 },
                if target.is_some() {
                    error_codes::UPSTREAM_AFFINITY_UNAVAILABLE
                } else {
                    error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER
                },
                if target.is_some() {
                    UPSTREAM_AFFINITY_TARGET_INELIGIBLE_MESSAGE
                } else {
                    "no upstream candidates remain after routing filters"
                },
            ));
        }
        if reject_exhausted_subscription
            && has_sub_pref
            && result.candidates.iter().all(|candidate| {
                subscription_hard_blocked(
                    ctx.canonical_model_id.as_str(),
                    candidate,
                    now_unix_millis,
                )
            })
        {
            return Err(WebSocketError::new(
                503,
                error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                "fallback subscription quota is exhausted",
            ));
        }
        // Builtin `subscription-preference` returns a single winner per filter pass;
        // precompute ordered fallback candidates (matching HTTP failover) so initial
        // WebSocket handshake failures can still fail over across eligible upstreams.
        let mut fallback_candidates = Vec::new();
        if let Some(pool) = pre_filter_candidates
            && result.candidates.len() == 1
        {
            let selected_id = result.candidates[0].upstream_id;
            fallback_candidates = self
                .collect_ordered_ws_fallback_candidates(
                    view,
                    filters,
                    pipeline.terminal.clone(),
                    &ctx,
                    &principal,
                    &pool,
                    &eligibility,
                    &[selected_id],
                    has_sub_pref,
                    now_unix_millis,
                    codex_backend,
                    true,
                )
                .map_err(|failure| websocket_filter_error(&failure))?;
        }
        let mut owner_failover_fallback = None;
        if !upfront_owner_failover_applied && !result.candidates.is_empty() {
            let candidate_fallback_source = if let Some(fallback) = deferred_owner_failover_pool {
                Some(fallback)
            } else if let Some(mut pool) = unestablished_fallback_pool {
                let selected_id = result.candidates[0].upstream_id;
                let selected_is_api_key =
                    result.candidates[0].kind == cc_lb_domain::UpstreamKind::OpenaiApiKey;
                let requires_api_key =
                    compat_requires_api_key || (explicit_store_true && selected_is_api_key);
                pool.retain(|candidate| {
                    candidate.upstream_id != selected_id
                        && !session_rate_limited_upstreams.contains(&candidate.upstream_id)
                        && !self.is_ws_rate_limited(candidate.upstream_id, now_unix_secs)
                        && (!requires_api_key
                            || candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey)
                });
                Some((
                    selected_id,
                    pool,
                    requires_api_key,
                    if oauth_only_unestablished_pool {
                        OpenaiReasoningFailover::OauthOnly
                    } else {
                        OpenaiReasoningFailover::Strip
                    },
                ))
            } else {
                None
            };
            if let Some((owner_id, mut pool, requires_api_key, mode)) = candidate_fallback_source {
                if has_sub_pref {
                    pool.retain(|candidate| {
                        !subscription_hard_blocked(
                            ctx.canonical_model_id.as_str(),
                            candidate,
                            now_unix_millis,
                        )
                    });
                }
                if !pool.is_empty() {
                    let mapped = pool
                        .into_iter()
                        .map(|candidate| WebSocketCandidate {
                            upstream_id: candidate.upstream_id,
                            upstream_name: candidate.name,
                            socket_per_lane: candidate.kind
                                == cc_lb_domain::UpstreamKind::OpenaiOauth,
                            is_api_key: candidate.kind.credential_kind() == CredentialKind::ApiKey,
                        })
                        .collect();
                    owner_failover_fallback = Some(WsOwnerFailoverFallback {
                        owner_upstream_id: owner_id,
                        candidates: mapped,
                        requires_api_key,
                        mode,
                    });
                }
            }
        }
        let dispatchable_candidates = result.candidates.len() + fallback_candidates.len();
        let plan = match recovery {
            WsUnknownReasoningRecovery::None => WsUnknownReasoningPlan::None,
            WsUnknownReasoningRecovery::StrippedOwnerFailover {
                body,
                frame,
                requires_api_key,
            } => WsUnknownReasoningPlan::StrippedUpfront {
                body,
                frame,
                owner_failover: true,
                requires_api_key,
            },
            WsUnknownReasoningRecovery::PortableOwner {
                retry_digests,
                pending_keys,
                replacement,
            } => WsUnknownReasoningPlan::PortableOwner {
                retry_digests,
                pending_keys,
                replacement,
            },
            WsUnknownReasoningRecovery::Unestablished { .. } => {
                if oauth_only_unestablished_pool {
                    WsUnknownReasoningPlan::PortableOwner {
                        retry_digests: None,
                        pending_keys: keys,
                        replacement: false,
                    }
                } else if dispatchable_candidates <= 1 {
                    WsUnknownReasoningPlan::RetryStripAll { unknown_keys: keys }
                } else {
                    let has_oauth = result
                        .candidates
                        .iter()
                        .chain(fallback_candidates.iter())
                        .any(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth);
                    let has_api_key = result
                        .candidates
                        .iter()
                        .chain(fallback_candidates.iter())
                        .any(|candidate| {
                            candidate.kind.credential_kind() == CredentialKind::ApiKey
                        });
                    let can_pin_before_send =
                        session_unpinned && (other_turns_active || (has_oauth && has_api_key));
                    if can_pin_before_send {
                        WsUnknownReasoningPlan::DeferredUnestablished { unknown_keys: keys }
                    } else if let Some(stripped) =
                        strip_openai_reasoning_encrypted_items(active_body, None)
                        && let Ok(bytes) = serde_json::to_vec(&stripped)
                    {
                        let frame = Bytes::from(bytes);
                        ctx.body_bytes = frame.clone();
                        WsUnknownReasoningPlan::StrippedUpfront {
                            body: Arc::new(stripped),
                            frame,
                            owner_failover: false,
                            requires_api_key: false,
                        }
                    } else {
                        WsUnknownReasoningPlan::None
                    }
                }
            }
            WsUnknownReasoningRecovery::Pending {
                pending_digests,
                pending_keys,
            } => WsUnknownReasoningPlan::RetryStripPending {
                pending_digests,
                pending_keys,
            },
        };
        let has_explicit_affinity = affinity.is_some() || has_connection_owner || xai_single_owner;
        Ok((
            ctx,
            result,
            plan,
            fallback_candidates,
            has_explicit_affinity,
            owner_failover_fallback,
            reconciled_body,
        ))
    }

    /// Shape one WebSocket frame for its selected upstream.
    ///
    /// `codex_backend` forwards native Codex frames unchanged;
    /// public frames use the Responses compatibility contract. `parsed_body`
    /// must correspond to `ingress.frame` before plugin shaping.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shape_websocket_frame_with_surface(
        &self,
        auth: &crate::Authenticated,
        ingress: WebSocketIngress<'_>,
        upstream_id: Uuid,
        request_id: &str,
        observer: Option<&LifecycleContext>,
        codex_backend: bool,
        parsed_body: &Value,
    ) -> Result<Option<WebSocketPluginRequest>, WebSocketError> {
        let view = self.dynamic_view.load();
        let cached = view
            .principal_view
            .get(auth.principal_id())
            .ok_or_else(|| {
                WebSocketError::new(
                    403,
                    error_codes::PRINCIPAL_MISSING,
                    "authenticated principal is unavailable",
                )
            })?;
        let record = view
            .upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id && record.enabled)
            .ok_or_else(|| {
                WebSocketError::new(
                    503,
                    error_codes::ROUTE_NOT_CONFIGURED,
                    "upstream is no longer available",
                )
            })?;
        if let Some(reason) = cached.dialect_instantiation_error(record.kind.provider()) {
            record_shape_internal_error(observer, reason);
            return Err(WebSocketError::new(502, "api_error", reason.to_owned()));
        }
        let plugin_dialect = cached.resolved_dialect(upstream_id).cloned();
        let openai_oauth = record.kind == StorageUpstreamKind::OpenaiOauth;
        if plugin_dialect.is_none() && !openai_oauth {
            return Ok(None);
        }
        let mut upstream = upstream_for_record(record).map_err(|message| {
            WebSocketError::new(502, error_codes::ROUTE_NOT_CONFIGURED, message)
        })?;
        if record.kind.provider() == Provider::Xai {
            let resolved = crate::xai::request::resolve_xai_base_url(
                upstream_kind_for_candidate(record.kind),
                record.base_url.as_ref(),
                crate::xai::request::XaiTargetHost::ApiHost,
                &default_base_url(StorageUpstreamKind::XaiApiKey),
            );
            upstream = Upstream::XaiDirect {
                base_url: Some(resolved),
            };
        }
        let mut downstream_headers = ingress.headers.clone();
        strip_hop_by_hop(&mut downstream_headers);
        strip_ingress_proxy_headers_with_extra(
            &mut downstream_headers,
            view.principal_view.strip_proxy_headers(),
        );
        strip_ingress_proxy_headers_with_extra(&mut downstream_headers, auth.strip_proxy_headers());
        let provenance_headers = downstream_headers.clone();
        // BuiltinAuthn authenticates managed cc-lb keys, not provider keys or
        // OAuth subjects. Human/machine/admin is a separate storage taxonomy.
        let principal = Principal {
            id: auth.principal_id().to_owned(),
            kind: PrincipalKind::InternalKey,
        };
        let (mut frame, headers, response_transform_directive) = match plugin_dialect.as_ref() {
            Some(dialect) => {
                let context = DialectShapeContext {
                    request_id: request_id.to_owned(),
                    downstream_headers,
                    method: http::Method::POST,
                    path: "/v1/responses".to_owned(),
                    query: ingress.query.map(str::to_owned),
                    body_bytes: ingress.frame.clone(),
                };
                match shape_request(dialect.as_ref(), &context, &upstream, &principal) {
                    Ok(shaped) => (
                        shaped.body().clone(),
                        shaped.headers().clone(),
                        shaped.response_transform_directive(),
                    ),
                    Err(error) => {
                        tracing::warn!(%error, "websocket shape_request failed; failing closed");
                        record_shape_internal_error(observer, &error.to_string());
                        let (status, error_type) = match &error {
                            DialectError::PoolSaturated { .. } => (503, "overloaded_error"),
                            _ => (502, "api_error"),
                        };
                        return Err(WebSocketError::new(status, error_type, error.to_string()));
                    }
                }
            }
            None => (
                ingress.frame.clone(),
                downstream_headers,
                ResponseTransformDirective::Default,
            ),
        };
        let mut oauth_compat = false;
        let mut echo_metadata = None;
        if openai_oauth && !codex_backend {
            // Reuse the admitted body when the plugin preserved the byte range.
            let body =
                if frame.as_ptr() == ingress.frame.as_ptr() && frame.len() == ingress.frame.len() {
                    Cow::Borrowed(parsed_body)
                } else {
                    Cow::Owned(sonic_rs::from_slice(&frame).map_err(|_| {
                        WebSocketError::new(
                            400,
                            "invalid_request_error",
                            "WebSocket frame must be JSON",
                        )
                    })?)
                };
            let (shaped_frame, public_shape, normalized_echo_metadata) =
                self.normalize_oauth_websocket_frame(cached, &frame, body)?;
            frame = shaped_frame;
            oauth_compat = public_shape;
            echo_metadata = normalized_echo_metadata;
        }
        let sent_service_tier = sonic_rs::get_from_slice(&frame, &["service_tier"])
            .ok()
            .and_then(|value| sonic_rs::JsonValueTrait::as_str(&value).map(str::to_owned));
        Ok(Some(WebSocketPluginRequest {
            echo_metadata,
            frame,
            headers,
            provenance_headers,
            oauth_compat,
            sent_service_tier,
            context: ResponseTransformContext {
                principal,
                upstream,
                request_method: http::Method::POST,
                request_path: "/v1/responses".to_owned(),
                dialect: plugin_dialect.unwrap_or_else(|| native_route_dialect(record)),
                gemini_oauth: false,
                vertex: false,
                codex_backend,
                vertex_location: None,
                bypass_plugin_response_transform: response_transform_directive
                    == ResponseTransformDirective::Bypass,
            },
        }))
    }

    /// Apply the public `/v1` compatibility rules to one `response.create`
    /// frame bound for a ChatGPT-subscription upstream. Returns the frame to
    /// send and whether the client used the public shape (provider frames for
    /// that turn are then normalized too). `stream_id` never reaches the
    /// backend: cc-lb emulates lanes with one upstream socket per lane.
    fn normalize_oauth_websocket_frame(
        &self,
        cached: &PrincipalSpecCached,
        frame: &Bytes,
        body: Cow<'_, Value>,
    ) -> Result<(Bytes, bool, Option<Value>), WebSocketError> {
        let policy = cached
            .openai_oauth_compat()
            .map(|override_policy| override_policy.resolve(&self.config.openai_oauth_compat))
            .unwrap_or(self.config.openai_oauth_compat);
        let normalized = crate::openai_compat::request::normalize_responses_request(
            crate::openai_compat::request::NormalizeInput {
                body: &body,
                policy: &policy,
                transport: crate::openai_compat::request::Transport::WebSocket,
            },
        )
        .map_err(|error| {
            WebSocketError::new(400, "invalid_request_error", error.message)
                .with_native_code(error.code)
                .with_param(error.param)
        })?;
        let store_missing = body.get("store").is_none_or(Value::is_null);
        let public_shape = normalized.normalize_response || store_missing;
        if normalized.body.is_none() && !store_missing && body.get("stream_id").is_none() {
            return Ok((frame.clone(), false, None));
        }
        let mut out = normalized.body.unwrap_or_else(|| body.into_owned());
        if let Some(object) = out.as_object_mut() {
            object.remove("stream_id");
            if store_missing {
                object.insert("store".to_owned(), Value::Bool(false));
            }
        }
        let bytes = serde_json::to_vec(&out).map_err(|_| {
            WebSocketError::new(500, "server_error", "could not encode WebSocket frame")
        })?;
        Ok((Bytes::from(bytes), public_shape, normalized.echo_metadata))
    }

    /// Sign only a newly opened upstream connection, using its current credentials.
    #[cfg(test)]
    pub(crate) async fn sign_websocket_connection(
        &self,
        auth: &crate::Authenticated,
        headers: &HeaderMap,
        candidate: &WebSocketCandidate,
        query: Option<&str>,
    ) -> Result<(Url, HeaderMap), WebSocketError> {
        self.sign_websocket_connection_with_signer(
            auth,
            headers,
            candidate,
            query,
            ProviderCapability::OpenaiResponses,
        )
        .await
        .map(|signed| (signed.url, signed.headers))
    }

    pub(crate) async fn sign_websocket_connection_with_signer(
        &self,
        auth: &crate::Authenticated,
        headers: &HeaderMap,
        candidate: &WebSocketCandidate,
        query: Option<&str>,
        capability: ProviderCapability,
    ) -> Result<SignedWebSocketHandshake, WebSocketError> {
        let view = self.dynamic_view.load();
        let record = view
            .upstreams_snapshot()
            .iter()
            .find(|record| {
                record.id == candidate.upstream_id
                    && record.enabled
                    && record.deleted_at_unix_secs.is_none()
                    && if capability == ProviderCapability::XaiResponses {
                        Self::xai_responses_websocket_eligible(
                            upstream_kind_for_candidate(record.kind),
                            record.base_url.as_ref().and_then(Url::host_str),
                        )
                    } else {
                        matches!(
                            record.kind,
                            StorageUpstreamKind::OpenaiApiKey | StorageUpstreamKind::OpenaiOauth
                        )
                    }
            })
            .ok_or_else(|| {
                WebSocketError::new(
                    503,
                    error_codes::ROUTE_NOT_CONFIGURED,
                    "upstream is no longer available",
                )
            })?;
        let mut upstream = upstream_for_record(record).map_err(|message| {
            WebSocketError::new(502, error_codes::ROUTE_NOT_CONFIGURED, message)
        })?;
        let base_url_override = if capability == ProviderCapability::XaiResponses {
            let resolved = crate::xai::request::resolve_xai_base_url(
                upstream_kind_for_candidate(record.kind),
                record.base_url.as_ref(),
                crate::xai::request::XaiTargetHost::ApiHost,
                &default_base_url(StorageUpstreamKind::XaiApiKey),
            );
            upstream = Upstream::XaiDirect {
                base_url: Some(resolved.clone()),
            };
            Some(resolved)
        } else {
            record.base_url.clone()
        };
        let mut downstream_headers = headers.clone();
        strip_hop_by_hop(&mut downstream_headers);
        let ctx = RequestContext::builder()
            .request_id(next_request_id())
            .downstream_headers(downstream_headers)
            .method(http::Method::GET)
            .path("/v1/responses".to_owned())
            .query(query.map(str::to_owned))
            .build();
        let principal = Principal {
            id: auth.principal_id().to_owned(),
            kind: PrincipalKind::InternalKey,
        };
        let shaped = raw_passthrough_request(
            base_url_override.as_ref(),
            &ctx,
            &principal,
            &upstream,
            record.kind == StorageUpstreamKind::OpenaiOauth,
        )
        .map_err(|error| {
            WebSocketError::new(502, error_codes::ROUTE_NOT_CONFIGURED, error.to_string())
        })?;
        let factory = view.signer_factory.with_router_choice(record.name.clone());
        let signer_started = Instant::now();
        let signer: Arc<dyn Signer> = factory.build(&upstream).await.map_err(|error| {
            WebSocketError::new(502, "upstream_signing_failed", error.to_string())
        })?;
        let prepare_signer_ms = signer_started.elapsed().as_secs_f64() * 1_000.0;
        let sign_started = Instant::now();
        let signed = sign_request(signer.as_ref(), shaped.clone())
            .await
            .map_err(|error| {
                WebSocketError::new(502, "upstream_signing_failed", error.to_string())
            })?;
        let sign_ms = duration_to_ms(sign_started.elapsed());
        let mut url = signed.url().clone();
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" => "ws",
            "wss" => "wss",
            "ws" => "ws",
            _ => {
                return Err(WebSocketError::new(
                    502,
                    "invalid_upstream_url",
                    "unsupported upstream WebSocket URL scheme",
                ));
            }
        };
        url.set_scheme(scheme).map_err(|_| {
            WebSocketError::new(
                502,
                "invalid_upstream_url",
                "invalid upstream WebSocket URL",
            )
        })?;
        let mut headers = signed.headers().clone();
        strip_hop_by_hop(&mut headers);
        Ok(SignedWebSocketHandshake {
            url,
            headers,
            signer,
            prepare_signer_ms,
            sign_ms,
            shaped,
            oauth_token_generation: signed.oauth_token_generation(),
        })
    }

    /// Persist recognized state before the gateway exposes it to another connection.
    #[cfg(test)]
    pub(crate) async fn bind_websocket_response(
        &self,
        auth: &crate::Authenticated,
        upstream_id: Uuid,
        response: &Value,
        output_item: Option<&Value>,
        store: bool,
    ) -> Result<(), WebSocketError> {
        self.bind_websocket_response_with_pending(
            auth,
            upstream_id,
            response,
            output_item,
            store,
            &[],
            ProviderCapability::OpenaiResponses,
        )
        .await
    }

    /// Persist recognized state (plus any verbatim-accepted pending request keys)
    /// before the gateway exposes the response to another connection.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn bind_websocket_response_with_pending(
        &self,
        auth: &crate::Authenticated,
        upstream_id: Uuid,
        response: &Value,
        output_item: Option<&Value>,
        store: bool,
        pending_request_keys: &[UpstreamAffinityKey],
        capability: ProviderCapability,
    ) -> Result<(), WebSocketError> {
        let mut extracted = extract_websocket_response_affinity_keys(
            capability,
            response,
            output_item,
            auth.principal_id(),
            if store || capability == ProviderCapability::XaiResponses {
                OpenaiResponseReferenceScope::Durable
            } else {
                OpenaiResponseReferenceScope::ConnectionLocal
            },
        )
        .map_err(|_| {
            WebSocketError::new(
                502,
                error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                "upstream response carries invalid provider state",
            )
        })?;
        extracted.keys.extend(pending_request_keys.iter().cloned());
        let context = ResponseAffinityContext {
            capability,
            gemini_template: None,
            gemini_prediction: None,
            usage_shape: None,
            precomputed_usage: None,
            openai_oauth_sent_service_tier: None,
            store: self.upstream_affinity_store.clone(),
            principal_id: auth.principal_id().to_owned(),
            upstream_id,
            pending_request_keys: Vec::new(),
            observe_response_keys: true,
            response_storage_allowed: store,
            // Same rule as HTTP: record the Grok team so a later bind on this
            // key does not erase the proof of which team produced it.
            owner_epoch: Some(if capability == ProviderCapability::XaiResponses {
                self.dynamic_view
                    .load()
                    .xai_replay_teams
                    .get(&upstream_id)
                    .copied()
                    .map_or(0, cc_lb_control::xai_subscription::replay_epoch)
            } else {
                0
            }),
            ttl_secs: self.config.upstream_affinity_ttl.as_secs(),
            session_hint_keys: Vec::new(),
            counts_for_health_recovery: true,
            codex_catalog_eligible_oauth_ids: Vec::new(),
            settlement_parse: None,
        };
        bind_upstream_affinity_keys(
            &context,
            &extracted.keys,
            unix_secs(self.clock.now()),
            None,
            extracted.stored_response_id.as_slice(),
        )
        .await
        .map_err(|_| {
            WebSocketError::new(
                503,
                error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
            )
        })
    }

    /// Record the authenticated principal identity on the lifecycle context,
    /// resolving the real principal kind from the current view.
    ///
    /// Called by the server handler right after [`Self::authenticate`] and
    /// before the request body is read, so requests that terminate on a
    /// body-read error or the size cap still carry their real principal in
    /// metrics. `LifecycleContext::emit_authentication_completed` is
    /// idempotent, so the later call inside [`Self::handle`] is a no-op on the
    /// HTTP path; a caller that drives `handle` without the handler still gets
    /// exactly one event. Emits nothing when the principal is absent from the
    /// current view — `handle`'s `PrincipalMissing` path reports that case.
    pub fn record_authentication_completed(
        &self,
        auth: &crate::authn_rail::Authenticated,
        observer: &LifecycleContext,
    ) {
        let view = self.dynamic_view.load();
        let principal_id = auth.principal_id();
        let Some(cached) = view.principal_view.get(principal_id) else {
            return;
        };
        let kind = principal_kind_lite(cached.principal_kind());
        observer.emit_authentication_completed(principal_id.to_owned(), kind, auth.auth_ms());
    }

    /// Handle a request that has already been authenticated. `auth` is the
    /// proof: callers must obtain it from [`Lifecycle::authenticate`] before
    /// the request body is read.
    #[allow(clippy::explicit_auto_deref)]
    #[tracing::instrument(
        name = "proxy.handle",
        skip_all,
        fields(
            cc_lb.request.id = tracing::field::Empty,
            http.request.method = tracing::field::Empty,
            url.path = tracing::field::Empty,
            gen_ai.request.model = tracing::field::Empty,
            gen_ai.request.stream = tracing::field::Empty,
            cc_lb.principal.id = tracing::field::Empty,
            cc_lb.upstream.name = tracing::field::Empty,
            cc_lb.upstream.id = tracing::field::Empty,
            cc_lb.request.finalize_ms = tracing::field::Empty,
            cc_lb.request.unaccounted_ms = tracing::field::Empty,
            cc_lb.request.outcome = tracing::field::Empty,
            cc_lb.request.duration_ms = tracing::field::Empty,
            cc_lb.request.retry_count = tracing::field::Empty,
            http.response.status_code = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
            error.type = tracing::field::Empty,
            cc_lb.upstream.bulkhead_wait_ms = tracing::field::Empty,
            cc_lb.upstream.dns_ms = tracing::field::Empty,
            cc_lb.upstream.connect_ms = tracing::field::Empty,
            cc_lb.upstream.connection_reused = tracing::field::Empty,
            cc_lb.upstream.shape_ms = tracing::field::Empty,
            cc_lb.upstream.sign_ms = tracing::field::Empty,
            cc_lb.upstream.ttfb_ms = tracing::field::Empty,
            cc_lb.response.first_body_chunk_ms = tracing::field::Empty,
            cc_lb.response.first_content_delta_ms = tracing::field::Empty,
            gen_ai.usage.input_tokens = tracing::field::Empty,
            gen_ai.usage.output_tokens = tracing::field::Empty,
            gen_ai.usage.cache_creation_input_tokens = tracing::field::Empty,
            gen_ai.usage.cache_read_input_tokens = tracing::field::Empty,
            cc_lb.usage.completeness = tracing::field::Empty,
        )
    )]
    pub async fn handle(
        &self,
        req: Request<Bytes>,
        auth: &crate::authn_rail::Authenticated,
    ) -> Result<Response<Body>, ProxyError> {
        let view = self.dynamic_view.load();
        let principal_view = Arc::clone(&view.principal_view);
        let started = Instant::now();
        let observer_from_ext = req.extensions().get::<LifecycleContext>().cloned();
        let (mut ctx, body_too_large) = self.parse(req, auth.strip_proxy_headers());
        let content_mime = ctx
            .downstream_headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim);
        let request_capability =
            classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope);
        let muse_operation =
            request_capability.filter(|capability| capability.provider() == Provider::Muse);
        let multipart = (is_multipart_operation(&ctx.path) || muse_operation.is_some())
            && content_mime.is_some_and(|mime| mime.eq_ignore_ascii_case("multipart/form-data"));
        // A public Realtime call carries an SDP offer, optionally wrapped with its
        // session config in a multipart form; neither envelope is JSON.
        let realtime_call_envelope = ctx.path == "/v1/realtime/calls"
            && content_mime.is_some_and(|mime| {
                mime.eq_ignore_ascii_case("application/sdp")
                    || mime.eq_ignore_ascii_case("multipart/form-data")
            });
        // Reading a job takes no request body. One sent anyway must not choose
        // the model or the streaming mode the job is settled with.
        let job_retrieval = request_capability.is_some_and(crate::muse::settlement::defers_usage)
            || request_capability == Some(ProviderCapability::GeminiInteractionResource);
        let non_json_body = multipart || realtime_call_envelope || job_retrieval;
        let empty_body = Bytes::new();
        let mut body_view = RequestBodyView::new(if non_json_body {
            &empty_body
        } else {
            &ctx.body_bytes
        });
        let mut multipart_parse_error: Option<&'static str> = None;
        let path_model = if multipart && body_too_large.is_none() {
            if request_capability == Some(ProviderCapability::XaiImages) {
                match multipart_xai_image_body_value(auth, &ctx.downstream_headers, &ctx.body_bytes)
                    .await
                {
                    Ok(value) => {
                        let model = value
                            .get("model")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        body_view.parsed = Ok(Arc::new(value));
                        model
                    }
                    Err(message) => {
                        multipart_parse_error = Some(message);
                        None
                    }
                }
            } else if let Some(capability) = muse_operation {
                if matches!(
                    capability,
                    ProviderCapability::MuseImages | ProviderCapability::MuseTranscribe
                ) && let Some(fields) = crate::muse::multipart::control_fields(
                    auth,
                    capability,
                    &ctx.downstream_headers,
                    &ctx.body_bytes,
                )
                .await
                {
                    body_view.parsed = Ok(Arc::new(fields));
                }
                None
            } else {
                multipart_request_model(auth, &ctx.downstream_headers, &ctx.body_bytes).await
            }
        } else {
            gemini_model_from_path(&ctx.path)
        };
        let request_model = path_model
            .clone()
            .or_else(|| body_view.model())
            .map(|model| lifecycle_request_model(request_capability, &model));
        let mut setup_timings = cc_lb_lifecycle::RequestSetupTimings {
            json_parse_ms: Some(body_view.json_parse_ms()),
            ..cc_lb_lifecycle::RequestSetupTimings::default()
        };
        let stream_requested =
            body_view.stream() || query_requests_stream(request_capability, ctx.query.as_deref());
        let handle_span = tracing::Span::current();
        handle_span.record("cc_lb.request.id", ctx.request_id.as_str());
        handle_span.record("http.request.method", ctx.method.as_str());
        handle_span.record("url.path", ctx.path.as_str());
        if let Some(model) = request_model.as_deref() {
            handle_span.record("gen_ai.request.model", model);
        }
        if stream_requested {
            handle_span.record("gen_ai.request.stream", true);
        }
        let observer: Option<LifecycleContext> = observer_from_ext.or_else(|| {
            self.event_bus.as_ref().map(|bus| {
                LifecycleContext::started_at(
                    ctx.request_id.clone(),
                    bus.clone(),
                    &self.clock,
                    auth.request_started(started),
                )
            })
        });
        if let Some(o) = observer.as_ref() {
            // Holding `auth` is proof that authentication already succeeded, so
            // this request is inside the observation guarantee. Mark it here
            // rather than at the HTTP handler: `handle` is a public entry point
            // and every caller reaching it has passed the credential check.
            o.mark_authn_reached();
            o.set_request_span(handle_span.clone());
            o.set_ingress(&ctx.method, &ctx.path, ctx.provider_scope);
            o.emit_request_started(stream_requested);
        }
        store_setup_timings(observer.as_ref(), setup_timings);
        // Authentication already succeeded: `auth` is the proof obtained from
        // `Lifecycle::authenticate` before the body was read. Resolve the
        // principal view and emit the `AuthCompleted` event before any
        // body-dependent exit (413 / invalid-JSON 400) so the request keeps
        // its real principal in metrics and request events on those paths.
        let success = auth.success();
        let auth_ms = auth.auth_ms();
        let principal_id = success.principal_id.clone();
        handle_span.record("cc_lb.principal.id", principal_id.as_str());
        let Some(cached) = principal_view.get(&principal_id) else {
            tracing::error!(%principal_id, "authenticated principal missing from principal view");
            let response = request_capability.map_or_else(
                || {
                    anthropic_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "api_error",
                        "authenticated principal is unavailable",
                    )
                },
                |capability| {
                    provider_error_response(
                        capability,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "api_error",
                        "authenticated principal is unavailable",
                        None,
                    )
                },
            );
            if let Some(o) = observer.as_ref() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::AuthCompleted {
                    event_id: o.event_id().to_owned(),
                    result: Err(cc_lb_lifecycle::AuthFailure::PrincipalMissing {
                        principal_id: principal_id.clone(),
                    }),
                });
                o.terminate_failure(InternalFailure {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    error_code: error_codes::PRINCIPAL_MISSING,
                    error: InternalError {
                        stage: InternalErrorStage::Authn,
                        kind: InternalErrorKind::Unavailable,
                        message: Some("authenticated principal is unavailable".to_owned()),
                    },
                });
            }
            return Ok(response);
        };
        let db_principal_kind = cached.principal_kind();
        let lifecycle_principal_kind = principal_kind_lite(db_principal_kind);
        if let Some(o) = observer.as_ref() {
            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::AuthCompleted {
                event_id: o.event_id().to_owned(),
                result: Ok(cc_lb_lifecycle::AuthInfo {
                    principal_id: principal_id.clone(),
                    key_id: success.managed_api_key_id().map(str::to_owned),
                    principal_kind: Some(db_principal_kind_as_str(db_principal_kind).to_owned()),
                    auth_ms: Some(auth_ms),
                }),
            });
            // Metrics-only principal identity. The server handler already
            // emitted it at entry (before the body read), so this call no-ops
            // on the HTTP path; a caller that drives `handle` directly still
            // records exactly one event with the real principal kind.
            o.emit_authentication_completed(
                principal_id.clone(),
                lifecycle_principal_kind,
                auth_ms,
            );
        }
        let principal = Principal {
            id: principal_id,
            kind: PrincipalKind::InternalKey,
        };
        ctx.openai_oauth_compat = Some(effective_policy(
            &self.config.openai_oauth_compat,
            cached.openai_oauth_compat(),
        ));
        let Some(request_capability) = request_capability else {
            let response =
                unsupported_operation_response(ctx.provider_scope, &ctx.method, &ctx.path);
            if let Some(o) = observer.as_ref() {
                o.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
            }
            return Ok(response);
        };
        if body_view
            .value()
            .is_some_and(|body| !body_is_consistency_safe(request_capability, body))
        {
            let response = provider_error_response(
                request_capability,
                StatusCode::NOT_FOUND,
                "operation_not_supported",
                "operation is not supported by the consistency-safe proxy boundary",
                None,
            );
            if let Some(o) = observer.as_ref() {
                o.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
            }
            return Ok(response);
        }
        if request_capability == ProviderCapability::GeminiInteractions
            && let Some(message) = body_view
                .value()
                .and_then(|body| unsupported_interaction_message(body, &ctx.body_bytes))
        {
            if let Some(o) = observer.as_ref() {
                o.terminate_failure(InternalFailure {
                    status: StatusCode::BAD_REQUEST,
                    error_code: error_codes::OPERATION_NOT_SUPPORTED,
                    error: InternalError {
                        stage: InternalErrorStage::Ingress,
                        kind: InternalErrorKind::InvalidInput,
                        message: Some(message.to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                message,
                None,
            ));
        }
        let request_kind = if request_capability == ProviderCapability::OpenaiImages
            && ctx.path == "/v1/images/variations"
        {
            RequestKind::OpenaiImageVariations
        } else {
            RequestKind::from(request_capability)
        };

        if body_too_large.is_some() {
            if let Some(o) = observer.as_ref() {
                o.terminate_body_too_large(body_cap_for_path(&self.config, &ctx.path) as u64);
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "request body exceeds configured cap",
                None,
            ));
        }
        if let Some(message) = multipart_parse_error {
            if let Some(o) = observer.as_ref() {
                o.terminate_failure(InternalFailure {
                    status: StatusCode::BAD_REQUEST,
                    error_code: "invalid_request_error",
                    error: InternalError {
                        stage: InternalErrorStage::Ingress,
                        kind: InternalErrorKind::InvalidInput,
                        message: Some(message.to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                message,
                None,
            ));
        }
        if !ctx.body_bytes.is_empty()
            && request_kind != RequestKind::OpenaiAccountOwned
            && !body_view.is_valid_json()
            && !non_json_body
        {
            if let Some(o) = observer.as_ref() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::ParseCompleted {
                    event_id: o.event_id().to_owned(),
                    result: Err(cc_lb_lifecycle::ParseFailure::InvalidJson),
                });
                o.terminate_failure(InternalFailure {
                    status: StatusCode::BAD_REQUEST,
                    error_code: error_codes::INVALID_JSON,
                    error: InternalError {
                        stage: InternalErrorStage::Ingress,
                        kind: InternalErrorKind::InvalidInput,
                        message: Some("request body must be valid JSON".to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "request body must be valid JSON",
                None,
            ));
        }
        if request_capability == ProviderCapability::GeminiGenerateContent
            && let Ok(body) = body_view.parsed.as_mut()
            && let Err(message) = gemini_native::unwrap_envelope(body, request_model.as_deref())
        {
            if let Some(o) = observer.as_ref() {
                o.terminate_failure(InternalFailure {
                    status: StatusCode::BAD_REQUEST,
                    error_code: "invalid_request_error",
                    error: InternalError {
                        stage: InternalErrorStage::Ingress,
                        kind: InternalErrorKind::InvalidInput,
                        message: Some(message.to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                message,
                None,
            ));
        }

        if request_capability == ProviderCapability::XaiImages
            && crate::xai::request::inspect_xai_image_request(body_view.value()).deferred
        {
            if let Some(o) = observer.as_ref() {
                o.terminate_failure(InternalFailure {
                    status: StatusCode::BAD_REQUEST,
                    error_code: "invalid_request_error",
                    error: InternalError {
                        stage: InternalErrorStage::Ingress,
                        kind: InternalErrorKind::InvalidInput,
                        message: Some(XAI_DEFERRED_IMAGE_UNSUPPORTED_MESSAGE.to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                XAI_DEFERRED_IMAGE_UNSUPPORTED_MESSAGE,
                None,
            ));
        }
        let xai_facts = crate::xai::request::inspect_xai_request_with_raw_bytes(
            request_capability,
            body_view.value(),
            Some(ctx.body_bytes.as_ref()),
        );
        ctx.compat_api_key_only_features = if ctx.codex_backend {
            Vec::new()
        } else {
            compat_request::api_key_only_features(body_view.value(), request_capability)
        };
        let mut verified_admission_model = None;
        if self.limit_engine.is_some() && principal_view.has_model_allowlist(&principal.id) {
            let fallback_model = if request_capability.provider() == Provider::Gemini {
                request_model.as_deref().unwrap_or_default()
            } else {
                path_model.as_deref().map_or("", |model| {
                    canonical_model_id(request_capability.provider(), model)
                })
            };
            let admission_model = admission_model_for_request(
                body_view.value(),
                fallback_model,
                Some(request_capability),
            );
            let has_model = !admission_model.is_empty();
            if has_model && principal_view.is_model_allowed(&principal.id, &admission_model) {
                // The body can be rewritten before admission; keep the checked
                // model independently of it, reusing the request model if equal.
                verified_admission_model = Some(match request_model.as_deref() {
                    Some(model) if model == admission_model.as_ref() => Cow::Borrowed(model),
                    _ if admission_model.as_ref() == "unknown" => Cow::Borrowed("unknown"),
                    _ => Cow::Owned(admission_model.into_owned()),
                });
            } else if has_model
                && let Some(subject_provider) = self.limit_subject_provider.as_ref()
                && let Some(subject) = subject_provider
                    .limit_subject(&ctx, &principal, success)
                    .await
            {
                let requested_max_tokens =
                    extract_requested_max_tokens(body_view.value(), Some(request_capability));
                let reason = early_model_rejection_reason(
                    &principal_view,
                    &subject,
                    self.clock.as_ref(),
                    requested_max_tokens,
                );
                let (response, rejection) = limit_rejection_response(
                    request_capability,
                    reason,
                    &admission_model,
                    &subject.principal_id,
                );
                if let Some(o) = observer.as_ref() {
                    let model = admission_model.into_owned();
                    let path = ctx.path.clone();
                    let method = ctx.method.as_str().to_owned();
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::ParseCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Ok(cc_lb_lifecycle::ParseInfo {
                            path: path.clone(),
                            method: method.clone(),
                            model: Some(model.clone()),
                            stream: body_view.stream(),
                            body_bytes: ctx.body_bytes.len() as u64,
                            ..Default::default()
                        }),
                    });
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                        event_id: o.event_id().to_owned(),
                        decision: cc_lb_lifecycle::LimitDecisionKind::Rejected {
                            reason: rejection.error_code.to_owned(),
                            status: rejection.status.as_u16(),
                            subject: cc_lb_lifecycle::LimitSubject {
                                principal_id: subject.principal_id,
                                key_id: subject.key_id,
                            },
                            request_summary: cc_lb_lifecycle::LimitRequestSummary {
                                model,
                                path,
                                method,
                            },
                            route_summary: cc_lb_lifecycle::RouteSummary {
                                upstream_name: String::new(),
                            },
                            limit_violation: None,
                        },
                    });
                    o.set_termination_timings(Some(duration_to_ms(started.elapsed())), None, None);
                    if let Some(classification) = rejection.terminal_classification {
                        o.terminate_local(classification);
                    }
                }
                return Ok(response);
            }
        }
        let prompt_cache_token_scope = prompt_cache_token_scope(&ctx.downstream_headers);
        let prompt_cache_analysis = match body_view.value_arc() {
            // Prompt-cache tokenization models Anthropic `cache_control`
            // breakpoints only. OpenAI Responses and Gemini bodies get neutral
            // cache metadata and are forwarded unchanged.
            Some(_) if request_capability != ProviderCapability::AnthropicMessages => {
                Some(RoutingPromptCacheAnalysisOutput::default())
            }
            Some(value) => {
                let canonical_model = value
                    .get("model")
                    .and_then(Value::as_str)
                    .map(|model| canonical_model_for_capability(Some(request_capability), model))
                    .unwrap_or_default()
                    .to_owned();
                let token_threshold = Some(cache_threshold_tokens(&canonical_model));
                let output = self
                    .prompt_cache_analysis_executor
                    .analyze_for_routing(
                        value,
                        canonical_model,
                        prompt_cache_token_scope,
                        token_threshold,
                    )
                    .await;
                apply_prompt_cache_timings(&mut setup_timings, output.timings);
                store_setup_timings(observer.as_ref(), setup_timings);
                Some(output)
            }
            None => None,
        };
        let mut cache_metadata = request_cache_metadata_from_value_with_routing_analysis(
            &ctx.downstream_headers,
            body_view.value(),
            prompt_cache_analysis,
            Some(request_capability),
            path_model.as_deref(),
        );
        complete_http_request_kind(request_capability, body_view.value(), &mut cache_metadata);
        let mut settlement_parse = None;
        if let Some(o) = observer.as_ref() {
            let parse = cc_lb_lifecycle::ParseInfo {
                path: ctx.path.clone(),
                method: ctx.method.to_string(),
                model: request_model.clone(),
                stream: stream_requested,
                body_bytes: ctx.body_bytes.len() as u64,
                thinking_budget_tokens: cache_metadata.thinking_budget_tokens,
                reasoning_effort: cache_metadata.reasoning_effort.clone(),
                thinking_level: cache_metadata.thinking_level.clone(),
                cache_breakpoints: cache_metadata.cache_breakpoints.clone(),
                cache_prefix_hash: cache_metadata.cache_prefix_hash.clone(),
                thread_id: cache_metadata.thread_id.clone(),
                observed_session_id: cache_metadata.observed_session_id.clone(),
                request_kind: cache_metadata.request_kind.clone(),
                claude_agent_id: cache_metadata.claude_agent_id.clone(),
                claude_parent_agent_id: cache_metadata.claude_parent_agent_id.clone(),
                parent_session_id: cache_metadata.parent_session_id.clone(),
                client_app: cache_metadata.client_app.clone(),
                session_id_source: cache_metadata.session_id_source.clone(),
                harness_identity: cache_metadata.harness_identity.take().map(|id| *id),
                message_id: cache_metadata.message_id.clone(),
                message_index: cache_metadata.message_index,
                message_count: cache_metadata.message_count,
                cache_control_message_indices: cache_metadata.cache_control_message_indices.clone(),
                native_cache: cache_metadata.native_cache.clone(),
                keepalive_session_key_hash: crate::cache_keepalive::follow_up_session_key_hash(
                    &principal,
                    &cache_metadata,
                ),
            };
            settlement_parse =
                crate::muse::settlement::defers_usage(request_capability).then(|| parse.clone());
            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::ParseCompleted {
                event_id: o.event_id().to_owned(),
                result: Ok(parse),
            });
        }
        ctx.cache_breakpoints = cache_metadata.plugin_cache_breakpoints();
        ctx.canonical_model_id = if request_capability.provider() == cc_lb_domain::Provider::Gemini
        {
            std::mem::take(&mut cache_metadata.canonical_model_id)
        } else {
            path_model
                .as_deref()
                .map(|model| canonical_model_id(request_capability.provider(), model))
                .unwrap_or(&cache_metadata.canonical_model_id)
                .to_owned()
        };
        ctx.thread_id = cache_metadata.thread_id.clone();
        ctx.requested_service_tier = cache_metadata.requested_service_tier.clone();
        let pricing_context = match request_capability.provider() {
            Provider::Xai => cc_lb_pricing::PricingContext::Xai,
            Provider::Muse => cc_lb_pricing::PricingContext::Muse,
            Provider::Anthropic | Provider::Openai | Provider::Gemini => {
                cc_lb_pricing::PricingContext::Api
            }
        };
        ctx.cache_pricing = cache_pricing_summary_for_model_for_context_with_estimator(
            cc_lb_pricing::global_catalog(),
            &ctx.canonical_model_id,
            ctx.requested_service_tier.as_deref(),
            pricing_context,
            || {
                estimate_routing_gross_prompt_tokens(
                    body_view.value(),
                    &ctx.canonical_model_id,
                    Some(request_capability),
                    &ctx.cache_breakpoints,
                )
            },
        );

        // Authentication was already recorded before the body-dependent exits
        // above (413 / invalid-JSON 400), so no `AuthCompleted` event here.
        let mut muse_references_required = false;
        let extracted_affinity_keys = if request_capability.provider() == Provider::Muse {
            extract_muse_request_affinity_keys(
                request_capability,
                body_view.value(),
                &ctx.path,
                ctx.query.as_deref(),
                &principal.id,
            )
            .map(|references| {
                muse_references_required = references.required;
                references.keys
            })
        } else {
            body_view
                .value()
                .map(|value| {
                    extract_request_affinity_keys(request_capability, value, &principal.id)
                })
                .transpose()
                .map(Option::unwrap_or_default)
        };
        let request_affinity_keys = match extracted_affinity_keys {
            Ok(mut keys) => {
                // Muse path keys are already among the required references.
                let path_key = path_affinity_key(request_capability, &ctx.path, &principal.id)
                    .filter(|_| request_capability.provider() != Provider::Muse);
                if request_capability == ProviderCapability::OpenaiRealtimeHangup
                    && path_key.is_none()
                {
                    if let Some(o) = observer.as_ref() {
                        o.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
                    }
                    return Ok(provider_error_response(
                        request_capability,
                        StatusCode::NOT_FOUND,
                        "realtime_call_not_found",
                        "No realtime call with this id belongs to this API key",
                        None,
                    ));
                }
                if request_capability == ProviderCapability::XaiVideoPoll && path_key.is_none() {
                    if let Some(o) = observer.as_ref() {
                        o.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
                    }
                    return Ok(provider_error_response(
                        request_capability,
                        StatusCode::NOT_FOUND,
                        "video_not_found",
                        "No video request with this id belongs to this API key",
                        None,
                    ));
                }
                keys.extend(path_key);
                keys
            }
            Err(_) => {
                if let Some(o) = observer.as_ref() {
                    o.terminate_failure(InternalFailure {
                        status: StatusCode::BAD_REQUEST,
                        error_code: error_codes::INVALID_JSON,
                        error: InternalError {
                            stage: InternalErrorStage::Ingress,
                            kind: InternalErrorKind::InvalidInput,
                            message: Some(UPSTREAM_AFFINITY_KEY_LIMIT_MESSAGE.to_owned()),
                        },
                    });
                }
                return Ok(provider_error_response(
                    request_capability,
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    UPSTREAM_AFFINITY_KEY_LIMIT_MESSAGE,
                    None,
                ));
            }
        };
        let mut unknown_reasoning_recovery = HttpUnknownReasoningRecovery::None;
        let mut multi_owner_reasoning = None;
        let grok_history = if request_capability == ProviderCapability::XaiResponses
            && !request_affinity_keys.is_empty()
            && !xai_facts.has_external_resource_ref()
        {
            body_view
                .value()
                .and_then(crate::upstream_affinity::xai_replayable_reasoning)
        } else {
            None
        };
        let affinity_outcome = if request_capability.provider() == Provider::Gemini {
            self.resolve_gemini_owner(auth, &request_affinity_keys)
                .await
                .map(|owner| match owner {
                    Some(owner) => RequestAffinityOutcome::Single(RequestAffinityResolution {
                        target_upstream_id: owner.upstream_id,
                        owner_epoch: owner.owner_epoch,
                        // Naming a resource never makes the caller its owner.
                        pending_keys: Vec::new(),
                    }),
                    None => RequestAffinityOutcome::None,
                })
        } else {
            self.resolve_request_affinities_detailed(
                &request_affinity_keys,
                required_previous_response_key(
                    request_capability,
                    body_view.value(),
                    &request_affinity_keys,
                ),
                &view,
            )
            .await
        };
        let resolved_affinity_outcome = match affinity_outcome {
            Ok(RequestAffinityOutcome::None) => Ok(None),
            Ok(RequestAffinityOutcome::Single(resolved)) => {
                if self.config.unknown_openai_reasoning
                    == cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
                    && let Some(body_val) = body_view.value()
                {
                    let pending_reasoning_digests = collect_openai_pending_reasoning_digests(
                        request_capability,
                        body_val,
                        &resolved.pending_keys,
                    );
                    if !pending_reasoning_digests.is_empty() {
                        unknown_reasoning_recovery = HttpUnknownReasoningRecovery::PendingOnOwner {
                            pending_reasoning_digests,
                        };
                    }
                }
                Ok(Some(resolved))
            }
            Ok(RequestAffinityOutcome::MultipleOwners(multi)) => {
                if let Some(owner) =
                    grok_history.and_then(|last| Self::grok_history_owner(&view, &multi, last))
                {
                    Ok(Some(owner))
                } else if let Some(mode) = body_view.value().and_then(|value| {
                    self.multi_owner_openai_reasoning_failover(
                        &view,
                        request_capability,
                        value,
                        &multi.matched,
                    )
                }) {
                    multi_owner_reasoning = Some((multi, mode));
                    Ok(None)
                } else {
                    Err(RequestAffinityFailure {
                        status: StatusCode::BAD_REQUEST,
                        error_type: "invalid_request_error",
                        message: MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE,
                    })
                }
            }
            Err(failure) => Err(failure),
        };
        let resolved_affinity_outcome = if request_capability.provider() == Provider::Muse {
            enforce_muse_ownership(resolved_affinity_outcome, muse_references_required)
        } else if request_capability == ProviderCapability::GeminiInteractions {
            resolved_affinity_outcome.map_err(interaction_reference_failure)
        } else {
            resolved_affinity_outcome
        };
        let unestablished_mode = if matches!(
            &resolved_affinity_outcome,
            Err(failure) if failure.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE
        ) {
            body_view.value().and_then(|value| {
                self.unestablished_openai_reasoning_mode(request_capability, value)
            })
        } else {
            None
        };
        let resolved_affinity_outcome = if let Some(mode) = unestablished_mode {
            unknown_reasoning_recovery = HttpUnknownReasoningRecovery::Unestablished {
                unknown_keys: request_affinity_keys,
                mode,
            };
            Ok(None)
        } else {
            resolved_affinity_outcome
        };
        let mut request_affinity = match resolved_affinity_outcome {
            Ok(resolution) => resolution,
            // A response cc-lb never saw (or one past the affinity TTL) has no
            // recorded owner; the single-owner rule below still places it safely.
            Err(failure)
                if request_capability == ProviderCapability::OpenaiStoredResponse
                    && failure.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE =>
            {
                None
            }
            Err(failure) => {
                // An unknown or foreign call or video id owns nothing; never guess an account.
                let realtime_call_missing = request_capability
                    == ProviderCapability::OpenaiRealtimeHangup
                    && failure.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE;
                let xai_video_missing = request_capability == ProviderCapability::XaiVideoPoll
                    && failure.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE;
                let resource_missing = failure.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE
                    && matches!(
                        request_capability.provider(),
                        Provider::Muse | Provider::Gemini
                    )
                    && path_affinity_key(request_capability, &ctx.path, &principal.id).is_some();
                let status = if realtime_call_missing || xai_video_missing || resource_missing {
                    StatusCode::NOT_FOUND
                } else {
                    failure.status
                };
                if let Some(o) = observer.as_ref() {
                    o.terminate_failure(InternalFailure {
                        status,
                        error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                        error: InternalError {
                            stage: InternalErrorStage::Storage,
                            kind: InternalErrorKind::Unavailable,
                            message: Some(failure.message.to_owned()),
                        },
                    });
                }
                if realtime_call_missing {
                    return Ok(provider_error_response(
                        request_capability,
                        StatusCode::NOT_FOUND,
                        "realtime_call_not_found",
                        "No realtime call with this id belongs to this API key",
                        None,
                    ));
                }
                if xai_video_missing {
                    return Ok(provider_error_response(
                        request_capability,
                        StatusCode::NOT_FOUND,
                        "video_not_found",
                        "No video request with this id belongs to this API key",
                        None,
                    ));
                }
                if resource_missing {
                    return Ok(provider_error_response(
                        request_capability,
                        StatusCode::NOT_FOUND,
                        "not_found",
                        "No resource with this id belongs to this API key",
                        None,
                    ));
                }
                return Ok(failure.response(request_capability));
            }
        };
        let keepalive_response_enabled = !matches!(
            request_capability.provider(),
            Provider::Xai | Provider::Muse
        ) && self.cache_keepalive.has_enqueuer()
            && cached.cache_keepalive().is_some();
        let track_keepalive_response = keepalive_response_enabled
            && (cache_metadata.cache_keepalive_surface.is_some()
                || !cache_metadata.bundles.official.cache_breakpoints.is_empty()
                || !cache_metadata.bundles.literal.cache_breakpoints.is_empty());

        let router_pipeline = cached.resolved_pipeline(None);
        if let Some(error) = router_pipeline.instantiation_error.as_deref() {
            let response = provider_error_response(
                request_capability,
                StatusCode::BAD_GATEWAY,
                "route_not_configured",
                "router pipeline is unavailable for this request",
                None,
            );
            if let Some(o) = observer.as_ref() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                    event_id: o.event_id().to_owned(),
                    result: Err(cc_lb_lifecycle::RouteFailure::RouterPipelineUnavailable),
                    routing_trace: None,
                });
                o.terminate_failure(InternalFailure {
                    status: StatusCode::BAD_GATEWAY,
                    error_code: error_codes::ROUTER_PIPELINE_UNAVAILABLE,
                    error: InternalError {
                        stage: InternalErrorStage::Router,
                        kind: InternalErrorKind::ConfigError,
                        message: Some(error.to_owned()),
                    },
                });
            }
            return Ok(response);
        }

        let route_start = Instant::now();
        // Shared-store warmth read: one bounded batch query scoped to this
        // request's candidate upstreams and prefix keys, awaited before the
        // synchronous routing region. A failure is reported and degrades to
        // neutral (no cache affinity) — it never fails the request.
        let warm_entries = fetch_prompt_cache_warm_entries_for_bundles(
            &view,
            &principal.id,
            request_kind,
            &ctx.canonical_model_id,
            &cache_metadata.bundles,
            &*self.clock,
        )
        .await;
        let mut vertex_locations =
            vertex_location::VertexLocations::new(&view, &ctx.path, body_view.value());
        let gemini_matches =
            if request_kind == RequestKind::GeminiGenerateContent && request_affinity.is_none() {
                gemini_cache::lookup(
                    &view,
                    &mut vertex_locations,
                    &principal.id,
                    &ctx.canonical_model_id,
                    &cache_metadata.gemini_prefixes,
                    u64::try_from(cc_lb_clock::unix_millis(self.clock.now())).unwrap_or(u64::MAX),
                    &ctx.request_id,
                )
            } else {
                gemini_cache::Matches::default()
            };
        let native_cache_scores = if request_kind == RequestKind::GeminiGenerateContent {
            &gemini_matches.scores
        } else {
            &fetch_provider_native_cache_scores(
                &view,
                &principal.id,
                request_kind,
                &ctx.canonical_model_id,
                cache_metadata.native_cache.as_ref(),
                &*self.clock,
            )
            .await
        };
        // Synchronous routing region: no .await is permitted while `route_guard` is held.
        let route_span = tracing::info_span!(
            "proxy.route",
            cc_lb.route.outcome = tracing::field::Empty,
            cc_lb.route.candidate_count = tracing::field::Empty,
            cc_lb.route.duration_ms = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
            error.type = tracing::field::Empty,
        );
        let route_guard = route_span.enter();
        let (mut candidates, mut selected_cache_matches) =
            build_candidates_with_native_cache_for_bundles(
                &view,
                &principal.id,
                request_kind,
                &ctx.cache_breakpoints,
                &warm_entries,
                Some(&cache_metadata.bundles),
                native_cache_scores,
                &*self.clock,
            );
        if ctx.codex_backend {
            candidates
                .retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth);
        }
        let pinned_muse_filters;
        let mut filters = router_pipeline.filters_for(request_kind.provider());
        // The preference filter drops an exhausted subscription even when it is
        // alone. A request pinned to provider state must still reach its owner.
        if request_kind.provider() == Provider::Muse && request_affinity.is_some() {
            pinned_muse_filters = filters
                .iter()
                .filter(|filter| filter.plugin_id() != BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
                .cloned()
                .collect::<Vec<_>>();
            filters = &pinned_muse_filters;
        }
        let has_sub_pref = filters
            .iter()
            .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID);
        let now_unix_millis =
            u64::try_from(cc_lb_clock::unix_millis(self.clock.now())).unwrap_or(u64::MAX);
        let now_unix_secs = now_unix_millis / 1_000;
        if request_kind.provider() == Provider::Muse {
            let subscription_owner = request_affinity.as_ref().is_some_and(|affinity| {
                candidates.iter().any(|candidate| {
                    candidate.upstream_id == affinity.target_upstream_id
                        && candidate.kind == CandidateUpstreamKind::MuseOauth
                })
            });
            let dropped =
                crate::muse::retain_client_eligible(&mut candidates, &ctx.downstream_headers);
            if dropped && (candidates.is_empty() || subscription_owner) {
                route_span.record("cc_lb.route.outcome", "error");
                route_span.record("otel.status_code", "ERROR");
                route_span.record(
                    "error.type",
                    error_codes::MUSE_SUBSCRIPTION_REQUIRES_MUSE_CODE,
                );
                if let Some(o) = observer.as_ref() {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                        routing_trace: None,
                    });
                    o.terminate_local(TerminalClassification::MUSE_SUBSCRIPTION_REQUIRES_MUSE_CODE);
                }
                return Ok(crate::muse::subscription_client_error_response(
                    request_capability,
                ));
            }
        }
        let eligibility = model_support::Eligibility::filter(
            &view,
            &ctx,
            body_view.value(),
            &mut candidates,
            now_unix_secs,
        );
        let grok_owner_id = request_affinity
            .as_ref()
            .filter(|affinity| {
                grok_history.is_some()
                    && affinity.owner_epoch != 0
                    && affinity.pending_keys.is_empty()
            })
            .map(|affinity| affinity.target_upstream_id);
        let grok_owner = grok_owner_id.and_then(|id| {
            candidates.iter().find(|candidate| {
                candidate.upstream_id == id && crate::xai::request::is_grok_subscription(candidate)
            })
        });
        // Disabled accounts retain ownership evidence but are never candidates.
        // A missing candidate alone could also mean a revoked principal grant.
        let disabled_owner = grok_owner.is_none()
            && grok_owner_id.is_some_and(|id| {
                let allowed = cached.allowed_upstreams();
                (allowed.is_empty() || allowed.contains(&id))
                    && view.upstreams_snapshot().iter().any(|record| {
                        record.id == id
                            && !record.enabled
                            && record.deleted_at_unix_secs.is_none()
                            && crate::xai::request::is_grok_subscription_record(record)
                    })
            });
        let grok_replay_team = grok_owner_id
            .filter(|_| grok_owner.is_some() || disabled_owner)
            .and_then(|id| view.xai_replay_teams.get(&id))
            .copied();
        let blocked = |candidate: &UpstreamCandidate| {
            subscription_hard_blocked(ctx.canonical_model_id.as_str(), candidate, now_unix_millis)
        };
        if let Some(team) = grok_replay_team {
            let eligible_peer = |peer: &UpstreamCandidate| {
                view.xai_replay_teams.get(&peer.upstream_id) == Some(&team)
                    && crate::xai::request::is_grok_subscription(peer)
            };
            let switch_for_quota = has_sub_pref
                && grok_owner.is_some_and(|owner| {
                    blocked(owner)
                        || (xai_subscription_depleted(owner, now_unix_millis)
                            && candidates.iter().any(|peer| {
                                peer.upstream_id != owner.upstream_id
                                    && eligible_peer(peer)
                                    && !xai_subscription_depleted(peer, now_unix_millis)
                                    && !blocked(peer)
                                    && !self.is_upstream_degraded_or_rate_limited(
                                        peer.upstream_id,
                                        now_unix_secs,
                                        now_unix_millis,
                                    )
                            }))
                });
            if disabled_owner || switch_for_quota {
                candidates.retain(eligible_peer);
                if !candidates.is_empty() {
                    request_affinity = None;
                }
            }
        }
        let explicit_store_true = !ctx.codex_backend
            && request_capability == ProviderCapability::OpenaiResponses
            && request_has_explicit_store_true(body_view.value());
        let mut multi_owner_has_api_key = false;
        let mut precomputed_pipeline_result: Option<FilterPipelineResult> = None;
        let mut portable_replacement = None;
        let mut portable_pending_keys = Vec::new();
        if let Some((multi, mode)) = multi_owner_reasoning.take() {
            multi_owner_has_api_key = explicit_store_true
                && multi.matched.iter().any(|(uid, _, _, _)| {
                    view.upstreams_snapshot()
                        .iter()
                        .find(|record| record.id == *uid)
                        .is_none_or(|record| record.kind == StorageUpstreamKind::OpenaiApiKey)
                });
            let reconcile_requires_api_key = !ctx.codex_backend
                && (!ctx.compat_api_key_only_features.is_empty() || multi_owner_has_api_key);
            let api_key_pool: Vec<UpstreamCandidate>;
            let owner_check_pool: &[UpstreamCandidate] = if reconcile_requires_api_key {
                api_key_pool = candidates
                    .iter()
                    .filter(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey)
                    .cloned()
                    .collect();
                &api_key_pool
            } else {
                &candidates
            };
            let canonical_model_for_block = ctx.canonical_model_id.clone();
            let is_blocked = |candidate: &UpstreamCandidate| {
                self.is_upstream_degraded_or_rate_limited(
                    candidate.upstream_id,
                    now_unix_secs,
                    now_unix_millis,
                ) || (has_sub_pref
                    && subscription_hard_blocked(
                        canonical_model_for_block.as_str(),
                        candidate,
                        now_unix_millis,
                    ))
            };
            let Some(original_body) = body_view.parsed.as_ref().ok().cloned() else {
                let failure = RequestAffinityFailure {
                    status: StatusCode::BAD_REQUEST,
                    error_type: "invalid_request_error",
                    message: MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE,
                };
                if let Some(o) = observer.as_ref() {
                    o.terminate_failure(InternalFailure {
                        status: failure.status,
                        error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                        error: InternalError {
                            stage: InternalErrorStage::Storage,
                            kind: InternalErrorKind::Unavailable,
                            message: Some(failure.message.to_owned()),
                        },
                    });
                }
                return Ok(failure.response(request_capability));
            };
            let plan = plan_reconciled_openai_reasoning_owners(
                multi,
                &original_body,
                owner_check_pool,
                is_blocked,
            );
            let mut probe_errors = Vec::new();
            let mut last_probe_failure: Option<FilterPipelineFailure> = None;

            for &(owner_id, owner_epoch) in &plan.healthy_owners {
                let Some(owner_candidate) = owner_check_pool
                    .iter()
                    .find(|candidate| candidate.upstream_id == owner_id)
                else {
                    continue;
                };
                let stale = stale_digests_for_owner(&plan.matched, owner_id);
                let preserve = mode.preserves_on_oauth();
                let rewrite = if preserve {
                    None
                } else {
                    let Some(rewrite) =
                        stripped_reasoning_context(&ctx, &original_body, Some(&stale))
                    else {
                        continue;
                    };
                    Some(rewrite)
                };
                let mut probe_result = execute_filter_pipeline(
                    filters,
                    now_unix_millis,
                    rewrite.as_ref().map_or(&ctx, |(ctx, _)| ctx),
                    &principal,
                    vec![owner_candidate.clone()],
                );
                if let Some(failure) = probe_result.failure.take() {
                    probe_errors.append(&mut probe_result.internal_errors);
                    last_probe_failure.get_or_insert(failure);
                    continue;
                }
                probe_result
                    .candidates
                    .retain(|candidate| candidate.upstream_id == owner_id);
                if probe_result.candidates.is_empty() {
                    probe_errors.append(&mut probe_result.internal_errors);
                    continue;
                }
                let resolved = RequestAffinityResolution {
                    target_upstream_id: owner_id,
                    owner_epoch,
                    pending_keys: plan.pending_keys.clone(),
                };
                if let Some((new_ctx, stripped)) = rewrite {
                    ctx = new_ctx;
                    body_view.parsed = Ok(Arc::new(stripped));
                }
                let mut retry_digests = if preserve { stale } else { HashSet::new() };
                if self.config.unknown_openai_reasoning
                    == cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
                {
                    retry_digests.extend(collect_openai_pending_reasoning_digests(
                        request_capability,
                        &original_body,
                        &resolved.pending_keys,
                    ));
                }
                if !retry_digests.is_empty() {
                    unknown_reasoning_recovery = HttpUnknownReasoningRecovery::PendingOnOwner {
                        pending_reasoning_digests: retry_digests,
                    };
                }
                tracing::warn!(
                    chosen_upstream_id = %resolved.target_upstream_id,
                    preserved = preserve,
                    model = %ctx.canonical_model_id,
                    "reconciled multi-owner HTTP OpenAI encrypted reasoning request"
                );
                request_affinity = Some(resolved);
                if !probe_errors.is_empty() {
                    let mut combined = std::mem::take(&mut probe_errors);
                    combined.append(&mut probe_result.internal_errors);
                    probe_result.internal_errors = combined;
                }
                precomputed_pipeline_result = Some(probe_result);
                break;
            }

            let allow_all_stripped_fallback = self.config.unknown_openai_reasoning
                != cc_lb_domain::UnknownOpenaiReasoningPolicy::FailClosed
                || plan.pending_keys.is_empty();
            if precomputed_pipeline_result.is_none() && allow_all_stripped_fallback {
                let healthy_matched_ids: HashSet<Uuid> =
                    plan.healthy_owners.iter().map(|(id, _)| *id).collect();
                let replacement_pool: Vec<UpstreamCandidate> = owner_check_pool
                    .iter()
                    .filter(|candidate| {
                        !is_blocked(candidate)
                            && !healthy_matched_ids.contains(&candidate.upstream_id)
                    })
                    .cloned()
                    .collect();
                if let Some(OpenaiReasoningReplacement {
                    result: mut fallback_result,
                    rewritten,
                    ..
                }) = probe_openai_reasoning_replacement(
                    filters,
                    now_unix_millis,
                    &ctx,
                    &principal,
                    &original_body,
                    replacement_pool,
                    mode,
                    false,
                ) {
                    if let Some(failure) = fallback_result.failure.take() {
                        probe_errors.append(&mut fallback_result.internal_errors);
                        last_probe_failure.get_or_insert(failure);
                    } else if !fallback_result.candidates.is_empty() {
                        if let Some((fallback_ctx, stripped)) = rewritten {
                            ctx = fallback_ctx;
                            body_view.parsed = Ok(Arc::new(stripped));
                            unknown_reasoning_recovery = HttpUnknownReasoningRecovery::None;
                        } else {
                            portable_replacement = Some((plan.latest_owner.0, mode));
                            portable_pending_keys.clone_from(&plan.pending_keys);
                            unknown_reasoning_recovery = HttpUnknownReasoningRecovery::PortablePeer;
                        }
                        request_affinity = None;
                        if !probe_errors.is_empty() {
                            let mut combined = std::mem::take(&mut probe_errors);
                            combined.append(&mut fallback_result.internal_errors);
                            fallback_result.internal_errors = combined;
                        }
                        precomputed_pipeline_result = Some(fallback_result);
                        tracing::warn!(
                            owner_upstream_id = %plan.latest_owner.0,
                            owner_quota_exhausted = true,
                            model = %ctx.canonical_model_id,
                            preserved = portable_replacement.is_some(),
                            "failing over HTTP OpenAI encrypted reasoning request from unavailable owners"
                        );
                    } else {
                        probe_errors.append(&mut fallback_result.internal_errors);
                    }
                }
            }

            if precomputed_pipeline_result.is_none() {
                for &(owner_id, owner_epoch) in &plan.blocked_owners {
                    let Some(owner_candidate) = owner_check_pool
                        .iter()
                        .find(|candidate| candidate.upstream_id == owner_id)
                    else {
                        continue;
                    };
                    let stale = stale_digests_for_owner(&plan.matched, owner_id);
                    let preserve = mode.preserves_on_oauth();
                    let rewrite = if preserve {
                        None
                    } else {
                        let Some(rewrite) =
                            stripped_reasoning_context(&ctx, &original_body, Some(&stale))
                        else {
                            continue;
                        };
                        Some(rewrite)
                    };
                    let mut probe_result = execute_filter_pipeline(
                        filters,
                        now_unix_millis,
                        rewrite.as_ref().map_or(&ctx, |(ctx, _)| ctx),
                        &principal,
                        vec![owner_candidate.clone()],
                    );
                    if let Some(failure) = probe_result.failure.take() {
                        probe_errors.append(&mut probe_result.internal_errors);
                        last_probe_failure.get_or_insert(failure);
                        continue;
                    }
                    probe_result
                        .candidates
                        .retain(|candidate| candidate.upstream_id == owner_id);
                    if probe_result.candidates.is_empty() {
                        probe_errors.append(&mut probe_result.internal_errors);
                        continue;
                    }
                    let resolved = RequestAffinityResolution {
                        target_upstream_id: owner_id,
                        owner_epoch,
                        pending_keys: plan.pending_keys.clone(),
                    };
                    if let Some((new_ctx, stripped)) = rewrite {
                        ctx = new_ctx;
                        body_view.parsed = Ok(Arc::new(stripped));
                    }
                    let mut retry_digests = if preserve { stale } else { HashSet::new() };
                    if self.config.unknown_openai_reasoning
                        == cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid
                    {
                        retry_digests.extend(collect_openai_pending_reasoning_digests(
                            request_capability,
                            &original_body,
                            &resolved.pending_keys,
                        ));
                    }
                    if !retry_digests.is_empty() {
                        unknown_reasoning_recovery = HttpUnknownReasoningRecovery::PendingOnOwner {
                            pending_reasoning_digests: retry_digests,
                        };
                    }
                    tracing::warn!(
                        chosen_upstream_id = %resolved.target_upstream_id,
                        preserved = preserve,
                        model = %ctx.canonical_model_id,
                        "reconciled multi-owner HTTP OpenAI encrypted reasoning request"
                    );
                    request_affinity = Some(resolved);
                    if !probe_errors.is_empty() {
                        let mut combined = std::mem::take(&mut probe_errors);
                        combined.append(&mut probe_result.internal_errors);
                        probe_result.internal_errors = combined;
                    }
                    precomputed_pipeline_result = Some(probe_result);
                    break;
                }
            }

            if precomputed_pipeline_result.is_none() {
                if let Some(failure) = last_probe_failure {
                    let mut err_result = FilterPipelineResult {
                        candidates: Vec::new(),
                        internal_errors: probe_errors,
                        failure: None,
                        stages: Vec::new(),
                    };
                    return Ok(self.filter_pipeline_failure_response(
                        request_capability,
                        router_pipeline.terminal.clone(),
                        &mut err_result,
                        failure,
                        &route_span,
                        observer.as_ref(),
                    ));
                }
                request_affinity = Some(RequestAffinityResolution {
                    target_upstream_id: plan.latest_owner.0,
                    owner_epoch: plan.latest_owner.1,
                    pending_keys: plan.pending_keys,
                });
                precomputed_pipeline_result = Some(FilterPipelineResult {
                    candidates: Vec::new(),
                    internal_errors: probe_errors,
                    failure: None,
                    stages: Vec::new(),
                });
            }
        }
        if precomputed_pipeline_result.is_none() && request_affinity.is_none() && !ctx.codex_backend
        {
            retain_api_key_candidates(&mut candidates, &ctx.compat_api_key_only_features);
            if request_kind == RequestKind::OpenaiAudioTranscriptions
                && ctx.openai_oauth_compat.is_some_and(|policy| {
                    policy.transcription == cc_lb_domain::EnabledOrDisabled::Disabled
                })
            {
                candidates
                    .retain(|candidate| candidate.kind != cc_lb_domain::UpstreamKind::OpenaiOauth);
            }
        }
        // A routing filter can select one OAuth winner while leaving an API
        // key eligible for failover. Classify the pool before that narrowing.
        let oauth_only_unestablished_pool = matches!(
            &unknown_reasoning_recovery,
            HttpUnknownReasoningRecovery::Unestablished { mode, .. }
                if mode.preserves_on_oauth()
        ) && !candidates.is_empty()
            && candidates
                .iter()
                .all(|candidate| candidate.kind == CandidateUpstreamKind::OpenaiOauth);
        if !oauth_only_unestablished_pool
            && matches!(
                &unknown_reasoning_recovery,
                HttpUnknownReasoningRecovery::Unestablished {
                    mode: OpenaiReasoningFailover::OauthOnly,
                    ..
                }
            )
        {
            let failure = RequestAffinityFailure {
                status: StatusCode::CONFLICT,
                error_type: "api_error",
                message: UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE,
            };
            if let Some(o) = observer.as_ref() {
                o.terminate_failure(InternalFailure {
                    status: failure.status,
                    error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    error: InternalError {
                        stage: InternalErrorStage::Storage,
                        kind: InternalErrorKind::Unavailable,
                        message: Some(failure.message.to_owned()),
                    },
                });
            }
            return Ok(failure.response(request_capability));
        }
        let owner_reasoning_failover_mode = request_affinity.as_ref().and_then(|affinity| {
            if request_capability.provider() != Provider::Openai
                || self.config.unavailable_openai_reasoning_owner
                    != cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
                || (self.config.unknown_openai_reasoning
                    == cc_lb_domain::UnknownOpenaiReasoningPolicy::FailClosed
                    && !affinity.pending_keys.is_empty())
            {
                return None;
            }
            without_strip_for_key_stopped_owners(
                &view,
                [affinity.target_upstream_id],
                openai_reasoning_owner_failover_mode(
                    request_capability,
                    body_view.value()?,
                    recorded_openai_oauth(&view, affinity.target_upstream_id),
                ),
            )
        });
        let ineligible_reasoning_fallback_pool = if let Some(affinity) = request_affinity.as_ref()
            && let Some(mode) = owner_reasoning_failover_mode
        {
            let owner_is_api_key = explicit_store_true
                && view
                    .upstreams_snapshot()
                    .iter()
                    .find(|record| record.id == affinity.target_upstream_id)
                    .is_none_or(|record| record.kind == StorageUpstreamKind::OpenaiApiKey);
            let mut pool = candidates.clone();
            pool.retain(|candidate| candidate.upstream_id != affinity.target_upstream_id);
            if !ctx.codex_backend {
                if !ctx.compat_api_key_only_features.is_empty()
                    || multi_owner_has_api_key
                    || owner_is_api_key
                {
                    pool.retain(|candidate| {
                        candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey
                    });
                }
                if request_kind == RequestKind::OpenaiAudioTranscriptions
                    && ctx.openai_oauth_compat.is_some_and(|policy| {
                        policy.transcription == cc_lb_domain::EnabledOrDisabled::Disabled
                    })
                {
                    pool.retain(|candidate| {
                        candidate.kind != cc_lb_domain::UpstreamKind::OpenaiOauth
                    });
                }
            }
            Some((affinity.target_upstream_id, pool, mode))
        } else {
            None
        };
        let xai_target_host =
            crate::xai::request::xai_operation_target_host(request_capability, false, &xai_facts);
        if precomputed_pipeline_result.is_none()
            && xai_target_host == crate::xai::request::XaiTargetHost::ApiHost
        {
            if xai_facts.has_external_resource_ref() {
                candidates.retain(crate::xai::request::xai_candidate_host_eligible);
            } else {
                candidates.retain(crate::xai::request::xai_candidate_api_host_eligible);
            }
        }
        if precomputed_pipeline_result.is_none()
            && let Some(affinity) = request_affinity.as_ref()
        {
            candidates.retain(|candidate| candidate.upstream_id == affinity.target_upstream_id);
        }
        let xai_single_owner = precomputed_pipeline_result.is_none()
            && request_affinity.is_none()
            && xai_facts.has_external_resource_ref();
        if xai_single_owner {
            let potential_owners =
                Self::xai_potential_external_resource_owners(&view, &principal.id, request_kind);
            if potential_owners.is_empty() {
                route_span.record("cc_lb.route.outcome", "error");
                route_span.record("otel.status_code", "ERROR");
                route_span.record("error.type", error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER);
                if let Some(o) = observer.as_ref() {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                        routing_trace: None,
                    });
                    o.terminate_failure(InternalFailure {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        error_code: error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                        error: InternalError {
                            stage: InternalErrorStage::RouterFilter,
                            kind: InternalErrorKind::Unavailable,
                            message: Some(XAI_NO_HOST_ELIGIBLE_OWNER_MESSAGE.to_owned()),
                        },
                    });
                }
                return Ok(provider_error_response(
                    request_capability,
                    StatusCode::SERVICE_UNAVAILABLE,
                    error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                    XAI_NO_HOST_ELIGIBLE_OWNER_MESSAGE,
                    None,
                ));
            }
            if potential_owners.len() > 1 {
                route_span.record("cc_lb.route.outcome", "error");
                route_span.record("otel.status_code", "ERROR");
                route_span.record("error.type", error_codes::UPSTREAM_AFFINITY_UNAVAILABLE);
                if let Some(o) = observer.as_ref() {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                        routing_trace: None,
                    });
                    o.terminate_failure(InternalFailure {
                        status: StatusCode::CONFLICT,
                        error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                        error: InternalError {
                            stage: InternalErrorStage::RouterFilter,
                            kind: InternalErrorKind::Unavailable,
                            message: Some(XAI_SINGLE_OWNER_AMBIGUOUS_MESSAGE.to_owned()),
                        },
                    });
                }
                return Ok(provider_error_response(
                    request_capability,
                    StatusCode::CONFLICT,
                    error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    XAI_SINGLE_OWNER_AMBIGUOUS_MESSAGE,
                    None,
                ));
            }
            let sole_owner = potential_owners[0];
            candidates.retain(|candidate| candidate.upstream_id == sole_owner);
        } else if precomputed_pipeline_result.is_none()
            && request_affinity.is_none()
            && xai_facts.store_true
            && candidates.is_empty()
        {
            route_span.record("cc_lb.route.outcome", "error");
            route_span.record("otel.status_code", "ERROR");
            route_span.record("error.type", error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER);
            if let Some(o) = observer.as_ref() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                    event_id: o.event_id().to_owned(),
                    result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                    routing_trace: None,
                });
                o.terminate_failure(InternalFailure {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    error_code: error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                    error: InternalError {
                        stage: InternalErrorStage::RouterFilter,
                        kind: InternalErrorKind::Unavailable,
                        message: Some(XAI_STORE_NO_HOST_ELIGIBLE_MESSAGE.to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::SERVICE_UNAVAILABLE,
                error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                XAI_STORE_NO_HOST_ELIGIBLE_MESSAGE,
                None,
            ));
        }
        // Account-owned OpenAI resources (files, batches, stored responses with no
        // recorded owner, …) live in one API account. Route them only when exactly
        // one OpenAI API-key upstream can own them; never guess between accounts.
        let openai_single_owner = precomputed_pipeline_result.is_none()
            && request_affinity.is_none()
            && matches!(
                request_kind,
                RequestKind::OpenaiAccountOwned | RequestKind::OpenaiStoredResponse
            );
        // A list exposes one account. Never guess which one the caller means.
        let muse_single_owner = request_affinity.is_none()
            && crate::muse::listing::listed_kind(request_capability, &ctx.method, &ctx.path)
                .is_some();
        if openai_single_owner && candidates.is_empty() {
            if let Some(o) = observer.as_ref() {
                o.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
            }
            return Ok(unsupported_operation_response(
                ctx.provider_scope,
                &ctx.method,
                &ctx.path,
            ));
        }
        if (openai_single_owner || muse_single_owner) && candidates.len() > 1 {
            let message = if muse_single_owner {
                MUSE_SINGLE_OWNER_AMBIGUOUS_MESSAGE
            } else {
                SINGLE_OWNER_AMBIGUOUS_MESSAGE
            };
            route_span.record("cc_lb.route.outcome", "error");
            route_span.record("otel.status_code", "ERROR");
            route_span.record("error.type", error_codes::UPSTREAM_AFFINITY_UNAVAILABLE);
            if let Some(o) = observer.as_ref() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                    event_id: o.event_id().to_owned(),
                    result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                    routing_trace: None,
                });
                o.terminate_failure(InternalFailure {
                    status: StatusCode::CONFLICT,
                    error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    error: InternalError {
                        stage: InternalErrorStage::RouterFilter,
                        kind: InternalErrorKind::Unavailable,
                        message: Some(message.to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::CONFLICT,
                error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                message,
                None,
            ));
        }
        // Principal-scoped union response for OpenAI OAuth / Codex model
        // catalog GETs when at least one eligible OAuth upstream has a fresh
        // cached snapshot. Runs strictly after authentication (`&Authenticated`)
        // and principal authorization, and never reuses a single upstream ETag.
        let has_extra_catalog_query_params = ctx.query.as_deref().is_some_and(|q| {
            q.split('&')
                .filter(|part| !part.is_empty())
                .any(|part| !part.starts_with("client_version="))
        });
        let codex_catalog_eligible_oauth_ids: Vec<Uuid> = if precomputed_pipeline_result.is_none()
            && request_affinity.is_none()
            && request_capability == ProviderCapability::OpenaiModels
            && ctx.method == http::Method::GET
            && !has_extra_catalog_query_params
            && !candidates.is_empty()
            && (ctx.codex_backend
                || candidates
                    .iter()
                    .all(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth))
        {
            candidates
                .iter()
                .filter(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth)
                .map(|candidate| candidate.upstream_id)
                .collect()
        } else {
            Vec::new()
        };
        if !codex_catalog_eligible_oauth_ids.is_empty() {
            let now_unix_secs = unix_secs(self.clock.now());
            let merged_catalog = view
                .codex_model_catalog_cache
                .read()
                .union_codex_catalog(&codex_catalog_eligible_oauth_ids, now_unix_secs);
            if let Some(merged_catalog) = merged_catalog {
                let principal_id = principal.id.clone();
                let is_model_allowed =
                    |model: &str| view.principal_view.is_model_allowed(&principal_id, model);
                let is_codex_wire = ctx.codex_backend
                    || crate::openai_compat::models::is_codex_catalog_query(ctx.query.as_deref());
                let (status, body_bytes) = if is_codex_wire {
                    let filtered = crate::openai_compat::models::codex_model_list(
                        &merged_catalog,
                        &is_model_allowed,
                    )
                    .unwrap_or_else(|| serde_json::json!({ "models": [] }));
                    (
                        StatusCode::OK,
                        serde_json::to_vec(&filtered)
                            .unwrap_or_else(|_| b"{\"models\":[]}".to_vec()),
                    )
                } else if ctx.path == "/v1/models" {
                    let public = crate::openai_compat::models::public_model_list(
                        &merged_catalog,
                        &is_model_allowed,
                    )
                    .unwrap_or_else(|| serde_json::json!({ "object": "list", "data": [] }));
                    (
                        StatusCode::OK,
                        serde_json::to_vec(&public)
                            .unwrap_or_else(|_| b"{\"object\":\"list\",\"data\":[]}".to_vec()),
                    )
                } else {
                    let id = ctx.path.rsplit('/').next().unwrap_or_default();
                    if !is_model_allowed(id) {
                        (
                            StatusCode::NOT_FOUND,
                            crate::openai_compat::models::model_not_found_body(id),
                        )
                    } else if let Some(public) = crate::openai_compat::models::public_model(
                        &merged_catalog,
                        id,
                        &is_model_allowed,
                    ) {
                        (
                            StatusCode::OK,
                            serde_json::to_vec(&public).unwrap_or_else(|_| b"{}".to_vec()),
                        )
                    } else {
                        (
                            StatusCode::NOT_FOUND,
                            crate::openai_compat::models::model_not_found_body(id),
                        )
                    }
                };
                if let Some(o) = observer.as_ref() {
                    o.terminate_local(TerminalClassification::local(status));
                }
                let response = Response::builder()
                    .status(status)
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body_bytes))
                    .unwrap_or_else(|_| Response::new(Body::empty()));
                return Ok(response);
            }
        }
        let listing_page = (request_capability == ProviderCapability::GeminiModels)
            .then(|| {
                vertex_location::ListingPage::from_request(
                    &ctx.method,
                    &ctx.path,
                    ctx.query.as_deref(),
                )
            })
            .flatten();
        // A merged listing continues only on the upstream that started it.
        if let Some(Ok(cursor)) = listing_page.as_ref().and_then(|page| page.cursor.as_ref())
            && candidates
                .iter()
                .any(|candidate| candidate.upstream_id == cursor.upstream_id)
        {
            candidates.retain(|candidate| candidate.upstream_id == cursor.upstream_id);
        }
        if precomputed_pipeline_result.is_none()
            && request_affinity.is_none()
            && let Some(pool) = exhausted_pool(
                filters,
                &ctx.method,
                &ctx.canonical_model_id,
                &candidates,
                now_unix_millis,
            )
            && (ctx.codex_backend
                || request_capability.provider() != Provider::Openai
                || self
                    .prepare_for_chatgpt_subscription(
                        auth,
                        &ctx,
                        body_view.value(),
                        request_capability,
                    )
                    .await
                    .is_ok())
        {
            route_span.record("cc_lb.route.outcome", "error");
            route_span.record("otel.status_code", "ERROR");
            route_span.record("error.type", error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER);
            self.emit_routing_failure_event(
                observer.as_ref(),
                StatusCode::TOO_MANY_REQUESTS,
                &subscription_pool_exhausted_message(pool.reset_after_secs),
                None,
            );
            return Ok(subscription_pool_exhausted_response(
                request_capability,
                pool,
                now_unix_secs,
            ));
        }
        if request_kind.provider() == Provider::Muse
            && request_affinity.is_none()
            && ctx.method == Method::POST
        {
            crate::muse::retain_quota_available(
                &mut candidates,
                &ctx.canonical_model_id,
                now_unix_millis,
            );
        }
        let counts_for_health_recovery = request_capability.counts_for_health_recovery()
            && !(request_capability == ProviderCapability::OpenaiResponses
                && body_view.value().is_some_and(is_openai_prewarm_request));
        let mut http_in_panic_mode = false;
        let mut pipeline_result = if let Some(precomputed) = precomputed_pipeline_result.take() {
            precomputed
        } else {
            let mut degraded_fallback: Vec<cc_lb_domain::UpstreamCandidate> = Vec::new();
            let model_cooldowns = routing::gemini_cooldowns(
                &self.availability,
                &view,
                &mut vertex_locations,
                now_unix_secs,
                request_kind,
                &ctx,
                &candidates,
            );
            let model_cooldown_ms = |candidate: &UpstreamCandidate| {
                model_cooldowns
                    .get(&candidate.upstream_id)
                    .copied()
                    .unwrap_or(0)
            };
            if request_affinity.is_none()
                && !candidates.is_empty()
                && (!self.availability.is_fast_all_healthy() || !model_cooldowns.is_empty())
            {
                let partitioned = self.availability.partition_candidates_with_cooldowns(
                    candidates,
                    |candidate| candidate.upstream_id,
                    counts_for_health_recovery,
                    model_cooldown_ms,
                );
                http_in_panic_mode = partitioned.panic_mode;
                if !http_in_panic_mode {
                    degraded_fallback = partitioned.degraded;
                }
                candidates = partitioned.selected;
            }
            let mut soft_prefer_fallback = if request_affinity.is_none() {
                let fallback = eligibility.prefer(&mut candidates, |candidate| {
                    model_cooldown_ms(candidate) == 0
                        && !self.is_upstream_degraded_or_rate_limited(
                            candidate.upstream_id,
                            now_unix_secs,
                            now_unix_millis,
                        )
                        && (!has_sub_pref
                            || !subscription_hard_blocked(
                                &ctx.canonical_model_id,
                                candidate,
                                now_unix_millis,
                            ))
                });
                let tier_fallback = prefer_gemini_service_tier(
                    request_kind,
                    &ctx.canonical_model_id,
                    ctx.requested_service_tier.as_deref(),
                    &mut candidates,
                );
                fallback.or(tier_fallback)
            } else {
                None
            };
            if request_affinity.is_none()
                && request_kind.provider() == cc_lb_domain::Provider::Openai
            {
                let has_sub_pref = filters
                    .iter()
                    .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID);
                let now_unix_millis =
                    u64::try_from(cc_lb_clock::unix_millis(self.clock.now())).unwrap_or(u64::MAX);
                let now_unix_secs = now_unix_millis / 1_000;
                let before_len = candidates.len();
                let pre_narrow = candidates.clone();
                candidates = if request_capability == ProviderCapability::OpenaiModels {
                    self::routing::apply_codex_models_cold_start_prefer(
                        &view,
                        candidates,
                        now_unix_secs,
                        |candidate| {
                            !has_sub_pref
                                || !subscription_hard_blocked(
                                    ctx.canonical_model_id.as_str(),
                                    candidate,
                                    now_unix_millis,
                                )
                        },
                    )
                } else {
                    self::routing::apply_codex_model_tier_soft_prefer(
                        &view,
                        candidates,
                        ctx.canonical_model_id.as_str(),
                        ctx.requested_service_tier.as_deref(),
                        now_unix_secs,
                        |candidate| {
                            !has_sub_pref
                                || !subscription_hard_blocked(
                                    ctx.canonical_model_id.as_str(),
                                    candidate,
                                    now_unix_millis,
                                )
                        },
                    )
                };
                if candidates.len() < before_len {
                    soft_prefer_fallback.get_or_insert(pre_narrow);
                }
            }
            let mut result = if http_in_panic_mode {
                run_panic_filter_pipeline(filters, now_unix_millis, &ctx, &principal, candidates)
            } else {
                execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, candidates)
            };
            if result.failure.is_none()
                && result.candidates.is_empty()
                && let Some(full_pool) = soft_prefer_fallback
            {
                result = if http_in_panic_mode {
                    run_panic_filter_pipeline(filters, now_unix_millis, &ctx, &principal, full_pool)
                } else {
                    execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, full_pool)
                };
            }
            if !http_in_panic_mode
                && !degraded_fallback.is_empty()
                && result.failure.is_none()
                && result.candidates.is_empty()
            {
                let panic_part = self.availability.partition_candidates_with_cooldowns(
                    degraded_fallback,
                    |candidate| candidate.upstream_id,
                    counts_for_health_recovery,
                    model_cooldown_ms,
                );
                http_in_panic_mode = panic_part.panic_mode;
                result = run_panic_filter_pipeline(
                    filters,
                    now_unix_millis,
                    &ctx,
                    &principal,
                    panic_part.selected,
                );
            }
            if let Some(failure) = result.failure.take() {
                return Ok(self.filter_pipeline_failure_response(
                    request_capability,
                    router_pipeline.terminal.clone(),
                    &mut result,
                    failure,
                    &route_span,
                    observer.as_ref(),
                ));
            }
            result
        };
        // Hard affinity: provider-owned state lives on exactly one upstream.
        // Filters may only narrow the candidate set; if they (or the eligible
        // candidate set itself) exclude the owner, the request cannot be
        // served anywhere else, so fail with an explicit affinity error rather
        // than a generic routing miss (unless ineligible-owner reasoning
        // failover applies and another eligible OpenAI upstream exists).
        if let Some(affinity) = request_affinity.as_ref() {
            pipeline_result
                .candidates
                .retain(|candidate| candidate.upstream_id == affinity.target_upstream_id);
        }
        let owner_quota_exhausted = request_affinity.as_ref().is_some_and(|affinity| {
            pipeline_result.candidates.len() == 1
                && pipeline_result.candidates[0].upstream_id == affinity.target_upstream_id
                && (self.is_upstream_degraded_or_rate_limited(
                    affinity.target_upstream_id,
                    now_unix_secs,
                    now_unix_millis,
                ) || (has_sub_pref
                    && subscription_hard_blocked(
                        ctx.canonical_model_id.as_str(),
                        &pipeline_result.candidates[0],
                        now_unix_millis,
                    )))
        });
        if request_affinity.is_some()
            && (pipeline_result.candidates.is_empty() || owner_quota_exhausted)
            && let Some((owner_id, mut fallback_pool, mode)) = ineligible_reasoning_fallback_pool
        {
            fallback_pool.retain(|candidate| {
                !self.is_upstream_degraded_or_rate_limited(
                    candidate.upstream_id,
                    now_unix_secs,
                    now_unix_millis,
                ) && (!has_sub_pref
                    || !subscription_hard_blocked(
                        ctx.canonical_model_id.as_str(),
                        candidate,
                        now_unix_millis,
                    ))
            });
            if let Some(body) = body_view.value()
                && let Some(OpenaiReasoningReplacement {
                    result: mut fallback_result,
                    rewritten,
                    ..
                }) = probe_openai_reasoning_replacement(
                    filters,
                    now_unix_millis,
                    &ctx,
                    &principal,
                    body,
                    fallback_pool,
                    mode,
                    false,
                )
            {
                if let Some(failure) = fallback_result.failure.take() {
                    if pipeline_result.candidates.is_empty() {
                        if !pipeline_result.internal_errors.is_empty() {
                            let mut combined = std::mem::take(&mut pipeline_result.internal_errors);
                            combined.append(&mut fallback_result.internal_errors);
                            fallback_result.internal_errors = combined;
                        }
                        return Ok(self.filter_pipeline_failure_response(
                            request_capability,
                            router_pipeline.terminal.clone(),
                            &mut fallback_result,
                            failure,
                            &route_span,
                            observer.as_ref(),
                        ));
                    }
                } else if !fallback_result.candidates.is_empty() {
                    let previous_affinity = request_affinity.take();
                    if let Some((fallback_ctx, stripped)) = rewritten {
                        ctx = fallback_ctx;
                        body_view.parsed = Ok(Arc::new(stripped));
                        unknown_reasoning_recovery = HttpUnknownReasoningRecovery::None;
                    } else {
                        portable_replacement = Some((owner_id, mode));
                        if let Some(affinity) = previous_affinity {
                            portable_pending_keys = affinity.pending_keys;
                        }
                        unknown_reasoning_recovery = HttpUnknownReasoningRecovery::PortablePeer;
                    }
                    if !pipeline_result.internal_errors.is_empty() {
                        let mut combined = std::mem::take(&mut pipeline_result.internal_errors);
                        combined.append(&mut fallback_result.internal_errors);
                        fallback_result.internal_errors = combined;
                    }
                    pipeline_result = fallback_result;
                    tracing::warn!(
                        owner_upstream_id = %owner_id,
                        owner_quota_exhausted,
                        model = %ctx.canonical_model_id,
                        preserved = portable_replacement.is_some(),
                        "failing over HTTP OpenAI encrypted reasoning request from unavailable owner"
                    );
                }
            }
        }
        let mut pending_request_keys = request_affinity
            .as_ref()
            .map(|affinity| affinity.pending_keys.clone())
            .unwrap_or(portable_pending_keys);
        let mut single_unestablished_probe = false;
        let mut portable_unestablished_probe = false;
        if !pipeline_result.candidates.is_empty()
            && let HttpUnknownReasoningRecovery::Unestablished { unknown_keys, .. } =
                &mut unknown_reasoning_recovery
        {
            if oauth_only_unestablished_pool {
                pending_request_keys = std::mem::take(unknown_keys);
                unknown_reasoning_recovery = HttpUnknownReasoningRecovery::PortablePeer;
                portable_unestablished_probe = true;
            } else if pipeline_result.candidates.len() > 1 {
                if let Some(stripped) = body_view
                    .value()
                    .and_then(|value| strip_openai_reasoning_encrypted_items(value, None))
                    && let Ok(bytes) = serde_json::to_vec(&stripped)
                {
                    ctx.body_bytes = Bytes::from(bytes);
                    rewrite_json_request_body_headers(
                        &mut ctx.downstream_headers,
                        ctx.body_bytes.len(),
                    );
                    body_view.parsed = Ok(Arc::new(stripped));
                }
                unknown_reasoning_recovery = HttpUnknownReasoningRecovery::None;
                pending_request_keys.clear();
            } else {
                pending_request_keys = std::mem::take(unknown_keys);
                single_unestablished_probe = true;
            }
        }
        if let Some(o) = observer.as_ref() {
            for error in pipeline_result.internal_errors.drain(..) {
                o.record_internal_error(error);
            }
        }
        let session_hint_keys = collect_http_session_hint_keys(
            request_capability,
            body_view.value(),
            &ctx.downstream_headers,
            cache_metadata.observed_session_id.as_deref(),
        );
        let hint_provider = request_capability.provider();
        let hinted_candidate = if matches!(
            hint_provider,
            Provider::Xai | Provider::Gemini | Provider::Muse
        ) && request_affinity.is_none()
            && pipeline_result.candidates.len() > 1
            && !session_hint_keys.is_empty()
        {
            let ttl_secs = self.config.upstream_affinity_ttl.as_secs();
            session_hint_keys
                .iter()
                .find_map(|key| {
                    self.openai_session_hint.lookup_for_provider(
                        hint_provider,
                        &principal.id,
                        key,
                        now_unix_secs,
                        ttl_secs,
                    )
                })
                .and_then(|hinted_id| {
                    pipeline_result.candidates.iter().find(|candidate| {
                        candidate.upstream_id == hinted_id
                            && !self.is_upstream_degraded_or_rate_limited(
                                candidate.upstream_id,
                                now_unix_secs,
                                now_unix_millis,
                            )
                    })
                })
        } else {
            None
        };
        let terminal_decision = match hinted_candidate {
            Some(hinted) => self.select_terminal_upstream(
                router_pipeline.terminal.clone(),
                std::slice::from_ref(hinted),
            ),
            None => self.select_http_terminal(
                filters,
                router_pipeline.terminal.clone(),
                &mut pipeline_result.candidates,
                &gemini_matches,
                !session_hint_keys.is_empty(),
                now_unix_millis,
                // Selection already dropped cooling candidates or kept a single one.
                &HashMap::new(),
            ),
        };
        route_span.record(
            "cc_lb.route.candidate_count",
            numeric_attribute(Some(pipeline_result.candidates.len() as u64)).as_value(),
        );
        if request_affinity.is_some() && pipeline_result.candidates.is_empty() {
            route_span.record("cc_lb.route.outcome", "error");
            route_span.record("otel.status_code", "ERROR");
            route_span.record("error.type", error_codes::UPSTREAM_AFFINITY_UNAVAILABLE);
            if let Some(o) = observer.as_ref() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                    event_id: o.event_id().to_owned(),
                    result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                    routing_trace: Some(pipeline_result.routing_trace(terminal_decision.clone())),
                });
                o.terminate_failure(InternalFailure {
                    status: StatusCode::CONFLICT,
                    error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    error: InternalError {
                        stage: InternalErrorStage::RouterFilter,
                        kind: InternalErrorKind::Unavailable,
                        message: Some(UPSTREAM_AFFINITY_TARGET_INELIGIBLE_MESSAGE.to_owned()),
                    },
                });
            }
            return Ok(provider_error_response(
                request_capability,
                StatusCode::CONFLICT,
                error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                UPSTREAM_AFFINITY_TARGET_INELIGIBLE_MESSAGE,
                None,
            ));
        }
        if pipeline_result.candidates.is_empty() {
            route_span.record("cc_lb.route.outcome", "error");
            route_span.record("otel.status_code", "ERROR");
            route_span.record("error.type", error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER);
            let message = "no upstream candidates remain after routing filters";
            self.emit_routing_failure_event(
                observer.as_ref(),
                StatusCode::SERVICE_UNAVAILABLE,
                message,
                Some(pipeline_result.routing_trace(terminal_decision.clone())),
            );
            let response = provider_error_response(
                request_capability,
                StatusCode::SERVICE_UNAVAILABLE,
                "route_no_upstream_after_filter",
                message,
                None,
            );
            return Ok(response);
        }

        let routed_candidates =
            terminal_candidates(&pipeline_result.candidates, &terminal_decision);

        let resolved_upstream_id = routed_candidates
            .first()
            .expect("routed candidates are non-empty after terminal selection")
            .upstream_id;
        let Some(resolved_record) = view
            .upstreams_snapshot()
            .iter()
            .find(|record| record.id == resolved_upstream_id)
        else {
            route_span.record("cc_lb.route.outcome", "error");
            route_span.record("otel.status_code", "ERROR");
            route_span.record("error.type", error_codes::ROUTE_NOT_CONFIGURED);
            let response = provider_error_response(
                request_capability,
                StatusCode::BAD_GATEWAY,
                "route_not_configured",
                "no upstream route is configured for this request",
                None,
            );
            if let Some(o) = observer.as_ref() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                    event_id: o.event_id().to_owned(),
                    result: Err(cc_lb_lifecycle::RouteFailure::RouteNotConfigured),
                    routing_trace: None,
                });
                o.terminate_failure(InternalFailure {
                    status: StatusCode::BAD_GATEWAY,
                    error_code: error_codes::ROUTE_NOT_CONFIGURED,
                    error: InternalError {
                        stage: InternalErrorStage::Router,
                        kind: InternalErrorKind::ConfigError,
                        message: Some(
                            "router selected an upstream missing from the dynamic view".to_owned(),
                        ),
                    },
                });
            }
            return Ok(response);
        };
        handle_span.record("cc_lb.upstream.name", resolved_record.name.as_str());
        handle_span.record(
            "cc_lb.upstream.id",
            tracing::field::display(resolved_upstream_id),
        );
        let effective_record = vertex_locations
            .effective(resolved_record, now_unix_secs)
            .unwrap_or(resolved_record);
        vertex_locations.begin(effective_record);
        let (route, raw_passthrough_base_url) = match route_for_record(effective_record, cached) {
            Ok(resolved) => resolved,
            Err(reason) => {
                route_span.record("cc_lb.route.outcome", "error");
                route_span.record("otel.status_code", "ERROR");
                route_span.record("error.type", error_codes::ROUTE_NOT_CONFIGURED);
                let response = provider_error_response(
                    request_capability,
                    StatusCode::BAD_GATEWAY,
                    "route_not_configured",
                    "no upstream route is configured for this request",
                    None,
                );
                if let Some(o) = observer.as_ref() {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Err(cc_lb_lifecycle::RouteFailure::RouteNotConfigured),
                        routing_trace: None,
                    });
                    o.terminate_failure(InternalFailure {
                        status: StatusCode::BAD_GATEWAY,
                        error_code: error_codes::ROUTE_NOT_CONFIGURED,
                        error: InternalError {
                            stage: InternalErrorStage::Router,
                            kind: InternalErrorKind::ConfigError,
                            message: Some(reason),
                        },
                    });
                }
                return Ok(response);
            }
        };
        drop(route_guard);
        let route_ms = duration_to_ms(route_start.elapsed());
        route_span.record("cc_lb.route.outcome", "success");
        route_span.record(
            "cc_lb.route.duration_ms",
            numeric_attribute(Some(route_ms)).as_value(),
        );
        let mut routed = RoutedUpstream::new(
            effective_record,
            route,
            raw_passthrough_base_url,
            &pipeline_result,
            terminal_decision,
            selected_cache_matches.remove(&resolved_upstream_id),
            route_ms,
        )
        .with_cache_bundle(cache_metadata.bundles.for_upstream(resolved_record).clone());
        routed.gemini_prediction = gemini_matches.prediction(resolved_upstream_id);

        emit_route_completed(observer.as_ref(), &routed, request_model.as_deref());
        if let Some(page) = listing_page.as_ref()
            && (page.cursor.is_some()
                || !view
                    .vertex_location_records(resolved_upstream_id)
                    .is_empty())
        {
            let listing = (!view
                .vertex_location_records(resolved_upstream_id)
                .is_empty())
            .then(|| {
                view.model_support
                    .vertex_listing(resolved_record, now_unix_secs)
            })
            .flatten();
            let rendered = page.render(resolved_upstream_id, listing.as_ref(), |model| {
                view.principal_view.is_model_allowed(&principal.id, model)
            });
            let response = match rendered {
                Ok(None) => None,
                Ok(Some(body)) => Some(
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&body)
                                .unwrap_or_else(|_| b"{\"models\":[]}".to_vec()),
                        ))
                        .unwrap_or_else(|_| Response::new(Body::empty())),
                ),
                Err(message) => Some(provider_error_response(
                    request_capability,
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    message,
                    None,
                )),
            };
            if let Some(response) = response {
                if let Some(o) = observer.as_ref() {
                    o.terminate_local(TerminalClassification::local(response.status()));
                }
                return Ok(response);
            }
        }
        let chat_fanout_n = (request_capability == ProviderCapability::OpenaiChatCompletions)
            .then(|| {
                body_view
                    .value()
                    .and_then(|value| value.get("n"))
                    .and_then(Value::as_u64)
                    .filter(|n| *n > 1)
                    .map(|n| n.min(8) as usize)
            })
            .flatten();

        let mut active_limit: Option<ActiveLimit> = None;
        let mut reserved: Option<Reserved> = None;

        // Bounded cross-upstream failover. Only failures that happen before
        // the upstream processed the request (credential preparation, signing,
        // 401, 429) move to another upstream; nothing has reached the client
        // yet. Keep an unchanged estimate's hold, or refund it before reserving
        // the next serving bundle's estimate.
        let mut reasoning_owner_failover = if request_affinity.is_some() {
            owner_reasoning_failover_mode
        } else if let Some((_, mode)) = portable_replacement {
            Some(mode)
        } else if portable_unestablished_probe {
            Some(OpenaiReasoningFailover::OauthOnly)
        } else {
            (single_unestablished_probe
                && self.config.unavailable_openai_reasoning_owner
                    == cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover
                && body_view.value().is_some_and(|value| {
                    is_openai_reasoning_owner_failover_eligible(request_capability, value)
                }))
            .then_some(OpenaiReasoningFailover::Strip)
        };
        let single_owner = openai_single_owner || xai_single_owner || muse_single_owner;
        let mut failover = FailoverRouter {
            eligibility,
            locations: vertex_locations,
            view: &view,
            cached,
            router_pipeline: &router_pipeline,
            principal: &principal,
            warm_entries: &warm_entries,
            cache_bundles: &cache_metadata.bundles,
            gemini_prefixes: &cache_metadata.gemini_prefixes,
            native_cache_scores,
            has_session_key: !session_hint_keys.is_empty(),
            request_kind,
            feature_pinned_api_key: (!ctx.compat_api_key_only_features.is_empty()
                && (resolved_record.kind == StorageUpstreamKind::OpenaiApiKey
                    || (!ctx.codex_backend && reasoning_owner_failover.is_some())))
                || (explicit_store_true
                    && (resolved_record.kind == StorageUpstreamKind::OpenaiApiKey
                        || multi_owner_has_api_key)),
            xai_require_api_host: xai_target_host == crate::xai::request::XaiTargetHost::ApiHost,
            grok_replay_team,
            transcription_oauth_disabled: request_kind == RequestKind::OpenaiAudioTranscriptions
                && ctx.openai_oauth_compat.is_some_and(|policy| {
                    policy.transcription == cc_lb_domain::EnabledOrDisabled::Disabled
                }),
            observer: observer.as_ref(),
            handle_span: &handle_span,
            counts_for_health_recovery,
            enabled: !single_owner
                && ((request_affinity.is_none() && !single_unestablished_probe)
                    || reasoning_owner_failover.is_some()
                    || grok_replay_team.is_some()),
            excluded: portable_replacement
                .into_iter()
                .map(|(owner, _)| owner)
                .collect(),
            upstream_attempts: 1,
        };
        let mut attempt_num: u32 = 0;
        let mut first_dispatch: Option<(Instant, u64)> = None;
        let mut attempt_timings = AttemptTimings::default();
        let mut keepalive_shaped_body = None;
        let mut compat_response_plan: Option<CompatResponsePlan>;
        let keepalive_request_started = Arc::new(tokio::sync::OnceCell::new());
        let mut fanout_responses: Option<Vec<FanoutAttemptResponse>>;
        let mut openai_oauth_sent_service_tier: Option<Option<String>>;
        let mut response_transform_directive: ResponseTransformDirective;
        let affinity_owner_epoch_required = matches!(
            request_capability,
            ProviderCapability::GeminiCachedContentsCreate | ProviderCapability::GeminiInteractions
        ) || (request_capability.provider()
            == cc_lb_domain::Provider::Gemini
            && request_affinity.is_some());
        let mut routed_owner_epoch;
        let mut hybrid_unknown_retried = false;
        let mut same_upstream_hybrid_retry = false;
        let mut location_retry = false;
        let mut limit_reserve_ms = None;
        let mut reuse_signer: Option<Arc<dyn Signer>> = None;
        let mut precomputed_usage: Option<UsageCounts> = None;
        let mut overload_already_recorded;
        let (
            mut response,
            dispatch_started,
            dispatch_unix_secs,
            signer,
            attempt_probe_guard,
            attempt_rate_limit,
        ) = 'attempts: loop {
            fanout_responses = None;
            overload_already_recorded = false;
            let mut attempt_probe_guard = counts_for_health_recovery
                .then(|| self.availability.try_begin_probe(routed.route.upstream_id))
                .flatten();
            let attempt_rate_limit = AttemptRateLimit {
                epoch: self.availability.current_rate_limit_epoch(),
                model: (request_capability.provider() == Provider::Gemini)
                    .then(|| routing::gemini_cooldown_key(routed.record, request_kind, &ctx))
                    .flatten(),
            };
            // A failed-over upstream is announced before its signer is built,
            // so a terminal failure here never reports the previous upstream's
            // response status or timings under the new route.
            let is_hybrid_retry = std::mem::take(&mut same_upstream_hybrid_retry);
            // A location retry is announced where a first attempt is, once
            // admission accepted it: a refused one never reaches the provider.
            let is_location_retry = std::mem::take(&mut location_retry);
            let failover_entry =
                failover.upstream_attempts > 1 && !is_hybrid_retry && !is_location_retry;
            if is_location_retry {
                keepalive_shaped_body = None;
                emit_route_completed(observer.as_ref(), &routed, request_model.as_deref());
            }
            if failover_entry {
                keepalive_shaped_body = None;
                announce_attempt(
                    observer.as_ref(),
                    &mut attempt_num,
                    routed.route.upstream_id,
                    &mut attempt_timings,
                    first_dispatch.map(|(dispatch_started, _)| dispatch_started),
                );
                emit_route_completed(observer.as_ref(), &routed, request_model.as_deref());
            }

            routed_owner_epoch = if affinity_owner_epoch_required || muse_operation.is_some() {
                enum EpochLookupFailure {
                    Storage,
                    StaleSnapshot,
                    Conflict,
                }
                let lookup = match self.upstream_affinity_store.as_ref() {
                    // The credential comes from the same snapshot as this epoch.
                    // Storage compares it when a new ID is bound, so Muse needs
                    // no read here. Resolved owners are current in storage; a
                    // different epoch means this snapshot is behind.
                    _ if muse_operation.is_some() => {
                        let epoch = routed.record.owner_epoch;
                        if request_affinity
                            .as_ref()
                            .is_none_or(|affinity| affinity.owner_epoch == epoch)
                        {
                            Ok(epoch)
                        } else {
                            Err(EpochLookupFailure::StaleSnapshot)
                        }
                    }
                    None => Err(EpochLookupFailure::Storage),
                    Some(store) => match store
                        .read_upstream_owner_epoch(routed.route.upstream_id, routed.record.revision)
                        .await
                    {
                        Ok(Some(epoch))
                            if request_affinity
                                .as_ref()
                                .is_none_or(|affinity| affinity.owner_epoch == epoch) =>
                        {
                            Ok(epoch)
                        }
                        Ok(Some(_)) => Err(EpochLookupFailure::Conflict),
                        Ok(None) => Err(EpochLookupFailure::StaleSnapshot),
                        Err(_) => Err(EpochLookupFailure::Storage),
                    },
                };
                match lookup {
                    Ok(epoch) => Some(epoch),
                    Err(failure) => {
                        let status = match failure {
                            EpochLookupFailure::Storage | EpochLookupFailure::StaleSnapshot => {
                                StatusCode::SERVICE_UNAVAILABLE
                            }
                            EpochLookupFailure::Conflict => StatusCode::CONFLICT,
                        };
                        if let Some(o) = observer.as_ref() {
                            o.terminate_failure(InternalFailure {
                                status,
                                error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                                error: InternalError {
                                    stage: InternalErrorStage::Storage,
                                    kind: InternalErrorKind::Unavailable,
                                    message: Some(UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE.to_owned()),
                                },
                            });
                        }
                        return Ok(provider_error_response(
                            request_capability,
                            status,
                            error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                            UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
                            None,
                        ));
                    }
                }
            } else if request_capability == ProviderCapability::XaiResponses
                && routed.record.kind == StorageUpstreamKind::XaiOauth
            {
                Some(
                    view.xai_replay_teams
                        .get(&routed.route.upstream_id)
                        .copied()
                        .map_or(0, cc_lb_control::xai_subscription::replay_epoch),
                )
            } else {
                Some(0)
            };
            let pricing_context =
                cc_lb_pricing::PricingContext::from_upstream_kind(routed.record.kind, None);
            let regional_price = vertex_location::admits_regional_price(&view, routed.record);
            let replacement_request = active_limit.as_ref().and_then(|limit| {
                let capability =
                    classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope);
                let request = body_view.limit_request_for_upstream(
                    &ctx.canonical_model_id,
                    capability,
                    &routed.cache_bundle.cache_breakpoints,
                    use_image_rates_for_admission(capability, &ctx.path),
                    routed.record.kind,
                );
                let multiplier = admission_fanout_multiplier(
                    routed.record.kind,
                    capability,
                    request.fanout_multiplier,
                );
                let tier = if ctx.codex_backend {
                    request.service_tier.clone()
                } else {
                    compat_service_tier_for_upstream(
                        capability.unwrap_or(ProviderCapability::OpenaiResponses),
                        routed.record.kind,
                        request.service_tier.as_deref(),
                        ctx.openai_oauth_compat.as_ref().is_some_and(|policy| {
                            policy.service_tier == cc_lb_domain::CoerceOrReject::Coerce
                        }),
                    )
                };
                (request != limit.request
                    || multiplier != limit.fanout_multiplier
                    || tier != limit.service_tier
                    || pricing_context != limit.pricing_context
                    || regional_price != limit.regional_price)
                    .then_some(request)
            });
            if (!failover_entry && !is_hybrid_retry && !is_location_retry)
                || replacement_request.is_some()
            {
                // Every prior attempt scope has ended. Its pre-processing
                // failure is unbilled, so RAII refunds that hold in full before
                // the replacement is checked; never hold both estimates.
                drop(reserved.take());
                if let Some(o) = observer.as_ref() {
                    o.clear_limit_reservation();
                }
                let limit_reserve_start = Instant::now();
                active_limit = match self
                    .reserve_limit(
                        &principal_view,
                        &ctx,
                        &principal,
                        routed.record,
                        success,
                        pricing_context,
                        regional_price,
                        verified_admission_model.as_deref(),
                        || {
                            replacement_request.unwrap_or_else(|| {
                                body_view.limit_request_for_upstream(
                                    &ctx.canonical_model_id,
                                    classify_provider_capability(
                                        &ctx.method,
                                        &ctx.path,
                                        ctx.provider_scope,
                                    ),
                                    &routed.cache_bundle.cache_breakpoints,
                                    use_image_rates_for_admission(
                                        classify_provider_capability(
                                            &ctx.method,
                                            &ctx.path,
                                            ctx.provider_scope,
                                        ),
                                        &ctx.path,
                                    ),
                                    routed.record.kind,
                                )
                            })
                        },
                    )
                    .await
                {
                    Ok(active_limit) => active_limit,
                    Err(LimitRejectionErr { response, info }) => {
                        let status = response.status();
                        if let Some(o) = observer.as_ref() {
                            // After a failover, retry overhead covers the time
                            // since the first dispatch.
                            let setup_ended = first_dispatch
                                .map_or_else(Instant::now, |(dispatched, _)| dispatched);
                            let proxy_setup_ms =
                                duration_to_ms(setup_ended.saturating_duration_since(started));
                            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                                event_id: o.event_id().to_owned(),
                                decision: cc_lb_lifecycle::LimitDecisionKind::Rejected {
                                    reason: info.error_code.to_owned(),
                                    status: info.status,
                                    subject: info.subject,
                                    request_summary: info.request_summary,
                                    route_summary: info.route_summary,
                                    limit_violation: info.limit_violation,
                                },
                            });
                            o.set_termination_timings(Some(proxy_setup_ms), None, None);
                            if let Some(classification) = info.terminal_classification {
                                o.terminate_local(classification);
                            } else {
                                o.terminate_failure(InternalFailure {
                                    status,
                                    error_code: info.error_code,
                                    error: InternalError {
                                        stage: InternalErrorStage::Router,
                                        kind: InternalErrorKind::Unavailable,
                                        message: Some(info.client_message),
                                    },
                                });
                            }
                        }
                        return Ok(response);
                    }
                };
                // A location retry is retry overhead, not request setup.
                if !is_location_retry {
                    limit_reserve_ms = Some(duration_to_ms(limit_reserve_start.elapsed()));
                }
                let reservation_id = active_limit
                    .as_ref()
                    .and_then(|limit| limit.reservation.as_ref())
                    .map(|reservation| reservation.id().to_owned())
                    .unwrap_or_default();
                if let Some(o) = observer.as_ref() {
                    if let Some(engine) = self.limit_engine.as_ref()
                        && !reservation_id.is_empty()
                    {
                        o.attach_limit_reservation(Arc::clone(engine), reservation_id.clone());
                    }
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                        event_id: o.event_id().to_owned(),
                        decision: cc_lb_lifecycle::LimitDecisionKind::Reserved {
                            reservation_id,
                            amount: active_limit.as_ref().map_or(0, |limit| {
                                limit.request.max_tokens.unwrap_or(0).max(0) as u64
                            }),
                            limit_reserve_ms,
                        },
                    });
                }
                reserved = active_limit
                    .as_mut()
                    .and_then(|limit| limit.reservation.take())
                    .map(|reservation| {
                        AttemptIntent::from_reservation(reservation).into_reserved()
                    });
            }
            let mut signer = if let Some(existing_signer) = reuse_signer.take() {
                existing_signer
            } else {
                let prepare_signer_started = Instant::now();
                let signer_result =
                    vertex_location::build_signer(&view, routed.record, &routed.route.upstream)
                        .instrument(tracing::info_span!("proxy.prepare_signer"))
                        .await;
                if !is_location_retry {
                    setup_timings.prepare_signer_ms =
                        Some(prepare_signer_started.elapsed().as_secs_f64() * 1_000.0);
                    store_setup_timings(observer.as_ref(), setup_timings);
                }
                match signer_result {
                    Ok(signer) => signer,
                    Err(source) => {
                        if try_http_failover(
                            self,
                            &mut failover,
                            &mut routed,
                            &mut ctx,
                            &mut body_view,
                            &mut request_affinity,
                            &mut pending_request_keys,
                            &mut unknown_reasoning_recovery,
                            &mut single_unestablished_probe,
                            &mut reasoning_owner_failover,
                            FailoverReason::SignerBuild,
                        ) {
                            continue;
                        }
                        let mut response = provider_error_response(
                            request_capability,
                            StatusCode::BAD_GATEWAY,
                            "api_error",
                            "failed to prepare upstream credentials",
                            None,
                        );
                        self.attach_limit_headers(
                            &mut response,
                            active_limit.as_ref(),
                            request_capability.provider(),
                        );
                        if let Some(o) = observer.as_ref() {
                            o.terminate_failure(InternalFailure {
                                status: StatusCode::BAD_GATEWAY,
                                error_code: error_codes::SIGNER_FAILED,
                                error: InternalError {
                                    stage: InternalErrorStage::Signer,
                                    kind: signer_error_kind(&source),
                                    message: Some(source.to_string()),
                                },
                            });
                        }
                        return Ok(response);
                    }
                }
            };
            cache_metadata.cache_breakpoints = routed.cache_bundle.request_breakpoints.clone();
            cache_metadata.cache_prefix_hash = routed.cache_bundle.cache_prefix_hash.clone();

            let (dispatch_started, dispatch_unix_secs) = *first_dispatch
                .get_or_insert_with(|| (Instant::now(), unix_now_ms(&*self.clock) / 1000));
            if let Some(o) = observer.as_ref() {
                // Published before the dispatch so that a request that ends
                // without reaching the relay keeps it.
                o.set_termination_timings(
                    Some(duration_to_ms(
                        dispatch_started.saturating_duration_since(started),
                    )),
                    None,
                    None,
                );
            }
            if !failover_entry {
                announce_attempt(
                    observer.as_ref(),
                    &mut attempt_num,
                    routed.route.upstream_id,
                    &mut attempt_timings,
                    Some(dispatch_started),
                );
            }
            let mut response = if let Some(count) =
                chat_fanout_n.filter(|_| routed.record.kind == StorageUpstreamKind::OpenaiOauth)
            {
                let (results, first_timings, shaped_body) = self
                    .run_upstream_attempts_concurrently(
                        count,
                        ConcurrentAttemptInputs {
                            authenticated: auth,
                            reserved: reserved.as_ref(),
                            ctx: &ctx,
                            parsed_body: body_view.value(),
                            principal: &principal,
                            routed: &routed,
                            signer: signer.clone(),
                            observer: observer.as_ref(),
                            cache_metadata: &cache_metadata,
                            shared_request_started: keepalive_request_started.clone(),
                        },
                    )
                    .await;
                attempt_timings = first_timings;
                keepalive_shaped_body = shaped_body;
                let attempts = match self.collect_chat_fanout_attempts(
                    routed.route.upstream_id,
                    results,
                    &mut attempt_probe_guard,
                    http_in_panic_mode,
                ) {
                    Ok(attempts) => attempts,
                    Err((failure, reason)) => {
                        if let Some(reason) = reason
                            && try_http_failover(
                                self,
                                &mut failover,
                                &mut routed,
                                &mut ctx,
                                &mut body_view,
                                &mut request_affinity,
                                &mut pending_request_keys,
                                &mut unknown_reasoning_recovery,
                                &mut single_unestablished_probe,
                                &mut reasoning_owner_failover,
                                reason,
                            )
                        {
                            continue 'attempts;
                        }
                        return Ok(self.relay_attempt_failure(
                            failure,
                            request_capability,
                            active_limit.as_ref(),
                            observer.as_ref(),
                            &attempt_timings,
                            request_capability.provider(),
                        ));
                    }
                };
                let (first, rest) = reduce_fanout(attempts);
                let AttemptResponse {
                    response: first_response,
                    compat_response_plan: first_plan,
                    openai_oauth_sent_service_tier: first_sent_tier,
                    response_transform_directive: first_directive,
                } = first;
                compat_response_plan = first_plan;
                openai_oauth_sent_service_tier = first_sent_tier;
                response_transform_directive = first_directive;
                fanout_responses = rest;
                first_response
            } else {
                match self
                    .run_upstream_attempt(
                        auth,
                        reserved.as_ref(),
                        &ctx,
                        body_view.value(),
                        &principal,
                        &routed,
                        signer.clone(),
                        observer.as_ref(),
                        &mut attempt_timings,
                        &mut keepalive_shaped_body,
                        &cache_metadata,
                        &keepalive_request_started,
                    )
                    .await
                {
                    Ok(attempt) => {
                        compat_response_plan = attempt.compat_response_plan;
                        openai_oauth_sent_service_tier = attempt.openai_oauth_sent_service_tier;
                        response_transform_directive = attempt.response_transform_directive;
                        attempt.response
                    }
                    Err(failure) => {
                        if let Some(reason) = self.record_attempt_dispatch_health_and_reason(
                            routed.route.upstream_id,
                            &failure,
                            &mut attempt_probe_guard,
                            http_in_panic_mode,
                        ) && try_http_failover(
                            self,
                            &mut failover,
                            &mut routed,
                            &mut ctx,
                            &mut body_view,
                            &mut request_affinity,
                            &mut pending_request_keys,
                            &mut unknown_reasoning_recovery,
                            &mut single_unestablished_probe,
                            &mut reasoning_owner_failover,
                            reason,
                        ) {
                            continue 'attempts;
                        }
                        return Ok(self.relay_attempt_failure(
                            failure,
                            request_capability,
                            active_limit.as_ref(),
                            observer.as_ref(),
                            &attempt_timings,
                            request_capability.provider(),
                        ));
                    }
                }
            };

            let xai_bad_request =
                streaming::collect_xai_bad_request(&mut response, request_capability).await;
            if response.status() == StatusCode::UNAUTHORIZED || xai_bad_request.is_some() {
                let unauthorized = if let Some(collected) = xai_bad_request {
                    collected
                } else {
                    collect_error_response(response)
                        .instrument(tracing::info_span!("proxy.collect_upstream_error_body"))
                        .await
                };
                let err = UpstreamError::Unauthorized {
                    status: unauthorized.status,
                    // Body-sensitive signers see the upstream body when it was
                    // fully read inside the collection bound; a stalled or
                    // oversized body surfaces as `None` instead of blocking
                    // the refresh/failover decision.
                    body: unauthorized.body.clone(),
                };
                let RetryDecision::Refresh { new_signer } = signer
                    .on_unauthorized(&err)
                    .instrument(tracing::info_span!("proxy.refresh_signer"))
                    .await
                else {
                    let stop = record_api_key_stop(
                        &view,
                        routed.record,
                        &unauthorized,
                        request_model.as_deref().unwrap_or(&ctx.canonical_model_id),
                    );
                    if try_http_failover(
                        self,
                        &mut failover,
                        &mut routed,
                        &mut ctx,
                        &mut body_view,
                        &mut request_affinity,
                        &mut pending_request_keys,
                        &mut unknown_reasoning_recovery,
                        &mut single_unestablished_probe,
                        &mut reasoning_owner_failover,
                        FailoverReason::Unauthorized.or_api_key_stop(stop),
                    ) {
                        continue;
                    }
                    if unauthorized.body.is_none() {
                        // A proxy-generated body is not an upstream response:
                        // do not pass it through the custom response hook.
                        let mut response =
                            response_from_collected(unauthorized, request_capability);
                        self.attach_limit_headers(
                            &mut response,
                            active_limit.as_ref(),
                            request_capability.provider(),
                        );
                        if let Some(o) = observer.as_ref() {
                            o.set_upstream_error(response.status(), UpstreamErrorCode::Upstream5xx);
                            o.finish();
                        }
                        return Ok(response);
                    }
                    break (
                        response_from_collected(unauthorized, request_capability),
                        dispatch_started,
                        dispatch_unix_secs,
                        signer,
                        attempt_probe_guard,
                        attempt_rate_limit,
                    );
                };
                announce_attempt(
                    observer.as_ref(),
                    &mut attempt_num,
                    routed.route.upstream_id,
                    &mut attempt_timings,
                    Some(dispatch_started),
                );
                // Only subscription routes emulate `n`; native routes pass it through.
                response = if let Some(count) =
                    chat_fanout_n.filter(|_| routed.record.kind == StorageUpstreamKind::OpenaiOauth)
                {
                    let (results, first_timings, shaped_body) = self
                        .run_upstream_attempts_concurrently(
                            count,
                            ConcurrentAttemptInputs {
                                authenticated: auth,
                                reserved: reserved.as_ref(),
                                ctx: &ctx,
                                parsed_body: body_view.value(),
                                principal: &principal,
                                routed: &routed,
                                signer: new_signer.clone(),
                                observer: observer.as_ref(),
                                cache_metadata: &cache_metadata,
                                shared_request_started: keepalive_request_started.clone(),
                            },
                        )
                        .await;
                    attempt_timings = first_timings;
                    keepalive_shaped_body = shaped_body;
                    let attempts = match self.collect_chat_fanout_attempts(
                        routed.route.upstream_id,
                        results,
                        &mut attempt_probe_guard,
                        http_in_panic_mode,
                    ) {
                        Ok(attempts) => attempts,
                        Err((failure, reason)) => {
                            if let Some(reason) = reason
                                && try_http_failover(
                                    self,
                                    &mut failover,
                                    &mut routed,
                                    &mut ctx,
                                    &mut body_view,
                                    &mut request_affinity,
                                    &mut pending_request_keys,
                                    &mut unknown_reasoning_recovery,
                                    &mut single_unestablished_probe,
                                    &mut reasoning_owner_failover,
                                    reason,
                                )
                            {
                                continue 'attempts;
                            }
                            return Ok(self.relay_attempt_failure(
                                failure,
                                request_capability,
                                active_limit.as_ref(),
                                observer.as_ref(),
                                &attempt_timings,
                                request_capability.provider(),
                            ));
                        }
                    };
                    let (first, rest) = reduce_fanout(attempts);
                    let AttemptResponse {
                        response: first_response,
                        compat_response_plan: first_plan,
                        openai_oauth_sent_service_tier: first_sent_tier,
                        response_transform_directive: first_directive,
                    } = first;
                    compat_response_plan = first_plan;
                    openai_oauth_sent_service_tier = first_sent_tier;
                    response_transform_directive = first_directive;
                    fanout_responses = rest;
                    first_response
                } else {
                    match self
                        .run_upstream_attempt(
                            auth,
                            reserved.as_ref(),
                            &ctx,
                            body_view.value(),
                            &principal,
                            &routed,
                            new_signer.clone(),
                            observer.as_ref(),
                            &mut attempt_timings,
                            &mut keepalive_shaped_body,
                            &cache_metadata,
                            &keepalive_request_started,
                        )
                        .await
                    {
                        Ok(attempt) => {
                            compat_response_plan = attempt.compat_response_plan;
                            openai_oauth_sent_service_tier = attempt.openai_oauth_sent_service_tier;
                            response_transform_directive = attempt.response_transform_directive;
                            attempt.response
                        }
                        Err(failure) => {
                            if let Some(reason) = self.record_attempt_dispatch_health_and_reason(
                                routed.route.upstream_id,
                                &failure,
                                &mut attempt_probe_guard,
                                http_in_panic_mode,
                            ) && try_http_failover(
                                self,
                                &mut failover,
                                &mut routed,
                                &mut ctx,
                                &mut body_view,
                                &mut request_affinity,
                                &mut pending_request_keys,
                                &mut unknown_reasoning_recovery,
                                &mut single_unestablished_probe,
                                &mut reasoning_owner_failover,
                                reason,
                            ) {
                                continue 'attempts;
                            }
                            return Ok(self.relay_attempt_failure(
                                failure,
                                request_capability,
                                active_limit.as_ref(),
                                observer.as_ref(),
                                &attempt_timings,
                                request_capability.provider(),
                            ));
                        }
                    }
                };
                // Everything the refreshed attempt returns is scrubbed with
                // the signer that produced it.
                signer = new_signer;
                let mut xai_retry_unauthorized = false;
                let mut retry_stop = None;
                if let Some(collected) =
                    streaming::collect_xai_bad_request(&mut response, request_capability).await
                {
                    xai_retry_unauthorized = true;
                    signer
                        .on_retry_unauthorized(&UpstreamError::Unauthorized {
                            status: collected.status,
                            body: None,
                        })
                        .await;
                    retry_stop = record_api_key_stop(
                        &view,
                        routed.record,
                        &collected,
                        request_model.as_deref().unwrap_or(&ctx.canonical_model_id),
                    );
                    response = response_from_collected(collected, request_capability);
                }
                if response.status() == StatusCode::UNAUTHORIZED {
                    let retry_err = UpstreamError::Unauthorized {
                        status: StatusCode::UNAUTHORIZED,
                        body: None,
                    };
                    signer
                        .on_retry_unauthorized(&retry_err)
                        .instrument(tracing::info_span!("proxy.record_retry_unauthorized"))
                        .await;
                }
                if (response.status() == StatusCode::UNAUTHORIZED || xai_retry_unauthorized)
                    && try_http_failover(
                        self,
                        &mut failover,
                        &mut routed,
                        &mut ctx,
                        &mut body_view,
                        &mut request_affinity,
                        &mut pending_request_keys,
                        &mut unknown_reasoning_recovery,
                        &mut single_unestablished_probe,
                        &mut reasoning_owner_failover,
                        FailoverReason::Unauthorized.or_api_key_stop(retry_stop),
                    )
                {
                    // Never read a discarded body: its size and pace are
                    // upstream-controlled. Dropping it closes the connection.
                    drop(response);
                    continue;
                }
                if response.status() == StatusCode::UNAUTHORIZED {
                    // A refreshed attempt has the same terminal-body contract
                    // as the original 401: never transform a generated error
                    // or forward a body that could not be collected completely.
                    let unauthorized = collect_error_response(response).await;
                    if unauthorized.body.is_none() {
                        let mut response =
                            response_from_collected(unauthorized, request_capability);
                        self.attach_limit_headers(
                            &mut response,
                            active_limit.as_ref(),
                            request_capability.provider(),
                        );
                        if let Some(o) = observer.as_ref() {
                            o.set_upstream_error(response.status(), UpstreamErrorCode::Upstream5xx);
                            o.finish();
                        }
                        return Ok(response);
                    }
                    response = response_from_collected(unauthorized, request_capability);
                }
            }

            if let Some(model) = failover.locations.movable_model()
                && let Some(rejection) =
                    streaming::collect_vertex_model_rejection(&mut response, model).await
            {
                let now_unix_secs = unix_secs(self.clock.now());
                let rejected = match failover.locations.reject(
                    routed.record,
                    rejection,
                    now_unix_secs,
                ) {
                    Ok(next) => match route_for_record(next, cached) {
                        Ok((route, raw_passthrough_base_url)) => {
                            tracing::info!(
                                upstream = %next.name,
                                from_location = vertex_location::location_of(routed.record),
                                to_location = vertex_location::location_of(next),
                                "model is not served at this Vertex location; trying the next one"
                            );
                            routed.move_to_location(next, route, raw_passthrough_base_url);
                            location_retry = true;
                            continue;
                        }
                        Err(error) => {
                            tracing::warn!(
                                upstream = %next.name,
                                %error,
                                "Vertex location has no upstream route; relaying the rejection"
                            );
                            failover.locations.take_first_rejection()
                        }
                    },
                    Err(first) => Some(first),
                };
                if let Some(first) = rejected {
                    response = response_from_collected(first, request_capability);
                }
            }

            let api_key_stop_inspected =
                streaming::is_api_key_stop_candidate(routed.record, response.status());
            let inspection = if api_key_stop_inspected {
                let nonblocking = response.status() == StatusCode::TOO_MANY_REQUESTS
                    && reasoning_owner_failover.is_none()
                    && failover.enabled;
                streaming::collect_api_key_stop(&mut response, routed.record, nonblocking).await
            } else {
                streaming::ErrorInspection::Unmatched
            };
            let deferred = matches!(inspection, streaming::ErrorInspection::Pending);
            let incomplete = matches!(inspection, streaming::ErrorInspection::Incomplete);
            if let streaming::ErrorInspection::Matched(stop, collected) = inspection {
                view.api_key_stops.record(
                    routed.record,
                    stop,
                    request_model.as_deref().unwrap_or(&ctx.canonical_model_id),
                );
                let stop_reason = stop.reason();
                let reason = match stop_reason {
                    ApiKeyStopReason::Billing => FailoverReason::ApiKeyBilling,
                    ApiKeyStopReason::Invalid => FailoverReason::ApiKeyInvalid,
                };
                if try_http_failover(
                    self,
                    &mut failover,
                    &mut routed,
                    &mut ctx,
                    &mut body_view,
                    &mut request_affinity,
                    &mut pending_request_keys,
                    &mut unknown_reasoning_recovery,
                    &mut single_unestablished_probe,
                    &mut reasoning_owner_failover,
                    reason,
                ) {
                    continue;
                }
                if stop_reason == ApiKeyStopReason::Billing
                    && collected.status == StatusCode::BAD_REQUEST
                {
                    // A 400 reads as a permanent client error; a billing stop
                    // is retryable once credit returns, so clients see the
                    // provider's native retryable status instead.
                    let mut response = provider_error_response_with_retry_after(
                        request_capability,
                        StatusCode::TOO_MANY_REQUESTS,
                        "rate_limit_error",
                        API_KEY_BILLING_EXHAUSTED_MESSAGE,
                        None,
                        API_KEY_STOP_FIRST_PROBE_DELAY_SECS,
                    );
                    self.attach_limit_headers(
                        &mut response,
                        active_limit.as_ref(),
                        request_capability.provider(),
                    );
                    if let Some(o) = observer.as_ref() {
                        o.set_upstream_error(response.status(), UpstreamErrorCode::Upstream4xx);
                        o.finish();
                    }
                    return Ok(response);
                }
                break (
                    response_from_collected(collected, request_capability),
                    dispatch_started,
                    dispatch_unix_secs,
                    signer,
                    attempt_probe_guard,
                    attempt_rate_limit,
                );
            }

            let http_rate_limited = response.status() == StatusCode::TOO_MANY_REQUESTS;
            let failed_rate_limit_upstream_id = routed.route.upstream_id;
            let mut gemini_rate_limit = None;
            // An operation on a stored interaction names no model, and its
            // limit says nothing about generation.
            if http_rate_limited
                && request_capability.provider() == Provider::Gemini
                && request_capability != ProviderCapability::GeminiInteractionResource
            {
                let now = i64::try_from(unix_secs(self.clock.now())).unwrap_or(i64::MAX);
                gemini_rate_limit = Some(GeminiRateLimit::record(
                    &self.availability,
                    failed_rate_limit_upstream_id,
                    attempt_rate_limit.model,
                    crate::error_envelope::parse_retry_after_from_headers(response.headers(), now),
                ));
            }
            // Meta names the wait in `Retry-After`. Without it, a limit on one
            // model must not sideline the account for the others.
            if http_rate_limited
                && request_capability.provider() == Provider::Muse
                && let Some(retry_after) = crate::error_envelope::parse_retry_after_from_headers(
                    response.headers(),
                    i64::try_from(unix_secs(self.clock.now())).unwrap_or(i64::MAX),
                )
            {
                self.availability
                    .record_rate_limit(failed_rate_limit_upstream_id, retry_after);
            }
            // A stored xAI key's 403 was already classified above; its
            // spending-limit body would have stopped the key there.
            let xai_spending_limit = if !http_rate_limited
                && !api_key_stop_inspected
                && response.status() == StatusCode::FORBIDDEN
                && failover.enabled
            {
                streaming::collect_xai_spending_limit(&mut response, request_capability).await
            } else {
                None
            };
            // An incomplete error cannot justify stripping owner-bound reasoning.
            if !(incomplete && reasoning_owner_failover.is_some())
                && (http_rate_limited || xai_spending_limit.is_some())
                && try_http_failover(
                    self,
                    &mut failover,
                    &mut routed,
                    &mut ctx,
                    &mut body_view,
                    &mut request_affinity,
                    &mut pending_request_keys,
                    &mut unknown_reasoning_recovery,
                    &mut single_unestablished_probe,
                    &mut reasoning_owner_failover,
                    FailoverReason::RateLimited,
                )
            {
                if let Some(rate_limit) = gemini_rate_limit {
                    // The body can state the delay or name a project-wide limit.
                    // Read it without delaying failover to a healthy peer.
                    let availability = Arc::clone(&self.availability);
                    tokio::spawn(
                        async move {
                            let collected = collect_error_response(response).await;
                            rate_limit.settle(
                                &availability,
                                gemini_http_error(&collected).as_ref(),
                                counts_for_health_recovery,
                            );
                        }
                        .instrument(tracing::info_span!("proxy.collect_upstream_error_body")),
                    );
                } else if deferred {
                    let view = Arc::clone(&view);
                    let model = request_model
                        .as_deref()
                        .unwrap_or(&ctx.canonical_model_id)
                        .to_owned();
                    tokio::spawn(async move {
                        let collected = collect_error_response(response).await;
                        if let Some(record) = view
                            .upstreams_snapshot()
                            .iter()
                            .find(|row| row.id == failed_rate_limit_upstream_id)
                        {
                            record_api_key_stop(&view, record, &collected, &model);
                        }
                    });
                } else {
                    drop(response);
                }
                continue;
            }
            if deferred
                && let streaming::ErrorInspection::Matched(stop, collected) =
                    streaming::collect_api_key_stop(&mut response, routed.record, false).await
            {
                // A 429 could have moved on headers, but no peer was available.
                // Complete the bounded read before relaying the original error.
                view.api_key_stops.record(
                    routed.record,
                    stop,
                    request_model.as_deref().unwrap_or(&ctx.canonical_model_id),
                );
                response = response_from_collected(collected, request_capability);
            }
            if let Some(rate_limit) = gemini_rate_limit {
                // Errors for requests without a model are relayed before their body ends.
                let error = if attempt_rate_limit.model.is_some() {
                    streaming::peek_gemini_error(&mut response).await
                } else {
                    None
                };
                rate_limit.settle(
                    &self.availability,
                    error.as_ref(),
                    counts_for_health_recovery,
                );
            }
            if matches!(response.status().as_u16(), 503 | 529) {
                let retry_after = crate::error_envelope::parse_retry_after_from_headers(
                    response.headers(),
                    unix_secs(self.clock.now()) as i64,
                );
                self.finish_attempt_overload(
                    routed.route.upstream_id,
                    retry_after,
                    crate::upstream_health::HealthDegradationReason::Overload,
                    &mut attempt_probe_guard,
                );
                overload_already_recorded = true;
                if !http_in_panic_mode
                    && try_http_failover(
                        self,
                        &mut failover,
                        &mut routed,
                        &mut ctx,
                        &mut body_view,
                        &mut request_affinity,
                        &mut pending_request_keys,
                        &mut unknown_reasoning_recovery,
                        &mut single_unestablished_probe,
                        &mut reasoning_owner_failover,
                        FailoverReason::Overloaded,
                    )
                {
                    drop(response);
                    continue;
                }
            }
            if let Some(collected) = xai_spending_limit {
                response = response_from_collected(collected, request_capability);
            }
            // Meta refused the client, not the key: relay the answer unchanged
            // and only note that this key belongs to a subscription.
            if response.status() == StatusCode::FORBIDDEN
                && routed.record.kind == StorageUpstreamKind::MuseApiKey
                && let Some(collected) =
                    streaming::collect_muse_attestation_denial(&mut response).await
            {
                view.api_key_stops.observe_subscription_only(routed.record);
                response = response_from_collected(collected, request_capability);
            }
            if !hybrid_unknown_retried
                && response.status() == StatusCode::BAD_REQUEST
                && !matches!(
                    unknown_reasoning_recovery,
                    HttpUnknownReasoningRecovery::None
                )
            {
                hybrid_unknown_retried = true;
                let collected = collect_error_response(response)
                    .instrument(tracing::info_span!("proxy.collect_upstream_error_body"))
                    .await;
                let retry_stripped = if collected.body.as_deref().is_some_and(|body| {
                    is_openai_invalid_encrypted_content_http_error(
                        collected.status,
                        &collected.headers,
                        body,
                    )
                }) {
                    let only_digests = match &unknown_reasoning_recovery {
                        HttpUnknownReasoningRecovery::PendingOnOwner {
                            pending_reasoning_digests,
                        } => Some(pending_reasoning_digests),
                        HttpUnknownReasoningRecovery::Unestablished { .. }
                        | HttpUnknownReasoningRecovery::PortablePeer
                        | HttpUnknownReasoningRecovery::None => None,
                    };
                    body_view
                        .value()
                        .and_then(|value| {
                            strip_openai_reasoning_encrypted_items(value, only_digests)
                        })
                        .and_then(|stripped| {
                            serde_json::to_vec(&stripped)
                                .ok()
                                .map(|bytes| (stripped, Bytes::from(bytes)))
                        })
                } else {
                    None
                };
                if let Some((stripped, bytes)) = retry_stripped {
                    ctx.body_bytes = bytes;
                    rewrite_json_request_body_headers(
                        &mut ctx.downstream_headers,
                        ctx.body_bytes.len(),
                    );
                    match &unknown_reasoning_recovery {
                        HttpUnknownReasoningRecovery::Unestablished { .. } => {
                            pending_request_keys.clear();
                            single_unestablished_probe = false;
                            reasoning_owner_failover = None;
                        }
                        HttpUnknownReasoningRecovery::PortablePeer => {
                            if let Some(original) = body_view.value()
                                && !pending_request_keys.is_empty()
                            {
                                let removed_digests = collect_openai_pending_reasoning_digests(
                                    request_capability,
                                    original,
                                    &pending_request_keys,
                                );
                                pending_request_keys
                                    .retain(|key| !removed_digests.contains(&key.value_sha256));
                            }
                            reasoning_owner_failover = openai_reasoning_owner_failover_mode(
                                request_capability,
                                &stripped,
                                true,
                            );
                        }
                        HttpUnknownReasoningRecovery::PendingOnOwner {
                            pending_reasoning_digests,
                        } => {
                            pending_request_keys.retain(|key| {
                                !(key.provider == "openai"
                                    && key.kind == UpstreamAffinityKind::OpenaiResponseId
                                    && pending_reasoning_digests.contains(&key.value_sha256))
                            });
                        }
                        HttpUnknownReasoningRecovery::None => {}
                    }
                    body_view.parsed = Ok(Arc::new(stripped));
                    unknown_reasoning_recovery = HttpUnknownReasoningRecovery::None;
                    keepalive_shaped_body = None;
                    reuse_signer = Some(signer);
                    same_upstream_hybrid_retry = true;
                    continue;
                }
                response = response_from_collected(collected, request_capability);
            }
            let chat_fanout_plan = compat_response_plan.as_ref().and_then(|plan| {
                let CompatResponseKind::Chat { plan } = &plan.kind else {
                    return None;
                };
                (response.status().is_success()
                    && routed.record.kind == StorageUpstreamKind::OpenaiOauth
                    && plan.n > 1)
                    .then_some(plan.clone())
            });
            if let Some(plan) = chat_fanout_plan {
                let (mut response_parts, response_body) =
                    std::mem::replace(&mut response, Response::new(Body::empty())).into_parts();
                let mut bodies = Vec::with_capacity(plan.n as usize);
                let mut directives = Vec::with_capacity(plan.n as usize);
                let mut fanout_call_usages = Vec::with_capacity(plan.n as usize);
                let mut any_branch_output = false;
                match compat_response::collect_body(
                    response_body,
                    decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
                )
                .await
                {
                    Ok(body) => {
                        if compat_response::buffered_body_has_output(&response_parts.headers, &body)
                        {
                            any_branch_output = true;
                        }
                        if let Some(mut usage) = resolve_fanout_call_usage(
                            &body,
                            openai_oauth_sent_service_tier.as_ref(),
                        ) {
                            usage.funding = crate::codex_quota_observation::funding_from_headers(
                                &response_parts.headers,
                            );
                            fanout_call_usages.push(usage);
                            precomputed_usage = aggregate_fanout_usage_counts(&fanout_call_usages);
                        }
                        bodies.push(body);
                        directives.push(response_transform_directive);
                    }
                    Err(_) => {
                        response = provider_error_response(
                            request_capability,
                            StatusCode::BAD_GATEWAY,
                            "server_error",
                            "upstream response exceeded the compatibility buffer",
                            None,
                        );
                        compat_response_plan = None;
                    }
                }
                let mut fanout_failed_over = false;
                if compat_response_plan.is_some() {
                    let mut fanout_body_results = fanout_responses.take().map(|responses| async {
                        Self::collect_response_bodies_concurrently(
                            responses,
                            decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
                        )
                        .await
                    });
                    let mut fanout_body_results = match fanout_body_results.take() {
                        Some(future) => Some(future.await),
                        None => None,
                    };
                    if let Some(results) = fanout_body_results.as_ref()
                        && results.iter().any(|(_, headers, body_result, _, _)| {
                            body_result.as_ref().is_ok_and(|body| {
                                compat_response::buffered_body_has_output(headers, body)
                            })
                        })
                    {
                        any_branch_output = true;
                    }
                    for _ in 1..plan.n {
                        let (status, headers, body_result, call_sent_tier, call_directive) =
                            if let Some(results) = fanout_body_results.as_mut() {
                                results.remove(0)
                            } else {
                                let (attempt_response, attempt_sent_tier, attempt_directive) =
                                    match self
                                        .run_upstream_attempt(
                                            auth,
                                            reserved.as_ref(),
                                            &ctx,
                                            body_view.value(),
                                            &principal,
                                            &routed,
                                            signer.clone(),
                                            observer.as_ref(),
                                            &mut attempt_timings,
                                            &mut keepalive_shaped_body,
                                            &cache_metadata,
                                            &keepalive_request_started,
                                        )
                                        .await
                                    {
                                        Ok(attempt) => (
                                            attempt.response,
                                            attempt.openai_oauth_sent_service_tier,
                                            attempt.response_transform_directive,
                                        ),
                                        Err(failure) => {
                                            let reason = if is_circuit_breaker_dispatch_failure(
                                                &failure,
                                            ) {
                                                None
                                            } else if matches!(
                                                failure,
                                                AttemptFailure::Dispatch(
                                                    DispatchError::Connect { .. }
                                                        | DispatchError::BulkheadFull { .. }
                                                )
                                            ) {
                                                if !overload_already_recorded {
                                                    overload_already_recorded = true;
                                                    self.record_attempt_dispatch_health_and_reason(
                                                        routed.route.upstream_id,
                                                        &failure,
                                                        &mut attempt_probe_guard,
                                                        http_in_panic_mode || any_branch_output,
                                                    )
                                                } else if !http_in_panic_mode && !any_branch_output
                                                {
                                                    Some(
                                                        if matches!(
                                                            failure,
                                                            AttemptFailure::Dispatch(
                                                                DispatchError::Connect { .. }
                                                            )
                                                        ) {
                                                            FailoverReason::ConnectFailed
                                                        } else {
                                                            FailoverReason::BulkheadFull
                                                        },
                                                    )
                                                } else {
                                                    None
                                                }
                                            } else {
                                                self.record_attempt_dispatch_health_and_reason(
                                                    routed.route.upstream_id,
                                                    &failure,
                                                    &mut attempt_probe_guard,
                                                    http_in_panic_mode || any_branch_output,
                                                )
                                            };
                                            if let Some(reason) = reason
                                                && !any_branch_output
                                                && try_http_failover(
                                                    self,
                                                    &mut failover,
                                                    &mut routed,
                                                    &mut ctx,
                                                    &mut body_view,
                                                    &mut request_affinity,
                                                    &mut pending_request_keys,
                                                    &mut unknown_reasoning_recovery,
                                                    &mut single_unestablished_probe,
                                                    &mut reasoning_owner_failover,
                                                    reason,
                                                )
                                            {
                                                precomputed_usage = None;
                                                fanout_failed_over = true;
                                                break;
                                            }
                                            if let Some(usage) = precomputed_usage.as_ref()
                                                && let Some(observer) = observer.as_ref()
                                            {
                                                observer.set_usage_counts(usage, false);
                                            }
                                            return Ok(self.relay_attempt_failure(
                                                failure,
                                                request_capability,
                                                active_limit.as_ref(),
                                                observer.as_ref(),
                                                &attempt_timings,
                                                request_capability.provider(),
                                            ));
                                        }
                                    };
                                let (parts, body) = attempt_response.into_parts();
                                (
                                    parts.status,
                                    parts.headers,
                                    compat_response::collect_body(
                                        body,
                                        decompression_output_budget_bytes(
                                            self.config.messages_body_cap_bytes,
                                        ),
                                    )
                                    .await,
                                    attempt_sent_tier,
                                    attempt_directive,
                                )
                            };
                        let body_failed = body_result.is_err();
                        let body = body_result.unwrap_or_default();
                        if !body_failed
                            && compat_response::buffered_body_has_output(&headers, &body)
                        {
                            any_branch_output = true;
                        }
                        if let Some(mut usage) =
                            resolve_fanout_call_usage(&body, call_sent_tier.as_ref())
                        {
                            usage.funding =
                                crate::codex_quota_observation::funding_from_headers(&headers);
                            fanout_call_usages.push(usage);
                            precomputed_usage = aggregate_fanout_usage_counts(&fanout_call_usages);
                        }
                        bodies.push(body.clone());
                        directives.push(call_directive);
                        if matches!(status.as_u16(), 503 | 529) {
                            let retry_after = crate::error_envelope::parse_retry_after_from_headers(
                                &headers,
                                unix_secs(self.clock.now()) as i64,
                            );
                            if !overload_already_recorded {
                                self.finish_attempt_overload(
                                    routed.route.upstream_id,
                                    retry_after,
                                    crate::upstream_health::HealthDegradationReason::Overload,
                                    &mut attempt_probe_guard,
                                );
                                overload_already_recorded = true;
                            }
                            if !any_branch_output
                                && !http_in_panic_mode
                                && try_http_failover(
                                    self,
                                    &mut failover,
                                    &mut routed,
                                    &mut ctx,
                                    &mut body_view,
                                    &mut request_affinity,
                                    &mut pending_request_keys,
                                    &mut unknown_reasoning_recovery,
                                    &mut single_unestablished_probe,
                                    &mut reasoning_owner_failover,
                                    FailoverReason::Overloaded,
                                )
                            {
                                precomputed_usage = None;
                                fanout_failed_over = true;
                                break;
                            }
                        }
                        if !status.is_success() {
                            let converted = match compat_response_plan.as_ref() {
                                Some(error_plan) => compat_response::convert_buffered_plan(
                                    error_plan,
                                    status,
                                    headers,
                                    body,
                                    &|_| true,
                                ),
                                None => Err(compat_response::CollectError::BodyRead),
                            };
                            response = converted.unwrap_or_else(|_| {
                                provider_error_response(
                                    request_capability,
                                    StatusCode::BAD_GATEWAY,
                                    "server_error",
                                    "upstream chat fan-out attempt failed",
                                    None,
                                )
                            });
                            response_transform_directive = call_directive;
                            compat_response_plan = None;
                            break;
                        }
                        if body_failed {
                            response = provider_error_response(
                                request_capability,
                                StatusCode::BAD_GATEWAY,
                                "server_error",
                                "upstream response exceeded the compatibility buffer",
                                None,
                            );
                            response_transform_directive = call_directive;
                            compat_response_plan = None;
                            break;
                        }
                        response_transform_directive =
                            merge_fanout_directives(response_transform_directive, call_directive);
                    }
                }
                if fanout_failed_over {
                    continue;
                }
                if compat_response_plan.is_some() {
                    let body_refs = bodies.iter().map(|body| body.as_ref()).collect::<Vec<_>>();
                    match crate::openai_compat::chat::chat_completions_from_sse_bodies(
                        &plan, &body_refs,
                    ) {
                        Ok(body) => {
                            response_parts.status = StatusCode::OK;
                            response_parts.headers.remove(CONTENT_LENGTH);
                            response_parts
                                .headers
                                .remove(http::header::CONTENT_ENCODING);
                            response_parts.headers.insert(
                                CONTENT_TYPE,
                                HeaderValue::from_static(if plan.stream {
                                    "text/event-stream"
                                } else {
                                    "application/json"
                                }),
                            );
                            response = Response::from_parts(response_parts, Body::from(body));
                            compat_response_plan = None;
                        }
                        Err(crate::openai_compat::chat::ChatSseMergeError::Failed {
                            attempt_index,
                            event,
                        }) => {
                            let classified =
                                crate::error_envelope::classify_provider_error(&event, 500, None);
                            if matches!(classified.status, 503 | 529) {
                                if !overload_already_recorded {
                                    self.finish_attempt_overload(
                                        routed.route.upstream_id,
                                        classified.retry_after,
                                        crate::upstream_health::HealthDegradationReason::Overload,
                                        &mut attempt_probe_guard,
                                    );
                                    overload_already_recorded = true;
                                }
                                if !any_branch_output
                                    && !http_in_panic_mode
                                    && try_http_failover(
                                        self,
                                        &mut failover,
                                        &mut routed,
                                        &mut ctx,
                                        &mut body_view,
                                        &mut request_affinity,
                                        &mut pending_request_keys,
                                        &mut unknown_reasoning_recovery,
                                        &mut single_unestablished_probe,
                                        &mut reasoning_owner_failover,
                                        FailoverReason::Overloaded,
                                    )
                                {
                                    precomputed_usage = None;
                                    continue;
                                }
                            }
                            if let Some(&directive) = directives.get(attempt_index) {
                                response_transform_directive = directive;
                            }
                            let mut aggregator =
                                crate::openai_compat::response::SseAggregator::new(None);
                            aggregator.push(&event);
                            if let crate::openai_compat::response::AggregateOutcome::Error {
                                status,
                                body,
                                retry_after,
                            } = aggregator.finish()
                            {
                                response_parts.status =
                                    StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
                                response_parts.headers.remove(CONTENT_LENGTH);
                                response_parts
                                    .headers
                                    .remove(http::header::CONTENT_ENCODING);
                                compat_response::insert_retry_after_header(
                                    &mut response_parts.headers,
                                    retry_after,
                                );
                                response_parts.headers.insert(
                                    CONTENT_TYPE,
                                    HeaderValue::from_static("application/json"),
                                );
                                response = Response::from_parts(response_parts, Body::from(body));
                            } else {
                                response = provider_error_response(
                                    request_capability,
                                    StatusCode::BAD_GATEWAY,
                                    "server_error",
                                    "upstream chat fan-out response failed",
                                    None,
                                );
                            }
                            compat_response_plan = None;
                        }
                        Err(crate::openai_compat::chat::ChatSseMergeError::Truncated {
                            attempt_index,
                        }) => {
                            if let Some(directive) =
                                attempt_index.and_then(|idx| directives.get(idx).copied())
                            {
                                response_transform_directive = directive;
                            }
                            response = provider_error_response(
                                request_capability,
                                StatusCode::BAD_GATEWAY,
                                "server_error",
                                "upstream chat fan-out response was incomplete",
                                None,
                            );
                            compat_response_plan = None;
                        }
                    }
                }
            } else if response.status().is_success()
                && compat_response_plan.as_ref().is_some_and(|plan| {
                    matches!(
                        plan.kind,
                        CompatResponseKind::ResponsesAggregate { .. }
                            | CompatResponseKind::Compact
                            | CompatResponseKind::Chat { .. }
                    )
                })
            {
                let scan_cap = match compat_response_plan.as_ref().map(|p| &p.kind) {
                    Some(CompatResponseKind::Chat { plan }) if plan.stream => {
                        compat_response::CHAT_STREAM_PREFIX_CAP_BYTES
                    }
                    _ => decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
                };
                match compat_response::inspect_pre_output_overload(response, scan_cap).await {
                    Ok(compat_response::PreOutputInspection::Ready(reconstructed)) => {
                        response = reconstructed;
                    }
                    Ok(compat_response::PreOutputInspection::Overloaded {
                        response: overload_resp,
                        retry_after,
                    }) => {
                        self.finish_attempt_overload(
                            routed.route.upstream_id,
                            retry_after,
                            crate::upstream_health::HealthDegradationReason::Overload,
                            &mut attempt_probe_guard,
                        );
                        overload_already_recorded = true;
                        if !http_in_panic_mode
                            && try_http_failover(
                                self,
                                &mut failover,
                                &mut routed,
                                &mut ctx,
                                &mut body_view,
                                &mut request_affinity,
                                &mut pending_request_keys,
                                &mut unknown_reasoning_recovery,
                                &mut single_unestablished_probe,
                                &mut reasoning_owner_failover,
                                FailoverReason::Overloaded,
                            )
                        {
                            drop(overload_resp);
                            continue;
                        }
                        response = overload_resp;
                        compat_response_plan = None;
                    }
                    Err(error) => {
                        response = provider_error_response(
                            request_capability,
                            StatusCode::BAD_GATEWAY,
                            "server_error",
                            error.public_message(),
                            None,
                        );
                        compat_response_plan = None;
                    }
                }
            }
            break (
                response,
                dispatch_started,
                dispatch_unix_secs,
                signer,
                attempt_probe_guard,
                attempt_rate_limit,
            );
        };
        if compat_response_plan
            .as_ref()
            .is_some_and(|plan| plan.truncation_emulate)
            && routed.record.kind == StorageUpstreamKind::OpenaiOauth
        {
            const MAX_TRUNCATION_RETRIES: usize = 3;
            let initial = compat_response::inspect_truncation_response(
                response,
                decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
            )
            .await;
            let (mut inspected, mut overflow) = match initial {
                Ok(result) => result,
                Err(error) => {
                    let failed = provider_error_response(
                        request_capability,
                        StatusCode::BAD_GATEWAY,
                        "server_error",
                        error.public_message(),
                        None,
                    );
                    (failed, false)
                }
            };
            let mut retry_body = body_view.value().cloned();
            for _ in 0..MAX_TRUNCATION_RETRIES {
                if !overflow {
                    break;
                }
                let Some(current) = retry_body.as_ref() else {
                    break;
                };
                let Some(next) = crate::openai_compat::request::trim_oldest_input(current) else {
                    break;
                };
                let body = match serde_json::to_vec(&next) {
                    Ok(body) => Bytes::from(body),
                    Err(_) => break,
                };
                let mut retry_ctx = ctx.clone();
                retry_ctx.body_bytes = body;
                // The retry's headers reopen the response-body interval, so
                // everything up to this re-dispatch becomes retry overhead. If
                // no headers arrive, the overflow response's interval goes on
                // and the failed retry, mixed local and upstream work, stays
                // unattributed inside it.
                let retry_overhead_ms = dispatch_started.elapsed().as_secs_f64() * 1_000.0;
                attempt_timings.response_body.pause();
                let retry_attempt = match self
                    .run_upstream_attempt(
                        auth,
                        reserved.as_ref(),
                        &retry_ctx,
                        Some(&next),
                        &principal,
                        &routed,
                        signer.clone(),
                        observer.as_ref(),
                        &mut attempt_timings,
                        &mut keepalive_shaped_body,
                        &cache_metadata,
                        &keepalive_request_started,
                    )
                    .await
                {
                    Ok(attempt) => attempt,
                    Err(_) => break,
                };
                if let Some(o) = observer.as_ref() {
                    o.set_io_timings(cc_lb_lifecycle::RequestIoTimings {
                        retry_overhead_ms: Some(retry_overhead_ms),
                        ..Default::default()
                    });
                }
                let retry_compat_response_plan = retry_attempt.compat_response_plan;
                let retry_openai_oauth_sent_service_tier =
                    retry_attempt.openai_oauth_sent_service_tier;
                let retry_response_transform_directive = retry_attempt.response_transform_directive;
                let retry_response = retry_attempt.response;
                (inspected, overflow) = match compat_response::inspect_truncation_response(
                    retry_response,
                    decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => break,
                };
                compat_response_plan = retry_compat_response_plan;
                openai_oauth_sent_service_tier = retry_openai_oauth_sent_service_tier;
                response_transform_directive = retry_response_transform_directive;
                retry_body = Some(next);
            }
            response = inspected;
            if let Some(observer) = observer.as_ref() {
                observer.set_retained_http_funding(
                    attempt_num,
                    response.status(),
                    &header_snapshot_from(response.headers(), routed.record.kind),
                );
            }
        }

        let proxy_setup_ms = duration_to_ms(dispatch_started.saturating_duration_since(started));
        let resolved_upstream_id = routed.route.upstream_id;
        if routed.record.kind == StorageUpstreamKind::OpenaiOauth
            && request_capability == ProviderCapability::OpenaiResponses
            && !ctx.codex_backend
            && cache::drops_codex_breakpoints(&ctx)
            && let Some(value) = body_view.value()
        {
            cache_metadata.apply_codex_cache_policy(
                value,
                &ctx.downstream_headers,
                &ctx.canonical_model_id,
            );
        }
        let prompt_cache_observation_context = prompt_cache_observation_context(
            &view,
            resolved_upstream_id,
            &ctx.canonical_model_id,
            &routed.cache_bundle.cache_breakpoints,
            &routed.cache_bundle.cacheable_breakpoint_prefix_keys,
            routed.selected_cache_match.take(),
            cache_metadata.native_cache.clone().map(|native| {
                gemini_cache::for_dispatch(
                    native,
                    &principal.id,
                    &ctx.canonical_model_id,
                    routed.record,
                )
            }),
        );
        cache_metadata.cache_control_message_indices = routed
            .cache_bundle
            .request_breakpoints
            .iter()
            .filter_map(|breakpoint| breakpoint.message_index)
            .collect();
        cache_metadata.cache_control_message_indices.sort_unstable();
        cache_metadata.cache_control_message_indices.dedup();
        let status = response.status();
        let native_sse_framing_error =
            gemini_native::rejects_json_success(&ctx, routed.record.kind, &response);
        // Renewal capture is optional; ownership acquired at dispatch is not.
        // In particular, a dynamic config change can leave an owner even when
        // the initial response-tracking decision was false.
        let compaction_response_enabled = keepalive_response_enabled && !track_keepalive_response;
        let keepalive_shaped_body = keepalive_shaped_body.filter(|_| track_keepalive_response);
        let (request_dispatched_at, request_start_order) = keepalive_request_started
            .get()
            .map(|(instant, order)| (*instant, order.clone()))
            .unwrap_or((dispatch_started, None));
        let keepalive_completion = (request_start_order.is_some()
            || keepalive_shaped_body.is_some()
            || compaction_response_enabled)
            .then(|| {
                let context = crate::cache_keepalive::LifecycleKeepaliveContext::new(
                    principal.clone(),
                    request_dispatched_at,
                    request_start_order,
                );
                if let Some(shaped_body) = keepalive_shaped_body {
                    // Keep only the bytes actually sent. The request parser's
                    // success remains a prerequisite even if a plugin rewrote them.
                    context.with_renewal(
                        Some(success.key_id.clone()),
                        cache_metadata.clone(),
                        resolved_upstream_id,
                        body_view.value().map(|_| shaped_body),
                        ctx.downstream_headers.clone(),
                    )
                } else if compaction_response_enabled {
                    context.with_compaction_candidate(&cache_metadata)
                } else {
                    context
                }
            });
        let response_affinity_context = ResponseAffinityContext {
            capability: request_capability,
            gemini_prediction: routed.gemini_prediction,
            gemini_template: cache_metadata
                .gemini_prefixes
                .first()
                .filter(|key| key.template)
                .map(|key| key.hash.clone()),
            usage_shape: (request_capability == ProviderCapability::OpenaiChatCompletions
                && routed.record.kind == StorageUpstreamKind::OpenaiOauth)
                .then_some(crate::provider_capability::UsageShape::OpenaiResponses),
            precomputed_usage: precomputed_usage.clone(),
            openai_oauth_sent_service_tier,
            store: self.upstream_affinity_store.clone(),
            principal_id: principal.id.clone(),
            upstream_id: resolved_upstream_id,
            pending_request_keys,
            // A stored response is retrieved without a request body.
            observe_response_keys: request_capability == ProviderCapability::MuseStoredResponse
                || body_view.value().is_some_and(|value| {
                    request_observes_response_affinity(request_capability, value)
                }),
            // The ChatGPT subscription HTTP adapter sends `store: false`.
            response_storage_allowed: matches!(
                request_capability,
                ProviderCapability::OpenaiResponses
                    | ProviderCapability::OpenaiResponsesCompact
                    | ProviderCapability::XaiResponses
                    | ProviderCapability::XaiResponsesCompact
                    | ProviderCapability::MuseResponses
                    | ProviderCapability::MuseStoredResponse
            ) && routed.record.kind != StorageUpstreamKind::OpenaiOauth
                && body_view
                    .value()
                    .and_then(|body| body.get("store"))
                    .and_then(Value::as_bool)
                    != Some(false),
            owner_epoch: routed_owner_epoch,
            ttl_secs: self.config.upstream_affinity_ttl.as_secs(),
            session_hint_keys,
            counts_for_health_recovery,
            codex_catalog_eligible_oauth_ids,
            settlement_parse,
        };
        let muse_list =
            crate::muse::listing::listed_kind(request_capability, &ctx.method, &ctx.path).map(
                |_| muse_list::MuseListRequest {
                    auth,
                    ctx: &ctx,
                    principal: &principal,
                    routed: &routed,
                    signer: Arc::clone(&signer),
                    cache_metadata: &cache_metadata,
                },
            );
        response = self
            .finish_success_response(
                response,
                routed.record,
                signer,
                stream_requested,
                native_sse_framing_error,
                active_limit.take(),
                reserved.map(|reserved| reserved.into_response_accounting_guard()),
                started.elapsed(),
                status,
                RequestEventContext {
                    request_id: ctx.request_id.clone(),
                    canonical_model_id: ctx.canonical_model_id.clone(),
                    upstream_name: routed.record.name.clone(),
                    requested_model: request_model.clone(),
                    proxy_setup_ms: Some(proxy_setup_ms),
                    stage_timings: attempt_timings,
                },
                ResponseTransformContext {
                    principal: principal.clone(),
                    upstream: routed.route.upstream.clone(),
                    request_method: ctx.method.clone(),
                    request_path: ctx.path.clone(),
                    dialect: routed.route.dialect.clone(),
                    gemini_oauth: routed.record.kind == StorageUpstreamKind::GeminiOauth,
                    vertex: matches!(
                        routed.record.kind,
                        StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential
                    ),
                    codex_backend: ctx.codex_backend,
                    vertex_location: routed
                        .record
                        .vertex
                        .as_ref()
                        .and_then(|config| match &config.target {
                            cc_lb_domain::VertexTarget::Regional { location, .. } => {
                                Some(location.to_string())
                            }
                            cc_lb_domain::VertexTarget::Express => None,
                        }),
                    bypass_plugin_response_transform: response_transform_directive
                        == ResponseTransformDirective::Bypass,
                },
                compat_response_plan.clone(),
                prompt_cache_observation_context,
                response_affinity_context,
                observer.clone(),
                keepalive_completion,
                dispatch_started,
                dispatch_unix_secs,
                attempt_probe_guard,
                attempt_rate_limit,
                overload_already_recorded,
                muse_list.as_ref(),
            )
            .await;
        Ok(response)
    }

    fn compute_limit_reservation_inputs(
        &self,
        ctx: &RequestContext,
        upstream_record: &UpstreamRecord,
        limit_request: &LimitRequest,
        pricing_context: cc_lb_pricing::PricingContext,
        regional_price: bool,
        cost_limited: bool,
    ) -> (i64, Option<String>, i64, Option<i64>) {
        // A background Response keeps this estimate as its recorded cost, so
        // the upper bound is for keys that limit cost.
        let can_cross_cache_cliff =
            limit_request.can_cross_cache_cliff && limit_request.muse_background.is_none();
        let capability = classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope);
        let fanout_multiplier = admission_fanout_multiplier(
            upstream_record.kind,
            capability,
            limit_request.fanout_multiplier,
        );
        let max_input_estimate = limit_request
            .input_tokens_estimate
            .saturating_mul(fanout_multiplier);
        let priced_input = match limit_request.muse_background {
            Some(JobInput::AtMost(max_input)) if cost_limited => max_input,
            _ => max_input_estimate,
        };
        let local_cache_input = limit_request.local_cache_input.map(|mut input| {
            input.uncached_input_tokens = input
                .uncached_input_tokens
                .saturating_mul(fanout_multiplier as u64);
            input.cache_prefix_5m_tokens = input
                .cache_prefix_5m_tokens
                .saturating_mul(fanout_multiplier as u64);
            input.cache_prefix_1h_tokens = input
                .cache_prefix_1h_tokens
                .saturating_mul(fanout_multiplier as u64);
            input
        });
        let sent_service_tier = if ctx.codex_backend {
            limit_request.service_tier.clone()
        } else {
            compat_service_tier_for_upstream(
                capability.unwrap_or(ProviderCapability::OpenaiResponses),
                upstream_record.kind,
                limit_request.service_tier.as_deref(),
                ctx.openai_oauth_compat.as_ref().is_some_and(|policy| {
                    policy.service_tier == cc_lb_domain::CoerceOrReject::Coerce
                }),
            )
        };
        let cost_estimate = if matches!(
            capability,
            Some(ProviderCapability::XaiVideos | ProviderCapability::XaiTts)
        ) {
            // Video generation and TTS have no upfront cost catalog; fail closed under CostUsd limits.
            None
        } else if limit_request.model.is_empty() {
            Some(0)
        } else if capability == Some(ProviderCapability::Muse3dGeneration) {
            // Meta publishes no 3D price; fail closed under CostUsd limits.
            None
        } else if let Some(media) = limit_request.muse_media {
            self.limit_cost_estimator.as_ref().and_then(|estimator| {
                estimator.estimate_muse_media(&limit_request.model, &media.usage())
            })
        } else if limit_request.muse_unbounded_background {
            None
        } else if capability == Some(ProviderCapability::XaiImages) {
            self.limit_cost_estimator.as_ref().and_then(|estimator| {
                estimator.estimate_xai_image_generation(
                    &limit_request.model,
                    limit_request.xai_image_count.unwrap_or(1),
                    limit_request.xai_image_quality.as_deref(),
                    limit_request.xai_image_resolution.as_deref(),
                    limit_request.xai_image_size.as_deref(),
                )
            })
        } else if limit_request.xai_unbounded_server_side_tools {
            // xAI server-side built-in tool invocations execute outside token-only estimation
            // and can exceed token reservations, so fail closed under CostUsd limits.
            None
        } else {
            self.limit_cost_estimator.as_ref().and_then(|estimator| {
                if let Some(estimate) = limit_request.modality_estimate {
                    estimator.estimate_max_with_modalities_for_context(
                        &limit_request.model,
                        estimate,
                        sent_service_tier.as_deref(),
                        pricing_context,
                    )
                } else if local_cache_input.is_none() && limit_request.body_bounded_cache_hint {
                    estimator.estimate_max_body_bounded_cache_for_context(
                        &limit_request.model,
                        priced_input.max(0) as u64,
                        limit_request.max_tokens.unwrap_or(0).max(0) as u64,
                        limit_request.use_image_rates,
                        sent_service_tier.as_deref(),
                        pricing_context,
                    )
                } else if let Some(input) = local_cache_input {
                    estimator.estimate_max_with_local_cache_and_images_for_context(
                        &limit_request.model,
                        input,
                        limit_request.max_tokens.unwrap_or(0).max(0) as u64,
                        limit_request.use_image_rates,
                        sent_service_tier.as_deref(),
                        pricing_context,
                    )
                } else {
                    estimator.estimate_max_with_cache_and_images_for_context(
                        &limit_request.model,
                        priced_input as u64,
                        limit_request.max_tokens.unwrap_or(0).max(0) as u64,
                        limit_request.estimated_cache_tokens,
                        can_cross_cache_cliff,
                        limit_request.use_image_rates,
                        sent_service_tier.as_deref(),
                        pricing_context,
                    )
                }
            })
        };
        let cost_estimate = match (cost_estimate, self.limit_cost_estimator.as_ref()) {
            (Some(tokens), Some(estimator)) => {
                let model = &limit_request.model;
                let tokens = if regional_price {
                    estimator.with_vertex_regional_uplift(model, tokens)
                } else {
                    tokens
                };
                // The regional surcharge covers tokens, not searches or fees.
                let search = if limit_request.may_search {
                    estimator.gemini_search_micros(model, pricing_context)
                } else {
                    0
                };
                let fee = if matches!(
                    capability,
                    Some(
                        ProviderCapability::GeminiGenerateContent
                            | ProviderCapability::GeminiInteractions
                    )
                ) {
                    estimator.gemini_generation_fee_micros(model, pricing_context)
                } else {
                    0
                };
                Some(tokens.saturating_add(search).saturating_add(fee))
            }
            (cost, _) => cost,
        };
        (
            max_input_estimate,
            sent_service_tier,
            fanout_multiplier,
            cost_estimate,
        )
    }

    fn build_limit_rejection_err(
        view: &PrincipalView,
        limit_engine: &LimitEngine,
        ctx: &RequestContext,
        subject: &AuthLimitSubject,
        upstream_record: &UpstreamRecord,
        limit_request: &LimitRequest,
        reason: RejectReason,
    ) -> LimitRejectionErr {
        let capability =
            crate::provider_capability::classify(&ctx.method, &ctx.path, ctx.provider_scope)
                .unwrap_or(ProviderCapability::AnthropicMessages);
        let (mut response, rejection) = limit_rejection_response(
            capability,
            reason,
            &limit_request.model,
            &subject.principal_id,
        );
        attach_limit_headers_from_record(
            response.headers_mut(),
            limit_engine,
            capability.provider(),
            &subject.key_id,
            &subject.record,
            view.default_limits(&subject.principal_id),
        );
        let info = LimitRejectionInfo {
            subject: cc_lb_lifecycle::LimitSubject {
                principal_id: subject.principal_id.clone(),
                key_id: subject.key_id.clone(),
            },
            request_summary: cc_lb_lifecycle::LimitRequestSummary {
                model: limit_request.model.clone(),
                path: ctx.path.clone(),
                method: ctx.method.as_str().to_owned(),
            },
            route_summary: cc_lb_lifecycle::RouteSummary {
                upstream_name: upstream_record.name.clone(),
            },
            limit_violation: rejection.limit_violation.map(str::to_owned),
            error_code: rejection.error_code,
            client_message: rejection.client_message,
            status: rejection.status.as_u16(),
            terminal_classification: rejection.terminal_classification,
            ws_origin: rejection.ws_origin,
        };
        LimitRejectionErr { response, info }
    }

    fn limit_rejection_to_ws_error(
        observer: Option<&LifecycleContext>,
        err: LimitRejectionErr,
    ) -> WebSocketError {
        let LimitRejectionErr { info, .. } = err;
        if let Some(observer) = observer {
            observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                event_id: observer.event_id().to_owned(),
                decision: cc_lb_lifecycle::LimitDecisionKind::Rejected {
                    reason: info.error_code.to_owned(),
                    status: info.status,
                    subject: info.subject,
                    request_summary: info.request_summary,
                    route_summary: info.route_summary,
                    limit_violation: info.limit_violation,
                },
            });
        }
        WebSocketError::new(info.status, info.error_code, info.client_message)
            .with_origin(info.ws_origin)
    }

    #[allow(clippy::result_large_err)]
    #[tracing::instrument(
        name = "proxy.reserve_limit",
        skip_all,
        fields(
            cc_lb.limit.decision = tracing::field::Empty,
            cc_lb.limit.violation = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
            error.type = tracing::field::Empty,
        )
    )]
    #[allow(clippy::too_many_arguments)]
    async fn reserve_limit(
        &self,
        view: &PrincipalView,
        ctx: &RequestContext,
        principal: &Principal,
        upstream_record: &UpstreamRecord,
        authn_success: &AuthnSuccess,
        pricing_context: cc_lb_pricing::PricingContext,
        regional_price: bool,
        verified_admission_model: Option<&str>,
        make_limit_request: impl FnOnce() -> LimitRequest,
    ) -> Result<Option<ActiveLimit>, LimitRejectionErr> {
        let (Some(limit_engine), Some(subject_provider)) = (
            self.limit_engine.as_ref(),
            self.limit_subject_provider.as_ref(),
        ) else {
            tracing::Span::current().record("cc_lb.limit.decision", "not_configured");
            return Ok(None);
        };
        let Some(subject) = subject_provider
            .limit_subject(ctx, principal, authn_success)
            .await
        else {
            tracing::Span::current().record("cc_lb.limit.decision", "not_applicable");
            return Ok(None);
        };
        let limit_request = make_limit_request();
        let (max_input_estimate, sent_service_tier, fanout_multiplier, cost_estimate) = self
            .compute_limit_reservation_inputs(
                ctx,
                upstream_record,
                &limit_request,
                pricing_context,
                regional_price,
                has_limit_kind(
                    &subject.record,
                    view.default_limits(&subject.principal_id),
                    LimitKind::CostUsd,
                ),
            );

        // The HTTP caller supplies the same view snapshot used for the check.
        // The limit subject and effective model must also match.
        let model_verified = verified_admission_model == Some(limit_request.model.as_str())
            && subject.principal_id == principal.id;
        let result =
            if crate::provider_capability::classify(&ctx.method, &ctx.path, ctx.provider_scope)
                == Some(ProviderCapability::GeminiInteractionResource)
            {
                limit_engine
                    .reserve_async_without_work(view, &subject.record, &subject.principal_id)
                    .await
            } else if let Some(job) = limit_request.muse_background {
                limit_engine
                    .reserve_async_for_job(
                        view,
                        &subject.record,
                        &subject.principal_id,
                        &limit_request.model,
                        model_verified,
                        limit_request.max_tokens,
                        max_input_estimate,
                        cost_estimate,
                        job,
                    )
                    .await
            } else if model_verified {
                limit_engine
                    .reserve_async_with_verified_model(
                        view,
                        &subject.record,
                        &subject.principal_id,
                        &limit_request.model,
                        limit_request.max_tokens,
                        max_input_estimate,
                        cost_estimate,
                    )
                    .await
            } else {
                limit_engine
                    .reserve_async(
                        view,
                        &subject.record,
                        &subject.principal_id,
                        &limit_request.model,
                        limit_request.max_tokens,
                        max_input_estimate,
                        cost_estimate,
                    )
                    .await
            };
        match result {
            Ok(reservation) => {
                tracing::Span::current().record("cc_lb.limit.decision", "allowed");
                Ok(Some(ActiveLimit {
                    subject,
                    request: limit_request,
                    fanout_multiplier,
                    service_tier: sent_service_tier,
                    pricing_context,
                    regional_price,
                    reservation: Some(reservation),
                }))
            }
            Err(reason) => {
                let err = Self::build_limit_rejection_err(
                    view,
                    limit_engine.as_ref(),
                    ctx,
                    &subject,
                    upstream_record,
                    &limit_request,
                    reason,
                );
                let span = tracing::Span::current();
                span.record("cc_lb.limit.decision", "rejected");
                span.record("otel.status_code", "ERROR");
                span.record("error.type", err.info.error_code);
                if let Some(violation) = err.info.limit_violation.as_deref() {
                    span.record("cc_lb.limit.violation", violation);
                }
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[tracing::instrument(
        name = "proxy.finish_response",
        skip_all,
        fields(
            http.response.status_code = i64::from(status.as_u16()),
            cc_lb.response_body_ms = tracing::field::Empty,
            cc_lb.request.finalize_ms = tracing::field::Empty,
        )
    )]
    async fn finish_success_response(
        &self,
        mut response: Response<Body>,
        dispatched_record: &UpstreamRecord,
        signer: Arc<dyn Signer>,
        stream_requested: bool,
        native_sse_framing_error: bool,
        active_limit: Option<ActiveLimit>,
        response_accounting_guard: Option<ResponseAccountingGuard>,
        duration: Duration,
        status: StatusCode,
        event_ctx: RequestEventContext,
        transform_ctx: ResponseTransformContext,
        compat_response_plan: Option<CompatResponsePlan>,
        prompt_cache_observation_context: Option<PromptCacheObservationContext>,
        mut response_affinity_context: ResponseAffinityContext,
        observer: Option<LifecycleContext>,
        keepalive_completion: Option<crate::cache_keepalive::LifecycleKeepaliveContext>,
        dispatch_started: Instant,
        dispatch_unix_secs: u64,
        mut probe_guard: Option<crate::upstream_health::ProbeGuard>,
        attempt_rate_limit: AttemptRateLimit,
        overload_already_recorded: bool,
        muse_list: Option<&muse_list::MuseListRequest<'_>>,
    ) -> Response<Body> {
        let mut compat_compact_pending = false;
        let compat_tier_policy = if response_affinity_context
            .openai_oauth_sent_service_tier
            .is_some()
        {
            usage_parser::ServiceTierMergePolicy::OpenaiOauth
        } else {
            usage_parser::ServiceTierMergePolicy::Standard
        };
        if let Some(plan) = compat_response_plan.as_ref() {
            match &plan.kind {
                CompatResponseKind::ResponsesAggregate { echo_metadata } => {
                    let aggregated = compat_response::aggregate_response(
                        response,
                        echo_metadata.clone(),
                        decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
                        compat_tier_policy,
                    )
                    .await;
                    response = match aggregated {
                        Ok(compat_response::AggregatedResponse {
                            response,
                            observed_usage,
                        }) => {
                            if response_affinity_context.precomputed_usage.is_none()
                                && let Some(mut observed_usage) = observed_usage
                            {
                                if let Some(sent) = response_affinity_context
                                    .openai_oauth_sent_service_tier
                                    .as_ref()
                                {
                                    usage_parser::apply_openai_oauth_service_tier(
                                        &mut observed_usage,
                                        sent.as_deref(),
                                    );
                                }
                                response_affinity_context.precomputed_usage = Some(observed_usage);
                            }
                            response
                        }
                        Err(error) => provider_error_response(
                            response_affinity_context.capability,
                            StatusCode::BAD_GATEWAY,
                            "server_error",
                            error.public_message(),
                            None,
                        ),
                    };
                }
                CompatResponseKind::Compact => {
                    let aggregated = compat_response::aggregate_response(
                        response,
                        None,
                        decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
                        compat_tier_policy,
                    )
                    .await;
                    response = match aggregated {
                        Ok(compat_response::AggregatedResponse {
                            response,
                            observed_usage,
                        }) => {
                            if response_affinity_context.precomputed_usage.is_none()
                                && let Some(mut observed_usage) = observed_usage
                            {
                                if let Some(sent) = response_affinity_context
                                    .openai_oauth_sent_service_tier
                                    .as_ref()
                                {
                                    usage_parser::apply_openai_oauth_service_tier(
                                        &mut observed_usage,
                                        sent.as_deref(),
                                    );
                                }
                                response_affinity_context.precomputed_usage = Some(observed_usage);
                            }
                            compat_compact_pending = true;
                            response
                        }
                        Err(error) => provider_error_response(
                            response_affinity_context.capability,
                            StatusCode::BAD_GATEWAY,
                            "server_error",
                            error.public_message(),
                            None,
                        ),
                    };
                }
                _ => {}
            }
        }
        // A translated OAuth Chat stream must not commit HTTP 200 before the
        // first output-bearing event. If Responses fails in its prefix, the
        // held headers can still carry the public provider error status/body.
        if let Some(CompatResponseKind::Chat { plan }) =
            compat_response_plan.as_ref().map(|plan| &plan.kind)
            && plan.stream
            && response.status().is_success()
        {
            response = match compat_response::inspect_chat_stream_response(
                response,
                compat_response::CHAT_STREAM_PREFIX_CAP_BYTES,
            )
            .await
            {
                Ok(compat_response::ChatStreamInspection::Ready(response))
                | Ok(compat_response::ChatStreamInspection::Failed(response)) => response,
                Err(error) => provider_error_response(
                    response_affinity_context.capability,
                    StatusCode::BAD_GATEWAY,
                    "server_error",
                    error.public_message(),
                    None,
                ),
            };
        }

        let status = response.status();
        // Audio endpoints and opaque file content downloads also stream binary/text
        // payloads without a JSON `stream` flag. Buffered transforms apply to semantic
        // JSON media types and Gemini OAuth envelopes, not arbitrary streamed bytes.
        let response_is_json = has_json_content_type(response.headers());
        let gemini_catalog = transform_ctx.gemini_oauth
            && response_affinity_context.capability == ProviderCapability::GeminiModels;
        let response_is_sse = is_sse_response(
            response.headers(),
            stream_requested,
            response_affinity_context.capability,
        );
        let unexpected_catalog_sse = gemini_catalog && status.is_success() && response_is_sse;
        let audio_stream = matches!(
            response_affinity_context.capability,
            ProviderCapability::OpenaiAudio
                | ProviderCapability::OpenaiAudioTranscriptions
                | ProviderCapability::XaiTts
                | ProviderCapability::MuseTranscribe
        ) && !response_is_json;
        let opaque_file_download = status.is_success()
            && (response_affinity_context.capability == ProviderCapability::OpenaiAccountOwned
                && is_openai_opaque_content_download(
                    &transform_ctx.request_method,
                    &transform_ctx.request_path,
                )
                || crate::muse::is_opaque_content_download(
                    response_affinity_context.capability,
                    &transform_ctx.request_method,
                    &transform_ctx.request_path,
                ));
        let stream_response = stream_requested || audio_stream || opaque_file_download;
        // A streamed public Responses request still gets a non-SSE error body
        // (Codex `{detail}`) buffered so it is rewritten to the public error shape.
        let compat_force_buffered = compat_response_plan.as_ref().is_some_and(|plan| {
            compat_response::requires_buffered_response(plan)
                || (matches!(&plan.kind, CompatResponseKind::ResponsesStream { .. })
                    && !response_is_sse)
                || (matches!(&plan.kind, CompatResponseKind::Chat { .. }) && !status.is_success())
        });
        let buffered_transform_required = !opaque_file_download
            && (compat_force_buffered
                || transform_ctx.gemini_oauth
                || (response_is_json
                    && transform_ctx.effective_response_transform_hook().is_some()));
        let restricted_codex_models = transform_ctx.codex_backend
            && response_affinity_context.capability == ProviderCapability::OpenaiModels
            && self
                .dynamic_view
                .load()
                .principal_view
                .has_model_allowlist(&transform_ctx.principal.id);
        // An account-wide page must pass the ownership filter below, whatever
        // the request body or the response content type says about streaming.
        let muse_account_list = crate::muse::listing::listed_kind(
            response_affinity_context.capability,
            &transform_ctx.request_method,
            &transform_ctx.request_path,
        )
        .is_some();
        let force_buffered_response = compat_force_buffered
            || restricted_codex_models
            || muse_account_list
            || (gemini_catalog && status.is_success())
            || response_affinity_context.capability
                == ProviderCapability::GeminiCachedContentsCreate
            // The ID in a JSON answer must be bound before the client sees it,
            // even when the request asked for a stream.
            || (response_affinity_context.capability == ProviderCapability::GeminiInteractions
                && !response_is_sse);
        if native_sse_framing_error
            || (!force_buffered_response
                && (response_is_sse || (stream_response && !buffered_transform_required)))
        {
            let provider = response_affinity_context.capability.provider();
            let response_status = response.status();
            let mut response = self.relay_response(
                response,
                signer,
                response_status,
                stream_requested,
                native_sse_framing_error,
                response_accounting_guard,
                event_ctx.clone(),
                transform_ctx,
                compat_response_plan.clone(),
                prompt_cache_observation_context,
                response_affinity_context,
                observer,
                keepalive_completion,
                dispatch_started,
                dispatch_unix_secs,
                probe_guard,
                attempt_rate_limit,
                overload_already_recorded,
            );
            self.attach_limit_headers(&mut response, active_limit.as_ref(), provider);
            return response;
        }

        let (mut parts, mut body) = response.into_parts();
        if unexpected_catalog_sse {
            // The headers already violate the catalog protocol. Drop the stream
            // without polling it; it may be unbounded or never produce a frame.
            body = Body::empty();
        }
        strip_hop_by_hop(&mut parts.headers);
        let mut body_buf: Vec<u8> = Vec::new();
        // Requested streams requiring JSON/OAuth transforms use the path's cap;
        // ordinary buffered responses are bounded by `max_buffered_response_bytes`;
        // non-SSE, non-JSON streaming responses relay incrementally above.
        let body_cap = if stream_response {
            body_cap_for_path(&self.config, &transform_ctx.request_path)
        } else {
            self.config.max_buffered_response_bytes
        };
        let mut body_collect_failed = false;
        let mut body_limit_terminal = false;
        let response_body_timing = event_ctx.stage_timings.response_body.clone();
        let body_collect_started = response_body_timing.opened_at();
        let mut last_activity_heartbeat_at = body_collect_started;
        let mut activity_heartbeat = new_activity_heartbeat_interval();
        while !unexpected_catalog_sse
            && let Some(frame) = body_frame_with_heartbeat(
                &mut body,
                observer.as_ref(),
                &mut last_activity_heartbeat_at,
                &mut activity_heartbeat,
            )
            .await
        {
            match frame {
                Ok(frame) => {
                    if let Ok(data) = frame.into_data() {
                        maybe_emit_chunk_heartbeat(
                            Instant::now(),
                            &mut last_activity_heartbeat_at,
                            &mut activity_heartbeat,
                            observer.as_ref(),
                        );
                        if !push_buffered_data(
                            &data,
                            &body,
                            body_cap,
                            &mut body_buf,
                            &mut body_collect_failed,
                            &mut body_limit_terminal,
                        ) {
                            tracing::warn!(
                                request_id = %event_ctx.request_id,
                                path = %transform_ctx.request_path,
                                body_cap,
                                buffered_bytes = body_buf.len(),
                                chunk_bytes = data.len(),
                                "buffered upstream response exceeded body cap"
                            );
                            break;
                        }
                    }
                }
                Err(_source) => {
                    body_collect_failed = true;
                    break;
                }
            }
        }
        response_body_timing.stop();
        if let Some(o) = observer.as_ref() {
            o.set_io_timings(response_body_timing.snapshot());
        }
        let first_body_chunk_at = response_body_timing.first_chunk_at();
        let body_chunk_count = response_body_timing.chunk_count();
        let finalize_started = Instant::now();
        let body = if body_collect_failed {
            Bytes::new()
        } else {
            Bytes::from(body_buf)
        };
        let body_collect_ms = duration_to_ms(body_collect_started.elapsed());
        let first_body_chunk_ms = first_body_chunk_at
            .map(|t| duration_to_ms(t.saturating_duration_since(body_collect_started)));
        tracing::debug!(
            request_id = %event_ctx.request_id,
            status = status.as_u16(),
            proxy_setup_ms = event_ctx.proxy_setup_ms,
            shape_ms = ?event_ctx.stage_timings.shape_ms,
            sign_ms = ?event_ctx.stage_timings.sign_ms,
            upstream_ttfb_ms = ?event_ctx.stage_timings.upstream_ttfb_ms,
            first_body_chunk_ms = ?first_body_chunk_ms,
            upstream_body_ms = body_collect_ms,
            body_chunk_count = body_chunk_count,
            body_bytes = body.len(),
            total_ms = duration_to_ms(duration),
            "request latency breakdown"
        );
        let semantic_body = if body_collect_failed || unexpected_catalog_sse {
            None
        } else {
            match decode_full_body(
                &parts.headers,
                &body,
                decompression_output_budget_bytes(self.config.messages_body_cap_bytes),
            ) {
                Ok(Some(plaintext)) => Some(semantic_body_bytes(&body, plaintext)),
                Ok(None) => {
                    if let Some(encoding) = parts
                        .headers
                        .get(http::header::CONTENT_ENCODING)
                        .and_then(|v| v.to_str().ok())
                    {
                        tracing::warn!(
                            request_id = %event_ctx.request_id,
                            content_encoding = encoding,
                            "skipping usage extraction: unsupported content-encoding"
                        );
                        None
                    } else {
                        Some(body.clone())
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        request_id = %event_ctx.request_id,
                        %error,
                        "skipping usage extraction: failed to decode response body"
                    );
                    None
                }
            }
        };
        let gemini_unwrapped_body = (!gemini_catalog && transform_ctx.gemini_oauth)
            .then_some(semantic_body.as_ref())
            .flatten()
            .and_then(|body| unwrap_gemini_code_assist_body(body).ok().flatten());
        let mut vertex_response_translated = false;
        let mut vertex_translation_failed = false;
        let mut vertex_catalog_translation_failed = false;
        let mut semantic_body = gemini_unwrapped_body.clone().or(semantic_body);
        if transform_ctx.vertex
            && status.is_success()
            && !body_collect_failed
            && let Some(body) = semantic_body.as_deref()
        {
            match translate_vertex_response(
                body,
                &transform_ctx.request_path,
                response_affinity_context.capability,
                transform_ctx.vertex_location.as_deref(),
            ) {
                Ok(None) => {}
                Ok(Some(translated)) => {
                    vertex_response_translated = true;
                    parts.headers = sanitize_downstream_response_headers(
                        std::mem::take(&mut parts.headers),
                        translated.len(),
                        None,
                    );
                    semantic_body = Some(translated);
                }
                Err(reason) => {
                    tracing::warn!(
                        request_id = %event_ctx.request_id,
                        reason,
                        "invalid Vertex response shape"
                    );
                    vertex_translation_failed = true;
                    vertex_catalog_translation_failed =
                        response_affinity_context.capability == ProviderCapability::GeminiModels;
                    semantic_body = None;
                    parts.status = if vertex_catalog_translation_failed {
                        StatusCode::BAD_GATEWAY
                    } else {
                        StatusCode::SERVICE_UNAVAILABLE
                    };
                }
            }
        }
        let usage_shape = compat_response_plan
            .as_ref()
            .filter(|plan| matches!(plan.kind, CompatResponseKind::Chat { .. }))
            .map(|_| crate::provider_capability::UsageShape::OpenaiResponses)
            .unwrap_or_else(|| response_affinity_context.capability.usage_shape());
        let skip_full_image_ast = matches!(
            usage_shape,
            crate::provider_capability::UsageShape::XaiImages
                | crate::provider_capability::UsageShape::MuseImages
        ) && status.is_success()
            && !transform_ctx.vertex
            && compat_response_plan.is_none()
            && transform_ctx.effective_response_transform_hook().is_none();
        let mut response_body_json = if skip_full_image_ast {
            None
        } else {
            semantic_body
                .as_ref()
                .and_then(|body| sonic_rs::from_slice::<Value>(body).ok())
        };
        // Client listings may be paginated or scoped to a single operation.
        // Only scheduler discovery can replace a credential's catalog.
        if !transform_ctx.codex_backend
            && matches!(status.as_u16(), 400 | 403 | 404)
            && let Some(error) = response_body_json.as_ref().and_then(|v| v.get("error"))
        {
            self.dynamic_view.load().model_support.observe_error(
                dispatched_record,
                &event_ctx.canonical_model_id,
                &transform_ctx.request_path,
                error,
                dispatch_unix_secs,
            );
        }
        let tier_policy = if response_affinity_context
            .openai_oauth_sent_service_tier
            .is_some()
        {
            usage_parser::ServiceTierMergePolicy::OpenaiOauth
        } else {
            usage_parser::ServiceTierMergePolicy::Standard
        };
        let observation = if skip_full_image_ast {
            semantic_body.as_deref().map_or_else(
                usage_parser::NonStreamObservation::default,
                if usage_shape == crate::provider_capability::UsageShape::MuseImages {
                    usage_parser::observe_muse_images_json_body
                } else {
                    usage_parser::observe_xai_images_json_body
                },
            )
        } else {
            response_body_json.as_ref().map_or_else(
                usage_parser::NonStreamObservation::default,
                |value| {
                    usage_parser::observe_non_stream_json_value_for_shape_with_policy(
                        value,
                        usage_shape,
                        tier_policy,
                    )
                },
            )
        };
        let chat_raw_usage = response_affinity_context
            .precomputed_usage
            .clone()
            .or_else(|| {
                compat_response_plan
                    .as_ref()
                    .filter(|plan| matches!(plan.kind, CompatResponseKind::Chat { .. }))
                    .and_then(|_| {
                        crate::openai_compat::chat::responses_usage_from_sse_with_policy(
                            &body,
                            tier_policy,
                        )
                        .map(|usage| responses_usage_value_to_counts(&usage, tier_policy))
                    })
            });
        let observation = match chat_raw_usage {
            Some(usage) => usage_parser::NonStreamObservation {
                usage,
                canonical_error: observation.canonical_error,
            },
            None => observation,
        };
        let abnormal_stop = response_body_json
            .as_ref()
            .and_then(usage_parser::detect_abnormal_stop_non_stream);
        let mut usage = observation.usage;
        if usage.gemini_audio_returned
            && status.is_success()
            && response_affinity_context
                .capability
                .generates_gemini_content()
            && let Some(o) = observer.as_ref()
        {
            o.set_audio_returned();
        }
        let muse_limit = (response_affinity_context.capability.provider() == Provider::Muse)
            .then(|| {
                crate::muse::settlement::LimitHold::new(
                    self.limit_engine.as_ref(),
                    response_accounting_guard.as_ref(),
                )
            })
            .flatten();
        let finished_muse_creation = response_body_json
            .as_ref()
            .filter(|_| status.is_success())
            .and_then(|body| {
                crate::muse::settlement::finished_creation_usage(
                    response_affinity_context.capability,
                    body,
                )
            });
        let created_muse_job = response_body_json
            .as_ref()
            .filter(|_| status.is_success())
            .and_then(|body| {
                crate::muse::settlement::created_job(response_affinity_context.capability, body)
            })
            .map(|(kind, id)| {
                crate::muse::settlement::job_key(response_affinity_context.upstream_id, kind, id)
            });
        if created_muse_job.is_some() {
            usage = UsageCounts::default();
            if let Some(limit) = muse_limit.as_ref() {
                if let Some(finished) = finished_muse_creation.as_ref() {
                    limit.charge_measured(Some(&event_ctx.canonical_model_id), finished);
                } else {
                    // Nothing else charges the creating key if nobody reads
                    // the job.
                    limit.keep_estimate(true);
                }
            }
        }
        let muse_settlement =
            if crate::muse::settlement::defers_usage(response_affinity_context.capability) {
                let observed = std::mem::take(&mut usage);
                response_body_json
                    .as_ref()
                    .filter(|_| status.is_success() && observed.has_billable_usage())
                    .and_then(|body| {
                        crate::muse::settlement::finished_job(
                            response_affinity_context.capability,
                            body,
                        )
                    })
                    .zip(self.async_job_settlement_store.clone())
                    .map(|((kind, id), store)| crate::muse::settlement::Settlement {
                        store,
                        key: crate::muse::settlement::job_key(
                            response_affinity_context.upstream_id,
                            kind,
                            id,
                        ),
                        settled_at_unix_secs: i64::try_from(unix_secs(self.clock.now()))
                            .unwrap_or(i64::MAX),
                        usage: observed,
                        parse: response_affinity_context.settlement_parse.take(),
                        settler: crate::muse::settlement::Settler::Poll,
                    })
            } else {
                // Later reads find the job settled instead of waiting for it.
                finished_muse_creation
                    .zip(created_muse_job.clone())
                    .zip(self.async_job_settlement_store.clone())
                    .map(
                        |((usage, key), store)| crate::muse::settlement::Settlement {
                            store,
                            key,
                            settled_at_unix_secs: i64::try_from(unix_secs(self.clock.now()))
                                .unwrap_or(i64::MAX),
                            usage,
                            parse: None,
                            settler: crate::muse::settlement::Settler::Creation,
                        },
                    )
            };
        if response_affinity_context.precomputed_usage.is_none()
            && let Some(sent) = response_affinity_context
                .openai_oauth_sent_service_tier
                .as_ref()
        {
            usage_parser::apply_openai_oauth_service_tier(&mut usage, sent.as_deref());
        }
        let native_response_failed = response_body_json.as_ref().is_some_and(|value| {
            matches!(
                value.get("object").and_then(Value::as_str),
                Some("response" | "interaction")
            ) && value.get("status").and_then(Value::as_str) == Some("failed")
        });
        let declared_provider_error = matches!(
            response_body_json
                .as_ref()
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str),
            Some("error" | "response.failed")
        );
        let canonical_upstream_error = if status.is_client_error() || status.is_server_error() {
            response_body_json
                .as_ref()
                .and_then(usage_parser::observe_http_error_value)
        } else if native_response_failed {
            observation.canonical_error
        } else {
            None
        };
        let non_error_status_response_failed = !(status.is_client_error()
            || status.is_server_error())
            && canonical_upstream_error.is_some();
        // Provider error text can echo the credential; the parser masks it
        // before its store cap so a secret split by the cap cannot survive.
        // Successful responses never get here.
        let retry_after = canonical_upstream_error
            .as_ref()
            .and_then(usage_parser::CanonicalUpstreamError::retry_after)
            .map(ToOwned::to_owned);
        let (upstream_error_type, parsed_upstream_message, upstream_error_code) =
            canonical_upstream_error
                .map(|error| error.into_parts(signer.as_ref()))
                .unwrap_or_default();
        let upstream_error_message = match parsed_upstream_message {
            Some(message) => Some(message),
            None if status.is_client_error() || status.is_server_error() => semantic_body
                .as_ref()
                .filter(|body| !body.is_empty())
                .map(|body| scrubbed_upstream_error_body(signer.as_ref(), body, false)),
            None => None,
        };
        let mut downstream_body = if body_collect_failed {
            parts.status = if response_affinity_context.capability
                == ProviderCapability::GeminiCachedContentsCreate
            {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::BAD_GATEWAY
            };
            parts.headers.clear();
            parts.headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            );
            provider_error_body(
                response_affinity_context.capability,
                parts.status,
                "api_error",
                UPSTREAM_BUFFERED_BODY_FAILED_MESSAGE,
                None,
            )
        } else if vertex_translation_failed {
            let (status, error_type, message) = if vertex_catalog_translation_failed {
                (
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    "invalid Vertex model catalog",
                )
            } else {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
                )
            };
            parts.status = status;
            parts.headers.clear();
            parts.headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            );
            provider_error_body(
                response_affinity_context.capability,
                status,
                error_type,
                message,
                None,
            )
        } else if gemini_unwrapped_body.is_some() || gemini_catalog || vertex_response_translated {
            semantic_body.clone().unwrap_or(body)
        } else {
            body
        };
        if status.is_success()
            && let Some(unwrapped) = gemini_unwrapped_body
        {
            downstream_body = unwrapped;
            parts.headers = sanitize_downstream_response_headers(
                std::mem::take(&mut parts.headers),
                downstream_body.len(),
                None,
            );
        }
        if gemini_catalog
            && status.is_success()
            && !body_collect_failed
            && let Some(decoded) = semantic_body.as_ref()
        {
            downstream_body = decoded.clone();
            parts.headers = sanitize_downstream_response_headers(
                std::mem::take(&mut parts.headers),
                downstream_body.len(),
                None,
            );
        }
        if response_affinity_context.capability == ProviderCapability::OpenaiModels
            && !response_affinity_context
                .codex_catalog_eligible_oauth_ids
                .is_empty()
            && compat_response_plan.is_none()
            && status.is_success()
            && !body_collect_failed
            && let Some(value) = response_body_json.as_ref()
        {
            let view = self.dynamic_view.load();
            if let Some(routed) = view.upstreams_snapshot().iter().find(|u| {
                u.id == response_affinity_context.upstream_id
                    && u.kind == StorageUpstreamKind::OpenaiOauth
            }) {
                let base_url = routed
                    .base_url
                    .as_ref()
                    .map(url::Url::as_str)
                    .unwrap_or("https://chatgpt.com/backend-api/codex")
                    .to_owned();
                let now_unix_secs = unix_secs(self.clock.now());
                if let Some(live_snapshot) = cc_lb_control::parse_codex_models_snapshot(
                    routed.id,
                    None,
                    base_url,
                    now_unix_secs,
                    value,
                ) {
                    let eligible_oauth_ids =
                        &response_affinity_context.codex_catalog_eligible_oauth_ids;
                    let has_other_warm = {
                        let cache = view.codex_model_catalog_cache.read();
                        eligible_oauth_ids.iter().any(|id| {
                            *id != routed.id && cache.has_fresh_snapshot(*id, now_unix_secs)
                        })
                    };
                    // Read-only merge with already-warm scheduler snapshots;
                    // never mutate `codex_model_catalog_cache` on the request
                    // hot path (scheduler owns account-fenced writes).
                    let merged = if has_other_warm {
                        view.codex_model_catalog_cache
                            .read()
                            .merge_live_with_cached_catalog(
                                eligible_oauth_ids,
                                &live_snapshot,
                                now_unix_secs,
                            )
                    } else {
                        None
                    };
                    if let Some(merged) = merged {
                        let principal_id = response_affinity_context.principal_id.as_str();
                        let is_model_allowed =
                            |model: &str| view.principal_view.is_model_allowed(principal_id, model);
                        if let Some(filtered) = crate::openai_compat::models::codex_model_list(
                            &merged,
                            &is_model_allowed,
                        ) && let Ok(merged_bytes) = serde_json::to_vec(&filtered)
                        {
                            downstream_body = Bytes::from(merged_bytes);
                            parts.headers.remove(http::header::ETAG);
                            parts.headers = sanitize_downstream_response_headers(
                                std::mem::take(&mut parts.headers),
                                downstream_body.len(),
                                None,
                            );
                        }
                    }
                }
            }
        }
        let mut muse_list_unresolved = false;
        if status.is_success()
            && !body_collect_failed
            && let Some(kind) = crate::muse::listing::listed_kind(
                response_affinity_context.capability,
                &transform_ctx.request_method,
                &transform_ctx.request_path,
            )
        {
            let page = match (
                response_body_json.take(),
                response_affinity_context.store.as_ref(),
            ) {
                (Some(page), Some(store)) => {
                    Box::pin(self.owned_muse_page(
                        store.as_ref(),
                        crate::muse::listing::Owner {
                            principal_id: &response_affinity_context.principal_id,
                            upstream_id: response_affinity_context.upstream_id,
                            owner_epoch: response_affinity_context.owner_epoch,
                            now_unix_secs: unix_secs(self.clock.now()),
                            ttl_secs: response_affinity_context.ttl_secs,
                        },
                        kind,
                        page,
                        muse_list,
                    ))
                    .await
                }
                _ => Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
                )),
            };
            muse_list_unresolved = page.is_err();
            match page {
                Ok(page) => {
                    // The transform hook must not see the account-wide page either.
                    semantic_body = Some(page.clone());
                    downstream_body = page;
                    parts.headers.remove(http::header::ETAG);
                    parts.headers = sanitize_downstream_response_headers(
                        std::mem::take(&mut parts.headers),
                        downstream_body.len(),
                        None,
                    );
                }
                Err((status, message)) => {
                    semantic_body = None;
                    parts.status = status;
                    parts.headers.clear();
                    parts.headers.insert(
                        CONTENT_TYPE,
                        HeaderValue::from_static("application/json; charset=utf-8"),
                    );
                    downstream_body = provider_error_body(
                        response_affinity_context.capability,
                        parts.status,
                        "api_error",
                        message,
                        None,
                    );
                }
            }
        }
        if !body_collect_failed {
            if compat_compact_pending {
                if parts.status.is_success() {
                    match compat_response::compact_response_body(&downstream_body) {
                        Ok(compacted) => {
                            downstream_body = Bytes::from(compacted);
                            parts.headers = sanitize_downstream_response_headers(
                                std::mem::take(&mut parts.headers),
                                downstream_body.len(),
                                None,
                            );
                        }
                        Err(_) => {
                            parts.status = StatusCode::BAD_GATEWAY;
                            downstream_body = provider_error_body(
                                response_affinity_context.capability,
                                parts.status,
                                "server_error",
                                "invalid compaction response",
                                None,
                            );
                        }
                    }
                }
            } else if let Some(plan) = compat_response_plan.as_ref() {
                let principal_view = self.dynamic_view.load();
                let principal_id = transform_ctx.principal.id.clone();
                let is_model_allowed = |model: &str| {
                    principal_view
                        .principal_view
                        .is_model_allowed(&principal_id, model)
                };
                match compat_response::convert_buffered_plan(
                    plan,
                    parts.status,
                    std::mem::take(&mut parts.headers),
                    downstream_body.clone(),
                    &is_model_allowed,
                ) {
                    Ok(converted) => {
                        let (converted_parts, converted_body) = converted.into_parts();
                        parts = converted_parts;
                        downstream_body = match converted_body.collect().await {
                            Ok(collected) => collected.to_bytes(),
                            Err(_) => Bytes::new(),
                        };
                    }
                    Err(error) => {
                        tracing::warn!(
                            upstream_id = %response_affinity_context.upstream_id,
                            capability = ?response_affinity_context.capability,
                            collect_error = ?error,
                            upstream_body_bytes = downstream_body.len(),
                            "buffered compatibility response conversion failed",
                        );
                        parts.status = StatusCode::BAD_GATEWAY;
                        downstream_body = provider_error_body(
                            response_affinity_context.capability,
                            parts.status,
                            "server_error",
                            error.public_message(),
                            None,
                        );
                    }
                }
            }
        }
        let converted_compat_error = if !body_collect_failed
            && status.is_success()
            && !vertex_translation_failed
            && (parts.status.is_client_error() || parts.status.is_server_error())
        {
            let parsed_json = sonic_rs::from_slice::<Value>(&downstream_body).ok();
            let canonical = parsed_json
                .as_ref()
                .and_then(usage_parser::observe_http_error_value);
            let retry_after = canonical
                .as_ref()
                .and_then(usage_parser::CanonicalUpstreamError::retry_after)
                .map(ToOwned::to_owned);
            let (error_type, parsed_msg, upstream_error_code) = canonical
                .map(|err| err.into_parts(signer.as_ref()))
                .unwrap_or_default();
            let error_message = match parsed_msg {
                Some(message) => Some(message),
                None if !downstream_body.is_empty() => Some(scrubbed_upstream_error_body(
                    signer.as_ref(),
                    &downstream_body,
                    false,
                )),
                None => None,
            };
            Some((
                parts.status,
                error_type,
                error_message,
                upstream_error_code,
                retry_after,
            ))
        } else {
            None
        };
        if !body_collect_failed
            && transform_ctx.codex_backend
            && parts.status.is_success()
            && response_affinity_context.capability == ProviderCapability::OpenaiModels
        {
            let view = self.dynamic_view.load();
            let principal_id = &transform_ctx.principal.id;
            if view.principal_view.has_model_allowlist(principal_id) {
                match filter_codex_models_catalog(
                    &downstream_body,
                    &view.principal_view,
                    principal_id,
                ) {
                    Ok(filtered) => downstream_body = filtered,
                    Err(()) => {
                        parts.status = StatusCode::BAD_GATEWAY;
                        downstream_body = provider_error_body(
                            response_affinity_context.capability,
                            parts.status,
                            "server_error",
                            "invalid models catalog",
                            None,
                        );
                    }
                }
                // Both arms replace the body, so the upstream length and
                // encoding headers no longer describe it.
                parts.headers = sanitize_downstream_response_headers(
                    std::mem::take(&mut parts.headers),
                    downstream_body.len(),
                    None,
                );
            }
        }
        let mut buffered_transform_error: Option<ResponseTransformError> = None;
        let mut keepalive_transformed_json = None;
        let mut keepalive_body_replaced = false;
        let mut catalog_body_replaced = false;
        let mut catalog_error = None;
        if !body_collect_failed
            && !unexpected_catalog_sse
            && (transform_ctx.gemini_oauth || response_is_json)
            && let (Some(hook), Some(semantic_body)) = (
                transform_ctx.effective_response_transform_hook(),
                semantic_body,
            )
        {
            match hook.transform_response(TransformResponseRequest {
                request_id: event_ctx.request_id.clone(),
                principal: transform_ctx.principal.clone(),
                upstream: transform_ctx.upstream.clone(),
                request_method: transform_ctx.request_method.clone(),
                request_path: transform_ctx.request_path.clone(),
                canonical_model_id: event_ctx.canonical_model_id.clone(),
                response_status: parts.status,
                response_headers: sanitized_response_headers_for_plugin(&parts.headers),
                body: semantic_body.clone(),
            }) {
                Ok(result) => {
                    catalog_body_replaced = gemini_catalog
                        && matches!(
                            &result,
                            cc_lb_upstream::TransformResponseResult::Replace { body: Some(_), .. }
                        );
                    if keepalive_completion
                        .as_ref()
                        .is_some_and(|context| context.observes_response())
                        && let cc_lb_upstream::TransformResponseResult::Replace {
                            body: Some(body),
                            ..
                        } = &result
                    {
                        keepalive_body_replaced = true;
                        keepalive_transformed_json = sonic_rs::from_slice::<Value>(body).ok();
                    }
                    let transformed = apply_buffered_transform_result(
                        parts.status,
                        std::mem::take(&mut parts.headers),
                        downstream_body,
                        result,
                    );
                    parts.status = transformed.status;
                    parts.headers = transformed.headers;
                    downstream_body = transformed.body;
                }
                Err(error) => {
                    tracing::warn!(
                        request_id = %event_ctx.request_id,
                        %error,
                        "response transform failed open to original upstream response"
                    );
                    buffered_transform_error = Some(error);
                }
            }
        }
        if gemini_catalog
            && status.is_success()
            && !body_collect_failed
            && (!catalog_body_replaced || parts.status.is_success())
        {
            let replacement_json = catalog_body_replaced
                .then(|| sonic_rs::from_slice::<Value>(&downstream_body).ok())
                .flatten();
            let catalog_json = if catalog_body_replaced {
                replacement_json.as_ref()
            } else {
                response_body_json.as_ref()
            };
            match catalog_json
                .filter(|_| !unexpected_catalog_sse)
                .ok_or(crate::gemini_oauth_catalog::CatalogError::InvalidModels)
                .and_then(crate::gemini_oauth_catalog::project_fetch_available_models)
                .and_then(|native| {
                    serde_json::to_vec(&native)
                        .map_err(|_| crate::gemini_oauth_catalog::CatalogError::InvalidModels)
                }) {
                Ok(native) => {
                    downstream_body = Bytes::from(native);
                    parts.headers = sanitize_downstream_response_headers(
                        std::mem::take(&mut parts.headers),
                        downstream_body.len(),
                        None,
                    );
                }
                Err(_) => {
                    let message = "invalid Gemini OAuth catalog response";
                    catalog_error = Some(message);
                    parts.status = StatusCode::BAD_GATEWAY;
                    downstream_body = provider_error_body(
                        response_affinity_context.capability,
                        parts.status,
                        "api_error",
                        message,
                        None,
                    );
                    parts.headers = sanitize_downstream_response_headers(
                        std::mem::take(&mut parts.headers),
                        downstream_body.len(),
                        None,
                    );
                    parts
                        .headers
                        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                }
            }
        }
        let mut affinity_bind_failed = muse_list_unresolved;
        if parts.status.is_success() && !body_collect_failed && !vertex_translation_failed {
            let mut affinity_keys = response_affinity_context.pending_request_keys.clone();
            if response_affinity_context.capability == ProviderCapability::OpenaiRealtimeCall
                && let Some(location) = parts
                    .headers
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                && let Some(key) =
                    realtime_call_affinity_key(&response_affinity_context.principal_id, location)
            {
                affinity_keys.push(key);
            }
            // Do not gate this scan on request tools: a successful buffered response can
            // introduce unsolicited provider state (e.g. an Anthropic web-search result or
            // an OpenAI response id) that later requests must pin.
            let now_unix_secs = unix_secs(self.clock.now());
            let response_expiry = if response_affinity_context.capability
                == ProviderCapability::GeminiCachedContentsCreate
            {
                response_body_json
                    .as_ref()
                    .and_then(|response_json| gemini_cached_content_expiry(response_json).ok())
                    .filter(|expiry| *expiry > now_unix_secs)
            } else if response_affinity_context.capability == ProviderCapability::MuseFiles {
                response_body_json
                    .as_ref()
                    .and_then(|file| file.get("expires_at"))
                    .and_then(Value::as_u64)
            } else {
                None
            };
            let mut stored_ids = Vec::new();
            let extraction_failed = if let Some(response_json) = response_body_json.as_ref() {
                match extract_response_affinity_keys(
                    response_affinity_context.capability,
                    response_json,
                    &response_affinity_context.principal_id,
                ) {
                    Ok(response_keys) => {
                        stored_ids.extend(response_keys.stored_response_id);
                        affinity_keys.extend(response_keys.keys);
                        if response_affinity_context.response_storage_allowed {
                            stored_ids
                                .extend(response_keys.item_keys.iter().map(|key| key.value_sha256));
                            affinity_keys.extend(response_keys.item_keys);
                        }
                        response_affinity_context.capability
                            == ProviderCapability::GeminiCachedContentsCreate
                            && response_expiry.is_none()
                    }
                    Err(_) => true,
                }
            } else {
                matches!(
                    response_affinity_context.capability,
                    ProviderCapability::GeminiCachedContentsCreate
                        | ProviderCapability::GeminiInteractions
                )
            };
            if extraction_failed
                || bind_upstream_affinity_keys(
                    &response_affinity_context,
                    &affinity_keys,
                    now_unix_secs,
                    response_expiry,
                    &stored_ids,
                )
                .await
                .is_err()
            {
                tracing::warn!("failed to safely bind upstream affinity before buffered response");
                affinity_bind_failed = true;
                parts.status = StatusCode::SERVICE_UNAVAILABLE;
                parts.headers.clear();
                parts.headers.insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static("application/json; charset=utf-8"),
                );
                downstream_body = provider_error_body(
                    response_affinity_context.capability,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "api_error",
                    UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
                    None,
                );
            }
        }
        if let Some(key) = created_muse_job
            && let Some(store) = self.async_job_settlement_store.clone()
        {
            crate::muse::settlement::spawn_record_created(
                store,
                AsyncJobRecord {
                    key,
                    principal_id: response_affinity_context.principal_id.clone(),
                    model: Some(event_ctx.canonical_model_id.clone())
                        .filter(|model| !model.is_empty()),
                    create_request_id: event_ctx.request_id.clone(),
                    created_at_unix_secs: i64::try_from(unix_secs(self.clock.now()))
                        .unwrap_or(i64::MAX),
                },
            );
        }
        // Files and 3D jobs have no expiry of their own, so their ownership
        // ends when the owner deletes them or Meta no longer has them.
        if matches!(
            response_affinity_context.capability,
            ProviderCapability::MuseFiles | ProviderCapability::Muse3dJob
        ) && ((status == StatusCode::NOT_FOUND
            && !transform_ctx.request_path.ends_with("/content"))
            || (status.is_success() && transform_ctx.request_method == Method::DELETE))
            && let Some(key) = path_affinity_key(
                response_affinity_context.capability,
                &transform_ctx.request_path,
                &response_affinity_context.principal_id,
            )
            && let Some(store) = response_affinity_context.store.clone()
        {
            tokio::spawn(async move {
                if let Err(error) = store.unbind_upstream_affinities(&[key]).await {
                    tracing::warn!(%error, "failed to remove deleted Muse resource ownership");
                }
            });
        }
        let client_status = parts.status;
        if !overload_already_recorded {
            let http_overload = !body_collect_failed
                && !affinity_bind_failed
                && (parts.status == StatusCode::SERVICE_UNAVAILABLE
                    || parts.status.as_u16() == 529);
            let declared_overload_retry_after = if !http_overload
                && !body_collect_failed
                && !affinity_bind_failed
                && (declared_provider_error
                    || native_response_failed
                    || non_error_status_response_failed)
            {
                let now_unix_secs = i64::try_from(unix_secs(self.clock.now())).unwrap_or(i64::MAX);
                response_body_json
                    .as_ref()
                    .map(|value| {
                        crate::error_envelope::classify_provider_error(
                            value,
                            parts.status.as_u16(),
                            Some(now_unix_secs),
                        )
                    })
                    .filter(|classified| classified.is_overload)
                    .map(|classified| classified.retry_after)
            } else {
                None
            };
            if http_overload || declared_overload_retry_after.is_some() {
                let reason = crate::upstream_health::HealthDegradationReason::Overload;
                let now_unix_secs = i64::try_from(unix_secs(self.clock.now())).unwrap_or(i64::MAX);
                let retry_after = crate::error_envelope::parse_retry_after_from_headers(
                    &parts.headers,
                    now_unix_secs,
                )
                .or_else(|| declared_overload_retry_after.flatten())
                .or_else(|| {
                    converted_compat_error
                        .as_ref()
                        .and_then(|(_, _, _, _, ra)| ra.as_deref())
                        .and_then(|s| s.parse::<u64>().ok())
                        .map(|secs| Duration::from_secs(secs.min(18_000)))
                });
                self.finish_attempt_overload(
                    response_affinity_context.upstream_id,
                    retry_after,
                    reason,
                    &mut probe_guard,
                );
            } else if response_affinity_context.counts_for_health_recovery
                && !body_collect_failed
                && parts.status.is_success()
                && !non_error_status_response_failed
                && !native_response_failed
                && !declared_provider_error
                && !vertex_translation_failed
                && abnormal_stop.is_none()
                && !affinity_bind_failed
                && buffered_transform_error.is_none()
            {
                self.finish_attempt_success(
                    response_affinity_context.upstream_id,
                    &mut probe_guard,
                    attempt_rate_limit,
                );
            }
        }
        let keepalive_response_json = if keepalive_body_replaced {
            keepalive_transformed_json.as_ref()
        } else {
            response_body_json.as_ref()
        };
        if let Some(context) = keepalive_completion
            && (!body_collect_failed || body_limit_terminal)
        {
            let cache_anchor_age = first_body_chunk_at
                .unwrap_or(context.request_dispatched_at)
                .elapsed();
            let can_renew_response = !body_collect_failed
                && parts.status.is_success()
                && !non_error_status_response_failed
                && !native_response_failed
                && !declared_provider_error
                && abnormal_stop.is_none()
                && !affinity_bind_failed
                && buffered_transform_error.is_none()
                && !(keepalive_body_replaced
                    && keepalive_response_json.is_some_and(|value| {
                        matches!(
                            value.get("type").and_then(Value::as_str),
                            Some("error" | "response.failed")
                        ) || (value.get("object").and_then(Value::as_str) == Some("response")
                            && value.get("status").and_then(Value::as_str) == Some("failed"))
                    }));
            context.complete(
                &self.cache_keepalive,
                can_renew_response
                    .then_some(keepalive_response_json)
                    .flatten(),
                cache_anchor_age,
                usage
                    .cache_read_input_tokens
                    .saturating_add(usage.cache_creation_input_tokens),
            );
        }
        let completed_successfully = !body_collect_failed
            && parts.status.is_success()
            && !non_error_status_response_failed
            && !native_response_failed
            && !declared_provider_error
            && !vertex_translation_failed
            && abnormal_stop.is_none()
            && !affinity_bind_failed
            && buffered_transform_error.is_none();
        if completed_successfully && !response_affinity_context.session_hint_keys.is_empty() {
            self.record_provider_session_hint_keys(
                response_affinity_context.capability.provider(),
                &response_affinity_context.principal_id,
                &response_affinity_context.session_hint_keys,
                response_affinity_context.upstream_id,
            );
        }
        if parts.status.is_success()
            && (response_affinity_context.capability != ProviderCapability::GeminiGenerateContent
                || completed_successfully)
            && let Some(context) = prompt_cache_observation_context.as_ref()
        {
            let now = self.clock.now();
            let now_unix_secs = unix_secs(now);
            let prompt_cache_usage = PromptCacheUsage::from(&usage);
            if usage.has_billable_usage() && !gemini_cache::is_implicit(context) {
                let decode = decode_prompt_cache_observations_pure(
                    context,
                    prompt_cache_usage,
                    dispatch_unix_secs,
                );
                publish_prompt_cache_observations_with_usage(
                    context,
                    &decode,
                    prompt_cache_usage,
                    now_unix_secs,
                );
            } else {
                cache::publish_native_completion(
                    context,
                    prompt_cache_usage,
                    response_affinity_context.gemini_template.as_deref(),
                    response_affinity_context.gemini_prediction,
                    now,
                );
            }
        }
        // Hand the reservation to the reconcile subscriber for every buffered outcome:
        // it reconciles a measured success and refunds errors on `RequestTerminated`.
        if let Some(response_accounting_guard) = response_accounting_guard {
            response_accounting_guard.forget();
        }
        if let (Some(limit_engine), Some(active_limit)) =
            (self.limit_engine.as_ref(), active_limit.as_ref())
        {
            attach_limit_headers_from_engine(
                &mut parts.headers,
                limit_engine.as_ref(),
                response_affinity_context.capability.provider(),
                &active_limit.subject.key_id,
                &active_limit.subject.principal_id,
            );
        }

        if muse_settlement.is_some()
            && let Some(limit) = muse_limit.as_ref()
        {
            limit.refund();
        }
        if let Some(settlement) = muse_settlement
            && !affinity_bind_failed
            && buffered_transform_error.is_none()
            && let Some(o) = observer.clone()
        {
            let response_span = tracing::Span::current();
            response_span.record(
                "cc_lb.response_body_ms",
                numeric_attribute(Some(body_collect_ms)).as_value(),
            );
            crate::muse::settlement::spawn_finish(
                o,
                settlement,
                crate::muse::settlement::Completion {
                    status: client_status,
                    body_bytes: downstream_body.len() as u64,
                    body_chunk_count,
                    sse_event_count: 0,
                    first_body_chunk_ms,
                    first_content_delta_ms: None,
                    proxy_setup_ms: event_ctx.proxy_setup_ms,
                    body_ms: body_collect_ms,
                    failure: non_error_status_response_failed.then(|| {
                        cc_lb_lifecycle::StreamError {
                            error_type: upstream_error_type
                                .unwrap_or_else(|| "response_failed".to_owned()),
                            error_message: upstream_error_message
                                .unwrap_or_else(|| "The provider response failed".to_owned()),
                            upstream_error_code,
                            ..Default::default()
                        }
                    }),
                },
            );
            return Response::from_parts(parts, Body::from(downstream_body));
        }
        let finalize_ms = if let Some(o) = observer.as_ref() {
            if usage.has_billable_usage() {
                o.set_usage_counts(&usage, true);
            }
            if usage.has_billable_usage() {
                o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                    event_id: o.event_id().to_owned(),
                    usage: to_usage_snapshot(&usage),
                    source: cc_lb_lifecycle::UsageSource::NonStreamBody,
                });
            }
            let stream_result = if body_collect_failed {
                Err(cc_lb_lifecycle::StreamError {
                    error_type: UPSTREAM_RESPONSE_BODY_ERROR_TYPE.to_owned(),
                    error_message: UPSTREAM_BUFFERED_BODY_FAILED_MESSAGE.to_owned(),
                    ..Default::default()
                })
            } else if let Some(message) = catalog_error {
                Err(cc_lb_lifecycle::StreamError {
                    error_type: "api_error".to_owned(),
                    error_message: message.to_owned(),
                    ..Default::default()
                })
            } else if affinity_bind_failed {
                Err(affinity_stream_error())
            } else if let Some(error) = buffered_transform_error.as_ref() {
                Err(cc_lb_lifecycle::StreamError {
                    error_type: "response_transform_error".to_owned(),
                    error_message: error.to_string(),
                    ..Default::default()
                })
            } else if non_error_status_response_failed {
                Err(cc_lb_lifecycle::StreamError {
                    error_type: upstream_error_type
                        .clone()
                        .unwrap_or_else(|| "response_failed".to_owned()),
                    error_message: upstream_error_message
                        .clone()
                        .unwrap_or_else(|| "The provider response failed".to_owned()),
                    ..Default::default()
                })
            } else if let Some((_, err_type, err_message, _, _)) = converted_compat_error.as_ref() {
                Err(cc_lb_lifecycle::StreamError {
                    error_type: err_type.clone().unwrap_or_else(|| "api_error".to_owned()),
                    error_message: err_message
                        .clone()
                        .unwrap_or_else(|| "The upstream compatibility response failed".to_owned()),
                    ..Default::default()
                })
            } else {
                Ok(cc_lb_lifecycle::StreamSuccess {
                    usage: to_usage_snapshot(&usage),
                    usage_present: usage.has_billable_usage(),
                    sse_event_count: 0,
                    body_bytes: Some(downstream_body.len() as u64),
                    body_chunk_count: Some(body_chunk_count),
                    first_body_chunk_ms,
                    ..Default::default()
                })
            };
            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::StreamCompleted {
                event_id: o.event_id().to_owned(),
                result: stream_result,
            });
            o.set_termination_timings(
                event_ctx.proxy_setup_ms,
                Some(body_collect_ms),
                first_body_chunk_ms,
            );
            if status.is_client_error()
                || status.is_server_error()
                || non_error_status_response_failed
            {
                if upstream_error_type.is_some()
                    || upstream_error_message.is_some()
                    || (status == StatusCode::TOO_MANY_REQUESTS
                        && parts.headers.get(RETRY_AFTER).is_none()
                        && retry_after.is_some())
                {
                    o.emit_lifecycle(
                        cc_lb_lifecycle::LifecycleEvent::RequestLogUpstreamErrorObserved {
                            event_id: o.event_id().to_owned(),
                            error_type: upstream_error_type.unwrap_or_default(),
                            error_message: upstream_error_message.unwrap_or_default(),
                            upstream_error_code,
                            retry_after: (status == StatusCode::TOO_MANY_REQUESTS
                                && parts.headers.get(RETRY_AFTER).is_none())
                            .then_some(retry_after.clone())
                            .flatten(),
                        },
                    );
                }
                let code = if status.is_client_error() {
                    UpstreamErrorCode::Upstream4xx
                } else if status.is_server_error() {
                    UpstreamErrorCode::Upstream5xx
                } else {
                    UpstreamErrorCode::StreamError
                };
                o.set_upstream_error(status, code);
            } else if body_collect_failed {
                o.set_upstream_error(client_status, UpstreamErrorCode::StreamError);
            } else if let Some(message) = catalog_error {
                o.emit_lifecycle(
                    cc_lb_lifecycle::LifecycleEvent::RequestLogUpstreamErrorObserved {
                        event_id: o.event_id().to_owned(),
                        error_type: "api_error".to_owned(),
                        error_message: message.to_owned(),
                        upstream_error_code: None,
                        retry_after: None,
                    },
                );
                o.set_upstream_error(client_status, UpstreamErrorCode::StreamError);
            } else if affinity_bind_failed {
                o.set_failure(InternalFailure {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    error_code: error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                    error: InternalError {
                        stage: InternalErrorStage::Storage,
                        kind: InternalErrorKind::Unavailable,
                        message: Some(UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE.to_owned()),
                    },
                });
            } else if buffered_transform_error.is_some() {
                o.set_upstream_error(status, UpstreamErrorCode::StreamError);
            } else if let Some(stop) = abnormal_stop.as_ref() {
                o.emit_lifecycle(
                    cc_lb_lifecycle::LifecycleEvent::RequestLogUpstreamErrorObserved {
                        event_id: o.event_id().to_owned(),
                        error_type: stop.stop_reason.clone(),
                        error_message: abnormal_stop_error_message(stop),
                        upstream_error_code: None,
                        retry_after: None,
                    },
                );
                let code = usage_parser::abnormal_stop_code(&stop.stop_reason);
                o.set_upstream_error(client_status, code);
            } else if let Some((
                converted_status,
                err_type,
                err_message,
                err_code,
                err_retry_after,
            )) = converted_compat_error
            {
                if err_type.is_some()
                    || err_message.is_some()
                    || (converted_status == StatusCode::TOO_MANY_REQUESTS
                        && parts.headers.get(RETRY_AFTER).is_none()
                        && err_retry_after.is_some())
                {
                    o.emit_lifecycle(
                        cc_lb_lifecycle::LifecycleEvent::RequestLogUpstreamErrorObserved {
                            event_id: o.event_id().to_owned(),
                            error_type: err_type.unwrap_or_default(),
                            error_message: err_message.unwrap_or_default(),
                            upstream_error_code: err_code,
                            retry_after: (converted_status == StatusCode::TOO_MANY_REQUESTS
                                && parts.headers.get(RETRY_AFTER).is_none())
                            .then_some(err_retry_after)
                            .flatten(),
                        },
                    );
                }
                let code = if converted_status.is_client_error() {
                    UpstreamErrorCode::Upstream4xx
                } else if converted_status.is_server_error() {
                    UpstreamErrorCode::Upstream5xx
                } else {
                    UpstreamErrorCode::StreamError
                };
                o.set_upstream_error(client_status, code);
            } else {
                o.set_success_status(client_status);
            }
            let finalize_ms = duration_to_ms(finalize_started.elapsed());
            o.set_finalize_ms(finalize_ms);
            o.finish();
            finalize_ms
        } else {
            duration_to_ms(finalize_started.elapsed())
        };
        let response_span = tracing::Span::current();
        response_span.record(
            "cc_lb.response_body_ms",
            numeric_attribute(Some(body_collect_ms)).as_value(),
        );
        response_span.record(
            "cc_lb.request.finalize_ms",
            numeric_attribute(Some(finalize_ms)).as_value(),
        );
        Response::from_parts(parts, Body::from(downstream_body))
    }

    async fn join_local(
        mut futures: Vec<ConcurrentAttemptFuture<'_>>,
    ) -> Vec<Result<AttemptResponse, AttemptFailure>> {
        let mut futures = futures.drain(..).map(Some).collect::<Vec<_>>();
        let mut outputs = (0..futures.len())
            .map(|_| None)
            .collect::<Vec<Option<Result<AttemptResponse, AttemptFailure>>>>();
        std::future::poll_fn(move |cx| {
            let mut all_ready = true;
            for index in 0..futures.len() {
                let Some(mut future) = futures[index].take() else {
                    continue;
                };
                match future.as_mut().poll(cx) {
                    Poll::Ready(Ok(output)) => outputs[index] = Some(Ok(output)),
                    Poll::Ready(Err(error)) => return Poll::Ready(vec![Err(error)]),
                    Poll::Pending => {
                        futures[index] = Some(future);
                        all_ready = false;
                    }
                }
            }
            if all_ready {
                Poll::Ready(outputs.iter_mut().filter_map(Option::take).collect())
            } else {
                Poll::Pending
            }
        })
        .await
    }
    async fn join_values<T: Send>(
        mut futures: Vec<Pin<Box<dyn Future<Output = T> + Send + '_>>>,
    ) -> Vec<T> {
        let mut futures = futures.drain(..).map(Some).collect::<Vec<_>>();
        let mut outputs = (0..futures.len()).map(|_| None).collect::<Vec<Option<T>>>();
        std::future::poll_fn(move |cx| {
            let mut all_ready = true;
            for index in 0..futures.len() {
                let Some(mut future) = futures[index].take() else {
                    continue;
                };
                match future.as_mut().poll(cx) {
                    Poll::Ready(output) => outputs[index] = Some(output),
                    Poll::Pending => {
                        futures[index] = Some(future);
                        all_ready = false;
                    }
                }
            }
            if all_ready {
                Poll::Ready(outputs.iter_mut().filter_map(Option::take).collect())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    async fn collect_response_bodies_concurrently(
        responses: Vec<FanoutAttemptResponse>,
        cap: usize,
    ) -> Vec<(
        StatusCode,
        HeaderMap,
        Result<Bytes, compat_response::CollectError>,
        Option<Option<String>>,
        ResponseTransformDirective,
    )> {
        let mut futures: Vec<ResponseBodyFuture<'_>> = Vec::with_capacity(responses.len());
        for attempt in responses {
            let (parts, body) = attempt.response.into_parts();
            let sent_service_tier = attempt.openai_oauth_sent_service_tier;
            let directive = attempt.response_transform_directive;
            futures.push(Box::pin(async move {
                let result = compat_response::collect_body(body, cap).await;
                (
                    parts.status,
                    parts.headers,
                    result,
                    sent_service_tier,
                    directive,
                )
            }));
        }
        Self::join_values(futures).await
    }

    async fn run_upstream_attempts_concurrently(
        &self,
        count: usize,
        inputs: ConcurrentAttemptInputs<'_, '_>,
    ) -> (
        Vec<Result<AttemptResponse, AttemptFailure>>,
        AttemptTimings,
        Option<Bytes>,
    ) {
        let ConcurrentAttemptInputs {
            authenticated,
            reserved,
            ctx,
            parsed_body,
            principal,
            routed,
            signer,
            observer,
            cache_metadata,
            shared_request_started,
        } = inputs;
        // One response-body interval for the whole fan-out: it reopens at each
        // branch's headers, so it starts at the last ones, which are also the
        // ones the observer keeps as the TTFB.
        let response_body = BodyIoTiming::default();
        let mut states = (0..count)
            .map(|_| {
                (
                    AttemptTimings {
                        response_body: response_body.clone(),
                        ..AttemptTimings::default()
                    },
                    None::<Bytes>,
                    shared_request_started.clone(),
                )
            })
            .collect::<Vec<_>>();
        let mut futures: Vec<ConcurrentAttemptFuture<'_>> = Vec::with_capacity(count);
        for (timings, shaped_body, dispatched_at) in &mut states {
            futures.push(Box::pin(self.run_upstream_attempt(
                authenticated,
                reserved,
                ctx,
                parsed_body,
                principal,
                routed,
                signer.clone(),
                observer,
                timings,
                shaped_body,
                cache_metadata,
                dispatched_at,
            )));
        }
        let results = Self::join_local(futures).await;
        let (timings, shaped_body, _) = states
            .into_iter()
            .next()
            .expect("concurrent fan-out has at least one attempt");
        (results, timings, shaped_body)
    }

    /// Dispatch one attempt to `routed` (already announced with
    /// `UpstreamAttempt`), and on a response emit `UpstreamResponseStarted` so
    /// header subscribers ingest it even when the attempt later fails over.
    #[allow(clippy::too_many_arguments)]
    async fn run_upstream_attempt(
        &self,
        authenticated: &crate::authn_rail::Authenticated,
        reserved: Option<&Reserved>,
        ctx: &RequestContext,
        parsed_body: Option<&Value>,
        principal: &Principal,
        routed: &RoutedUpstream<'_>,
        signer: Arc<dyn Signer>,
        observer: Option<&LifecycleContext>,
        attempt_timings: &mut AttemptTimings,
        shaped_body_out: &mut Option<Bytes>,
        cache_metadata: &RequestCacheMetadata,
        keepalive_request_started: &Arc<
            tokio::sync::OnceCell<(Instant, Option<crate::cache_keepalive::RequestStartOrder>)>,
        >,
    ) -> Result<AttemptResponse, AttemptFailure> {
        let attempt_scope = match reserved {
            Some(reserved) => reserved.begin_attempt(),
            None => Scoped::unreserved_for_lifecycle(),
        };
        let attempt_result = self
            .attempt(
                authenticated,
                self.dispatcher.as_ref(),
                attempt_scope,
                ctx,
                parsed_body,
                principal,
                &routed.route,
                routed.record.kind,
                signer,
                routed.raw_passthrough_base_url.as_ref(),
                observer,
                attempt_timings,
                shaped_body_out,
                cache_metadata,
                keepalive_request_started,
            )
            .await?;
        let response = &attempt_result.response;
        if let Some(o) = observer {
            let stream_requested = o.stream_requested();
            let capability =
                classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope)
                    .unwrap_or(ProviderCapability::AnthropicMessages);
            let response_is_sse = is_sse_response(response.headers(), stream_requested, capability);
            let compat_forces_buffered =
                attempt_result
                    .compat_response_plan
                    .as_ref()
                    .is_some_and(|plan| {
                        compat_response::requires_buffered_response(plan)
                            || (matches!(&plan.kind, CompatResponseKind::Chat { .. })
                                && !response.status().is_success())
                    });
            let audio_stream = matches!(
                capability,
                ProviderCapability::OpenaiAudio
                    | ProviderCapability::OpenaiAudioTranscriptions
                    | ProviderCapability::XaiTts
                    | ProviderCapability::MuseTranscribe
            ) && !has_json_content_type(response.headers());
            let opaque_file_download = response.status().is_success()
                && (capability == ProviderCapability::OpenaiAccountOwned
                    && is_openai_opaque_content_download(&ctx.method, &ctx.path)
                    || crate::muse::is_opaque_content_download(capability, &ctx.method, &ctx.path));
            let protocol = if response_is_sse && !compat_forces_buffered {
                cc_lb_request_log::RequestProtocol::HttpSse
            } else if !compat_forces_buffered
                && response.status().is_success()
                && (opaque_file_download
                    || (!has_json_content_type(response.headers())
                        && (stream_requested || audio_stream)))
            {
                cc_lb_request_log::RequestProtocol::HttpStream
            } else {
                cc_lb_request_log::RequestProtocol::Http
            };
            o.replace_attempt_timings(attempt_timings.stages());
            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UpstreamResponseStarted {
                event_id: o.event_id().to_owned(),
                status: response.status().as_u16(),
                headers: header_snapshot_from(response.headers(), routed.record.kind),
                observed_at_unix_millis: Some(unix_now_ms(&*self.clock)),
                bulkhead_wait_ms: attempt_timings.bulkhead_wait_ms,
                dns_ms: attempt_timings.dns_ms,
                connect_ms: attempt_timings.connect_ms,
                connection_reused: attempt_timings.connection_reused,
                shape_ms: attempt_timings.shape_ms,
                sign_ms: attempt_timings.sign_ms,
                upstream_ttfb_ms: attempt_timings.upstream_ttfb_ms,
                protocol: Some(protocol),
                oauth_token_generation: attempt_timings.oauth_token_generation,
            });
        }
        Ok(attempt_result)
    }

    /// Terminal relay of a failed attempt that is not failed over.
    fn relay_attempt_failure(
        &self,
        failure: AttemptFailure,
        capability: ProviderCapability,
        active_limit: Option<&ActiveLimit>,
        observer: Option<&LifecycleContext>,
        attempt_timings: &AttemptTimings,
        provider: Provider,
    ) -> Response<Body> {
        let (mut response, failure) = failure.into_response_and_failure(capability);
        self.attach_limit_headers(&mut response, active_limit, provider);
        if let Some(o) = observer {
            o.replace_attempt_timings(attempt_timings.stages());
            o.terminate_failure(failure);
        }
        response
    }

    /// Applies the public API compatibility rules of ChatGPT subscriptions.
    async fn prepare_for_chatgpt_subscription(
        &self,
        authenticated: &crate::Authenticated,
        ctx: &RequestContext,
        parsed_body: Option<&Value>,
        capability: ProviderCapability,
    ) -> Result<PreparedCompatRequest, CompatReject> {
        if capability == ProviderCapability::OpenaiRealtimeCall {
            return compat_realtime::prepare_realtime_call(ctx).await;
        }
        prepare_request(
            authenticated,
            ctx,
            parsed_body,
            capability,
            StorageUpstreamKind::OpenaiOauth,
            ctx.openai_oauth_compat
                .as_ref()
                .unwrap_or(&self.config.openai_oauth_compat),
            self.config.files_body_cap_bytes,
        )
        .await
    }

    fn emit_routing_failure_event(
        &self,
        observer: Option<&LifecycleContext>,
        status: StatusCode,
        message: &str,
        routing_trace: Option<RoutingTrace>,
    ) {
        if let Some(o) = observer {
            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                event_id: o.event_id().to_owned(),
                result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                routing_trace,
            });
            o.set_failure(InternalFailure {
                status,
                error_code: error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                error: InternalError {
                    stage: InternalErrorStage::RouterFilter,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(message.to_owned()),
                },
            });
            o.finish();
        }
    }

    fn attach_limit_headers(
        &self,
        response: &mut Response<Body>,
        active_limit: Option<&ActiveLimit>,
        provider: Provider,
    ) {
        let (Some(limit_engine), Some(active_limit)) = (self.limit_engine.as_ref(), active_limit)
        else {
            return;
        };
        attach_limit_headers_from_engine(
            response.headers_mut(),
            limit_engine.as_ref(),
            provider,
            &active_limit.subject.key_id,
            &active_limit.subject.principal_id,
        );
    }

    /// Admin fire-now warmup only. Main request path feeds
    /// `lifecycle_subscription_quota_subscriber` via UpstreamResponseStarted events.
    ///
    /// `oauth_token_generation` is the stored OAuth generation of the credential
    /// that produced `headers` (`openai_oauth` only). Generation-tagged samples
    /// go only to the durable sink, whose writer fences them against the
    /// current credential; they never touch the in-memory cache directly.
    pub fn ingest_subscription_quota_headers(
        &self,
        headers: &HeaderMap,
        upstream_id: Uuid,
        observed_at: SystemTime,
        oauth_token_generation: Option<u64>,
    ) {
        if self.subscription_quota_sink.is_none() && self.subscription_quota_cache.is_none() {
            return;
        }
        let observed_at_unix_millis = system_time_to_unix_millis(observed_at);
        for record in
            build_subscription_quota_samples(headers, upstream_id, observed_at_unix_millis)
        {
            self.publish_ingested_subscription_quota(record, oauth_token_generation);
        }
    }

    /// Admin-native warmup responses use their provider-specific quota parser.
    /// `oauth_token_generation` follows [`Self::ingest_subscription_quota_headers`].
    pub fn ingest_subscription_quota_observations(
        &self,
        observations: &[cc_lb_quota::UnifiedQuotaObservation],
        upstream_id: Uuid,
        observed_at: SystemTime,
        oauth_token_generation: Option<u64>,
    ) {
        if self.subscription_quota_sink.is_none() && self.subscription_quota_cache.is_none() {
            return;
        }
        let observed_at_unix_millis = system_time_to_unix_millis(observed_at);
        for observation in observations {
            let record = cc_lb_quota::unified_observation_to_sample(
                upstream_id,
                observation.clone(),
                observed_at_unix_millis,
            );
            self.publish_ingested_subscription_quota(record, oauth_token_generation);
        }
    }

    fn publish_ingested_subscription_quota(
        &self,
        record: cc_lb_storage_api::SubscriptionQuotaSample,
        oauth_token_generation: Option<u64>,
    ) {
        match oauth_token_generation {
            Some(generation) => {
                if let Some(sink) = &self.subscription_quota_sink {
                    let _ = sink.enqueue_oauth(record, generation);
                }
            }
            None => {
                if let Some(cache) = &self.subscription_quota_cache {
                    cache.upsert_observation(&record);
                }
                if let Some(sink) = &self.subscription_quota_sink {
                    let _ = sink.enqueue(record);
                }
            }
        }
    }

    fn parse(
        &self,
        req: Request<Bytes>,
        extra_strip_headers: &[http::HeaderName],
    ) -> (RequestContext, Option<Box<Response<Body>>>) {
        let (mut parts, body) = req.into_parts();
        let provider_scope = parts.extensions.get::<ProviderScope>().copied();
        let path = parts.uri.path().to_owned();
        let cap = body_cap_for_path(&self.config, &path);
        let body_too_large = (body.len() > cap).then(|| {
            Box::new(anthropic_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "request body exceeds configured cap",
            ))
        });

        let request_id = header_to_string(&parts.headers, "request-id")
            .or_else(|| header_to_string(&parts.headers, "x-request-id"))
            .unwrap_or_else(next_request_id);

        let downstream_headers = {
            strip_hop_by_hop(&mut parts.headers);
            self.strip_ingress_headers_with_extra(&mut parts.headers, extra_strip_headers);
            parts.headers.remove("x-cc-lb-emulate");
            parts.headers
        };
        let ctx = RequestContext::builder()
            .request_id(request_id)
            .thread_id(None)
            .requested_service_tier(None)
            .provider_scope(provider_scope.map(|scope| scope.0))
            .codex_backend(parts.extensions.get::<CodexBackendSurface>().is_some())
            .downstream_headers(downstream_headers)
            .method(parts.method)
            .path(path)
            .query(parts.uri.query().map(ToOwned::to_owned))
            .body_bytes(body)
            .cache_breakpoints(Vec::new())
            .canonical_model_id(String::new())
            .cache_pricing(CachePricingSummary::default())
            .build();
        (ctx, body_too_large)
    }

    #[allow(clippy::too_many_arguments)]
    #[tracing::instrument(
        name = "proxy.upstream_attempt",
        skip_all,
        fields(
            cc_lb.upstream.id = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
            error.type = tracing::field::Empty,
            http.response.status_code = tracing::field::Empty,
            cc_lb.upstream.bulkhead_wait_ms = tracing::field::Empty,
            cc_lb.upstream.dns_ms = tracing::field::Empty,
            cc_lb.upstream.connect_ms = tracing::field::Empty,
            cc_lb.upstream.connection_reused = tracing::field::Empty,
            cc_lb.upstream.shape_ms = tracing::field::Empty,
            cc_lb.upstream.sign_ms = tracing::field::Empty,
            cc_lb.upstream.ttfb_ms = tracing::field::Empty,
        )
    )]
    async fn attempt(
        &self,
        authenticated: &crate::authn_rail::Authenticated,
        dispatcher: &dyn UpstreamDispatch,
        attempt_scope: Scoped<'_>,
        ctx: &RequestContext,
        parsed_body: Option<&Value>,
        principal: &Principal,
        route: &RouteDecision,
        upstream_kind: StorageUpstreamKind,
        signer: Arc<dyn Signer>,
        _raw_passthrough_base_url: Option<&Url>,
        observer: Option<&LifecycleContext>,
        timings: &mut AttemptTimings,
        shaped_body_out: &mut Option<Bytes>,
        cache_metadata: &RequestCacheMetadata,
        keepalive_request_started: &Arc<
            tokio::sync::OnceCell<(Instant, Option<crate::cache_keepalive::RequestStartOrder>)>,
        >,
    ) -> Result<AttemptResponse, AttemptFailure> {
        tracing::Span::current().record(
            "cc_lb.upstream.id",
            tracing::field::display(route.upstream_id),
        );
        let shape_start = Instant::now();
        if let Some(o) = observer {
            o.begin_attempt(shape_start);
        }
        *shaped_body_out = None;
        let mut shaped_ctx = ctx.clone();
        let mut compat_response_plan = None;
        if upstream_kind == StorageUpstreamKind::OpenaiOauth
            && !ctx.codex_backend
            && let Some(capability) =
                classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope)
        {
            let prepared = self
                .prepare_for_chatgpt_subscription(authenticated, ctx, parsed_body, capability)
                .await
                .map_err(AttemptFailure::CompatReject)?;
            let realtime_conversion = capability == ProviderCapability::OpenaiRealtimeCall
                && prepared.query.as_deref()
                    == Some(crate::openai_compat::realtime::REALTIME_CALL_QUERY);
            compat_response_plan = prepared.response_plan;
            let changed = prepared.body != ctx.body_bytes
                || prepared.path != ctx.path
                || prepared.query != ctx.query;
            shaped_ctx.path = prepared.path;
            shaped_ctx.query = prepared.query;
            shaped_ctx.body_bytes = prepared.body;
            if changed {
                shaped_ctx.downstream_headers = compat_request::rewritten_headers(
                    shaped_ctx.downstream_headers,
                    shaped_ctx.body_bytes.len(),
                    true,
                );
            }
            // A converted response is parsed by cc-lb, so ask the backend for an
            // uncompressed body instead of the client's accepted encodings.
            if compat_response_plan.is_some() {
                shaped_ctx
                    .downstream_headers
                    .remove(http::header::ACCEPT_ENCODING);
            }
            // Public OpenAI API clients routed to the ChatGPT Codex backend
            // (`chatgpt.com/backend-api/codex/...`) do not send Codex client
            // headers; Cloudflare on `chatgpt.com` rejects non-Codex/generic
            // SDK `User-Agent` values with 403 `error code: 1010`. Preserve
            // headers when the caller already identifies via `originator`, and
            // skip Realtime calls targeting `api.openai.com`.
            if !matches!(
                capability,
                ProviderCapability::OpenaiRealtimeCall | ProviderCapability::OpenaiRealtimeHangup
            ) && !shaped_ctx.downstream_headers.contains_key("originator")
            {
                shaped_ctx.downstream_headers.insert(
                    http::header::USER_AGENT,
                    HeaderValue::from_static("codex-cli"),
                );
                shaped_ctx.downstream_headers.insert(
                    HeaderName::from_static("originator"),
                    HeaderValue::from_static("codex_cli_rs"),
                );
            }
            if realtime_conversion {
                shaped_ctx
                    .downstream_headers
                    .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                shaped_ctx.downstream_headers.insert(
                    HeaderName::from_static("openai-alpha"),
                    compat_realtime::realtime_call_headers(),
                );
            }
            if capability == ProviderCapability::OpenaiResponsesInputTokens {
                shaped_ctx.downstream_headers.insert(
                    HeaderName::from_static("x-cc-lb-emulate"),
                    HeaderValue::from_static("input-tokens-ws"),
                );
            }
        }
        if ctx.codex_backend
            && classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope)
                == Some(ProviderCapability::OpenaiModels)
            && self
                .dynamic_view
                .load()
                .principal_view
                .has_model_allowlist(authenticated.principal_id())
        {
            shaped_ctx
                .downstream_headers
                .remove(http::header::ACCEPT_ENCODING);
        }
        let shape_context = shaped_ctx.dialect_shape_context();
        // Codex's backend has no hangup route. Both public and Codex-alias
        // hangups go to the Realtime origin with the OAuth token of the account
        // that created the call; affinity already pinned this attempt to it.
        let realtime_hangup = upstream_kind == StorageUpstreamKind::OpenaiOauth
            && classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope)
                == Some(ProviderCapability::OpenaiRealtimeHangup);
        let effective_upstream;
        let shape_upstream = if upstream_kind.provider() == Provider::Xai {
            let capability =
                classify_provider_capability(&ctx.method, &ctx.path, ctx.provider_scope);
            let xai_facts = crate::xai::request::inspect_xai_request_with_raw_bytes(
                capability.unwrap_or(ProviderCapability::XaiResponses),
                parsed_body,
                Some(ctx.body_bytes.as_ref()),
            );
            let target = capability.map_or(crate::xai::request::XaiTargetHost::Default, |cap| {
                crate::xai::request::xai_operation_target_host(cap, false, &xai_facts)
            });
            let configured_base_url = match &route.upstream {
                Upstream::XaiDirect { base_url } => base_url.as_ref(),
                _ => None,
            };
            let resolved = crate::xai::request::resolve_xai_base_url(
                upstream_kind_for_candidate(upstream_kind),
                configured_base_url,
                target,
                &default_base_url(StorageUpstreamKind::XaiApiKey),
            );
            effective_upstream = Upstream::XaiDirect {
                base_url: Some(resolved),
            };
            &effective_upstream
        } else {
            &route.upstream
        };
        let mut shaped = match tracing::info_span!("proxy.shape").in_scope(|| {
            if realtime_hangup {
                return shape_request(
                    &RawPassthroughDialect {
                        base_url: self.config.openai_realtime_origin.clone(),
                        openai_oauth: false,
                    },
                    &shape_context,
                    shape_upstream,
                    principal,
                );
            }
            shape_request(
                route.dialect.as_ref(),
                &shape_context,
                shape_upstream,
                principal,
            )
        }) {
            Ok(shaped) => shaped,
            Err(source) => {
                tracing::warn!(%source, "shape_request failed; failing closed");
                return Err(AttemptFailure::Shape(source));
            }
        };
        shaped.set_upstream_id(route.upstream_id);
        let response_transform_directive = shaped.response_transform_directive();
        timings.shape_ms = Some(duration_to_ms(shape_start.elapsed()));
        if let Some(shape_ms) = timings.shape_ms {
            tracing::Span::current().record(
                "cc_lb.upstream.shape_ms",
                numeric_attribute(Some(shape_ms)).as_value(),
            );
        }
        *shaped_body_out = Some(shaped.body().clone());
        let openai_oauth_sent_service_tier = (upstream_kind == StorageUpstreamKind::OpenaiOauth)
            .then(|| {
                let now_unix_secs = unix_secs(self.clock.now());
                sonic_rs::get_from_slice(shaped.body(), &["service_tier"])
                    .ok()
                    .and_then(|value| sonic_rs::JsonValueTrait::as_str(&value).map(str::to_owned))
                    .filter(|tier| {
                        !self
                            .dynamic_view
                            .load()
                            .codex_model_catalog_cache
                            .read()
                            .is_tier_known_unsupported(
                                route.upstream_id,
                                ctx.canonical_model_id.as_str(),
                                tier,
                                now_unix_secs,
                            )
                    })
            });

        let sign_start = Instant::now();
        if let Some(o) = observer {
            o.begin_signing(sign_start);
        }
        timings.oauth_token_generation = None;
        let signed = attempt_scope
            .sign(signer.as_ref(), shaped)
            .instrument(tracing::info_span!("proxy.sign"))
            .await
            .map_err(|source| {
                tracing::error!(%source, "sign_request failed");
                timings.sign_ms = Some(duration_to_ms(sign_start.elapsed()));
                let span = tracing::Span::current();
                span.record("otel.status_code", "ERROR");
                span.record("error.type", error_codes::SIGNER_FAILED);
                if let Some(sign_ms) = timings.sign_ms {
                    span.record(
                        "cc_lb.upstream.sign_ms",
                        numeric_attribute(Some(sign_ms)).as_value(),
                    );
                }
                AttemptFailure::Sign(source)
            })?;
        timings.sign_ms = Some(duration_to_ms(sign_start.elapsed()));
        timings.oauth_token_generation = signed.oauth_token_generation();
        if let Some(sign_ms) = timings.sign_ms {
            tracing::Span::current().record(
                "cc_lb.upstream.sign_ms",
                numeric_attribute(Some(sign_ms)).as_value(),
            );
        }

        if tracing::enabled!(tracing::Level::DEBUG) {
            let signed_header_names: Vec<String> = signed
                .headers()
                .keys()
                .map(|k| k.as_str().to_owned())
                .collect();
            tracing::debug!(
                url = %cc_lb_observability::sanitize_url_for_log(signed.url().as_str()),
                method = %signed.method(),
                header_count = signed.headers().len(),
                headers = ?signed_header_names,
                body_bytes = signed.body_len(),
                "about to dispatch signed request"
            );
        }

        if let Some(o) = observer {
            o.begin_registration(Instant::now());
        }
        let _ = keepalive_request_started
            .get_or_init(|| async {
                let order = self
                    .cache_keepalive
                    .on_request_started(authenticated, principal, cache_metadata)
                    .await;
                (Instant::now(), order)
            })
            .instrument(tracing::info_span!("proxy.register_keepalive"))
            .await;

        let dispatch_start = Instant::now();
        let stage_timings_carrier = Arc::new(Mutex::new(RequestStageTimings::default()));
        if let Some(o) = observer {
            o.begin_header_wait(dispatch_start, Arc::clone(&stage_timings_carrier));
        }
        let dispatch_result = drive_with_activity_heartbeat(
            REQUEST_STAGE_TIMINGS.scope(stage_timings_carrier.clone(), signed.dispatch(dispatcher)),
            observer,
        )
        .await;
        let connection_snapshot = stage_timings_carrier.lock().unwrap().clone();
        timings.bulkhead_wait_ms = connection_snapshot.bulkhead_wait_ms;
        timings.dns_ms = connection_snapshot.dns_ms;
        timings.connect_ms = connection_snapshot.connect_ms;
        timings.connection_reused = connection_snapshot.connection_reused;
        if let Some(o) = observer {
            o.set_attempt_bulkhead_wait_ms(timings.bulkhead_wait_ms);
        }
        let attempt_span = tracing::Span::current();
        for (field, value) in [
            ("cc_lb.upstream.bulkhead_wait_ms", timings.bulkhead_wait_ms),
            ("cc_lb.upstream.dns_ms", timings.dns_ms),
            ("cc_lb.upstream.connect_ms", timings.connect_ms),
        ] {
            if let Some(value) = value {
                attempt_span.record(field, numeric_attribute(Some(value)).as_value());
            }
        }
        if let Some(reused) = timings.connection_reused {
            attempt_span.record("cc_lb.upstream.connection_reused", reused);
        }
        let response = dispatch_result.map_err(|source| {
            let attempt_span = tracing::Span::current();
            attempt_span.record("otel.status_code", "ERROR");
            attempt_span.record(
                "error.type",
                match &source {
                    DispatchError::BulkheadFull { .. } => "bulkhead_full",
                    DispatchError::InvalidUri { .. } => "invalid_uri",
                    DispatchError::RequestBuild { .. } => "request_build",
                    DispatchError::Connect { .. } => "connect",
                    DispatchError::Transport { .. } => "transport",
                },
            );
            AttemptFailure::Dispatch(source)
        })?;
        // hyper dispatch().await resolves at response HEADERS, not full body, so this is real TTFB.
        // The response-body interval opens at the same instant: whatever reads
        // the body from here on, before or during the relay, is inside it.
        let headers_at = Instant::now();
        timings.upstream_ttfb_ms = Some(duration_to_ms(
            headers_at.saturating_duration_since(dispatch_start),
        ));
        timings.response_body.open(headers_at);
        if let Some(o) = observer {
            o.set_response_body(timings.response_body.clone());
        }
        if let Some(ttfb_ms) = timings.upstream_ttfb_ms {
            attempt_span.record(
                "cc_lb.upstream.ttfb_ms",
                numeric_attribute(Some(ttfb_ms)).as_value(),
            );
        }
        attempt_span.record(
            "http.response.status_code",
            i64::from(response.status().as_u16()),
        );
        if response.status().is_client_error() || response.status().is_server_error() {
            attempt_span.record("otel.status_code", "ERROR");
            attempt_span.record(
                "error.type",
                if response.status().is_client_error() {
                    error_codes::UPSTREAM_4XX
                } else {
                    error_codes::UPSTREAM_5XX
                },
            );
        }
        let mut response =
            response.map(|body| Body::new(TimedBody::new(body, timings.response_body.clone())));
        // The Codex backend streams every Responses-backed call as SSE but may
        // omit Content-Type. Converted plans always requested a stream upstream,
        // so label the body once here for every buffered and streamed converter.
        if upstream_kind == StorageUpstreamKind::OpenaiOauth
            && response.status().is_success()
            && !response.headers().contains_key(CONTENT_TYPE)
            && compat_response_plan.as_ref().is_some_and(|plan| {
                matches!(
                    plan.kind,
                    CompatResponseKind::ResponsesAggregate { .. }
                        | CompatResponseKind::ResponsesStream { .. }
                        | CompatResponseKind::Compact
                        | CompatResponseKind::Chat { .. }
                )
            })
        {
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        }
        Ok(AttemptResponse {
            response,
            compat_response_plan,
            openai_oauth_sent_service_tier,
            response_transform_directive,
        })
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn relay_response(
        &self,
        response: Response<Body>,
        signer: Arc<dyn Signer>,
        status: StatusCode,
        stream_requested: bool,
        native_sse_framing_error: bool,
        response_accounting_guard: Option<ResponseAccountingGuard>,
        event_ctx: RequestEventContext,
        transform_ctx: ResponseTransformContext,
        compat_response_plan: Option<CompatResponsePlan>,
        prompt_cache_observation_context: Option<PromptCacheObservationContext>,
        response_affinity_context: ResponseAffinityContext,
        observer: Option<LifecycleContext>,
        keepalive_completion: Option<crate::cache_keepalive::LifecycleKeepaliveContext>,
        dispatch_started: Instant,
        dispatch_unix_secs: u64,
        mut probe_guard: Option<crate::upstream_health::ProbeGuard>,
        attempt_rate_limit: AttemptRateLimit,
        overload_already_recorded: bool,
    ) -> Response<Body> {
        let (mut parts, mut body) = response.into_parts();
        let upstream_has_content_length = parts.headers.contains_key(CONTENT_LENGTH);
        let upstream_diagnostics = UpstreamBodyDiagnostics::from_parts(&parts);
        strip_hop_by_hop(&mut parts.headers);
        let decompression_output_budget_bytes =
            decompression_output_budget_bytes(self.config.messages_body_cap_bytes);
        let incomplete_sse_event_budget_bytes =
            incomplete_sse_event_budget_bytes(self.config.messages_body_cap_bytes);
        let usage_decoder = if native_sse_framing_error {
            // The request/response framing mismatch is known from headers;
            // reject it without reading or decoding the upstream JSON body.
            UsageDecoder::Identity
        } else {
            UsageDecoder::from_headers(&parts.headers, decompression_output_budget_bytes)
        };
        let downstream_stream_is_identity = matches!(&usage_decoder, UsageDecoder::Identity);
        let upstream_is_sse = is_sse_response(
            &parts.headers,
            stream_requested,
            response_affinity_context.capability,
        );
        if native_sse_framing_error {
            sanitize_downstream_stream_headers(&mut parts.headers);
            parts
                .headers
                .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        }
        let success_sse_affinity_gate = upstream_is_sse
            && status.is_success()
            && (response_affinity_context.observe_response_keys
                || !response_affinity_context.pending_request_keys.is_empty());
        // Anthropic responses can introduce provider-owned state (container
        // ids, Files API ids, web-search `encrypted_content`) without any
        // request-side hint. Those streams skip the request-hinted gate; only
        // events that actually carry new provider state are bound to the
        // selected upstream before their raw bytes are forwarded.
        let unsolicited_sse_affinity_inspection = upstream_is_sse
            && status.is_success()
            && !success_sse_affinity_gate
            && response_affinity_context.capability == ProviderCapability::AnthropicMessages;
        let compat_transform_requested = compat_response_plan.as_ref().is_some_and(|plan| {
            compat_response::normalize_stream_events(plan)
                || matches!(
                    &plan.kind,
                    CompatResponseKind::Chat { plan } if plan.stream
                )
        });
        let transform_requested = upstream_is_sse
            && (compat_transform_requested
                || transform_ctx.effective_sse_event_transform_hook().is_some()
                || transform_ctx.gemini_oauth);
        let transform_decode_supported = usage_decoder.unsupported_encoding().is_none();
        // Uncompressed, untransformed unsolicited inspection holds raw chunks
        // only while the unforwarded bytes may belong to a provider-state event;
        // such an event is relayed whole only after its state is bound, so a
        // state-carrying event split across upstream chunks never reaches the
        // client early. Every other event keeps the raw chunk passthrough, and
        // compressed and transform streams keep their existing relay paths.
        let unsolicited_sse_affinity_hold_eligible = unsolicited_sse_affinity_inspection
            && downstream_stream_is_identity
            && !(transform_requested && transform_decode_supported);
        let response_headers = (transform_requested && transform_decode_supported)
            .then(|| sanitized_response_headers_for_plugin(&parts.headers));
        if (transform_requested && transform_decode_supported)
            || (success_sse_affinity_gate
                && transform_decode_supported
                && !downstream_stream_is_identity)
        {
            sanitize_downstream_stream_headers(&mut parts.headers);
        }
        if upstream_is_sse || native_sse_framing_error {
            // SSE inspection can replace, append, or suppress bytes even when
            // no transform hook is active. The upstream length is therefore
            // not a downstream framing contract. Preserve Content-Encoding
            // unless the decode/transform path above already removed it.
            parts.headers.remove(CONTENT_LENGTH);
        }
        if let Some(encoding) = usage_decoder.unsupported_encoding() {
            tracing::warn!(
                request_id = %event_ctx.request_id,
                content_encoding = encoding,
                "skipping streaming usage extraction: unsupported content-encoding"
            );
        }
        let response_body_timing = event_ctx.stage_timings.response_body.clone();
        let relay_start = response_body_timing.opened_at();
        let keepalive = self.cache_keepalive.clone();
        let affinity_clock = self.clock.clone();
        let session_hint_cache = self.openai_session_hint.clone();
        let upstream_error_status = status.is_client_error() || status.is_server_error();
        if upstream_error_status && let Some(o) = observer.as_ref() {
            let code = if status.is_client_error() {
                UpstreamErrorCode::Upstream4xx
            } else {
                UpstreamErrorCode::Upstream5xx
            };
            o.set_upstream_error(status, code);
        }
        let stream_span = tracing::info_span!(
            "proxy.response_stream",
            otel.kind = "internal",
            otel.status_code = tracing::field::Empty,
            http.response.status_code = tracing::field::Empty,
            cc_lb.response_body_ms = tracing::field::Empty,
            cc_lb.request.finalize_ms = tracing::field::Empty,
            stream.outcome = tracing::field::Empty,
            error.cause = tracing::field::Empty,
            error.chain = tracing::field::Empty,
            error.io.kind = tracing::field::Empty,
            error.io.os_error = tracing::field::Empty,
            error.h2.reason = tracing::field::Empty,
            stream_first_chunk_ms = tracing::field::Empty,
            stream_message_start_ms = tracing::field::Empty,
            stream_content_block_start_ms = tracing::field::Empty,
            stream_first_content_delta_ms = tracing::field::Empty,
            stream_last_content_delta_ms = tracing::field::Empty,
            stream_message_stop_ms = tracing::field::Empty,
            stream_last_chunk_ms = tracing::field::Empty,
            stream_total_ms = tracing::field::Empty,
            sse_event_count = tracing::field::Empty,
            content_delta_count = tracing::field::Empty,
            ping_count = tracing::field::Empty,
            inter_token_avg_ms = tracing::field::Empty,
            total_bytes = tracing::field::Empty,
            cc_lb.request.outcome = tracing::field::Empty,
            cc_lb.request.duration_ms = tracing::field::Empty,
            cc_lb.request.retry_count = tracing::field::Empty,
            cc_lb.request.unaccounted_ms = tracing::field::Empty,
            error.type = tracing::field::Empty,
            cc_lb.upstream.bulkhead_wait_ms = tracing::field::Empty,
            cc_lb.upstream.dns_ms = tracing::field::Empty,
            cc_lb.upstream.connect_ms = tracing::field::Empty,
            cc_lb.upstream.connection_reused = tracing::field::Empty,
            cc_lb.upstream.shape_ms = tracing::field::Empty,
            cc_lb.upstream.sign_ms = tracing::field::Empty,
            cc_lb.upstream.ttfb_ms = tracing::field::Empty,
            cc_lb.response.first_body_chunk_ms = tracing::field::Empty,
            cc_lb.response.first_content_delta_ms = tracing::field::Empty,
            gen_ai.usage.input_tokens = tracing::field::Empty,
            gen_ai.usage.output_tokens = tracing::field::Empty,
            gen_ai.usage.cache_creation_input_tokens = tracing::field::Empty,
            gen_ai.usage.cache_read_input_tokens = tracing::field::Empty,
            cc_lb.usage.completeness = tracing::field::Empty,
        );
        if let Some(o) = observer.as_ref() {
            o.set_response_stream_span(stream_span.clone());
        }
        let stream_latency_log_dispatch = tracing::enabled!(
            target: "cc_lb_engine::lifecycle",
            tracing::Level::DEBUG
        )
        .then(|| tracing::dispatcher::get_default(|dispatch| dispatch.clone()));
        let muse_limit = (response_affinity_context.capability.provider() == Provider::Muse)
            .then(|| {
                crate::muse::settlement::LimitHold::new(
                    self.limit_engine.as_ref(),
                    response_accounting_guard.as_ref(),
                )
            })
            .flatten();
        let downstream_drop_guard = DownstreamStreamDropGuard::armed(
            observer.clone(),
            stream_span.clone(),
            status,
            upstream_error_status.then_some(StreamTerminationCause::ProviderError),
            relay_start,
            response_body_timing.clone(),
            StreamTerminationAttribution::new(
                &event_ctx.upstream_name,
                event_ctx.requested_model.as_deref(),
            ),
        )
        .with_response_accounting_guard(response_accounting_guard)
        .with_keepalive_completion(keepalive, keepalive_completion);
        let completion_observer = Arc::clone(&self.completion_observer);
        let mut health_recorded = overload_already_recorded;
        let mut stream_overload_recorded = overload_already_recorded;
        if !health_recorded && (status == StatusCode::SERVICE_UNAVAILABLE || status.as_u16() == 529)
        {
            let now_unix_secs = i64::try_from(unix_secs(affinity_clock.now())).unwrap_or(i64::MAX);
            let retry_after = crate::error_envelope::parse_retry_after_from_headers(
                &parts.headers,
                now_unix_secs,
            );
            finish_stream_overload(
                &self.availability,
                response_affinity_context.upstream_id,
                &mut probe_guard,
                &mut health_recorded,
                retry_after,
                crate::upstream_health::HealthDegradationReason::Overload,
            );
            stream_overload_recorded = true;
        }
        let availability = Arc::clone(&self.availability);
        let health_upstream_id = response_affinity_context.upstream_id;
        let counts_for_health_recovery = response_affinity_context.counts_for_health_recovery;
        let explicit_non_sse_non_json = parts.headers.contains_key(CONTENT_TYPE)
            && !upstream_is_sse
            && !has_json_content_type(&parts.headers);
        let audio_binary_passthrough = (matches!(
            response_affinity_context.capability,
            ProviderCapability::OpenaiAudio
                | ProviderCapability::XaiTts
                | ProviderCapability::MuseTranscribe
        ) || crate::muse::is_opaque_content_download(
            response_affinity_context.capability,
            &transform_ctx.request_method,
            &transform_ctx.request_path,
        )) && !upstream_is_sse;
        let parse_sse_events = !audio_binary_passthrough
            && (upstream_is_sse || (!upstream_error_status && !explicit_non_sse_non_json));
        let stream_body_io_timing = response_body_timing.clone();
        let downstream_poll_timing = response_body_timing;
        let has_retry_after_header = parts.headers.get(RETRY_AFTER).is_some();
        let muse_usage_deferred =
            crate::muse::settlement::defers_usage(response_affinity_context.capability);
        let muse_creation = (status.is_success()
            && response_affinity_context.capability == ProviderCapability::MuseResponses)
            .then(|| crate::muse::stream::Creation {
                principal_id: response_affinity_context.principal_id.clone(),
                model: Some(event_ctx.canonical_model_id.clone()).filter(|model| !model.is_empty()),
                request_id: event_ctx.request_id.clone(),
                recorded: false,
            });
        let muse_accounting = crate::muse::stream::StreamAccounting {
            limit: muse_limit,
            capability: response_affinity_context.capability,
            upstream_id: response_affinity_context.upstream_id,
            clock: self.clock.clone(),
            settlement_store: self
                .async_job_settlement_store
                .clone()
                .filter(|_| muse_usage_deferred || muse_creation.is_some()),
            usage_publisher: (response_affinity_context.capability
                == ProviderCapability::MuseResponses)
                .then_some(event_ctx.stage_timings.oauth_token_generation)
                .flatten()
                .zip(self.subscription_quota_sink.clone())
                .map(
                    |(oauth_token_generation, sink)| crate::muse::subscription::UsagePublisher {
                        sink,
                        upstream_id: response_affinity_context.upstream_id,
                        oauth_token_generation,
                    },
                ),
            creation: muse_creation,
        };
        let protocol_codec = Box::new(protocol_codec::ProtocolCodec::from_compat_plan(
            compat_response_plan.as_ref(),
        ));
        let stream = async_stream::stream! {
            let mut protocol_codec = protocol_codec;
            let custom_sse_hook = transform_ctx.effective_sse_event_transform_hook();
            let composed_sse_hook = custom_sse_hook.map(|custom| {
                ComposedSseResponseTransformHook {
                    gemini: &GEMINI_OAUTH_RESPONSE_TRANSFORM,
                    custom,
                }
            });
            // Protocol translation (Chat/Responses compatibility) lives in
            // `protocol_codec`; this hook only carries plugin transforms.
            let sse_transform_hook: Option<&dyn SseEventTransformHook> =
                if !protocol_codec.is_identity() {
                    None
                } else if transform_ctx.gemini_oauth {
                    composed_sse_hook
                        .as_ref()
                        .map(|hook| hook as &dyn SseEventTransformHook)
                        .or(Some(
                            &GEMINI_OAUTH_RESPONSE_TRANSFORM as &dyn SseEventTransformHook,
                        ))
                } else {
                    custom_sse_hook
                };
            let mut downstream_drop_guard = downstream_drop_guard;
            let mut observer = observer;
            let mut muse_accounting = muse_accounting;
            let mut usage_decoder = usage_decoder;
            let mut upstream_diagnostics = upstream_diagnostics;
            let mut batch_index = 0_u64;
            let mut probe_guard = probe_guard;
            let mut health_recorded = health_recorded;
            let mut stream_overload_recorded = stream_overload_recorded;
            let mut sse_decoder = Box::new(cc_lb_upstream::SseDecoder::new(
                incomplete_sse_event_budget_bytes,
            ));
            let precomputed_usage_present = response_affinity_context.precomputed_usage.is_some();
            let mut usage = response_affinity_context
                .precomputed_usage
                .clone()
                .unwrap_or_default();
            if !precomputed_usage_present
                && let Some(sent) = response_affinity_context
                    .openai_oauth_sent_service_tier
                    .as_ref()
            {
                usage_parser::apply_openai_oauth_service_tier(&mut usage, sent.as_deref());
            }
            if usage.has_billable_usage() {
                downstream_drop_guard.record_observed_usage(&usage);
            }
            let mut responses_error_context = ResponsesSseErrorContext::default();
            let mut first_chunk_at: Option<Instant> = None;
            let mut last_chunk_at: Option<Instant> = None;
            let mut last_activity_heartbeat_at = relay_start;
            let mut activity_heartbeat = new_activity_heartbeat_interval();
            let mut message_start_at: Option<Instant> = None;
            let mut content_block_start_at: Option<Instant> = None;
            let mut first_content_delta_at: Option<Instant> = None;
            let mut last_content_delta_at: Option<Instant> = None;
            let mut message_stop_at: Option<Instant> = None;
            // #663: semantic stop uses the JSON `type`; legacy message-stop
            // timing still follows the event name or usage parser fallback.
            let mut prompt_cache_observations_published = false;
            let mut semantic_message_stop_seen = false;
            let mut semantic_completion_observed = false;
            let mut semantic_completion_emitted = false;
            let mut session_hint_recorded = false;
            // A finished choice can precede the final usage chunk. Only an
            // emitted [DONE] permits accepting a later Chat body fault.
            let mut chat_done_emitted = false;
            let mut sse_event_count: u64 = 0;
            let mut content_delta_count: u64 = 0;
            let mut ping_count: u64 = 0;
            let mut total_bytes: u64 = 0;
            let mut sse_transform_active = transform_requested && transform_decode_supported;
            let mut transformed_output_started = false;
            let mut stream_transform_error: Option<ResponseTransformError> = None;
            let mut stream_upstream_error: Option<cc_lb_lifecycle::StreamError> = None;
            let mut stream_affinity_error: Option<cc_lb_lifecycle::StreamError> = None;
            let mut sse_affinity = SseAffinityExtractor::default();
            let mut bound_response_affinity_keys = HashSet::new();
            let mut stream_item_writes = StreamItemWrites::default();
            let mut pending_request_affinity_keys =
                response_affinity_context.pending_request_keys.clone();
            let mut stream_upstream_error_frame_emitted = false;
            let mut downstream_sse_boundary = SseDownstreamBoundaryTracker::default();
            let mut stream_provider_error_seen = false;
            // Cloud Code Assist answers a rejected `streamGenerateContent`
            // with a plain JSON error under `text/event-stream`. An error
            // status body on a transformed stream is therefore held unparsed
            // until its first non-whitespace byte shows whether it can be
            // JSON; SSE splitting would otherwise consume blank lines inside
            // the JSON and replace the provider error with a framing error.
            let mut error_body_class = if upstream_error_status && sse_transform_active {
                ErrorBodyClass::Pending
            } else {
                ErrorBodyClass::Sse
            };
            // Observation precedes affinity inspection and transformation; only
            // a validated terminal sent downstream or committed to the deferred
            // Content-Length flush takes precedence over local errors.
            let mut stream_provider_error_forwarded = false;
            let mut last_partial_at: Option<Instant> = None;
            let mut last_partial_output_tokens: u64 = 0;
            let mut upstream_error_body: Vec<u8> = Vec::new();
            let mut upstream_error_body_truncated = false;
            let mut upstream_error_body_decode_failed = false;
            let mut parse_sse_events_active = parse_sse_events;
            let mut raw_before_transform_output: Vec<Bytes> = Vec::new();
            let mut keepalive_raw_passthrough_active = false;
            // Defer bytes produced from the final upstream Content-Length frame
            // until lifecycle finalization. Keep this upstream EOF bookkeeping
            // independent of the downstream framing, which permits rewritten
            // SSE bytes and no longer advertises the upstream length.
            let mut deferred_terminal_chunks: Vec<Bytes> = Vec::new();
            // Commit Gemini framing failures before exposing their terminal error frame.
            let mut deferred_gemini_framing_error: Option<Bytes> = None;
            // Dynamic unsolicited hold: `unsolicited_hold_pending` is set while
            // the unforwarded buffered bytes may carry provider state, and
            // `unsolicited_forwarded_bytes` counts the leading bytes of the
            // buffered partial event the raw passthrough already relayed.
            let mut unsolicited_hold_pending = false;
            let mut unsolicited_forwarded_bytes: usize = 0;
            // #663: true only once the upstream body stream delivered its final
            // frame. A decoder finish failure after cc-lb aborted the loop
            // locally is not upstream evidence.
            let mut upstream_body_eof = false;
            // A held JSON candidate finishes a compressed decoder at EOF so its
            // decision sees the whole body. Only a complete JSON document
            // absorbs the tail there; otherwise the result (tail or failure)
            // goes to the normal post-loop handling, exactly as without a hold.
            let mut early_decoder_finish: Option<std::io::Result<Vec<u8>>> = None;
            'upstream: loop {
                if native_sse_framing_error || upstream_body_eof {
                    // Reject known framing mismatches before polling; only a held-body replay runs after EOF.
                    break;
                }
                let frame = match body_frame_with_heartbeat(
                    &mut body,
                    observer.as_ref(),
                    &mut last_activity_heartbeat_at,
                    &mut activity_heartbeat,
                )
                .await
                {
                    Some(frame) => frame,
                    None => {
                        upstream_body_eof = true;
                        if sse_transform_active
                            && let Some(bytes) = protocol_codec.on_eof()
                        {
                            stream_provider_error_seen = true;
                            stream_provider_error_forwarded = true;
                            yield Ok::<Bytes, Infallible>(bytes);
                        }
                        let mut held_json = error_body_class == ErrorBodyClass::JsonCandidate;
                        if held_json && !matches!(usage_decoder, UsageDecoder::Identity) {
                            let finished =
                                std::mem::replace(&mut usage_decoder, UsageDecoder::Identity)
                                    .finish();
                            held_json = match &finished {
                                Ok(tail) => {
                                    let mut whole = Vec::with_capacity(sse_decoder.pending_len() + tail.len());
                                    whole.extend_from_slice(sse_decoder.pending());
                                    whole.extend_from_slice(tail);
                                    held_error_body_is_json(&whole)
                                }
                                Err(_) => false,
                            };
                            early_decoder_finish = Some(match finished {
                                Ok(tail) if held_json => {
                                    if upstream_error_status {
                                        append_bounded_upstream_error_body(
                                            &mut upstream_error_body,
                                            &tail,
                                            &mut upstream_error_body_truncated,
                                        );
                                    }
                                    sse_decoder.push(&tail);
                                    Ok(Vec::new())
                                }
                                other => other,
                            });
                        } else if held_json {
                            held_json = held_error_body_is_json(sse_decoder.pending());
                        }
                        // EOF ends JSON candidacy. A held body that is not one
                        // complete document is parsed as SSE through this chunk
                        // path, exactly where it would have been without the
                        // hold; only a real remainder reaches the
                        // incomplete-event check.
                        if error_body_class == ErrorBodyClass::JsonCandidate && !held_json {
                            error_body_class = ErrorBodyClass::Sse;
                            Ok(http_body::Frame::data(Bytes::new()))
                        } else {
                            break;
                        }
                    }
                };
                match frame {
                    Ok(frame) => {
                        if let Ok(data) = frame.into_data() {
                            let defer_terminal_raw_chunk =
                                upstream_has_content_length && body.is_end_stream();
                            let mut raw_passthrough_current_chunk = false;
                            let mut raw_chunk_completes_response = false;
                            let mut raw_chunk_done = false;
                            let mut provider_error_in_chunk = false;
                            let now = Instant::now();
                            maybe_emit_chunk_heartbeat(
                                now,
                                &mut last_activity_heartbeat_at,
                                &mut activity_heartbeat,
                                observer.as_ref(),
                            );
                            if first_chunk_at.is_none() {
                                // A held prefix reached cc-lb before this replay.
                                let arrived_at = stream_body_io_timing.first_chunk_at().unwrap_or(now);
                                first_chunk_at = Some(arrived_at);
                                if let Some(o) = observer.as_ref() {
                                    o.set_termination_timings(
                                        None,
                                        None,
                                        Some(duration_to_ms(arrived_at.saturating_duration_since(relay_start))),
                                    );
                                }
                            }
                            last_chunk_at = Some(now);
                            total_bytes = total_bytes.saturating_add(data.len() as u64);
                            if success_sse_affinity_gate && !transform_decode_supported {
                                stream_upstream_error = Some(cc_lb_lifecycle::StreamError {
                                    error_type: UPSTREAM_RESPONSE_DECODE_ERROR_TYPE.to_owned(),
                                    error_message: UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE.to_owned(),
                                    ..Default::default()
                                });
                                let frame = make_stream_error_frame(
                                    response_affinity_context.capability,
                                    &responses_error_context,
                                    UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                    UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                    false,
                                );
                                if let Some(o) = observer.as_ref() {
                                    o.set_upstream_error(
                                        StatusCode::OK,
                                        UpstreamErrorCode::StreamError,
                                    );
                                }
                                downstream_drop_guard.mark_upstream_error(
                                    StreamTerminationCause::DecodeError,
                                    None,
                                );
                                yield Ok::<Bytes, Infallible>(frame);
                                break 'upstream;
                            }
                            match usage_decoder.push(&data) {
                                Ok(plaintext) => {
                                    if upstream_error_status {
                                        append_bounded_upstream_error_body(
                                            &mut upstream_error_body,
                                            &plaintext,
                                            &mut upstream_error_body_truncated,
                                        );
                                    }
                                    if parse_sse_events_active {
                                        sse_decoder.push(&plaintext);
                                        if unsolicited_sse_affinity_hold_eligible
                                            && !unsolicited_hold_pending
                                        {
                                            let probe_start = unsolicited_forwarded_bytes
                                                .saturating_sub(
                                                    ANTHROPIC_PROVIDER_STATE_MARKER_PROBE_BYTES,
                                                )
                                                .min(sse_decoder.pending_len());
                                            unsolicited_hold_pending =
                                                sse_bytes_may_carry_anthropic_provider_state(
                                                    sse_decoder
                                                        .pending()
                                                        .get(probe_start..)
                                                        .unwrap_or_default(),
                                                );
                                        }
                                    }
                                }
                                Err(error) => {
                                    let upstream_decode_failed =
                                        is_upstream_response_decode_error(&error);
                                    tracing::warn!(
                                        parent: &stream_span,
                                        request_id = %event_ctx.request_id,
                                        %error,
                                        upstream_decode_failed,
                                        "skipping streaming usage extraction: chunk decode failed"
                                    );
                                    upstream_diagnostics.record_body_end(
                                        cc_lb_lifecycle::UpstreamBodyEnd::DecodeErrorMidBody,
                                        || classify_stream_error(&error),
                                    );
                                    // #663: once cc-lb parsed the upstream message_stop and it is
                                    // the SSE emitter of record, a decode failure on a later chunk
                                    // completes the stream with a warning instead of an error.
                                    // The plaintext of the failing chunk is discarded, so a
                                    // message_stop carried by that same chunk stays fatal.
                                    if upstream_decode_failed
                                        && (success_sse_affinity_gate || sse_transform_active)
                                        && upstream_end_after_message_stop_is_acceptable(
                                            status,
                                            match response_affinity_context.capability {
                                                ProviderCapability::OpenaiChatCompletions | ProviderCapability::XaiChatCompletions | ProviderCapability::MuseChatCompletions => chat_done_emitted,
                                                ProviderCapability::OpenaiResponses
                                                | ProviderCapability::OpenaiResponsesCompact
                                                | ProviderCapability::XaiResponses
                                                | ProviderCapability::XaiResponsesCompact
                                                | ProviderCapability::MuseResponses
                                                | ProviderCapability::MuseStoredResponse => semantic_completion_emitted,
                                                _ => semantic_message_stop_seen,
                                            },
                                            stream_upstream_error.is_some()
                                                || stream_transform_error.is_some()
                                                || stream_affinity_error.is_some(),
                                            stream_provider_error_seen
                                                || (response_affinity_context.capability.is_chat_completions_wire()
                                                    && stream_provider_error_forwarded),
                                            upstream_diagnostics.warning_recorded(),
                                            sse_decoder.pending(),
                                        )
                                    {
                                        let classification = classify_stream_error(&error);
                                        tracing::warn!(
                                            parent: &stream_span,
                                            request_id = %event_ctx.request_id,
                                            error_chain = %classification.redacted_chain,
                                            warning_type = UPSTREAM_RESPONSE_DECODE_ERROR_TYPE,
                                            "accepting upstream SSE response after message_stop despite chunk decode failure"
                                        );
                                        upstream_diagnostics.record_warning(
                                            UPSTREAM_RESPONSE_DECODE_ERROR_TYPE,
                                            truncate_reason(&format!(
                                                "upstream response decoding failed: {error}"
                                            )),
                                        );
                                        upstream_error_body_decode_failed = true;
                                        parse_sse_events_active = false;
                                        sse_decoder.clear();
                                        break 'upstream;
                                    }
                                    upstream_error_body_decode_failed = true;
                                    parse_sse_events_active = false;
                                    sse_decoder.clear();
                                    if stream_provider_error_forwarded {
                                        break 'upstream;
                                    }
                                    if success_sse_affinity_gate {
                                        if !stream_provider_error_seen {
                                            stream_upstream_error =
                                                Some(cc_lb_lifecycle::StreamError {
                                                    error_type:
                                                        UPSTREAM_RESPONSE_DECODE_ERROR_TYPE.to_owned(),
                                                    error_message:
                                                        UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE
                                                            .to_owned(),
                                                    ..Default::default()
                                                });
                                        }
                                        let frame = make_stream_error_frame(
                                            response_affinity_context.capability,
                                            &responses_error_context,
                                            UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                            UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                            false,
                                        );
                                        if let Some(o) = observer.as_ref() {
                                            o.set_upstream_error(
                                                StatusCode::OK,
                                                UpstreamErrorCode::StreamError,
                                            );
                                        }
                                        if !stream_provider_error_seen {
                                            downstream_drop_guard.mark_upstream_error(
                                                StreamTerminationCause::DecodeError,
                                                None,
                                            );
                                        }
                                        stream_upstream_error_frame_emitted = true;
                                        yield Ok::<Bytes, Infallible>(frame);
                                        break 'upstream;
                                    }
                                    if upstream_decode_failed && sse_transform_active {
                                        let error_message =
                                            format!("upstream response decoding failed: {error}");
                                        if !stream_provider_error_seen {
                                            stream_upstream_error =
                                                Some(cc_lb_lifecycle::StreamError {
                                                    error_type:
                                                        UPSTREAM_RESPONSE_DECODE_ERROR_TYPE.to_owned(),
                                                    error_message: error_message.clone(),
                                                    ..Default::default()
                                                });
                                        }
                                        if transformed_output_started
                                            || !downstream_stream_is_identity
                                        {
                                            let frame = make_stream_error_frame(
                                                response_affinity_context.capability,
                                                &responses_error_context,
                                                UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                                &error_message,
                                                false,
                                            );
                                            stream_upstream_error_frame_emitted = true;
                                            if let Some(o) = observer.as_ref()
                                                && !upstream_error_status
                                            {
                                                o.set_upstream_error(
                                                    status,
                                                    UpstreamErrorCode::StreamError,
                                                );
                                            }
                                            if !stream_provider_error_seen {
                                                downstream_drop_guard.mark_upstream_error(
                                                    StreamTerminationCause::DecodeError,
                                                    None,
                                                );
                                            }
                                            yield Ok::<Bytes, Infallible>(frame);
                                            break 'upstream;
                                        }
                                    }
                                    if sse_transform_active {
                                        if transformed_output_started
                                            || !downstream_stream_is_identity
                                            || !protocol_codec.allows_raw_fail_open()
                                        {
                                            let transform_error =
                                                ResponseTransformError::Runtime {
                                                    reason: if transformed_output_started {
                                                        format!(
                                                            "streaming response decode failed after transform output: {error}"
                                                        )
                                                    } else {
                                                        format!(
                                                            "streaming response decode failed before transform output: {error}"
                                                        )
                                                    },
                                                };
                                            let frame =
                                                make_response_transform_error_frame(
                                                    response_affinity_context.capability,
                                                    &responses_error_context,
                                                    &transform_error,
                                                );
                                            stream_transform_error = Some(transform_error);
                                            if let Some(o) = observer.as_ref()
                                                && !upstream_error_status
                                            {
                                                o.set_upstream_error(
                                                    StatusCode::OK,
                                                    UpstreamErrorCode::StreamError,
                                                );
                                            }
                                            downstream_drop_guard.mark_proxy_error(
                                                StreamTerminationCause::TransformError,
                                            );
                                            yield Ok::<Bytes, Infallible>(frame);
                                            break 'upstream;
                                        }
                                        debug_assert!(downstream_stream_is_identity);
                                        sse_transform_active = false;
                                        keepalive_raw_passthrough_active = true;
                                        raw_passthrough_current_chunk = true;
                                    }
                                }
                            }
                            let hold_unsolicited_chunk = unsolicited_hold_pending;
                            let mut unsolicited_event_completed = false;
                            let mut emitted_non_dispatch_in_chunk = false;
                            let mut fail_open_remaining_chunk: Option<Bytes> = None;
                                while !raw_passthrough_current_chunk {
                                    if error_body_class != ErrorBodyClass::Sse {
                                        error_body_class =
                                            classify_error_body(error_body_class, sse_decoder.pending());
                                        if error_body_class == ErrorBodyClass::JsonCandidate {
                                            break;
                                        }
                                    }
                                    let frame = match sse_decoder.next_block() {
                                        Ok(Some(cc_lb_upstream::SseBlock::Event(frame))) => frame,
                                        Ok(Some(cc_lb_upstream::SseBlock::NonDispatch(
                                            non_dispatch,
                                        ))) => {
                                            if sse_transform_active {
                                                let keepalive = eval_non_dispatch_keepalive(
                                                    &protocol_codec,
                                                    &non_dispatch,
                                                );
                                                // A keepalive commits no client output,
                                                // counts no semantic event, and records no
                                                // provider error or completion.
                                                if let Some(bytes) = keepalive {
                                                    emitted_non_dispatch_in_chunk = true;
                                                    raw_before_transform_output.clear();
                                                    batch_index = batch_index.saturating_add(1);
                                                    yield Ok::<Bytes, Infallible>(bytes);
                                                }
                                            } else if success_sse_affinity_gate {
                                                let raw = non_dispatch.raw().clone();
                                                downstream_sse_boundary.observe(&raw);
                                                batch_index = batch_index.saturating_add(1);
                                                if defer_terminal_raw_chunk {
                                                    deferred_terminal_chunks.push(raw);
                                                } else {
                                                    yield Ok::<Bytes, Infallible>(raw);
                                                }
                                            } else if hold_unsolicited_chunk {
                                                let raw = non_dispatch.raw().clone();
                                                let forwarded =
                                                    std::mem::take(&mut unsolicited_forwarded_bytes);
                                                unsolicited_event_completed = true;
                                                let outgoing = raw.slice(forwarded.min(raw.len())..);
                                                if !outgoing.is_empty() {
                                                    downstream_sse_boundary.observe(&outgoing);
                                                    batch_index = batch_index.saturating_add(1);
                                                    if defer_terminal_raw_chunk {
                                                        deferred_terminal_chunks.push(outgoing);
                                                    } else {
                                                        yield Ok::<Bytes, Infallible>(outgoing);
                                                    }
                                                }
                                            }
                                            // Plain passthrough relays the whole chunk below.
                                            continue;
                                        }
                                        // `None` waits for more bytes; an oversized
                                        // incomplete block is handled by the budget check
                                        // after this loop.
                                        Ok(None) | Err(cc_lb_upstream::SseDecodeError::BlockTooLarge { .. }) => {
                                            break;
                                        }
                                    };
                                let raw = frame.raw().clone();
                                let parsed_event = crate::sse_frame::ParsedSseFrame::parse(frame);
                                if matches!(
                                    response_affinity_context.capability,
                                    ProviderCapability::OpenaiResponses
                                        | ProviderCapability::OpenaiResponsesCompact
                                        | ProviderCapability::XaiResponses
                                        | ProviderCapability::XaiResponsesCompact
                                        | ProviderCapability::MuseResponses
                                        | ProviderCapability::MuseStoredResponse
                                ) {
                                    responses_error_context.observe(
                                        parsed_event.value().ok().flatten(),
                                    );
                                }
                                let tier_policy = if response_affinity_context
                                    .openai_oauth_sent_service_tier
                                    .is_some()
                                {
                                    usage_parser::ServiceTierMergePolicy::OpenaiOauth
                                } else {
                                    usage_parser::ServiceTierMergePolicy::Standard
                                };
                                let audio_seen = usage.gemini_audio_returned;
                                let usage_update =
                                    usage_parser::accumulate_sse_usage_for_shape_with_policy(
                                        &parsed_event,
                                        &mut usage,
                                        if precomputed_usage_present || muse_usage_deferred {
                                            crate::provider_capability::UsageShape::None
                                        } else {
                                            response_affinity_context
                                                .usage_shape
                                                .unwrap_or_else(|| {
                                                    response_affinity_context
                                                        .capability
                                                        .usage_shape()
                                                })
                                        },
                                        tier_policy,
                                    );
                                if !precomputed_usage_present
                                    && let Some(sent) = response_affinity_context
                                        .openai_oauth_sent_service_tier
                                        .as_ref()
                                {
                                    usage_parser::apply_openai_oauth_service_tier(
                                        &mut usage,
                                        sent.as_deref(),
                                    );
                                }
                                if usage.gemini_audio_returned
                                    && !audio_seen
                                    && response_affinity_context
                                        .capability
                                        .generates_gemini_content()
                                    && status.is_success()
                                {
                                    downstream_drop_guard.mark_response_content_started();
                                    if let Some(o) = observer.as_ref() {
                                        o.set_audio_returned();
                                    }
                                }
                                muse_accounting.observe(
                                    &parsed_event,
                                    signer.as_ref(),
                                    response_affinity_context.settlement_parse.as_ref(),
                                    &mut observer,
                                    &mut downstream_drop_guard,
                                    || crate::muse::settlement::Completion {
                                        status,
                                        body_bytes: total_bytes,
                                        body_chunk_count: batch_index.saturating_add(1),
                                        sse_event_count: sse_event_count.saturating_add(1),
                                        first_body_chunk_ms: first_chunk_at.map(|at| {
                                            duration_to_ms(at.saturating_duration_since(relay_start))
                                        }),
                                        first_content_delta_ms: first_content_delta_at.map(|at| {
                                            duration_to_ms(at.saturating_duration_since(relay_start))
                                        }),
                                        proxy_setup_ms: event_ctx.proxy_setup_ms,
                                        body_ms: duration_to_ms(relay_start.elapsed()),
                                        failure: None,
                                    },
                                );
                                downstream_drop_guard.record_observed_usage(&usage);
                                downstream_drop_guard.set_keepalive_cached_tokens(
                                    usage
                                        .cache_read_input_tokens
                                        .saturating_add(usage.cache_creation_input_tokens),
                                );
                                if keepalive_event_reaches_upstream_terminal(
                                    response_affinity_context.capability,
                                    &parsed_event,
                                ) {
                                    downstream_drop_guard.mark_upstream_terminal();
                                }
                                let mut provider_error_in_event = false;
                                if let Some(err) =
                                    usage_parser::detect_mid_stream_error(&parsed_event, signer.as_ref())
                                {
                                    provider_error_in_event = true;
                                    provider_error_in_chunk = true;
                                    stream_provider_error_seen = true;
                                    downstream_drop_guard.mark_upstream_error(
                                        StreamTerminationCause::ProviderError,
                                        None,
                                    );
                                    if let Some(o) = observer.as_ref() {
                                        let error = cc_lb_lifecycle::StreamError {
                                            error_type: err.error_type.clone().unwrap_or_default(),
                                            error_message: err
                                                .error_message
                                                .clone()
                                                .unwrap_or_default(),
                                            upstream_error_code: err.upstream_error_code.clone(),
                                            ..Default::default()
                                        };
                                        o.emit_lifecycle(
                                            cc_lb_lifecycle::LifecycleEvent::StreamCompleted {
                                                event_id: o.event_id().to_owned(),
                                                result: Err(error),
                                            },
                                        );
                                        if !upstream_error_status {
                                            o.set_upstream_error(
                                                StatusCode::OK,
                                                UpstreamErrorCode::StreamError,
                                            );
                                        }
                                    }
                                    if !stream_overload_recorded
                                        && let Ok(Some(event_value)) = parsed_event.value()
                                    {
                                        let now_unix_secs = i64::try_from(unix_secs(
                                            affinity_clock.now(),
                                        ))
                                        .unwrap_or(i64::MAX);
                                        let classified =
                                            crate::error_envelope::classify_provider_error(
                                                event_value,
                                                status.as_u16(),
                                                Some(now_unix_secs),
                                            );
                                        if classified.is_overload {
                                            record_stream_sse_overload(
                                                &availability,
                                                health_upstream_id,
                                                &mut probe_guard,
                                                &mut health_recorded,
                                                &mut stream_overload_recorded,
                                                classified.retry_after,
                                            );
                                        }
                                    }
                                }
                                if counts_for_health_recovery
                                    && !health_recorded
                                    && !provider_error_in_event
                                    && !stream_provider_error_seen
                                    && status.is_success()
                                    && parsed_event.value().ok().flatten().is_some_and(
                                        |event_value| {
                                            crate::openai_compat::response::classify_early_event(
                                                event_value,
                                            ) == crate::openai_compat::response::EarlyEvent::Output
                                        },
                                    )
                                {
                                    finish_stream_success(
                                        &availability,
                                        health_upstream_id,
                                        &mut probe_guard,
                                        &mut health_recorded,
                                        attempt_rate_limit,
                                    );
                                }
                                if !downstream_drop_guard.has_abnormal_stop()
                                    && let Some(stop) =
                                        usage_parser::detect_abnormal_stop(&parsed_event)
                                {
                                    let error_message = abnormal_stop_error_message(&stop);
                                    downstream_drop_guard
                                        .mark_abnormal_stop(stop.stop_reason, error_message);
                                }
                                sse_event_count = sse_event_count.saturating_add(1);
                                let mut affinity_persist_failed = false;
                                let affinity_binding = if success_sse_affinity_gate {
                                    let response_keys = match sse_affinity.extract(
                                        response_affinity_context.capability,
                                        &parsed_event,
                                        &response_affinity_context.principal_id,
                                    ) {
                                        Ok(keys) => keys,
                                        Err(_) => {
                                            tracing::warn!(
                                                parent: &stream_span,
                                                "failed to inspect upstream affinity in SSE event"
                                            );
                                            if !stream_provider_error_forwarded {
                                                stream_upstream_error =
                                                    Some(cc_lb_lifecycle::StreamError {
                                                        error_type:
                                                            UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE
                                                                .to_owned(),
                                                        error_message:
                                                            UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE
                                                                .to_owned(),
                                                        ..Default::default()
                                                    });
                                            }
                                            parse_sse_events_active = false;
                                            sse_decoder.clear();
                                            raw_before_transform_output.clear();
                                            if !stream_provider_error_forwarded {
                                                let frame = make_stream_error_frame(
                                                    response_affinity_context.capability,
                                                    &responses_error_context,
                                                    UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                                    UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                                    false,
                                                );
                                                batch_index = batch_index.saturating_add(1);
                                                if let Some(o) = observer.as_ref() {
                                                    o.set_upstream_error(
                                                        StatusCode::OK,
                                                        UpstreamErrorCode::StreamError,
                                                    );
                                                }
                                                downstream_drop_guard.mark_upstream_error(
                                                    StreamTerminationCause::FramingError,
                                                    None,
                                                );
                                                for chunk in
                                                    std::mem::take(&mut deferred_terminal_chunks)
                                                {
                                                    yield Ok::<Bytes, Infallible>(chunk);
                                                }
                                                yield Ok::<Bytes, Infallible>(frame);
                                            }
                                            break 'upstream;
                                        }
                                    };
                                    let bind_pending_request = sse_event_completes_response(
                                        response_affinity_context.capability,
                                        &parsed_event,
                                    );
                                    Some((response_keys, bind_pending_request))
                                } else if unsolicited_sse_affinity_inspection {
                                    match unsolicited_anthropic_sse_affinity_keys(
                                        &parsed_event,
                                        &response_affinity_context.principal_id,
                                        &bound_response_affinity_keys,
                                    ) {
                                        Ok(keys) if keys.keys.is_empty() => None,
                                        Ok(keys) => Some((keys, false)),
                                        Err(_) => {
                                            affinity_persist_failed = true;
                                            None
                                        }
                                    }
                                } else {
                                    None
                                };
                                if let Some((mut response_keys, bind_pending_request)) =
                                    affinity_binding
                                {
                                    let stored_ids = stream_item_writes
                                        .observe(
                                            &response_affinity_context,
                                            &parsed_event,
                                            &mut response_keys,
                                            &mut bound_response_affinity_keys,
                                            unix_secs(affinity_clock.now()),
                                        )
                                        .await;
                                    let mut affinity_keys = response_keys
                                        .keys
                                        .iter()
                                        .filter(|key| {
                                            !bound_response_affinity_keys.contains(*key)
                                        })
                                        .cloned()
                                        .collect::<Vec<_>>();
                                    if bind_pending_request {
                                        affinity_keys.extend(
                                            pending_request_affinity_keys.iter().cloned(),
                                        );
                                    }
                                    if bind_upstream_affinity_keys(
                                        &response_affinity_context,
                                        &affinity_keys,
                                        unix_secs(affinity_clock.now()),
                                        None,
                                        &stored_ids,
                                    )
                                    .await
                                    .is_err()
                                    {
                                        affinity_persist_failed = true;
                                    } else {
                                        bound_response_affinity_keys.extend(response_keys.keys);
                                        if bind_pending_request {
                                            pending_request_affinity_keys.clear();
                                        }
                                    }
                                }
                                if affinity_persist_failed {
                                    tracing::warn!(
                                        parent: &stream_span,
                                        "failed to persist upstream affinity before SSE event"
                                    );
                                    if !stream_provider_error_forwarded {
                                        stream_affinity_error = Some(affinity_stream_error());
                                    }
                                    parse_sse_events_active = false;
                                    sse_decoder.clear();
                                    raw_before_transform_output.clear();
                                    if !stream_provider_error_forwarded
                                        && (success_sse_affinity_gate
                                            || sse_transform_active
                                            || downstream_stream_is_identity)
                                    {
                                        let frame = make_stream_error_frame(
                                            response_affinity_context.capability,
                                            &responses_error_context,
                                            UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                            UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
                                            false,
                                        );
                                        batch_index = batch_index.saturating_add(1);
                                        for chunk in std::mem::take(&mut deferred_terminal_chunks) {
                                            yield Ok::<Bytes, Infallible>(chunk);
                                        }
                                        yield Ok::<Bytes, Infallible>(frame);
                                    }
                                    if !stream_provider_error_forwarded {
                                        if let Some(o) = observer.as_ref() {
                                            o.set_upstream_error(
                                                StatusCode::OK,
                                                UpstreamErrorCode::StreamError,
                                            );
                                        }
                                        downstream_drop_guard.mark_proxy_error(
                                            StreamTerminationCause::AffinityError,
                                        );
                                    }
                                    break 'upstream;
                                }
                                if !sse_transform_active
                                    && downstream_drop_guard.observes_keepalive_response()
                                {
                                    downstream_drop_guard.observe_keepalive(&parsed_event);
                                }
                                let semantic_content_frame = is_semantic_content_frame(
                                    response_affinity_context.capability,
                                    &parsed_event,
                                );
                                if semantic_content_frame {
                                    // Leaving a job's stream early must not
                                    // charge the reader for content.
                                    if status.is_success()
                                        && !muse_usage_deferred
                                        && !upstream_error_status
                                        && !stream_provider_error_seen
                                    {
                                        downstream_drop_guard.mark_response_content_started();
                                    }
                                    if first_content_delta_at.is_none() {
                                        first_content_delta_at = Some(now);
                                        if let Some(o) = observer.as_ref() {
                                            o.set_first_content_delta_ms(duration_to_ms(
                                                now.saturating_duration_since(relay_start),
                                            ));
                                        }
                                    }
                                    last_content_delta_at = Some(now);
                                    content_delta_count =
                                        content_delta_count.saturating_add(1);
                                }
                                observe_sse_lifecycle_markers(
                                    response_affinity_context.capability,
                                    &parsed_event,
                                    &mut message_start_at,
                                    &mut content_block_start_at,
                                    &mut ping_count,
                                    Some(&mut downstream_drop_guard),
                                    now,
                                );
                                if usage_update.message_start_usage {
                                    if message_start_at.is_none() {
                                        message_start_at = Some(now);
                                        downstream_drop_guard.set_keepalive_anchor_at(now);
                                    }
                                    if status == StatusCode::OK
                                        && !prompt_cache_observations_published
                                        && let Some(context) =
                                            prompt_cache_observation_context.as_ref()
                                    {
                                        let now_unix_secs = response_start_unix_secs(
                                            dispatch_unix_secs,
                                            dispatch_started,
                                            message_start_at,
                                        );
                                        let decode = decode_prompt_cache_observations_pure(
                                            context,
                                            PromptCacheUsage::from(&usage),
                                            dispatch_unix_secs,
                                        );
                                        // Early direct publish: valid usage evidence is
                                        // enqueued at message_start, before any downstream
                                        // disconnect or message_stop can drop it.
                                        publish_prompt_cache_observations(
                                            context,
                                            &decode,
                                            now_unix_secs,
                                        );
                                        prompt_cache_observations_published = true;
                                    }
                                }
                                observe_sse_terminal_event(
                                    response_affinity_context.capability,
                                    &parsed_event,
                                    usage_update.message_stop,
                                    &mut semantic_message_stop_seen,
                                    &mut message_stop_at,
                                    || now,
                                );
                                let event_completes_response = sse_event_completes_response(
                                    response_affinity_context.capability,
                                    &parsed_event,
                                );
                                raw_chunk_completes_response |= event_completes_response;
                                raw_chunk_done |= parsed_event.is_done();
                                if !semantic_completion_observed && event_completes_response {
                                    semantic_completion_observed = true;
                                    if let Some(o) = observer.as_ref() {
                                        if usage.has_billable_usage() {
                                            o.set_usage_counts(&usage, true);
                                            o.emit_lifecycle(
                                                cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                                                    event_id: o.event_id().to_owned(),
                                                    usage: to_usage_snapshot(&usage),
                                                    source:
                                                        cc_lb_lifecycle::UsageSource::MessageDelta,
                                                },
                                            );
                                        }
                                        o.set_success_status(status);
                                    }
                                }
                                if let Some(o) = observer.as_ref()
                                    && usage.present
                                {
                                    if usage_update.message_start_usage {
                                        if usage.has_billable_usage() {
                                            o.set_usage_counts(&usage, false);
                                        }
                                        if usage.has_billable_usage() {
                                            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                                                event_id: o.event_id().to_owned(),
                                                usage: to_usage_snapshot(&usage),
                                                source: cc_lb_lifecycle::UsageSource::MessageStart,
                                            });
                                        }
                                    } else if usage_update.message_stop {
                                        if usage.has_billable_usage() {
                                            o.set_usage_counts(&usage, true);
                                        }
                                        if usage.has_billable_usage() {
                                            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                                                event_id: o.event_id().to_owned(),
                                                usage: to_usage_snapshot(&usage),
                                                source: cc_lb_lifecycle::UsageSource::MessageStop,
                                            });
                                        }
                                    }
                                    let force_publish = usage_update.message_start_usage
                                        || usage_update.message_stop;
                                    let time_since_last = last_partial_at
                                        .map(|t| now.duration_since(t))
                                        .unwrap_or(Duration::MAX);
                                    let tokens_since_last = usage
                                        .output_tokens
                                        .saturating_sub(last_partial_output_tokens);
                                    let throttle_ok = time_since_last
                                        >= Duration::from_millis(1000)
                                        || tokens_since_last >= 100;
                                    if force_publish || throttle_ok {
                                        if !usage_update.message_start_usage
                                            && !usage_update.message_stop
                                            && usage.has_billable_usage()
                                        {
                                            o.set_usage_counts(&usage, false);
                                            o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                                                event_id: o.event_id().to_owned(),
                                                usage: to_usage_snapshot(&usage),
                                                source: cc_lb_lifecycle::UsageSource::MessageDelta,
                                            });
                                        }
                                        last_partial_at = Some(now);
                                        last_partial_output_tokens = usage.output_tokens;
                                    }
                                }
                                if sse_transform_active {
                                    let mut outgoing_provider_error = provider_error_in_event;
                                    let mut outgoing_completes_response = event_completes_response;
                                    let mut outgoing_done = parsed_event.is_done();
                                    let outgoing = if let Some(response_headers) = response_headers.as_ref() {
                                        let outcome = eval_sse_event_transform(
                                            &mut protocol_codec,
                                            sse_transform_hook,
                                            &transform_ctx,
                                            &event_ctx,
                                            status,
                                            response_headers,
                                            &parsed_event,
                                            &raw,
                                        );
                                        drop(parsed_event);
                                        match outcome {
                                            outcome @ (SseTransformOutcome::Emit(_)
                                            | SseTransformOutcome::EmitTransformed(_)) => {
                                                let transformed =
                                                    matches!(&outcome, SseTransformOutcome::EmitTransformed(_));
                                                let bytes = match outcome {
                                                    SseTransformOutcome::Emit(bytes)
                                                    | SseTransformOutcome::EmitTransformed(bytes) => bytes,
                                                    _ => unreachable!("matched emit outcome"),
                                                };
                                                if transformed {
                                                    // Rewritten output is committed: raw JSON
                                                    // must not follow it (ADR 0007).
                                                    error_body_class = ErrorBodyClass::Sse;
                                                    let output = responses_error_context
                                                        .observe_transformed_output(
                                                            &bytes,
                                                            response_affinity_context.capability,
                                                        );
                                                    outgoing_provider_error = output.emitted_error;
                                                    outgoing_completes_response = output.completes_response;
                                                    outgoing_done = output.done;
                                                }
                                                raw_before_transform_output.clear();
                                                transformed_output_started = true;
                                                if downstream_drop_guard.observes_keepalive_response() {
                                                    downstream_drop_guard
                                                        .observe_keepalive_emitted(
                                                            &bytes,
                                                            incomplete_sse_event_budget_bytes,
                                                        );
                                                }
                                                bytes
                                            }
                                            SseTransformOutcome::Drop => {
                                                error_body_class = ErrorBodyClass::Sse;
                                                raw_before_transform_output.clear();
                                                transformed_output_started = true;
                                                continue;
                                            }
                                            SseTransformOutcome::FailOpen => {
                                                if stream_provider_error_forwarded {
                                                    parse_sse_events_active = false;
                                                    sse_decoder.clear();
                                                    raw_before_transform_output.clear();
                                                    break 'upstream;
                                                }
                                                if success_sse_affinity_gate
                                                    || transformed_output_started
                                                    || !downstream_stream_is_identity
                                                    || !protocol_codec.allows_raw_fail_open()
                                                {
                                                    let error = ResponseTransformError::Runtime {
                                                        reason: if transformed_output_started {
                                                            "failed to parse SSE event after transform output started".to_owned()
                                                        } else {
                                                            "failed to parse SSE event before transform output".to_owned()
                                                        },
                                                    };
                                                    let frame =
                                                        make_response_transform_error_frame(
                                                            response_affinity_context.capability,
                                                            &responses_error_context,
                                                            &error,
                                                        );
                                                    stream_transform_error = Some(error);
                                                    if let Some(o) = observer.as_ref()
                                                        && !upstream_error_status
                                                    {
                                                        o.set_upstream_error(
                                                            StatusCode::OK,
                                                            UpstreamErrorCode::StreamError,
                                                        );
                                                    }
                                                    downstream_drop_guard.mark_proxy_error(
                                                        StreamTerminationCause::TransformError,
                                                    );
                                                    yield Ok::<Bytes, Infallible>(frame);
                                                    break 'upstream;
                                                }
                                                if emitted_non_dispatch_in_chunk {
                                                    let pending = sse_decoder.pending();
                                                    let mut suffix =
                                                        Vec::with_capacity(raw.len() + pending.len());
                                                    suffix.extend_from_slice(&raw);
                                                    suffix.extend_from_slice(pending);
                                                    fail_open_remaining_chunk =
                                                        Some(Bytes::from(suffix));
                                                }
                                                parse_sse_events_active = false;
                                                sse_decoder.clear();
                                                sse_transform_active = false;
                                                keepalive_raw_passthrough_active = true;
                                                raw_passthrough_current_chunk = true;
                                                for raw in raw_before_transform_output.drain(..) {
                                                    downstream_sse_boundary.observe(&raw);
                                                    downstream_drop_guard.observe_keepalive_raw(
                                                        &raw,
                                                        incomplete_sse_event_budget_bytes,
                                                        response_affinity_context.capability,
                                                    );
                                                    batch_index = batch_index.saturating_add(1);
                                                    yield Ok::<Bytes, Infallible>(raw);
                                                }
                                                Bytes::new()
                                            }
                                            SseTransformOutcome::Error(error) => {
                                                tracing::warn!(
                                                    parent: &stream_span,
                                                    request_id = %event_ctx.request_id,
                                                    %error,
                                                    "sse response transform failed"
                                                );
                                                if stream_provider_error_forwarded {
                                                    parse_sse_events_active = false;
                                                    sse_decoder.clear();
                                                    raw_before_transform_output.clear();
                                                    break 'upstream;
                                                }
                                                if success_sse_affinity_gate
                                                    || transformed_output_started
                                                    || !downstream_stream_is_identity
                                                    || !protocol_codec.allows_raw_fail_open()
                                                {
                                                    let frame = if success_sse_affinity_gate {
                                                        // The affinity gate must not expose transform
                                                        // hook details to the client.
                                                        make_stream_error_frame(
                                                            response_affinity_context.capability,
                                                            &responses_error_context,
                                                            UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                                            UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                                            false,
                                                        )
                                                    } else {
                                                        make_response_transform_error_frame(
                                                            response_affinity_context.capability,
                                                            &responses_error_context,
                                                            &error,
                                                        )
                                                    };
                                                    stream_transform_error = Some(error);
                                                    if let Some(o) = observer.as_ref()
                                                        && !upstream_error_status
                                                    {
                                                        o.set_upstream_error(
                                                            StatusCode::OK,
                                                            UpstreamErrorCode::StreamError,
                                                        );
                                                    }
                                                    downstream_drop_guard.mark_proxy_error(
                                                        StreamTerminationCause::TransformError,
                                                    );
                                                    yield Ok::<Bytes, Infallible>(frame);
                                                    break 'upstream;
                                                }
                                                if emitted_non_dispatch_in_chunk {
                                                    let pending = sse_decoder.pending();
                                                    let mut suffix =
                                                        Vec::with_capacity(raw.len() + pending.len());
                                                    suffix.extend_from_slice(&raw);
                                                    suffix.extend_from_slice(pending);
                                                    fail_open_remaining_chunk =
                                                        Some(Bytes::from(suffix));
                                                }
                                                parse_sse_events_active = false;
                                                sse_decoder.clear();
                                                sse_transform_active = false;
                                                keepalive_raw_passthrough_active = true;
                                                raw_passthrough_current_chunk = true;
                                                for raw in raw_before_transform_output.drain(..) {
                                                    downstream_sse_boundary.observe(&raw);
                                                    downstream_drop_guard.observe_keepalive_raw(
                                                        &raw,
                                                        incomplete_sse_event_budget_bytes,
                                                        response_affinity_context.capability,
                                                    );
                                                    batch_index = batch_index.saturating_add(1);
                                                    yield Ok::<Bytes, Infallible>(raw);
                                                }
                                                Bytes::new()
                                            }
                                        }
                                    } else if success_sse_affinity_gate
                                        && !stream_provider_error_forwarded
                                    {
                                        stream_upstream_error =
                                            Some(cc_lb_lifecycle::StreamError {
                                                error_type:
                                                    UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE.to_owned(),
                                                error_message:
                                                    UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE
                                                        .to_owned(),
                                                ..Default::default()
                                            });
                                        let frame = make_stream_error_frame(
                                            response_affinity_context.capability,
                                        &responses_error_context,
                                        UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                            UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                            false,
                                        );
                                        yield Ok::<Bytes, Infallible>(frame);
                                        break 'upstream;
                                    } else {
                                        sse_transform_active = false;
                                        keepalive_raw_passthrough_active = true;
                                        raw_passthrough_current_chunk = true;
                                        Bytes::new()
                                    };
                                    if raw_passthrough_current_chunk {
                                        break;
                                    }
                                    batch_index = batch_index.saturating_add(1);
                                    if outgoing_completes_response {
                                        semantic_completion_emitted = true;
                                        downstream_drop_guard.mark_semantic_completion();
                                        record_stream_session_hint_once(
                                            &mut session_hint_recorded,
                                            &session_hint_cache,
                                            &response_affinity_context,
                                            affinity_clock.as_ref(),
                                            status,
                                            stream_affinity_error.is_some(),
                                            stream_upstream_error.is_some(),
                                            stream_transform_error.is_some(),
                                            stream_provider_error_seen || outgoing_provider_error,
                                        );
                                    }
                                    if response_affinity_context.capability.is_chat_completions_wire() {
                                        chat_done_emitted |= outgoing_done;
                                    }
                                    if outgoing_provider_error && !outgoing.is_empty() {
                                        stream_provider_error_forwarded = true;
                                    }
                                    yield Ok::<Bytes, Infallible>(outgoing);
                                    if protocol_codec.should_stop_upstream() {
                                        if !outgoing_done && !outgoing_completes_response {
                                            stream_provider_error_forwarded = true;
                                        }
                                        break 'upstream;
                                    }
                                } else if success_sse_affinity_gate {
                                    downstream_sse_boundary.observe(&raw);
                                    batch_index = batch_index.saturating_add(1);
                                    if defer_terminal_raw_chunk {
                                        if event_completes_response {
                                            semantic_completion_emitted = true;
                                        }
                                        deferred_terminal_chunks.push(raw);
                                        if provider_error_in_event {
                                            stream_provider_error_forwarded = true;
                                        }
                                    } else {
                                        if event_completes_response {
                                            semantic_completion_emitted = true;
                                            downstream_drop_guard.mark_semantic_completion();
                                            record_stream_session_hint_once(
                                                &mut session_hint_recorded,
                                                &session_hint_cache,
                                                &response_affinity_context,
                                                affinity_clock.as_ref(),
                                                status,
                                                stream_affinity_error.is_some(),
                                                stream_upstream_error.is_some(),
                                                stream_transform_error.is_some(),
                                                stream_provider_error_seen || provider_error_in_event,
                                            );
                                        }
                                        if provider_error_in_event {
                                            stream_provider_error_forwarded = true;
                                        }
                                        yield Ok::<Bytes, Infallible>(raw);
                                    }
                                } else if hold_unsolicited_chunk {
                                    // The raw passthrough already relayed the
                                    // leading bytes of the first completed event.
                                    let forwarded = std::mem::take(&mut unsolicited_forwarded_bytes);
                                    unsolicited_event_completed = true;
                                    let outgoing = raw.slice(forwarded.min(raw.len())..);
                                    if !outgoing.is_empty() {
                                        downstream_sse_boundary.observe(&outgoing);
                                        batch_index = batch_index.saturating_add(1);
                                        if defer_terminal_raw_chunk {
                                            if event_completes_response {
                                                semantic_completion_emitted = true;
                                            }
                                            deferred_terminal_chunks.push(outgoing);
                                            if provider_error_in_event {
                                                stream_provider_error_forwarded = true;
                                            }
                                        } else {
                                            if event_completes_response {
                                                semantic_completion_emitted = true;
                                                downstream_drop_guard.mark_semantic_completion();
                                                record_stream_session_hint_once(
                                                    &mut session_hint_recorded,
                                                    &session_hint_cache,
                                                    &response_affinity_context,
                                                    affinity_clock.as_ref(),
                                                    status,
                                                    stream_affinity_error.is_some(),
                                                    stream_upstream_error.is_some(),
                                                    stream_transform_error.is_some(),
                                                    stream_provider_error_seen || provider_error_in_event,
                                                );
                                            }
                                            if provider_error_in_event {
                                                stream_provider_error_forwarded = true;
                                            }
                                            yield Ok::<Bytes, Infallible>(outgoing);
                                        }
                                    }
                                }
                            }
                            sse_decoder.trim_capacity(
                                SSE_BUFFER_MAX_RETAINED_CAPACITY_BYTES,
                                SSE_BUFFER_SMALL_EVENT_CAPACITY_FRACTION,
                            );
                            if hold_unsolicited_chunk && unsolicited_event_completed {
                                // The held candidate completed: re-probe the new
                                // partial event, which this chunk alone delivered.
                                unsolicited_hold_pending =
                                    sse_bytes_may_carry_anthropic_provider_state(sse_decoder.pending());
                            }
                            if hold_unsolicited_chunk && !unsolicited_hold_pending {
                                // Back to the raw passthrough: relay the held
                                // remainder, which carries no provider state.
                                let start = unsolicited_forwarded_bytes.min(sse_decoder.pending_len());
                                let tail = Bytes::copy_from_slice(
                                    sse_decoder.pending().get(start..).unwrap_or_default(),
                                );
                                unsolicited_forwarded_bytes = sse_decoder.pending_len();
                                if !tail.is_empty() {
                                    downstream_sse_boundary.observe(&tail);
                                    batch_index = batch_index.saturating_add(1);
                                    if defer_terminal_raw_chunk {
                                        deferred_terminal_chunks.push(tail);
                                    } else {
                                        yield Ok::<Bytes, Infallible>(tail);
                                    }
                                }
                            }
                            if parse_sse_events_active
                                && sse_decoder.pending_len() > incomplete_sse_event_budget_bytes
                            {
                                tracing::warn!(
                                    parent: &stream_span,
                                    request_id = %event_ctx.request_id,
                                    buffered_bytes = sse_decoder.pending_len(),
                                    budget_bytes = incomplete_sse_event_budget_bytes,
                                    "stopping SSE parsing: incomplete event exceeds configured body-derived budget"
                                );
                                if emitted_non_dispatch_in_chunk {
                                    fail_open_remaining_chunk =
                                        Some(Bytes::copy_from_slice(sse_decoder.pending()));
                                }
                                parse_sse_events_active = false;
                                sse_decoder.clear();
                                unsolicited_forwarded_bytes = 0;
                                if stream_provider_error_forwarded {
                                    break 'upstream;
                                }
                                if success_sse_affinity_gate || unsolicited_hold_pending {
                                    stream_upstream_error =
                                        Some(cc_lb_lifecycle::StreamError {
                                            error_type:
                                                UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE.to_owned(),
                                            error_message:
                                                UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE.to_owned(),
                                            ..Default::default()
                                        });
                                    let frame = make_stream_error_frame(
                                        response_affinity_context.capability,
                                        &responses_error_context,
                                        UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                        UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                        false,
                                    );
                                    if let Some(o) = observer.as_ref() {
                                        o.set_upstream_error(
                                            StatusCode::OK,
                                            UpstreamErrorCode::StreamError,
                                        );
                                    }
                                    downstream_drop_guard.mark_upstream_error(
                                        StreamTerminationCause::FramingError,
                                        None,
                                    );
                                    for chunk in std::mem::take(&mut deferred_terminal_chunks) {
                                        yield Ok::<Bytes, Infallible>(chunk);
                                    }
                                    yield Ok::<Bytes, Infallible>(frame);
                                    break 'upstream;
                                }
                                if sse_transform_active {
                                    if !stream_provider_error_forwarded
                                        && (transformed_output_started
                                            || !downstream_stream_is_identity
                                            || !protocol_codec.allows_raw_fail_open())
                                    {
                                        let error = ResponseTransformError::Runtime {
                                            reason: if transformed_output_started {
                                                format!(
                                                    "incomplete SSE event exceeds {incomplete_sse_event_budget_bytes}-byte budget after transform output"
                                                )
                                            } else {
                                                format!(
                                                    "incomplete SSE event exceeds {incomplete_sse_event_budget_bytes}-byte budget before transform output"
                                                )
                                            },
                                        };
                                        let frame = make_response_transform_error_frame(
                                            response_affinity_context.capability,
                                            &responses_error_context,
                                            &error,
                                        );
                                        stream_transform_error = Some(error);
                                        if let Some(o) = observer.as_ref()
                                            && !upstream_error_status
                                        {
                                            o.set_upstream_error(
                                                StatusCode::OK,
                                                UpstreamErrorCode::StreamError,
                                            );
                                        }
                                        downstream_drop_guard.mark_proxy_error(
                                            StreamTerminationCause::TransformError,
                                        );
                                        yield Ok::<Bytes, Infallible>(frame);
                                        break 'upstream;
                                    }
                                    sse_transform_active = false;
                                    keepalive_raw_passthrough_active = true;
                                    for raw in raw_before_transform_output.drain(..) {
                                        downstream_sse_boundary.observe(&raw);
                                        downstream_drop_guard.observe_keepalive_raw(
                                            &raw,
                                            incomplete_sse_event_budget_bytes,
                                            response_affinity_context.capability,
                                        );
                                        batch_index = batch_index.saturating_add(1);
                                        yield Ok::<Bytes, Infallible>(raw);
                                    }
                                }
                            }
                            if !sse_transform_active {
                                let data = fail_open_remaining_chunk.unwrap_or(data);
                                if !success_sse_affinity_gate && !hold_unsolicited_chunk {
                                    // Chunk fanout stays inline — high-volume, not bus-worthy.
                                    if upstream_is_sse && downstream_stream_is_identity {
                                        if keepalive_raw_passthrough_active {
                                            downstream_drop_guard
                                                .observe_keepalive_raw(
                                                    &data,
                                                    incomplete_sse_event_budget_bytes,
                                                    response_affinity_context.capability,
                                                );
                                        }
                                        downstream_sse_boundary.observe(&data);
                                    }
                                    batch_index = batch_index.saturating_add(1);
                                    if defer_terminal_raw_chunk {
                                        if raw_chunk_completes_response {
                                            semantic_completion_emitted = true;
                                        }
                                        debug_assert!(deferred_terminal_chunks.is_empty());
                                        deferred_terminal_chunks.push(data);
                                        if response_affinity_context.capability.is_chat_completions_wire() {
                                            chat_done_emitted |= raw_chunk_done;
                                        }
                                        if provider_error_in_chunk {
                                            stream_provider_error_forwarded = true;
                                        }
                                    } else {
                                        if raw_chunk_completes_response {
                                            semantic_completion_emitted = true;
                                            downstream_drop_guard.mark_semantic_completion();
                                            record_stream_session_hint_once(
                                                &mut session_hint_recorded,
                                                &session_hint_cache,
                                                &response_affinity_context,
                                                affinity_clock.as_ref(),
                                                status,
                                                stream_affinity_error.is_some(),
                                                stream_upstream_error.is_some(),
                                                stream_transform_error.is_some(),
                                                stream_provider_error_seen || provider_error_in_chunk,
                                            );
                                        }
                                        if response_affinity_context.capability.is_chat_completions_wire() {
                                            chat_done_emitted |= raw_chunk_done;
                                        }
                                        if provider_error_in_chunk {
                                            stream_provider_error_forwarded = true;
                                        }
                                        if !upstream_is_sse
                                            && !muse_usage_deferred
                                            && status.is_success()
                                            && !upstream_error_status
                                            && !provider_error_in_chunk
                                            && !data.is_empty()
                                        {
                                            downstream_drop_guard.mark_response_content_started();
                                        }
                                        yield Ok::<Bytes, Infallible>(data);
                                    }
                                    if unsolicited_sse_affinity_hold_eligible {
                                        unsolicited_forwarded_bytes = sse_decoder.pending_len();
                                    }
                                }
                            } else if !transformed_output_started
                                && protocol_codec.allows_raw_fail_open()
                                && downstream_stream_is_identity
                                && !success_sse_affinity_gate
                            {
                                if emitted_non_dispatch_in_chunk {
                                    if !sse_decoder.pending().is_empty() {
                                        raw_before_transform_output
                                            .push(Bytes::copy_from_slice(sse_decoder.pending()));
                                    }
                                } else {
                                    raw_before_transform_output.push(data);
                                }
                            }
                        }
                    }
                    Err(source) => {
                        let classification = classify_stream_error(&source);
                        let client_error_message = classification.redacted_message.clone();
                        tracing::warn!(
                            parent: &stream_span,
                            request_id = %event_ctx.request_id,
                            cause = classification.cause.as_str(),
                            error_chain = %classification.redacted_chain,
                            io_kind = classification.io_kind.as_deref().unwrap_or(""),
                            io_os_error = ?classification.io_os_error,
                            h2_reason = classification.h2_reason.as_deref().unwrap_or(""),
                            "upstream response body stream failed"
                        );
                        // #663: a transport failure after cc-lb parsed the upstream
                        // message_stop, with no partial event pending, completes the
                        // stream with a warning when cc-lb is the SSE emitter of record
                        // (transform, affinity gate, or uncompressed SSE passthrough).
                        let body_end_accepted = upstream_is_sse
                            && (success_sse_affinity_gate
                                || sse_transform_active
                                || (downstream_stream_is_identity
                                    && !downstream_sse_boundary.partial_event_pending()))
                            && upstream_end_after_message_stop_is_acceptable(
                                status,
                                match response_affinity_context.capability {
                                    ProviderCapability::OpenaiChatCompletions | ProviderCapability::XaiChatCompletions | ProviderCapability::MuseChatCompletions => chat_done_emitted,
                                    ProviderCapability::OpenaiResponses
                                    | ProviderCapability::OpenaiResponsesCompact
                                    | ProviderCapability::XaiResponses
                                    | ProviderCapability::XaiResponsesCompact
                                    | ProviderCapability::MuseResponses
                                    | ProviderCapability::MuseStoredResponse => semantic_completion_emitted,
                                    _ => semantic_message_stop_seen,
                                },
                                stream_upstream_error.is_some()
                                    || stream_transform_error.is_some()
                                    || stream_affinity_error.is_some(),
                                stream_provider_error_seen
                                    || (response_affinity_context.capability.is_chat_completions_wire()
                                        && stream_provider_error_forwarded),
                                upstream_diagnostics.warning_recorded(),
                                sse_decoder.pending(),
                            );
                        upstream_diagnostics.record_body_end(
                            cc_lb_lifecycle::UpstreamBodyEnd::TransportError,
                            || classification.clone(),
                        );
                        if body_end_accepted {
                            tracing::warn!(
                                parent: &stream_span,
                                request_id = %event_ctx.request_id,
                                error_chain = %classification.redacted_chain,
                                warning_type = UPSTREAM_RESPONSE_BODY_ERROR_TYPE,
                                "accepting upstream SSE response after message_stop despite body stream failure"
                            );
                            upstream_diagnostics.record_warning(
                                UPSTREAM_RESPONSE_BODY_ERROR_TYPE,
                                classification.redacted_message,
                            );
                            break;
                        }
                        let body_error_is_primary =
                            !stream_provider_error_seen && stream_upstream_error.is_none();
                        if body_error_is_primary {
                            stream_upstream_error = Some(cc_lb_lifecycle::StreamError {
                                error_type: UPSTREAM_RESPONSE_BODY_ERROR_TYPE.to_owned(),
                                error_message: classification.redacted_message.clone(),
                                ..Default::default()
                            });
                            downstream_drop_guard.mark_upstream_error(
                                classification.cause,
                                Some(&classification),
                            );
                        }
                        if !stream_provider_error_forwarded
                            && !stream_upstream_error_frame_emitted
                            && upstream_is_sse
                            && (success_sse_affinity_gate
                                || sse_transform_active
                                || downstream_stream_is_identity)
                        {
                            let client_error_message = if success_sse_affinity_gate {
                                UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE
                            } else {
                                &client_error_message
                            };
                            let frame = make_stream_error_frame(
                                response_affinity_context.capability,
                                &responses_error_context,
                                UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                client_error_message,
                                !success_sse_affinity_gate
                                    && downstream_stream_is_identity
                                    && !sse_transform_active
                                    && downstream_sse_boundary.partial_event_pending(),
                            );
                            stream_upstream_error_frame_emitted = true;
                            if let Some(o) = observer.as_ref()
                                && !upstream_error_status
                            {
                                o.set_upstream_error(status, UpstreamErrorCode::StreamError);
                            }
                            yield Ok::<Bytes, Infallible>(frame);
                        }
                        break;
                    }
                }
            }
            let mut keepalive_decode_complete = false;
            match early_decoder_finish.unwrap_or_else(|| usage_decoder.finish()) {
                Ok(tail) if !tail.is_empty() => {
                    keepalive_decode_complete = true;
                    if upstream_error_status {
                        append_bounded_upstream_error_body(
                            &mut upstream_error_body,
                            &tail,
                            &mut upstream_error_body_truncated,
                        );
                    }
                    if parse_sse_events_active {
                        sse_decoder.push(&tail);
                        loop {
                            if error_body_class != ErrorBodyClass::Sse {
                                error_body_class = classify_error_body(error_body_class, sse_decoder.pending());
                                if error_body_class == ErrorBodyClass::JsonCandidate {
                                    break;
                                }
                            }
                            let frame = match sse_decoder.next_block() {
                                Ok(Some(cc_lb_upstream::SseBlock::Event(frame))) => frame,
                                Ok(Some(cc_lb_upstream::SseBlock::NonDispatch(non_dispatch))) => {
                                    if !(success_sse_affinity_gate || unsolicited_hold_pending) {
                                        continue;
                                    }
                                    if sse_transform_active {
                                        let keepalive = eval_non_dispatch_keepalive(
                                            &protocol_codec,
                                            &non_dispatch,
                                        );
                                        if let Some(bytes) = keepalive {
                                            batch_index = batch_index.saturating_add(1);
                                            yield Ok::<Bytes, Infallible>(bytes);
                                        }
                                        continue;
                                    }
                                    let raw = non_dispatch.raw().clone();
                                    let outgoing = if success_sse_affinity_gate {
                                        raw
                                    } else {
                                        let forwarded =
                                            std::mem::take(&mut unsolicited_forwarded_bytes);
                                        raw.slice(forwarded.min(raw.len())..)
                                    };
                                    if !outgoing.is_empty() {
                                        downstream_sse_boundary.observe(&outgoing);
                                        batch_index = batch_index.saturating_add(1);
                                        yield Ok::<Bytes, Infallible>(outgoing);
                                    }
                                    continue;
                                }
                                // An oversized final block reaches the budget check below.
                                Ok(None) | Err(cc_lb_upstream::SseDecodeError::BlockTooLarge { .. }) => {
                                    break;
                                }
                            };
                            let raw = frame.raw().clone();
                            let parsed_event = crate::sse_frame::ParsedSseFrame::parse(frame);
                            if matches!(
                                response_affinity_context.capability,
                                ProviderCapability::OpenaiResponses
                                    | ProviderCapability::OpenaiResponsesCompact
                                    | ProviderCapability::XaiResponses
                                    | ProviderCapability::XaiResponsesCompact
                                    | ProviderCapability::MuseResponses
                                    | ProviderCapability::MuseStoredResponse
                            ) {
                                responses_error_context
                                    .observe(parsed_event.value().ok().flatten());
                            }
                            let tier_policy = if response_affinity_context
                                .openai_oauth_sent_service_tier
                                .is_some()
                            {
                                usage_parser::ServiceTierMergePolicy::OpenaiOauth
                            } else {
                                usage_parser::ServiceTierMergePolicy::Standard
                            };
                            let audio_seen = usage.gemini_audio_returned;
                            let usage_update =
                                usage_parser::accumulate_sse_usage_for_shape_with_policy(
                                    &parsed_event,
                                    &mut usage,
                                    if precomputed_usage_present || muse_usage_deferred {
                                        crate::provider_capability::UsageShape::None
                                    } else {
                                        response_affinity_context
                                            .usage_shape
                                            .unwrap_or_else(|| {
                                                response_affinity_context.capability.usage_shape()
                                            })
                                    },
                                    tier_policy,
                                );
                            if !precomputed_usage_present
                                && let Some(sent) = response_affinity_context
                                    .openai_oauth_sent_service_tier
                                    .as_ref()
                            {
                                usage_parser::apply_openai_oauth_service_tier(
                                    &mut usage,
                                    sent.as_deref(),
                                );
                            }
                            if usage.gemini_audio_returned
                                && !audio_seen
                                && response_affinity_context.capability.generates_gemini_content()
                                && status.is_success()
                            {
                                downstream_drop_guard.mark_response_content_started();
                                if let Some(o) = observer.as_ref() {
                                    o.set_audio_returned();
                                }
                            }
                            muse_accounting.observe(
                                &parsed_event,
                                signer.as_ref(),
                                response_affinity_context.settlement_parse.as_ref(),
                                &mut observer,
                                &mut downstream_drop_guard,
                                || crate::muse::settlement::Completion {
                                    status,
                                    body_bytes: total_bytes,
                                    body_chunk_count: batch_index.saturating_add(1),
                                    sse_event_count: sse_event_count.saturating_add(1),
                                    first_body_chunk_ms: first_chunk_at.map(|at| {
                                        duration_to_ms(at.saturating_duration_since(relay_start))
                                    }),
                                    first_content_delta_ms: first_content_delta_at.map(|at| {
                                        duration_to_ms(at.saturating_duration_since(relay_start))
                                    }),
                                    proxy_setup_ms: event_ctx.proxy_setup_ms,
                                    body_ms: duration_to_ms(relay_start.elapsed()),
                                    failure: None,
                                },
                            );
                            downstream_drop_guard.record_observed_usage(&usage);
                            downstream_drop_guard.set_keepalive_cached_tokens(
                                usage
                                    .cache_read_input_tokens
                                    .saturating_add(usage.cache_creation_input_tokens),
                            );
                            if keepalive_event_reaches_upstream_terminal(
                                response_affinity_context.capability,
                                &parsed_event,
                            ) {
                                downstream_drop_guard.mark_upstream_terminal();
                            }
                            let mut affinity_persist_failed = false;
                            let affinity_binding = if success_sse_affinity_gate {
                                let response_keys = match sse_affinity.extract(
                                    response_affinity_context.capability,
                                    &parsed_event,
                                    &response_affinity_context.principal_id,
                                ) {
                                    Ok(keys) => keys,
                                    Err(_) => {
                                        tracing::warn!(
                                            parent: &stream_span,
                                            "failed to inspect upstream affinity in final SSE event"
                                        );
                                        if !stream_provider_error_forwarded {
                                            stream_upstream_error =
                                                Some(cc_lb_lifecycle::StreamError {
                                                    error_type:
                                                        UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE
                                                            .to_owned(),
                                                    error_message:
                                                        UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE
                                                            .to_owned(),
                                                    ..Default::default()
                                                });
                                        }
                                        if !stream_provider_error_forwarded {
                                            downstream_drop_guard.mark_upstream_error(
                                                StreamTerminationCause::FramingError,
                                                None,
                                            );
                                        }
                                        parse_sse_events_active = false;
                                        sse_decoder.clear();
                                        raw_before_transform_output.clear();
                                        if !stream_provider_error_forwarded {
                                            let frame = make_stream_error_frame(
                                                response_affinity_context.capability,
                                                &responses_error_context,
                                                UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                                UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                                false,
                                            );
                                            batch_index = batch_index.saturating_add(1);
                                            yield Ok::<Bytes, Infallible>(frame);
                                        }
                                        break;
                                    }
                                };
                                let bind_pending_request = sse_event_completes_response(
                                    response_affinity_context.capability,
                                    &parsed_event,
                                );
                                Some((response_keys, bind_pending_request))
                            } else if unsolicited_sse_affinity_inspection {
                                match unsolicited_anthropic_sse_affinity_keys(
                                    &parsed_event,
                                    &response_affinity_context.principal_id,
                                    &bound_response_affinity_keys,
                                ) {
                                    Ok(keys) if keys.keys.is_empty() => None,
                                    Ok(keys) => Some((keys, false)),
                                    Err(_) => {
                                        affinity_persist_failed = true;
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            if let Some((mut response_keys, bind_pending_request)) = affinity_binding {
                                let stored_ids = stream_item_writes
                                    .observe(
                                        &response_affinity_context,
                                        &parsed_event,
                                        &mut response_keys,
                                        &mut bound_response_affinity_keys,
                                        unix_secs(affinity_clock.now()),
                                    )
                                    .await;
                                let mut affinity_keys = response_keys
                                    .keys
                                    .iter()
                                    .filter(|key| {
                                        !bound_response_affinity_keys.contains(*key)
                                    })
                                    .cloned()
                                    .collect::<Vec<_>>();
                                if bind_pending_request {
                                    affinity_keys.extend(
                                        pending_request_affinity_keys.iter().cloned(),
                                    );
                                }
                                if bind_upstream_affinity_keys(
                                    &response_affinity_context,
                                    &affinity_keys,
                                    unix_secs(affinity_clock.now()),
                                    None,
                                    &stored_ids,
                                )
                                .await
                                .is_err()
                                {
                                    affinity_persist_failed = true;
                                } else {
                                    bound_response_affinity_keys.extend(response_keys.keys);
                                    if bind_pending_request {
                                        pending_request_affinity_keys.clear();
                                    }
                                }
                            }
                            if affinity_persist_failed {
                                tracing::warn!(
                                    parent: &stream_span,
                                    "failed to persist upstream affinity before final SSE event"
                                );
                                if !stream_provider_error_forwarded {
                                    stream_affinity_error = Some(affinity_stream_error());
                                    downstream_drop_guard.mark_proxy_error(
                                        StreamTerminationCause::AffinityError,
                                    );
                                }
                                parse_sse_events_active = false;
                                sse_decoder.clear();
                                raw_before_transform_output.clear();
                                if !stream_provider_error_forwarded
                                    && (success_sse_affinity_gate
                                        || sse_transform_active
                                        || downstream_stream_is_identity)
                                {
                                    let frame = make_stream_error_frame(
                                        response_affinity_context.capability,
                                        &responses_error_context,
                                        UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                        UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
                                        false,
                                    );
                                    batch_index = batch_index.saturating_add(1);
                                    yield Ok::<Bytes, Infallible>(frame);
                                }
                                break;
                            }
                            if !sse_transform_active
                                && downstream_drop_guard.observes_keepalive_response()
                            {
                                downstream_drop_guard.observe_keepalive(&parsed_event);
                            }
                            let mut provider_error_in_event = false;
                            if let Some(err) =
                                usage_parser::detect_mid_stream_error(&parsed_event, signer.as_ref())
                            {
                                provider_error_in_event = true;
                                stream_provider_error_seen = true;
                                downstream_drop_guard.mark_upstream_error(
                                    StreamTerminationCause::ProviderError,
                                    None,
                                );
                                if let Some(o) = observer.as_ref() {
                                    let error = cc_lb_lifecycle::StreamError {
                                        error_type: err.error_type.clone().unwrap_or_default(),
                                        error_message: err
                                            .error_message
                                            .clone()
                                            .unwrap_or_default(),
                                        upstream_error_code: err.upstream_error_code.clone(),
                                        ..Default::default()
                                    };
                                    o.emit_lifecycle(
                                        cc_lb_lifecycle::LifecycleEvent::StreamCompleted {
                                            event_id: o.event_id().to_owned(),
                                            result: Err(error),
                                        },
                                    );
                                    if !upstream_error_status {
                                        o.set_upstream_error(
                                            StatusCode::OK,
                                            UpstreamErrorCode::StreamError,
                                        );
                                    }
                                }
                                if !stream_overload_recorded
                                    && let Ok(Some(event_value)) = parsed_event.value()
                                {
                                    let now_unix_secs =
                                        i64::try_from(unix_secs(affinity_clock.now()))
                                            .unwrap_or(i64::MAX);
                                    let classified =
                                        crate::error_envelope::classify_provider_error(
                                            event_value,
                                            status.as_u16(),
                                            Some(now_unix_secs),
                                        );
                                    if classified.is_overload {
                                        record_stream_sse_overload(
                                            &availability,
                                            health_upstream_id,
                                            &mut probe_guard,
                                            &mut health_recorded,
                                            &mut stream_overload_recorded,
                                            classified.retry_after,
                                        );
                                    }
                                }
                            }
                            if counts_for_health_recovery
                                && !health_recorded
                                && !provider_error_in_event
                                && !stream_provider_error_seen
                                && status.is_success()
                                && parsed_event.value().ok().flatten().is_some_and(|event_value| {
                                    crate::openai_compat::response::classify_early_event(
                                        event_value,
                                    ) == crate::openai_compat::response::EarlyEvent::Output
                                })
                            {
                                finish_stream_success(
                                    &availability,
                                    health_upstream_id,
                                    &mut probe_guard,
                                    &mut health_recorded,
                                    attempt_rate_limit,
                                );
                            }
                            if !downstream_drop_guard.has_abnormal_stop()
                                && let Some(stop) =
                                    usage_parser::detect_abnormal_stop(&parsed_event)
                            {
                                let error_message = abnormal_stop_error_message(&stop);
                                downstream_drop_guard
                                    .mark_abnormal_stop(stop.stop_reason, error_message);
                            }
                            observe_sse_terminal_event(
                                response_affinity_context.capability,
                                &parsed_event,
                                usage_update.message_stop,
                                &mut semantic_message_stop_seen,
                                &mut message_stop_at,
                                Instant::now,
                            );
                            let event_completes_response = sse_event_completes_response(
                                response_affinity_context.capability,
                                &parsed_event,
                            );
                            if !semantic_completion_observed && event_completes_response {
                                semantic_completion_observed = true;
                                if let Some(o) = observer.as_ref() {
                                    if usage.has_billable_usage() {
                                        o.set_usage_counts(&usage, true);
                                    }
                                    if usage.has_billable_usage() {
                                        o.emit_lifecycle(
                                            cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                                                event_id: o.event_id().to_owned(),
                                                usage: to_usage_snapshot(&usage),
                                                source: cc_lb_lifecycle::UsageSource::MessageDelta,
                                            },
                                        );
                                    }
                                    o.set_success_status(status);
                                }
                            }
                            sse_event_count = sse_event_count.saturating_add(1);
                            if success_sse_affinity_gate || unsolicited_hold_pending {
                                let mut outgoing_provider_error = provider_error_in_event;
                                let mut outgoing_completes_response = event_completes_response;
                                let outgoing = if sse_transform_active {
                                    let Some(response_headers) = response_headers.as_ref() else {
                                        if !stream_provider_error_forwarded {
                                            stream_upstream_error =
                                                Some(cc_lb_lifecycle::StreamError {
                                                    error_type:
                                                        UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE
                                                            .to_owned(),
                                                    error_message:
                                                        UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE
                                                            .to_owned(),
                                                    ..Default::default()
                                                });
                                            downstream_drop_guard.mark_upstream_error(
                                                StreamTerminationCause::FramingError,
                                                None,
                                            );
                                            let frame = make_stream_error_frame(
                                                response_affinity_context.capability,
                                                &responses_error_context,
                                                UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                                UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                                false,
                                            );
                                            batch_index = batch_index.saturating_add(1);
                                            yield Ok::<Bytes, Infallible>(frame);
                                        }
                                        break;
                                    };
                                    let outcome = eval_sse_event_transform(
                                        &mut protocol_codec,
                                        sse_transform_hook,
                                        &transform_ctx,
                                        &event_ctx,
                                        status,
                                        response_headers,
                                        &parsed_event,
                                        &raw,
                                    );
                                    drop(parsed_event);
                                    match outcome {
                                        outcome @ (SseTransformOutcome::Emit(_)
                                        | SseTransformOutcome::EmitTransformed(_)) => {
                                            let transformed =
                                                matches!(&outcome, SseTransformOutcome::EmitTransformed(_));
                                            let bytes = match outcome {
                                                SseTransformOutcome::Emit(bytes)
                                                | SseTransformOutcome::EmitTransformed(bytes) => bytes,
                                                _ => unreachable!("matched emit outcome"),
                                            };
                                            if transformed {
                                                let output = responses_error_context
                                                    .observe_transformed_output(
                                                        &bytes,
                                                        response_affinity_context.capability,
                                                    );
                                                outgoing_provider_error = output.emitted_error;
                                                outgoing_completes_response = output.completes_response;
                                            }
                                            if downstream_drop_guard.observes_keepalive_response() {
                                                downstream_drop_guard
                                                    .observe_keepalive_emitted(
                                                        &bytes,
                                                        incomplete_sse_event_budget_bytes,
                                                    );
                                            }
                                            bytes
                                        }
                                        SseTransformOutcome::Drop => continue,
                                        SseTransformOutcome::FailOpen
                                        | SseTransformOutcome::Error(_) => {
                                            if !stream_provider_error_forwarded {
                                                stream_transform_error =
                                                    Some(ResponseTransformError::Runtime {
                                                        reason:
                                                            "failed to safely transform SSE event"
                                                                .to_owned(),
                                                    });
                                                downstream_drop_guard.mark_proxy_error(
                                                    StreamTerminationCause::TransformError,
                                                );
                                                let frame = make_stream_error_frame(
                                                    response_affinity_context.capability,
                                                    &responses_error_context,
                                                    UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                                    UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                                    false,
                                                );
                                                batch_index = batch_index.saturating_add(1);
                                                yield Ok::<Bytes, Infallible>(frame);
                                            }
                                            break;
                                        }
                                    }
                                } else if success_sse_affinity_gate {
                                    raw
                                } else {
                                    let forwarded =
                                        std::mem::take(&mut unsolicited_forwarded_bytes);
                                    let outgoing = raw.slice(forwarded.min(raw.len())..);
                                    if outgoing.is_empty() {
                                        continue;
                                    }
                                    outgoing
                                };
                                downstream_sse_boundary.observe(&outgoing);
                                batch_index = batch_index.saturating_add(1);
                                if outgoing_completes_response {
                                    semantic_completion_emitted = true;
                                    downstream_drop_guard.mark_semantic_completion();
                                    record_stream_session_hint_once(
                                        &mut session_hint_recorded,
                                        &session_hint_cache,
                                        &response_affinity_context,
                                        affinity_clock.as_ref(),
                                        status,
                                        stream_affinity_error.is_some(),
                                        stream_upstream_error.is_some(),
                                        stream_transform_error.is_some(),
                                        stream_provider_error_seen || outgoing_provider_error,
                                    );
                                }
                                if outgoing_provider_error && !outgoing.is_empty() {
                                    stream_provider_error_forwarded = true;
                                }
                                yield Ok::<Bytes, Infallible>(outgoing);
                            }
                        }
                        sse_decoder.trim_capacity(
                            SSE_BUFFER_MAX_RETAINED_CAPACITY_BYTES,
                            SSE_BUFFER_SMALL_EVENT_CAPACITY_FRACTION,
                        );
                        if sse_decoder.pending_len() > incomplete_sse_event_budget_bytes {
                            tracing::warn!(
                                parent: &stream_span,
                                request_id = %event_ctx.request_id,
                                buffered_bytes = sse_decoder.pending_len(),
                                budget_bytes = incomplete_sse_event_budget_bytes,
                                "stopping SSE parsing: final incomplete event exceeds configured body-derived budget"
                            );
                            sse_decoder.clear();
                            if !stream_provider_error_forwarded
                                && (success_sse_affinity_gate || unsolicited_hold_pending)
                            {
                                stream_upstream_error =
                                    Some(cc_lb_lifecycle::StreamError {
                                        error_type:
                                            UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE.to_owned(),
                                        error_message:
                                            UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE.to_owned(),
                                        ..Default::default()
                                    });
                                downstream_drop_guard.mark_upstream_error(
                                    StreamTerminationCause::FramingError,
                                    None,
                                );
                                let frame = make_stream_error_frame(
                                    response_affinity_context.capability,
                                    &responses_error_context,
                                    UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                    UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                                    false,
                                );
                                yield Ok::<Bytes, Infallible>(frame);
                            } else if !stream_provider_error_forwarded
                                && sse_transform_active
                                && stream_transform_error.is_none()
                            {
                                if transformed_output_started
                                    || !downstream_stream_is_identity
                                    || !protocol_codec.allows_raw_fail_open()
                                {
                                    let error = ResponseTransformError::Runtime {
                                        reason: if transformed_output_started {
                                            format!(
                                                "incomplete SSE event exceeds {incomplete_sse_event_budget_bytes}-byte budget after transform output"
                                            )
                                        } else {
                                            format!(
                                                "incomplete SSE event exceeds {incomplete_sse_event_budget_bytes}-byte budget before transform output"
                                            )
                                        },
                                    };
                                    let frame = make_response_transform_error_frame(
                                        response_affinity_context.capability,
                                        &responses_error_context,
                                        &error,
                                    );
                                    stream_transform_error = Some(error);
                                    downstream_drop_guard.mark_proxy_error(
                                        StreamTerminationCause::TransformError,
                                    );
                                    if let Some(o) = observer.as_ref()
                                        && !upstream_error_status
                                    {
                                        o.set_upstream_error(
                                            StatusCode::OK,
                                            UpstreamErrorCode::StreamError,
                                        );
                                    }
                                    yield Ok::<Bytes, Infallible>(frame);
                                } else {
                                    for raw in raw_before_transform_output.drain(..) {
                                        downstream_sse_boundary.observe(&raw);
                                        downstream_drop_guard.observe_keepalive_raw(
                                            &raw,
                                            incomplete_sse_event_budget_bytes,
                                            response_affinity_context.capability,
                                        );
                                        batch_index = batch_index.saturating_add(1);
                                        yield Ok::<Bytes, Infallible>(raw);
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(_) => keepalive_decode_complete = true,
                Err(error) => {
                    upstream_error_body_decode_failed = true;
                    let upstream_decode_failed = is_upstream_response_decode_error(&error);
                    tracing::warn!(
                        parent: &stream_span,
                        request_id = %event_ctx.request_id,
                        %error,
                        upstream_decode_failed,
                        "streaming usage extractor decoder finish failed"
                    );
                    if upstream_body_eof {
                        upstream_diagnostics.record_body_end(
                            cc_lb_lifecycle::UpstreamBodyEnd::DecodeErrorAfterCleanEnd,
                            || classify_stream_error(&error),
                        );
                    }
                    if upstream_diagnostics.warning_recorded() {
                        // #663: an earlier accepted failure (push or body error) already
                        // owns the single warning; the decoder finish failure follows
                        // from it and must not turn the stream into an error.
                    } else if upstream_body_eof
                        && upstream_decode_failed
                        && upstream_is_sse
                        && (success_sse_affinity_gate || sse_transform_active)
                        && upstream_end_after_message_stop_is_acceptable(
                            status,
                            match response_affinity_context.capability {
                                ProviderCapability::OpenaiChatCompletions | ProviderCapability::XaiChatCompletions | ProviderCapability::MuseChatCompletions => chat_done_emitted,
                                ProviderCapability::OpenaiResponses
                                | ProviderCapability::OpenaiResponsesCompact
                                | ProviderCapability::XaiResponses
                                | ProviderCapability::XaiResponsesCompact
                                | ProviderCapability::MuseResponses
                                | ProviderCapability::MuseStoredResponse => semantic_completion_emitted,
                                _ => semantic_message_stop_seen,
                            },
                            stream_upstream_error.is_some()
                                || stream_transform_error.is_some()
                                || stream_affinity_error.is_some(),
                            stream_provider_error_seen
                                || (response_affinity_context.capability.is_chat_completions_wire()
                                    && stream_provider_error_forwarded),
                            false,
                            sse_decoder.pending(),
                        )
                    {
                        // #663: the upstream body ended after cc-lb parsed message_stop,
                        // but the decoder could not verify the gzip trailer (missing,
                        // truncated, or CRC/ISIZE mismatch are indistinguishable).
                        let classification = classify_stream_error(&error);
                        tracing::warn!(
                            parent: &stream_span,
                            request_id = %event_ctx.request_id,
                            error_chain = %classification.redacted_chain,
                            warning_type = UPSTREAM_RESPONSE_DECODE_ERROR_TYPE,
                            "accepting upstream SSE response after message_stop despite decoder finish failure"
                        );
                        upstream_diagnostics.record_warning(
                            UPSTREAM_RESPONSE_DECODE_ERROR_TYPE,
                            truncate_reason(&format!("upstream response decoding failed: {error}")),
                        );
                    } else if success_sse_affinity_gate
                        && !stream_provider_error_forwarded
                        && !stream_upstream_error_frame_emitted
                        && stream_transform_error.is_none()
                        && stream_affinity_error.is_none()
                        && stream_upstream_error.is_none()
                    {
                        if !stream_provider_error_seen {
                            stream_upstream_error = Some(cc_lb_lifecycle::StreamError {
                                error_type: UPSTREAM_RESPONSE_DECODE_ERROR_TYPE.to_owned(),
                                error_message: UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE.to_owned(),
                                ..Default::default()
                            });
                            downstream_drop_guard.mark_upstream_error(
                                StreamTerminationCause::DecodeError,
                                None,
                            );
                        }
                        let frame = make_stream_error_frame(
                            response_affinity_context.capability,
                            &responses_error_context,
                            UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                            UPSTREAM_SSE_INSPECTION_FAILED_MESSAGE,
                            false,
                        );
                        stream_upstream_error_frame_emitted = true;
                        yield Ok::<Bytes, Infallible>(frame);
                    } else if upstream_is_sse
                        && upstream_decode_failed
                        && stream_transform_error.is_none()
                        && stream_affinity_error.is_none()
                    {
                        let decode_error_is_primary =
                            !stream_provider_error_seen && stream_upstream_error.is_none();
                        if decode_error_is_primary {
                            stream_upstream_error = Some(cc_lb_lifecycle::StreamError {
                                error_type: UPSTREAM_RESPONSE_DECODE_ERROR_TYPE.to_owned(),
                                error_message: format!(
                                    "upstream response decoding failed: {error}"
                                ),
                                ..Default::default()
                            });
                        }
                        if decode_error_is_primary {
                            downstream_drop_guard.mark_upstream_error(
                                StreamTerminationCause::DecodeError,
                                None,
                            );
                        }
                        if !stream_provider_error_forwarded
                            && sse_transform_active
                            && !stream_upstream_error_frame_emitted
                        {
                            let error_message = stream_upstream_error
                                .as_ref()
                                .map(|error| std::borrow::Cow::Borrowed(error.error_message.as_str()))
                                .unwrap_or_else(|| {
                                    std::borrow::Cow::Owned(format!(
                                        "upstream response decoding failed: {error}"
                                    ))
                                });
                            let frame = make_stream_error_frame(
                                response_affinity_context.capability,
                                &responses_error_context,
                                UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                                &error_message,
                                false,
                            );
                            if let Some(o) = observer.as_ref()
                                && !upstream_error_status
                            {
                                o.set_upstream_error(status, UpstreamErrorCode::StreamError);
                            }
                            stream_upstream_error_frame_emitted = true;
                            yield Ok::<Bytes, Infallible>(frame);
                        }
                    }
                    else if sse_transform_active
                        && !stream_provider_error_forwarded
                        && !stream_upstream_error_frame_emitted
                        && stream_transform_error.is_none()
                        && stream_affinity_error.is_none()
                    {
                        if transformed_output_started || !downstream_stream_is_identity {
                            let transform_error = ResponseTransformError::Runtime {
                                reason: if transformed_output_started {
                                    format!(
                                        "streaming response decode failed after transform output: {error}"
                                    )
                                } else {
                                    format!(
                                        "streaming response decode failed before transform output: {error}"
                                    )
                                },
                            };
                            let frame = make_response_transform_error_frame(
                                response_affinity_context.capability,
                                &responses_error_context,
                                &transform_error,
                            );
                            stream_transform_error = Some(transform_error);
                            downstream_drop_guard.mark_proxy_error(
                                StreamTerminationCause::TransformError,
                            );
                            yield Ok::<Bytes, Infallible>(frame);
                        } else {
                            debug_assert!(downstream_stream_is_identity);
                        }
                    }
                }
            }
            // A held error body that is complete, valid JSON is the provider's
            // error response: relay it unchanged. A candidate that fails
            // validation stays in the SSE decoder and reaches the framing error below.
            // Any blank events before it already passed through unchanged.
            // The body is the response's last bytes, so it joins the final
            // flush after the terminal proof below, like other final frames.
            if error_body_class == ErrorBodyClass::JsonCandidate
                && upstream_body_eof
                && parse_sse_events_active
                && sse_transform_active
                && stream_upstream_error.is_none()
                && !stream_provider_error_forwarded
                && !stream_upstream_error_frame_emitted
                && stream_transform_error.is_none()
                && stream_affinity_error.is_none()
                && held_error_body_is_json(sse_decoder.pending())
            {
                raw_before_transform_output.clear();
                stream_provider_error_forwarded = true;
                batch_index = batch_index.saturating_add(1);
                if let Some(body) = std::mem::replace(
                    sse_decoder.as_mut(),
                    cc_lb_upstream::SseDecoder::new(incomplete_sse_event_budget_bytes),
                )
                .finish()
                {
                    deferred_terminal_chunks.push(body);
                }
            }
            if upstream_body_eof
                && (sse_transform_active || success_sse_affinity_gate)
                && protocol_codec.is_identity()
                && let Some(lf) = sse_decoder.take_swallowed_lf_tail()
            {
                batch_index = batch_index.saturating_add(1);
                yield Ok::<Bytes, Infallible>(lf);
            }
            let mut keepalive_framing_complete = true;
            if native_sse_framing_error
                || (upstream_is_sse
                    && (!upstream_error_status || sse_transform_active)
                    && parse_sse_events_active
                    && !sse_decoder.is_pending_blank()
                    && stream_upstream_error.is_none()
                    && !stream_provider_error_forwarded
                    && !stream_upstream_error_frame_emitted
                    && stream_transform_error.is_none()
                    && stream_affinity_error.is_none())
            {
                keepalive_framing_complete = false;
                let error_message = if native_sse_framing_error {
                    gemini_native::JSON_SSE_FRAMING_ERROR_MESSAGE.to_owned()
                } else if transformed_output_started {
                    "upstream SSE response ended with an incomplete event after transform output"
                        .to_owned()
                } else {
                    "upstream SSE response ended with an incomplete event before transform output"
                        .to_owned()
                };
                if !stream_provider_error_seen {
                    stream_upstream_error = Some(cc_lb_lifecycle::StreamError {
                        error_type: UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE.to_owned(),
                        error_message: error_message.clone(),
                        ..Default::default()
                    });
                    downstream_drop_guard.mark_upstream_error(
                        StreamTerminationCause::FramingError,
                        None,
                    );
                }
                if native_sse_framing_error
                    || success_sse_affinity_gate
                    || sse_transform_active
                    || downstream_stream_is_identity
                {
                    let frame = make_stream_error_frame(
                        response_affinity_context.capability,
                        &responses_error_context,
                        UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                        &error_message,
                        downstream_stream_is_identity
                            && !sse_transform_active
                            && downstream_sse_boundary.partial_event_pending(),
                    );
                    if let Some(o) = observer.as_ref()
                        && !upstream_error_status
                    {
                        o.set_upstream_error(status, UpstreamErrorCode::StreamError);
                    }
                    if response_affinity_context.capability
                        == ProviderCapability::GeminiGenerateContent
                    {
                        deferred_gemini_framing_error = Some(frame);
                    } else if deferred_terminal_chunks.is_empty() {
                        yield Ok::<Bytes, Infallible>(frame);
                    } else {
                        // Preserve byte order while retaining final-frame
                        // lifecycle bookkeeping, not the upstream byte length.
                        deferred_terminal_chunks.push(frame);
                    }
                }
                sse_decoder.clear();
            }
            if upstream_is_sse
                && status.is_success()
                && parse_sse_events_active
                && transform_decode_supported
                && (semantic_terminal_event_type(response_affinity_context.capability).is_some()
                    || response_affinity_context.capability.is_chat_completions_wire())
                && !semantic_completion_emitted
                && sse_decoder.is_pending_blank()
                && !downstream_drop_guard.has_abnormal_stop()
                && !stream_provider_error_seen
                && !stream_provider_error_forwarded
                && stream_upstream_error.is_none()
                && stream_transform_error.is_none()
                && stream_affinity_error.is_none()
            {
                if let Some(o) = observer.as_ref()
                    && usage.has_billable_usage()
                {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                        event_id: o.event_id().to_owned(),
                        usage: to_usage_snapshot(&usage),
                        source: if response_affinity_context.capability.is_chat_completions_wire() {
                            cc_lb_lifecycle::UsageSource::Final
                        } else {
                            cc_lb_lifecycle::UsageSource::MessageDelta
                        },
                    });
                }
                let incomplete_message = if matches!(
                    response_affinity_context.capability,
                    ProviderCapability::OpenaiResponses
                        | ProviderCapability::OpenaiResponsesCompact
                        | ProviderCapability::XaiResponses
                        | ProviderCapability::XaiResponsesCompact
                        | ProviderCapability::MuseResponses
                        | ProviderCapability::MuseStoredResponse
                ) {
                    "upstream SSE response ended before a terminal Responses event"
                } else if response_affinity_context.capability.is_interactions() {
                    "upstream SSE response ended before interaction.completed"
                } else if response_affinity_context
                    .capability
                    .is_chat_completions_wire()
                {
                    "upstream SSE response ended before a finished choice or [DONE]"
                } else {
                    "upstream SSE response ended before message_stop"
                };
                stream_upstream_error = Some(cc_lb_lifecycle::StreamError {
                    error_type: UPSTREAM_RESPONSE_INCOMPLETE_ERROR_TYPE.to_owned(),
                    error_message: incomplete_message.to_owned(),
                    ..Default::default()
                });
                downstream_drop_guard.mark_upstream_error(
                    StreamTerminationCause::Unknown,
                    None,
                );
                if matches!(
                    response_affinity_context.capability,
                    ProviderCapability::OpenaiResponses
                        | ProviderCapability::OpenaiResponsesCompact
                        | ProviderCapability::XaiResponses
                        | ProviderCapability::XaiResponsesCompact
                        | ProviderCapability::MuseResponses
                        | ProviderCapability::MuseStoredResponse
                ) {
                    if let Some(o) = observer.as_ref() {
                        o.set_upstream_error(status, UpstreamErrorCode::StreamError);
                    }
                    let frame = make_stream_error_frame(
                        response_affinity_context.capability,
                        &responses_error_context,
                        UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                        incomplete_message,
                        false,
                    );
                    batch_index = batch_index.saturating_add(1);
                    for chunk in std::mem::take(&mut deferred_terminal_chunks) {
                        yield Ok::<Bytes, Infallible>(chunk);
                    }
                    yield Ok::<Bytes, Infallible>(frame);
                }
                if response_affinity_context.capability.is_chat_completions_wire()
                    && (success_sse_affinity_gate || sse_transform_active || downstream_stream_is_identity)
                {
                    let frame = make_stream_error_frame(
                        response_affinity_context.capability,
                        &responses_error_context,
                        UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                        incomplete_message,
                        false,
                    );
                    batch_index = batch_index.saturating_add(1);
                    // Commit the incomplete outcome before a client can close
                    // on this error frame, using the existing final flush.
                    deferred_terminal_chunks.push(frame);
                }
            }
            // EOF is evidence only after codec trailers and complete event
            // framing have been validated. Error flags alone never prove it.
            let sse_clean_terminal = upstream_body_eof
                && keepalive_decode_complete
                && !upstream_error_body_decode_failed
                && transform_decode_supported
                && keepalive_framing_complete
                && sse_decoder.is_pending_blank()
                && (!upstream_is_sse || parse_sse_events_active)
                && keepalive_http_end_is_terminal(
                    response_affinity_context.capability,
                    upstream_is_sse,
                    status,
                    semantic_completion_observed,
                );
            if sse_clean_terminal {
                downstream_drop_guard.mark_upstream_terminal();
                if counts_for_health_recovery
                    && !health_recorded
                    && !stream_provider_error_seen
                    && stream_upstream_error.is_none()
                    && stream_transform_error.is_none()
                    && stream_affinity_error.is_none()
                    && status.is_success()
                {
                    finish_stream_success(
                        &availability,
                        health_upstream_id,
                        &mut probe_guard,
                        &mut health_recorded,
                        attempt_rate_limit,
                    );
                }
            }
            if stream_affinity_error.is_none()
                && stream_upstream_error.is_none()
                && stream_transform_error.is_none()
                && !stream_provider_error_seen
                && status.is_success()
                && !pending_request_affinity_keys.is_empty()
                && bind_upstream_affinity_keys(
                    &response_affinity_context,
                    &pending_request_affinity_keys,
                    unix_secs(affinity_clock.now()),
                    None,
                    &[],
                )
                .await
                .is_err()
            {
                tracing::warn!(
                    parent: &stream_span,
                    "failed to persist upstream affinity at SSE completion"
                );
                stream_affinity_error = Some(affinity_stream_error());
                downstream_drop_guard.mark_proxy_error(
                    StreamTerminationCause::AffinityError,
                );
                if deferred_terminal_chunks.is_empty()
                    && (success_sse_affinity_gate
                        || sse_transform_active
                        || downstream_stream_is_identity)
                {
                    let frame = make_stream_error_frame(
                        response_affinity_context.capability,
                        &responses_error_context,
                        UPSTREAM_RESPONSE_CLIENT_ERROR_TYPE,
                        UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
                        false,
                    );
                    batch_index = batch_index.saturating_add(1);
                    yield Ok::<Bytes, Infallible>(frame);
                }
            }
            if sse_clean_terminal || (semantic_completion_observed && upstream_body_eof) {
                record_stream_session_hint_once(
                    &mut session_hint_recorded,
                    &session_hint_cache,
                    &response_affinity_context,
                    affinity_clock.as_ref(),
                    status,
                    stream_affinity_error.is_some(),
                    stream_upstream_error.is_some(),
                    stream_transform_error.is_some(),
                    stream_provider_error_seen,
                );
            }
            downstream_drop_guard.detach_lifecycle_observer();
            stream_body_io_timing.stop();
            let response_body_completed_at = Instant::now();
            let elapsed_ms = |to: Option<Instant>| {
                to.map(|t| duration_to_ms(t.saturating_duration_since(relay_start)))
            };
            let stream_total_ms = duration_to_ms(
                response_body_completed_at.saturating_duration_since(relay_start),
            );
            let inter_token_avg_ms = match (first_content_delta_at, last_content_delta_at) {
                (Some(first), Some(last)) if content_delta_count > 1 => {
                    let span = last.saturating_duration_since(first);
                    Some(duration_to_ms(span) / (content_delta_count - 1))
                }
                _ => None,
            };
            // Final outcomes are settled by the reconcile subscriber. A
            // pre-terminal client cancellation still refunds through RAII.
            downstream_drop_guard.handoff_response_accounting();
            if stream_provider_error_seen {
                downstream_drop_guard.mark_upstream_error(
                    StreamTerminationCause::ProviderError,
                    None,
                );
            } else if stream_affinity_error.is_some() {
                downstream_drop_guard.mark_proxy_error(StreamTerminationCause::AffinityError);
            } else if let Some(error) = stream_upstream_error.as_ref() {
                let cause = match error.error_type.as_str() {
                    UPSTREAM_RESPONSE_DECODE_ERROR_TYPE => StreamTerminationCause::DecodeError,
                    UPSTREAM_RESPONSE_FRAMING_ERROR_TYPE => StreamTerminationCause::FramingError,
                    UPSTREAM_RESPONSE_BODY_ERROR_TYPE => StreamTerminationCause::Unknown,
                    _ => StreamTerminationCause::Unknown,
                };
                downstream_drop_guard.mark_upstream_error(cause, None);
            } else if stream_transform_error.is_some() {
                downstream_drop_guard.mark_proxy_error(StreamTerminationCause::TransformError);
            }
            if status.is_success()
                && stream_affinity_error.is_none()
                && stream_upstream_error.is_none()
                && stream_transform_error.is_none()
                && !stream_provider_error_seen
                && (response_affinity_context.capability != ProviderCapability::GeminiGenerateContent || !downstream_drop_guard.has_abnormal_stop())
                && let Some(context) = prompt_cache_observation_context.as_ref()
            {
                cache::publish_native_completion(
                    context,
                    PromptCacheUsage::from(&usage),
                    response_affinity_context.gemini_template.as_deref(),
                    response_affinity_context.gemini_prediction,
                    affinity_clock.now(),
                );
            }

            let finalize_ms = if let Some(o) = observer.as_ref() {
                if usage.has_billable_usage() {
                    o.set_usage_counts(&usage, message_stop_at.is_some());
                    if response_affinity_context.capability.is_chat_completions_wire()
                        && stream_provider_error_seen
                    {
                        // The provider error already completed the stream.
                        // Flush usage that partial-update throttling held back.
                        o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UsageObserved {
                            event_id: o.event_id().to_owned(),
                            usage: to_usage_snapshot(&usage),
                            source: cc_lb_lifecycle::UsageSource::Final,
                        });
                    }
                }
                if let Some(first_content_delta_ms) = elapsed_ms(first_content_delta_at) {
                    o.set_first_content_delta_ms(first_content_delta_ms);
                }
                // #663: attribution evidence for abnormal upstream SSE body ends,
                // emitted at most once and before the terminal StreamCompleted.
                if upstream_is_sse
                    && let Some(diagnostics) = upstream_diagnostics
                        .into_lifecycle(total_bytes, elapsed_ms(message_stop_at))
                {
                    o.emit_lifecycle(
                        cc_lb_lifecycle::LifecycleEvent::UpstreamStreamDiagnosticsObserved {
                            event_id: o.event_id().to_owned(),
                            diagnostics,
                        },
                    );
                }
                if let Some(error) = stream_affinity_error.as_ref() {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::StreamCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Err(error.clone()),
                    });
                } else if let Some(error) = stream_upstream_error.as_ref() {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::StreamCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Err(error.clone()),
                    });
                } else if let Some(error) = stream_transform_error.as_ref() {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::StreamCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Err(cc_lb_lifecycle::StreamError {
                            error_type: "response_transform_error".to_owned(),
                            error_message: error.to_string(),
                            ..Default::default()
                        }),
                    });
                } else if !response_affinity_context.capability.is_chat_completions_wire()
                    || !stream_provider_error_seen
                {
                    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::StreamCompleted {
                        event_id: o.event_id().to_owned(),
                        result: Ok(cc_lb_lifecycle::StreamSuccess {
                            usage: to_usage_snapshot(&usage),
                            usage_present: usage.has_billable_usage(),
                            sse_event_count,
                            body_bytes: Some(total_bytes),
                            body_chunk_count: Some(batch_index),
                            first_body_chunk_ms: elapsed_ms(first_chunk_at),
                            stream_message_start_ms: elapsed_ms(message_start_at),
                            stream_content_block_start_ms: elapsed_ms(content_block_start_at),
                            stream_first_content_delta_ms: elapsed_ms(first_content_delta_at),
                            stream_last_content_delta_ms: elapsed_ms(last_content_delta_at),
                            stream_message_stop_ms: elapsed_ms(message_stop_at),
                            stream_last_chunk_ms: elapsed_ms(last_chunk_at),
                            stream_total_ms: Some(stream_total_ms),
                            content_delta_count: Some(content_delta_count),
                            ping_count: Some(ping_count),
                            stream_inter_output_avg_ms: None,
                            provider_session_id: None,
                            provider_connection_id: None,
                            inter_token_avg_ms,
                            first_meaningful_output_ms: None,
                        }),
                    });
                }
                o.set_termination_timings(
                    event_ctx.proxy_setup_ms,
                    Some(stream_total_ms),
                    elapsed_ms(first_chunk_at),
                );
                let canonical_error =
                    usage_parser::observe_http_error_body(&upstream_error_body);
                let retry_after = canonical_error
                    .as_ref()
                    .and_then(usage_parser::CanonicalUpstreamError::retry_after)
                    .map(ToOwned::to_owned);
                if upstream_error_status
                    && !upstream_error_body_decode_failed
                    && !upstream_error_body.is_empty()
                {
                    let (error_type, message, upstream_error_code) = canonical_error
                        .map(|error| error.into_parts(signer.as_ref()))
                        .unwrap_or_default();
                    o.emit_lifecycle(
                        cc_lb_lifecycle::LifecycleEvent::RequestLogUpstreamErrorObserved {
                            event_id: o.event_id().to_owned(),
                            error_type: error_type.unwrap_or_default(),
                            error_message: match message {
                                Some(message) => message,
                                None => scrubbed_upstream_error_body(
                                    signer.as_ref(),
                                    &upstream_error_body,
                                    upstream_error_body_truncated,
                                ),
                            },
                            upstream_error_code,
                            retry_after: (status == StatusCode::TOO_MANY_REQUESTS
                                && !has_retry_after_header)
                                .then_some(retry_after)
                                .flatten(),
                        },
                    );
                }
                if stream_affinity_error.is_some() && !upstream_error_status {
                    o.set_failure(InternalFailure {
                        status: StatusCode::OK,
                        error_code: error_codes::UPSTREAM_STREAM_ERROR,
                        error: InternalError {
                            stage: InternalErrorStage::Storage,
                            kind: InternalErrorKind::Unavailable,
                            message: Some(UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE.to_owned()),
                        },
                    });
                } else if stream_upstream_error.is_some() && !upstream_error_status {
                    o.set_upstream_error(status, UpstreamErrorCode::StreamError);
                } else if stream_transform_error.is_some() && !upstream_error_status {
                    o.set_upstream_error(StatusCode::OK, UpstreamErrorCode::StreamError);
                } else if !upstream_error_status
                    && !downstream_drop_guard.record_abnormal_stop(o)
                {
                    o.set_success_status(status);
                }
                let finalize_ms = duration_to_ms(response_body_completed_at.elapsed());
                o.set_finalize_ms(finalize_ms);
                o.set_io_timings(stream_body_io_timing.snapshot());
                o.finish();
                finalize_ms
            } else {
                duration_to_ms(response_body_completed_at.elapsed())
            };
            downstream_drop_guard.complete_keepalive();
            // Mandatory lifecycle, accounting, affinity, and termination work is complete.
            // Only best-effort latency logging crosses this bounded boundary.
            let stream_latency = StreamLatency {
                status: status.as_u16(),
                stream_first_chunk_ms: elapsed_ms(first_chunk_at),
                stream_message_start_ms: elapsed_ms(message_start_at),
                stream_content_block_start_ms: elapsed_ms(content_block_start_at),
                stream_first_content_delta_ms: elapsed_ms(first_content_delta_at),
                stream_last_content_delta_ms: elapsed_ms(last_content_delta_at),
                stream_message_stop_ms: elapsed_ms(message_stop_at),
                stream_last_chunk_ms: elapsed_ms(last_chunk_at),
                stream_first_output_ms: None,
                stream_last_output_ms: None,
                stream_event_count: 0,
                stream_inter_output_avg_ms: None,
                provider_session_id: None,
                provider_connection_id: None,
                stream_total_ms,
                sse_event_count,
                content_delta_count,
                ping_count,
                inter_token_avg_ms,
                total_bytes,
            };
            stream_latency.record_on_span(&stream_span);
            downstream_drop_guard.finish(stream_total_ms, finalize_ms);
            if let Some(dispatch) = stream_latency_log_dispatch {
                let _ = completion_observer.enqueue(StreamCompletionLog::new(
                    event_ctx.request_id,
                    &stream_span,
                    stream_latency,
                    dispatch,
                ));
            }
            for chunk in deferred_terminal_chunks {
                yield Ok::<Bytes, Infallible>(chunk);
            }
            if let Some(frame) = deferred_gemini_framing_error {
                yield Ok::<Bytes, Infallible>(frame);
            }
        };
        Response::from_parts(
            parts,
            Body::from_stream(TimedResponseStream::new(
                Box::pin(stream),
                downstream_poll_timing,
            )),
        )
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn eval_sse_event_transform(
    protocol_codec: &mut protocol_codec::ProtocolCodec,
    sse_transform_hook: Option<&dyn SseEventTransformHook>,
    transform_ctx: &ResponseTransformContext,
    event_ctx: &RequestEventContext,
    status: StatusCode,
    response_headers: &HeaderMap,
    parsed_event: &crate::sse_frame::ParsedSseFrame,
    raw: &Bytes,
) -> SseTransformOutcome {
    match protocol_codec.on_event(parsed_event) {
        Ok(protocol_codec::ProtocolCodecOutput::Passthrough) => {
            if sse_transform_hook.is_some() {
                transform_sse_event_frame(
                    sse_transform_hook,
                    transform_ctx,
                    event_ctx,
                    status,
                    response_headers,
                    parsed_event.frame(),
                )
            } else {
                SseTransformOutcome::Emit(raw.clone())
            }
        }
        Ok(
            protocol_codec::ProtocolCodecOutput::Emit(bytes)
            | protocol_codec::ProtocolCodecOutput::Keepalive(bytes),
        ) => SseTransformOutcome::EmitTransformed(bytes),
        Ok(protocol_codec::ProtocolCodecOutput::Drop) => SseTransformOutcome::Drop,
        Err(error) => SseTransformOutcome::Error(error),
    }
}

#[inline(never)]
fn eval_non_dispatch_keepalive(
    protocol_codec: &protocol_codec::ProtocolCodec,
    non_dispatch: &cc_lb_upstream::NonDispatchBlock,
) -> Option<Bytes> {
    match protocol_codec.on_non_dispatch(non_dispatch) {
        protocol_codec::ProtocolCodecOutput::Keepalive(bytes)
        | protocol_codec::ProtocolCodecOutput::Emit(bytes) => Some(bytes),
        protocol_codec::ProtocolCodecOutput::Passthrough => Some(non_dispatch.raw().clone()),
        protocol_codec::ProtocolCodecOutput::Drop => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn record_stream_session_hint_once(
    recorded: &mut bool,
    cache: &OpenaiSessionHintCache,
    context: &ResponseAffinityContext,
    clock: &dyn cc_lb_clock::Clock,
    status: StatusCode,
    stream_affinity_error: bool,
    stream_upstream_error: bool,
    stream_transform_error: bool,
    stream_provider_error_seen: bool,
) {
    if *recorded
        || stream_affinity_error
        || stream_upstream_error
        || stream_transform_error
        || stream_provider_error_seen
        || !status.is_success()
        || context.session_hint_keys.is_empty()
    {
        return;
    }
    let hint_now = unix_secs(clock.now());
    let hint_provider = context.capability.provider();
    for key in &context.session_hint_keys {
        cache.record_for_provider(
            hint_provider,
            &context.principal_id,
            key,
            context.upstream_id,
            hint_now,
        );
    }
    *recorded = true;
}

fn finish_stream_overload(
    availability: &crate::upstream_health::UpstreamAvailability,
    upstream_id: Uuid,
    probe_guard: &mut Option<crate::upstream_health::ProbeGuard>,
    health_recorded: &mut bool,
    retry_after: Option<Duration>,
    reason: crate::upstream_health::HealthDegradationReason,
) {
    if *health_recorded {
        return;
    }
    *health_recorded = true;
    if let Some(guard) = probe_guard.take() {
        guard.record_overload(retry_after, reason);
    } else {
        availability.record_overload(upstream_id, retry_after, reason);
    }
}

fn record_stream_sse_overload(
    availability: &crate::upstream_health::UpstreamAvailability,
    upstream_id: Uuid,
    probe_guard: &mut Option<crate::upstream_health::ProbeGuard>,
    health_recorded: &mut bool,
    stream_overload_recorded: &mut bool,
    retry_after: Option<Duration>,
) {
    if *stream_overload_recorded {
        return;
    }
    *stream_overload_recorded = true;
    if !*health_recorded {
        finish_stream_overload(
            availability,
            upstream_id,
            probe_guard,
            health_recorded,
            retry_after,
            crate::upstream_health::HealthDegradationReason::Overload,
        );
    } else {
        availability.record_overload(
            upstream_id,
            retry_after,
            crate::upstream_health::HealthDegradationReason::Overload,
        );
    }
}

fn finish_stream_success(
    availability: &crate::upstream_health::UpstreamAvailability,
    upstream_id: Uuid,
    probe_guard: &mut Option<crate::upstream_health::ProbeGuard>,
    health_recorded: &mut bool,
    rate_limit: AttemptRateLimit,
) {
    if *health_recorded {
        return;
    }
    *health_recorded = true;
    rate_limit.clear_model(availability);
    if let Some(guard) = probe_guard.take() {
        guard.record_success();
    } else {
        availability.record_success_with_rate_limit_epoch(upstream_id, rate_limit.epoch);
    }
}

/// Evaluates router filters individually in Panic Mode least-degraded order so
/// narrowing filters (such as subscription preference) preserve the least-degraded winner.
fn run_panic_filter_pipeline(
    filters: &[Arc<dyn FilterPlugin>],
    now_unix_millis: u64,
    ctx: &RequestContext,
    principal: &cc_lb_domain::Principal,
    ranked_candidates: Vec<cc_lb_domain::UpstreamCandidate>,
) -> crate::lifecycle::routing::FilterPipelineResult {
    let mut last_result: Option<crate::lifecycle::routing::FilterPipelineResult> = None;
    for candidate in ranked_candidates {
        let res =
            execute_filter_pipeline(filters, now_unix_millis, ctx, principal, vec![candidate]);
        if res.failure.is_none() && !res.candidates.is_empty() {
            return res;
        }
        last_result = Some(res);
    }
    last_result.unwrap_or_else(|| {
        execute_filter_pipeline(filters, now_unix_millis, ctx, principal, Vec::new())
    })
}

fn collect_provider_session_hint_keys(
    provider: Provider,
    body: Option<&Value>,
    headers: &HeaderMap,
    observed_session_id: Option<&str>,
) -> Vec<String> {
    let mut keys = Vec::new();
    // Child agents of one Muse Code session use their own cache keys but share
    // most of the prefix, so the root session decides first.
    if provider == Provider::Muse
        && let Some((session, _)) = crate::muse::session::root_session(headers)
    {
        keys.push(session);
    }
    if let Some(key) = body.and_then(crate::responses_wire::prompt_cache_key)
        && !keys.iter().any(|existing| existing == key)
    {
        keys.push(key.to_owned());
    }
    if provider == Provider::Xai
        && let Some(conv_id) =
            crate::lifecycle::identity::header_identity(headers, "x-grok-conv-id")
        && !keys.iter().any(|existing| existing == &conv_id)
    {
        keys.push(conv_id);
    }
    if let Some(session_id) = observed_session_id.filter(|session_id| !session_id.is_empty())
        && !keys.iter().any(|existing| existing == session_id)
    {
        keys.push(session_id.to_owned());
    }
    keys
}

const HTTP_RATE_LIMIT_FALLBACK: Duration = Duration::from_secs(60);

/// Client-facing text when every safe API-key candidate is out of credit.
/// Never echoes the provider body, which may name the account.
const API_KEY_BILLING_EXHAUSTED_MESSAGE: &str =
    "The upstream API key is out of credit or billing is disabled; retry later.";

/// Records an explicit invalid-key or billing stop for `record` from an
/// already collected error body. Generic auth failures do not classify.
fn record_api_key_stop(
    view: &DynamicView,
    record: &UpstreamRecord,
    collected: &types::CollectedResponse,
    model: &str,
) -> Option<ApiKeyStopReason> {
    let stop = streaming::classify_collected_api_key_stop(record, collected)?;
    view.api_key_stops.record(record, stop, model);
    Some(stop.reason())
}

/// A Gemini 429 whose cooldown may still depend on its body.
#[derive(Clone, Copy)]
struct GeminiRateLimit {
    upstream_id: Uuid,
    header_delay: Option<Duration>,
    /// Model cooldown guessed because the headers gave no delay.
    fallback: Option<(crate::upstream_health::ModelCooldownKey, u64)>,
}

impl GeminiRateLimit {
    fn record(
        availability: &crate::upstream_health::UpstreamAvailability,
        upstream_id: Uuid,
        model: Option<crate::upstream_health::ModelCooldownKey>,
        header_delay: Option<Duration>,
    ) -> Self {
        let mut fallback = None;
        match (model, header_delay) {
            (Some(key), Some(delay)) => availability.record_model_rate_limit(key, delay),
            (Some(key), None) => {
                let epoch = availability.record_model_fallback(key, HTTP_RATE_LIMIT_FALLBACK);
                fallback = Some((key, epoch));
            }
            (None, Some(delay)) => availability.record_rate_limit(upstream_id, delay),
            // A stored upstream cooldown can only grow, so record it once.
            (None, None) => {}
        }
        Self {
            upstream_id,
            header_delay,
            fallback,
        }
    }

    /// Applies what the body says. `error` is `None` when it could not be read.
    fn settle(
        self,
        availability: &crate::upstream_health::UpstreamAvailability,
        error: Option<&Value>,
        generates: bool,
    ) {
        let delay = self
            .header_delay
            .or_else(|| crate::error_envelope::google_cooldown(error?, HTTP_RATE_LIMIT_FALLBACK));
        if let Some((key, epoch)) = self.fallback {
            availability.settle_model_fallback(key, epoch, delay);
        }
        // Without a header delay or a model, nothing has been recorded yet.
        let upstream_pending = self.fallback.is_none() && self.header_delay.is_none();
        if upstream_pending
            || error.is_some_and(|error| {
                crate::error_envelope::google_quota_is_project_wide(error, generates)
            })
        {
            availability
                .record_rate_limit(self.upstream_id, delay.unwrap_or(HTTP_RATE_LIMIT_FALLBACK));
        }
    }
}

fn gemini_http_error(collected: &types::CollectedResponse) -> Option<Value> {
    let body = crate::usage_decoder::decode_full_body(
        &collected.headers,
        collected.body.as_deref()?,
        streaming::ERROR_BODY_COLLECT_CAP_BYTES,
    )
    .ok()??;
    sonic_rs::from_slice(&body).ok()
}

/// The single identity that owns every known Gemini resource in `keys`.
///
/// A cache or an interaction must have a known owner. The owner of a file or
/// voice may be unknown, because clients also create them outside cc-lb.
async fn gemini_owner(
    store: Option<&dyn UpstreamAffinityStore>,
    keys: &[UpstreamAffinityKey],
    now_unix_secs: u64,
    ttl_secs: u64,
) -> Result<Option<GeminiOwner>, RequestAffinityFailure> {
    if keys.is_empty() {
        return Ok(None);
    }
    let failure = |status, message| RequestAffinityFailure {
        status,
        error_type: "api_error",
        message,
    };
    let unavailable = || {
        failure(
            StatusCode::SERVICE_UNAVAILABLE,
            UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
        )
    };
    let needs_owner = |key: &&UpstreamAffinityKey| {
        matches!(
            key.kind,
            UpstreamAffinityKind::GeminiCachedContent | UpstreamAffinityKind::GeminiInteractionId
        )
    };
    let required = keys.iter().filter(needs_owner).count();
    let Some(store) = store else {
        return if required == 0 {
            Ok(None)
        } else {
            Err(unavailable())
        };
    };
    let bindings = store
        .resolve_upstream_affinities(keys, now_unix_secs, ttl_secs)
        .await
        .map_err(|_| unavailable())?;
    // The keys are distinct, so a missing binding is a missing resource.
    let known = bindings
        .iter()
        .map(|binding| &binding.key)
        .filter(needs_owner)
        .count();
    if known < required {
        return Err(failure(
            StatusCode::CONFLICT,
            UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE,
        ));
    }
    let mut owners = bindings.iter().map(|binding| GeminiOwner {
        upstream_id: binding.upstream_id,
        owner_epoch: binding.owner_epoch,
    });
    let owner = owners.next();
    if owners.any(|other| Some(other) != owner) {
        return Err(failure(
            StatusCode::CONFLICT,
            MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE,
        ));
    }
    Ok(owner)
}

/// A new interaction that names what no upstream can serve is invalid, as it is
/// at Google. Google's clients retry `409`, which could never succeed here.
fn interaction_reference_failure(failure: RequestAffinityFailure) -> RequestAffinityFailure {
    let message = match failure.message {
        UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE => INTERACTION_REFERENCE_UNKNOWN_MESSAGE,
        MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE => INTERACTION_REFERENCES_CONFLICT_MESSAGE,
        _ => return failure,
    };
    RequestAffinityFailure {
        status: StatusCode::BAD_REQUEST,
        error_type: "invalid_request_error",
        message,
    }
}

/// Muse operations read only objects the caller created on one upstream.
fn enforce_muse_ownership(
    outcome: Result<Option<RequestAffinityResolution>, RequestAffinityFailure>,
    references_required: bool,
) -> Result<Option<RequestAffinityResolution>, RequestAffinityFailure> {
    match outcome {
        Ok(Some(resolved)) if references_required && !resolved.pending_keys.is_empty() => {
            Err(RequestAffinityFailure {
                status: StatusCode::CONFLICT,
                error_type: "api_error",
                message: UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE,
            })
        }
        // Naming an ID never makes the caller its owner; only creating it does.
        Ok(Some(resolved)) => Ok(Some(RequestAffinityResolution {
            pending_keys: Vec::new(),
            ..resolved
        })),
        Err(failure)
            if !references_required
                && failure.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE =>
        {
            Ok(None)
        }
        Err(failure) if failure.message == MULTIPLE_UPSTREAMS_AFFINITY_MESSAGE => {
            Err(RequestAffinityFailure {
                status: StatusCode::CONFLICT,
                ..failure
            })
        }
        outcome => outcome,
    }
}

fn complete_http_request_kind(
    capability: ProviderCapability,
    body: Option<&Value>,
    metadata: &mut RequestCacheMetadata,
) {
    if matches!(
        capability,
        ProviderCapability::GeminiGenerateContent
            | ProviderCapability::GeminiCountTokens
            | ProviderCapability::GeminiInteractions
    ) && body.is_some()
        && metadata.request_kind.is_none()
    {
        // The shared client classifier can recognize Gemini bodies, but has
        // no classification for native requests without client provenance.
        metadata.request_kind = Some("unknown".to_owned());
    }
}

fn prefer_gemini_service_tier(
    request_kind: RequestKind,
    canonical_model: &str,
    requested_tier: Option<&str>,
    candidates: &mut Vec<UpstreamCandidate>,
) -> Option<Vec<UpstreamCandidate>> {
    if request_kind != RequestKind::GeminiGenerateContent || candidates.len() < 2 {
        return None;
    }
    let tier = requested_tier?.trim();
    let flex = tier.eq_ignore_ascii_case("flex");
    if !flex && !tier.eq_ignore_ascii_case("priority") {
        return None;
    }
    let vertex_flex_unsupported = flex && canonical_model.starts_with("gemini-4");
    let supports_tier = |candidate: &UpstreamCandidate| match candidate.kind {
        CandidateUpstreamKind::GeminiOauth => false,
        CandidateUpstreamKind::VertexApiKey | CandidateUpstreamKind::VertexCredential => {
            !vertex_flex_unsupported
        }
        _ => true,
    };
    let supported = candidates
        .iter()
        .filter(|candidate| supports_tier(candidate))
        .count();
    if supported == 0 || supported == candidates.len() {
        return None;
    }
    let full_pool = candidates.clone();
    candidates.retain(supports_tier);
    Some(full_pool)
}

fn collect_http_session_hint_keys(
    capability: ProviderCapability,
    body: Option<&Value>,
    headers: &HeaderMap,
    observed_session_id: Option<&str>,
) -> Vec<String> {
    let eligible = match capability {
        ProviderCapability::OpenaiResponses => !body.is_some_and(is_openai_prewarm_request),
        ProviderCapability::XaiResponses
        | ProviderCapability::XaiChatCompletions
        | ProviderCapability::MuseMessages
        | ProviderCapability::MuseResponses
        | ProviderCapability::MuseChatCompletions
        | ProviderCapability::GeminiGenerateContent
        | ProviderCapability::GeminiInteractions => true,
        _ => false,
    };
    if !eligible {
        return Vec::new();
    }
    collect_provider_session_hint_keys(capability.provider(), body, headers, observed_session_id)
}

fn early_model_rejection_reason(
    view: &PrincipalView,
    subject: &AuthLimitSubject,
    clock: &dyn Clock,
    requested_max_tokens: Option<i64>,
) -> RejectReason {
    // Match the reservation engine's principal, key, and negative-output precedence.
    match view.principal_status(&subject.principal_id) {
        PrincipalStatus::Missing => RejectReason::PrincipalMissing,
        PrincipalStatus::Disabled => RejectReason::PrincipalDisabled,
        PrincipalStatus::Active if subject.record.status == StoredKeyStatus::Revoked => {
            RejectReason::KeyRevoked
        }
        PrincipalStatus::Active
            if subject
                .record
                .expires_at_unix_secs
                .is_some_and(|expires_at| unix_secs(clock.now()) > expires_at) =>
        {
            RejectReason::Expired
        }
        PrincipalStatus::Active if requested_max_tokens.is_some_and(|requested| requested < 0) => {
            RejectReason::InvalidOutputCap {
                requested: requested_max_tokens.unwrap_or_default(),
            }
        }
        PrincipalStatus::Active => RejectReason::ModelNotAllowed,
    }
}

#[cfg(test)]
mod gemini_http_parity_tests {
    use super::*;

    fn gemini_candidate(kind: CandidateUpstreamKind) -> UpstreamCandidate {
        UpstreamCandidate {
            upstream_id: Uuid::new_v4(),
            name: kind.as_str().to_owned(),
            kind,
            subscription_quotas: Vec::new(),
            observed_at_unix_secs: 0,
            cache_score: None,
            base_url: None,
            plan_capacity_ratio: None,
            organization_type: None,
            rate_limit_tier: None,
            seat_tier: None,
        }
    }

    #[test]
    fn gemini_generate_content_session_hints_are_provider_scoped() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", HeaderValue::from_static("same-session"));
        let body = json!({"contents": []});
        let capability = ProviderCapability::GeminiGenerateContent;
        let metadata = request_identity_metadata(&headers, Some(&body), Some(capability));
        let hints = collect_http_session_hint_keys(
            capability,
            Some(&body),
            &headers,
            metadata.observed_session_id.as_deref(),
        );
        assert_eq!(hints, ["same-session"]);
        let cache = OpenaiSessionHintCache::default();
        let old_upstream = Uuid::new_v4();
        let gemini_upstream = Uuid::new_v4();
        cache.record_for_provider(Provider::Openai, "p", "same-session", old_upstream, 10);
        cache.record_for_provider(Provider::Gemini, "p", "same-session", gemini_upstream, 10);
        assert_eq!(
            cache.lookup_for_provider(Provider::Gemini, "p", "same-session", 11, 60),
            Some(gemini_upstream)
        );
        assert!(
            collect_http_session_hint_keys(
                ProviderCapability::GeminiCountTokens,
                Some(&body),
                &headers,
                metadata.observed_session_id.as_deref(),
            )
            .is_empty()
        );
    }

    #[test]
    fn gemini_classification_preserves_known_kinds_and_marks_unattributed_requests() {
        let body = json!({"contents": [{"role": "user", "parts": [{"text": "hello"}]}]});
        let headers = HeaderMap::new();
        let mut subagent_headers = HeaderMap::new();
        subagent_headers.insert(
            "x-claude-code-request-class",
            HeaderValue::from_static("subagent"),
        );

        let mut metadata = request_cache_metadata_from_value_with_analysis_for_capability(
            &headers,
            Some(&body),
            None,
            Some(ProviderCapability::GeminiGenerateContent),
            Some("gemini-2.5-flash"),
        );
        complete_http_request_kind(
            ProviderCapability::GeminiGenerateContent,
            Some(&body),
            &mut metadata,
        );
        assert_eq!(metadata.request_kind.as_deref(), Some("unknown"));

        let mut metadata = request_cache_metadata_from_value_with_analysis_for_capability(
            &subagent_headers,
            Some(&body),
            None,
            Some(ProviderCapability::GeminiGenerateContent),
            Some("gemini-2.5-flash"),
        );
        complete_http_request_kind(
            ProviderCapability::GeminiGenerateContent,
            Some(&body),
            &mut metadata,
        );
        assert_eq!(metadata.request_kind.as_deref(), Some("subagent"));

        for hdrs in [&headers, &subagent_headers] {
            let mut metadata = request_cache_metadata_from_value_with_analysis_for_capability(
                hdrs,
                Some(&body),
                None,
                Some(ProviderCapability::GeminiCountTokens),
                Some("gemini-2.5-flash"),
            );
            complete_http_request_kind(
                ProviderCapability::GeminiCountTokens,
                Some(&body),
                &mut metadata,
            );
            assert_eq!(metadata.request_kind.as_deref(), Some("count_tokens"));
        }
    }

    #[test]
    fn gemini_service_tier_prefers_support_without_excluding_the_only_options() {
        use CandidateUpstreamKind::{GeminiApiKey, GeminiOauth, VertexApiKey, VertexCredential};
        for (tier, model, pool, expected) in [
            (
                "flex",
                "gemini-4-flash",
                vec![GeminiOauth, VertexApiKey, VertexCredential, GeminiApiKey],
                vec![GeminiApiKey],
            ),
            (
                " FLEX ",
                "gemini-3-flash",
                vec![GeminiOauth, VertexApiKey, GeminiApiKey],
                vec![VertexApiKey, GeminiApiKey],
            ),
            (
                "priority",
                "gemini-4-flash",
                vec![GeminiOauth, VertexApiKey, VertexCredential],
                vec![VertexApiKey, VertexCredential],
            ),
            (
                "flex",
                "gemini-4-flash",
                vec![GeminiOauth, VertexApiKey],
                vec![GeminiOauth, VertexApiKey],
            ),
            (
                "standard",
                "gemini-4-flash",
                vec![GeminiOauth, GeminiApiKey],
                vec![GeminiOauth, GeminiApiKey],
            ),
        ] {
            let mut candidates = pool.iter().copied().map(gemini_candidate).collect();
            let full_pool = prefer_gemini_service_tier(
                RequestKind::GeminiGenerateContent,
                model,
                Some(tier),
                &mut candidates,
            );
            assert_eq!(
                candidates.iter().map(|item| item.kind).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                full_pool.map(|items| items.into_iter().map(|item| item.kind).collect::<Vec<_>>()),
                (pool != expected).then_some(pool)
            );
        }
    }

    #[test]
    fn gemini_http_cooldown_reads_fractional_retry_info() {
        let collected = types::CollectedResponse {
            status: StatusCode::TOO_MANY_REQUESTS,
            headers: HeaderMap::new(),
            body: Some(Bytes::from_static(
                br#"{"error":{"status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"1.5s"}]}}"#,
            )),
        };
        assert_eq!(
            gemini_http_error(&collected)
                .as_ref()
                .and_then(crate::error_envelope::parse_google_retry_info),
            Some(Duration::from_secs(2))
        );
    }
}

#[cfg(test)]
mod early_model_gate_tests {
    use super::*;

    #[test]
    fn early_model_denial_preserves_principal_and_key_rejection_precedence() {
        let clock = cc_lb_clock::TestClock::new_at_secs(100);
        let disabled =
            PrincipalView::for_tests("principal", false, Vec::new(), Vec::new(), HashMap::new());
        let active =
            PrincipalView::for_tests("principal", true, Vec::new(), Vec::new(), HashMap::new());
        let mut subject = AuthLimitSubject {
            principal_id: "missing".to_owned(),
            key_id: String::new(),
            record: StoredApiKeyRecord {
                status: StoredKeyStatus::Revoked,
                expires_at_unix_secs: Some(99),
                ..Default::default()
            },
        };

        assert_eq!(
            early_model_rejection_reason(&active, &subject, &clock, Some(-1)),
            RejectReason::PrincipalMissing,
        );
        subject.principal_id = "principal".to_owned();
        assert_eq!(
            early_model_rejection_reason(&disabled, &subject, &clock, Some(-1)),
            RejectReason::PrincipalDisabled,
        );
        assert_eq!(
            early_model_rejection_reason(&active, &subject, &clock, Some(-1)),
            RejectReason::KeyRevoked,
        );
        subject.record.status = StoredKeyStatus::Active;
        assert_eq!(
            early_model_rejection_reason(&active, &subject, &clock, Some(-1)),
            RejectReason::Expired,
        );
        subject.record.expires_at_unix_secs = Some(100);
        assert_eq!(
            early_model_rejection_reason(&active, &subject, &clock, Some(-1)),
            RejectReason::InvalidOutputCap { requested: -1 },
        );
        assert_eq!(
            early_model_rejection_reason(&active, &subject, &clock, Some(100)),
            RejectReason::ModelNotAllowed,
        );
    }
}
