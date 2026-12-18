//! Responses WebSocket admission and per-response ownership.
//!
//! Transport I/O lives in the server. This single-owner state machine keeps
//! connection-local continuation separate from durable response ownership.
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use cc_lb_control::api_keys::builtin_authn::BuiltinAuthError;
use cc_lb_control::api_keys::limit_engine::{LimitEngine, Reservation};
use cc_lb_lifecycle::{LifecycleEvent, UsageSnapshot, UsageSource};
use cc_lb_storage_api::UpstreamAffinityKey;
use http::{HeaderMap, StatusCode};
use serde_json::Value;
use sonic_rs::JsonValueTrait as _;
use tracing::Span;
use url::Url;
use uuid::Uuid;

use crate::authn_rail::Authenticated;
use crate::completion_observer::{StreamCompletionLog, StreamLatency};
use crate::downstream_stream_drop_guard::record_stream_termination_metric;
use crate::lifecycle::{
    AuthLimitSubject, Lifecycle, PromptCacheObservationContext, WebSocketTurnOwner,
};
use crate::provider_capability::{ProviderCapability, UsageShape};
use crate::request_context::RequestContext;
use cc_lb_domain::{CacheBreakpoint, Principal};

fn is_prewarm_body(body: &serde_json::Value) -> bool {
    body.get("generate") == Some(&serde_json::Value::Bool(false))
}
use crate::response_transform::ResponseTransformContext;
use crate::terminal_observer::{
    InternalFailure, LifecycleContext, StreamTerminationCause, StreamTerminationOutcome,
    UpstreamErrorCode, error_codes, record_websocket_terminal_span,
};
use crate::upstream_affinity::{
    OpenaiReasoningFailover, OpenaiReasoningPool, collect_openai_pending_reasoning_digests,
    input_has_compaction_item, is_openai_invalid_encrypted_content_error_value,
    openai_responses_has_account_owned_reference, strip_openai_reasoning_encrypted_items,
};
use crate::usage_parser::{
    ServiceTierMergePolicy, UsageCounts, observe_non_stream_json_value_for_shape_with_policy,
};
use cc_lb_upstream::{Signer, SseEvent, TransformSseEventRequest, TransformSseEventResult};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSocketWireFrame {
    pub bytes: Bytes,
    pub text: bool,
}

#[derive(Clone, Debug, Default)]
struct WebSocketErrorExtra {
    response_id: Option<Box<str>>,
    turn_id: Option<u64>,
    provider_headers: Box<[(String, String)]>,
    raw_provider_frames: Option<Box<[WebSocketWireFrame]>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WebSocketErrorOrigin {
    #[default]
    UpstreamOrProtocol,
    LocalAuth,
    LocalPolicyOrValidation,
    LocalQuotaLimit,
    LocalLimitUnavailable,
    LocalProxyBudget,
}

#[derive(Clone, Debug)]
pub struct WebSocketError {
    pub status: u16,
    pub code: &'static str,
    pub origin: WebSocketErrorOrigin,
    // Rare detail fields are boxed so every `Result<_, WebSocketError>` stays small.
    pub native_code: Option<Box<str>>,
    pub message: String,
    pub stream_id: Option<String>,
    pub param: Option<Box<str>>,
    extra: Option<Box<WebSocketErrorExtra>>,
}

impl WebSocketError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            origin: WebSocketErrorOrigin::UpstreamOrProtocol,
            param: None,
            native_code: None,
            message: message.into(),
            stream_id: None,
            extra: None,
        }
    }

    pub const fn with_origin(mut self, origin: WebSocketErrorOrigin) -> Self {
        self.origin = origin;
        self
    }

    pub const fn is_local_admission_rejection(&self) -> bool {
        matches!(
            self.origin,
            WebSocketErrorOrigin::LocalAuth
                | WebSocketErrorOrigin::LocalPolicyOrValidation
                | WebSocketErrorOrigin::LocalQuotaLimit
                | WebSocketErrorOrigin::LocalLimitUnavailable
        )
    }

    pub const fn is_local_proxy_budget(&self) -> bool {
        matches!(self.origin, WebSocketErrorOrigin::LocalProxyBudget)
    }

    fn is_overload_status_or_code(&self) -> bool {
        matches!(self.status, 503 | 529)
            || self
                .native_code
                .as_deref()
                .is_some_and(crate::error_envelope::is_overload_error_identifier)
    }

    pub const fn is_fatal_connect(&self) -> bool {
        const LIMIT_REJECTED_CODE: &[u8] = error_codes::LIMIT_REJECTED.as_bytes();

        self.is_local_admission_rejection()
            || self.is_local_proxy_budget()
            || matches!(
                self.code.as_bytes(),
                b"authentication_error"
                    | b"reservation_expired"
                    | b"response_not_found"
                    | LIMIT_REJECTED_CODE
            )
    }

    fn is_upstream_connect_failure(&self) -> bool {
        !self.is_fatal_connect()
            && (matches!(self.status, 401 | 429)
                || matches!(
                    self.code,
                    "upstream_unavailable"
                        | "upstream_connection_closed"
                        | "upstream_signing_failed"
                        | error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER
                        | error_codes::UPSTREAM_AFFINITY_UNAVAILABLE
                ))
    }

    pub fn with_native_code(mut self, code: impl Into<String>) -> Self {
        self.native_code = Some(code.into().into_boxed_str());
        self
    }

    pub fn with_param(mut self, param: impl Into<String>) -> Self {
        self.param = Some(param.into().into_boxed_str());
        self
    }

    pub fn with_stream(mut self, stream_id: Option<String>) -> Self {
        self.stream_id = stream_id;
        self
    }

    pub fn with_response_id(mut self, response_id: impl Into<String>) -> Self {
        self.extra.get_or_insert_with(Default::default).response_id =
            Some(response_id.into().into_boxed_str());
        self
    }

    pub fn response_id(&self) -> Option<&str> {
        self.extra
            .as_deref()
            .and_then(|extra| extra.response_id.as_deref())
    }

    pub fn with_turn_id(mut self, turn_id: u64) -> Self {
        self.extra.get_or_insert_with(Default::default).turn_id = Some(turn_id);
        self
    }

    pub fn turn_id(&self) -> Option<u64> {
        self.extra.as_deref().and_then(|extra| extra.turn_id)
    }

    pub(crate) fn provider_headers(&self) -> &[(String, String)] {
        self.extra
            .as_deref()
            .map_or(&[], |extra| &extra.provider_headers)
    }

    /// Retain only bounded, non-sensitive provider response headers.
    pub fn with_provider_headers(mut self, headers: &HeaderMap) -> Self {
        let mut retained = self.extra.as_mut().map_or_else(Vec::new, |extra| {
            std::mem::take(&mut extra.provider_headers).into_vec()
        });
        for (name, value) in headers {
            if retained.len() >= 32 {
                break;
            }
            let name = name.as_str().to_ascii_lowercase();
            let is_codex_quota = name.starts_with("x-codex-primary-")
                || name.starts_with("x-codex-secondary-")
                || name.starts_with("x-codex-credits-")
                || name == "x-codex-active-limit"
                || name == "x-codex-plan-type";
            if name != "retry-after"
                && !name.starts_with("x-ratelimit-")
                && !name.starts_with("anthropic-ratelimit-")
                && !name.starts_with("ratelimit-")
                && !is_codex_quota
            {
                continue;
            }
            let Ok(value) = value.to_str() else {
                continue;
            };
            if value.len() > 1024 {
                continue;
            }
            retained.push((name, value.to_owned()));
        }
        if !retained.is_empty() {
            self.extra
                .get_or_insert_with(Default::default)
                .provider_headers = retained.into_boxed_slice();
        }
        self
    }

    pub fn with_raw_provider_frames(mut self, frames: Vec<WebSocketWireFrame>) -> Self {
        self.extra
            .get_or_insert_with(Default::default)
            .raw_provider_frames = Some(frames.into_boxed_slice());
        self
    }

    pub fn raw_provider_frames(&self) -> Option<&[WebSocketWireFrame]> {
        self.extra
            .as_deref()
            .and_then(|extra| extra.raw_provider_frames.as_deref())
    }

    pub fn to_bytes(&self) -> Bytes {
        if let Some([single]) = self.raw_provider_frames()
            && std::str::from_utf8(&single.bytes).is_ok()
        {
            return single.bytes.clone();
        }
        let code = self.native_code.as_deref().unwrap_or(self.code);
        let mut error = serde_json::json!({
            "type": "error",
            "status": self.status,
            "error": {
                "type": if self.code == "authentication_error" { "authentication_error" }
                    else if self.status == 429 { "rate_limit_error" }
                    else if self.status < 500 { "invalid_request_error" }
                    else { "server_error" },
                "code": code,
                "message": self.message,
                "param": self.param,
            },
        });
        if let Some(response_id) = self.response_id() {
            error["response_id"] = Value::String(response_id.to_owned());
        }
        if let Some(stream_id) = self.stream_id.as_ref() {
            error["stream_id"] = Value::String(stream_id.clone());
        }
        let provider_headers = self.provider_headers();
        if !provider_headers.is_empty() {
            let headers = provider_headers
                .iter()
                .map(|(name, value)| (name.clone(), Value::String(value.clone())))
                .collect::<BTreeMap<_, _>>();
            error["headers"] = serde_json::to_value(headers)
                .expect("serialized provider headers contain only JSON values");
        }
        Bytes::from(serde_json::to_vec(&error).expect("WebSocket error contains only JSON values"))
    }
    pub fn copy_provider_headers(&self, headers: &mut http::HeaderMap) {
        for (name, value) in self.provider_headers() {
            if let (Ok(name), Ok(value)) = (
                http::HeaderName::from_bytes(name.as_bytes()),
                http::HeaderValue::from_str(value),
            ) {
                headers.append(name, value);
            }
        }
    }
}

impl fmt::Display for WebSocketError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WebSocketError {}

#[derive(Clone, Debug)]
pub struct WebSocketCandidate {
    pub upstream_id: Uuid,
    pub upstream_name: String,
    /// Codex subscription sockets carry one `stream_id` lane each, so a lane
    /// needs its own provider socket. Native sockets multiplex lanes.
    pub socket_per_lane: bool,
    pub is_api_key: bool,
}

/// Borrowed transport inputs shared by one parsed logical turn.
#[derive(Clone, Copy)]
pub(crate) struct WebSocketIngress<'a> {
    pub headers: &'a HeaderMap,
    pub frame: &'a Bytes,
    pub query: Option<&'a str>,
}

#[derive(Clone)]
pub(crate) struct DeferredWebSocketLimitContext {
    pub(crate) ctx: RequestContext,
    pub(crate) principal: Principal,
    pub(crate) cache_breakpoints: Vec<CacheBreakpoint>,
    /// Upstream whose pricing/compat rules the active reservation was last sized for.
    pub(crate) reserved_upstream_id: Uuid,
    /// Bound admission limit subject revalidated by identity during resize.
    pub(crate) limit_subject: Option<AuthLimitSubject>,
    /// True when the reservation used a baseline/changed body and must resize even
    /// if the candidate upstream matches `reserved_upstream_id`.
    pub(crate) body_resize_pending: bool,
}

impl DeferredWebSocketLimitContext {
    pub(crate) fn new(
        mut ctx: RequestContext,
        principal: Principal,
        cache_breakpoints: Vec<CacheBreakpoint>,
        reserved_upstream_id: Uuid,
        limit_subject: Option<AuthLimitSubject>,
        body_resize_pending: bool,
    ) -> Self {
        // Reservation resizing reads `effective_body: &Arc<Value>`, never
        // `ctx.body_bytes`. Release the original ingress frame immediately so
        // stripped-frame replacements cannot retain uncharged bytes past
        // `byte_cap` accounting.
        ctx.body_bytes = Bytes::new();
        Self {
            ctx,
            principal,
            cache_breakpoints,
            reserved_upstream_id,
            limit_subject,
            body_resize_pending,
        }
    }

    pub(crate) fn needs_resize(&self, upstream_id: Uuid) -> bool {
        self.body_resize_pending || self.reserved_upstream_id != upstream_id
    }
}

pub(crate) enum WsUnknownReasoningPlan {
    None,
    /// Multiple dispatchable upstreams without an active session pin or other
    /// pinning-eligible turns/transports: strip upfront and adjust admission estimate.
    StrippedUpfront {
        body: Arc<Value>,
        frame: Bytes,
        owner_failover: bool,
        requires_api_key: bool,
    },
    /// Resolved or single dispatchable upstream: send verbatim first and retry once
    /// stripping all encrypted reasoning items on HTTP-400 `invalid_encrypted_content`.
    RetryStripAll {
        unknown_keys: Vec<UpstreamAffinityKey>,
    },
    /// Multi-upstream unpinned turn that can narrow to a single OAuth session owner
    /// (or switch between OAuth and API-key transports) before send: defer final
    /// encrypted-reasoning normalization and limit estimation until `validate_candidate_for_send`.
    DeferredUnestablished {
        unknown_keys: Vec<UpstreamAffinityKey>,
    },
    /// Resolved owner with unmatched pending reasoning digests: send verbatim first;
    /// retry once stripping only `pending_digests` on HTTP-400 `invalid_encrypted_content`
    /// before any response frame is emitted.
    RetryStripPending {
        pending_digests: HashSet<[u8; 32]>,
        pending_keys: Vec<UpstreamAffinityKey>,
    },
    PortableOwner {
        retry_digests: Option<HashSet<[u8; 32]>>,
        pending_keys: Vec<UpstreamAffinityKey>,
        replacement: bool,
    },
}

struct DeferredUnestablishedReasoning {
    original_body: Arc<Value>,
    original_frame: Bytes,
    original_bytes: usize,
    stripped_extra_bytes: usize,
    unknown_keys: Vec<UpstreamAffinityKey>,
    currently_stripped: bool,
}

enum WsUnknownReasoningRetry {
    All,
    Pending(HashSet<[u8; 32]>),
    PortablePeer,
}

pub(crate) struct WsOwnerFailoverFallback {
    pub(crate) owner_upstream_id: Uuid,
    pub(crate) candidates: Vec<WebSocketCandidate>,
    pub(crate) requires_api_key: bool,
    pub(crate) mode: OpenaiReasoningFailover,
}

pub(crate) struct PreparedWebSocketTurn {
    pub candidates: Vec<WebSocketCandidate>,
    pub observer: Option<LifecycleContext>,
    pub completion_observer: Arc<crate::completion_observer::CompletionObserver>,
    pub prompt_cache_observation_context: Option<PromptCacheObservationContext>,
    pub reservation: Option<Reservation>,
    pub deferred_limit_context: Option<DeferredWebSocketLimitContext>,
    pub limit_engine: Option<Arc<LimitEngine>>,
    pub principal_id: String,
    pub key_id: String,
    pub model: String,
    pub oauth_transport: bool,
    /// The client frame needed a public-shape transform; provider frames are
    /// filtered for this turn. Codex-shaped turns keep this false.
    pub oauth_compat: bool,
    pub explicit_store: Option<bool>,
    pub store: bool,
    pub span: Span,
    pub route_info: cc_lb_lifecycle::RouteInfo,
    pub setup_timings: cc_lb_lifecycle::RequestSetupTimings,
    pub request_id: String,
    pub unknown_reasoning_plan: WsUnknownReasoningPlan,
    pub has_explicit_affinity: bool,
    pub owner_failover_fallback: Option<WsOwnerFailoverFallback>,
    pub reconciled_body: Option<(Arc<Value>, Bytes)>,
    pub input_tokens_estimate: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ResponsesDispatchTimings {
    pub connection_reused: Option<bool>,
    pub bulkhead_wait_ms: Option<u64>,
    pub dns_ms: Option<u64>,
    pub connect_ms: Option<u64>,
}

impl ResponsesDispatchTimings {
    pub const fn reused() -> Self {
        Self {
            connection_reused: Some(true),
            bulkhead_wait_ms: None,
            dns_ms: None,
            connect_ms: None,
        }
    }
}

pub(crate) struct WebSocketPluginRequest {
    pub frame: Bytes,
    pub headers: HeaderMap,
    pub provenance_headers: HeaderMap,
    pub context: ResponseTransformContext,
    pub oauth_compat: bool,
    pub echo_metadata: Option<Value>,
    pub sent_service_tier: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WebSocketDispatch {
    pub turn_id: u64,
    pub frame: Bytes,
    pub connection_id: Option<u64>,
    pub candidates: Vec<WebSocketCandidate>,
    pub stream_id: Option<String>,
    /// Marks a pass-through control frame for an already-owned response
    /// (for example, `response.interrupt`) rather than a response-creating
    /// or steering-successor turn.
    pub control: bool,
    pub prefer_api_key_on_final_attempt: bool,
    pub has_explicit_affinity: bool,
    /// Marks a failover recovery dispatch whose original upstream failure was
    /// already suppressed after checking pool capacity.
    pub is_failover_recovery: bool,
    /// True when the dispatched turn is an OpenAI `generate: false` prewarm
    /// (must never claim a Lane A recovery probe).
    pub is_prewarm: bool,
}

/// Snapshot of in-flight relay dial slots outside `ResponsesWebSocketGateway`'s
/// established connection table, used to verify real slot capacity and
/// dispatch connect budgets before attempting live failover or pre-dispatch recovery.
#[derive(Debug, Default, Clone)]
pub struct WsRelayPoolSnapshot {
    pub pending_connects: usize,
    pub coalescable_upstreams: HashSet<Uuid>,
    pub reserved_connections: HashSet<u64>,
    pub excluded_upstreams: HashSet<Uuid>,
    pub dial_attempts_exhausted: bool,
    pub connect_budget_expired: bool,
}

#[derive(Default)]
pub struct WebSocketEventResult {
    pub forward: bool,
    /// Replacement text frames, in order; `None` retains the upstream frame.
    pub frames: Option<Vec<Bytes>>,
    pub dispatches: Vec<WebSocketDispatch>,
    pub errors: Vec<WebSocketError>,
    pub retire_connections: Vec<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TerminalDelivery {
    None,
    ErrorAwaitingResponseFailed { missing_status: bool },
    ResponseTerminalDelivered,
}

#[derive(Clone, Debug)]
struct ResponseOwner {
    connection_id: u64,
    upstream_id: Uuid,
    turn_id: u64,
    principal_id: String,
    body: Arc<Value>,
    lane: Option<String>,
    oauth_transport: bool,
    oauth_compat: bool,
    echo_metadata: Option<Value>,
    terminal_delivery: TerminalDelivery,
    evicted_for_continuation: bool,
    input_tokens_estimate: Option<i64>,
}

fn sent_service_tier_bytes(tier: Option<&str>) -> usize {
    tier.map_or(0, str::len)
}

fn usage_service_tier_bytes(usage: Option<&UsageCounts>) -> usize {
    sent_service_tier_bytes(usage.and_then(|usage| usage.service_tier.as_deref()))
}

fn update_turn_usage_budget(
    used_bytes: &mut usize,
    byte_cap: usize,
    turn: &mut Turn,
    usage: UsageCounts,
    complete: bool,
) -> Result<(), Box<UsageCounts>> {
    let old_tier_bytes = usage_service_tier_bytes(turn.usage.as_ref());
    let new_tier_bytes = usage_service_tier_bytes(Some(&usage));
    if new_tier_bytes > old_tier_bytes {
        let delta = new_tier_bytes - old_tier_bytes;
        if delta > byte_cap.saturating_sub(*used_bytes) {
            return Err(Box::new(usage));
        }
        *used_bytes = (*used_bytes).saturating_add(delta);
        turn.charged_bytes = turn.charged_bytes.saturating_add(delta);
    } else {
        let release = (old_tier_bytes - new_tier_bytes).min(turn.charged_bytes);
        *used_bytes = (*used_bytes).saturating_sub(release);
        turn.charged_bytes = turn.charged_bytes.saturating_sub(release);
    }
    turn.usage = Some(usage);
    turn.usage_complete = complete;
    Ok(())
}

#[derive(Default)]
struct Lane {
    active: Option<u64>,
    queued: VecDeque<u64>,
}

fn duration_to_ms(duration: std::time::Duration) -> u64 {
    duration.as_millis().min(u128::from(u64::MAX)) as u64
}

fn ws_semantic_content_delta(frame: &[u8], event_type: &str) -> bool {
    if !matches!(
        event_type,
        "response.output_text.delta"
            | "response.function_call_arguments.delta"
            | "response.reasoning_summary_text.delta"
            | "response.refusal.delta"
    ) {
        return false;
    }
    sonic_rs::get_from_slice(frame, &["delta"])
        .ok()
        .is_some_and(|value| value.as_str().is_some_and(|text| !text.is_empty()))
}

#[derive(Debug)]
struct ResponsesStreamMetrics {
    turn_started: std::time::Instant,
    relay_started: Option<std::time::Instant>,
    send_started: Option<std::time::Instant>,
    proxy_setup_ms: Option<u64>,
    setup_timings: cc_lb_lifecycle::RequestSetupTimings,
    io_timing: crate::body_io_timing::BodyIoTiming,
    bulkhead_wait_ms: Option<u64>,
    dns_ms: Option<u64>,
    connect_ms: Option<u64>,
    connection_reused: Option<bool>,
    shape_ms: Option<u64>,
    sign_ms: Option<u64>,
    upstream_ttfb_ms: Option<u64>,
    upstream_started_emitted: bool,
    first_output_ms: Option<u64>,
    last_output_ms: Option<u64>,
    stream_message_start_ms: Option<u64>,
    stream_content_block_start_ms: Option<u64>,
    stream_first_content_delta_ms: Option<u64>,
    stream_last_content_delta_ms: Option<u64>,
    stream_message_stop_ms: Option<u64>,
    last_activity_heartbeat_at: std::time::Instant,
    event_count: u64,
    content_delta_count: u64,
    ping_count: u64,
    total_bytes: u64,
    provider_session_id: Option<String>,
}

struct ObservedFrameOutcome {
    heartbeat_due: bool,
    first_content_delta_ms: Option<u64>,
}

impl ResponsesStreamMetrics {
    #[cfg(test)]
    fn new() -> Self {
        Self::new_with_setup(
            std::time::Instant::now(),
            None,
            cc_lb_lifecycle::RequestSetupTimings::default(),
        )
    }

    fn new_with_setup(
        turn_started: std::time::Instant,
        proxy_setup_ms: Option<u64>,
        setup_timings: cc_lb_lifecycle::RequestSetupTimings,
    ) -> Self {
        Self {
            turn_started,
            relay_started: None,
            send_started: None,
            proxy_setup_ms,
            setup_timings,
            io_timing: crate::body_io_timing::BodyIoTiming::default(),
            bulkhead_wait_ms: None,
            dns_ms: None,
            connect_ms: None,
            connection_reused: None,
            shape_ms: None,
            sign_ms: None,
            upstream_ttfb_ms: None,
            upstream_started_emitted: false,
            first_output_ms: None,
            last_output_ms: None,
            stream_message_start_ms: None,
            stream_content_block_start_ms: None,
            stream_first_content_delta_ms: None,
            stream_last_content_delta_ms: None,
            stream_message_stop_ms: None,
            last_activity_heartbeat_at: turn_started,
            event_count: 0,
            content_delta_count: 0,
            ping_count: 0,
            total_bytes: 0,
            provider_session_id: None,
        }
    }

    fn record_dispatch_timings(&mut self, timings: ResponsesDispatchTimings) {
        if let Some(reused) = timings.connection_reused {
            self.connection_reused = Some(reused);
        }
        if let Some(wait) = timings.bulkhead_wait_ms {
            self.bulkhead_wait_ms = Some(wait);
        }
        if let Some(dns) = timings.dns_ms {
            self.dns_ms = Some(dns);
        }
        if let Some(connect) = timings.connect_ms {
            self.connect_ms = Some(connect);
        }
    }

    fn mark_sent(&mut self, timings: ResponsesDispatchTimings, send_started: std::time::Instant) {
        self.record_dispatch_timings(timings);
        self.send_started = Some(send_started);
    }

    fn reset_for_retry(&mut self) {
        self.relay_started = None;
        self.send_started = None;
        self.upstream_ttfb_ms = None;
        self.upstream_started_emitted = false;
        self.first_output_ms = None;
        self.last_output_ms = None;
        self.event_count = 0;
        self.total_bytes = 0;
    }

    fn maybe_record_heartbeat(
        &mut self,
        now: std::time::Instant,
        heartbeat_interval_ms: u64,
    ) -> bool {
        if heartbeat_interval_ms > 0
            && duration_to_ms(now.saturating_duration_since(self.last_activity_heartbeat_at))
                >= heartbeat_interval_ms
        {
            self.last_activity_heartbeat_at = now;
            true
        } else {
            false
        }
    }

    fn observe_heartbeat_only(&mut self, heartbeat_interval_ms: u64) -> bool {
        if heartbeat_interval_ms == 0 {
            return false;
        }
        self.maybe_record_heartbeat(std::time::Instant::now(), heartbeat_interval_ms)
    }

    #[cfg(test)]
    fn observe(&mut self, frame: &[u8], heartbeat_interval_ms: u64) -> bool {
        self.observe_at(frame, std::time::Instant::now(), heartbeat_interval_ms)
            .heartbeat_due
    }

    fn observe_at(
        &mut self,
        frame: &[u8],
        now: std::time::Instant,
        heartbeat_interval_ms: u64,
    ) -> ObservedFrameOutcome {
        let relay_start = match self.relay_started {
            Some(start) => start,
            None => {
                self.relay_started = Some(now);
                let first_frame_wait = self
                    .send_started
                    .map(|sent| duration_to_ms(now.saturating_duration_since(sent)))
                    .unwrap_or_else(|| {
                        duration_to_ms(now.saturating_duration_since(self.turn_started))
                    });
                self.upstream_ttfb_ms = Some(
                    self.bulkhead_wait_ms
                        .unwrap_or(0)
                        .saturating_add(self.dns_ms.unwrap_or(0))
                        .saturating_add(self.connect_ms.unwrap_or(0))
                        .saturating_add(first_frame_wait),
                );
                now
            }
        };
        self.io_timing
            .transition_at(Some(crate::body_io_timing::BodyIoPhase::Process), now);
        let elapsed = duration_to_ms(now.saturating_duration_since(relay_start));
        self.first_output_ms.get_or_insert(elapsed);
        self.last_output_ms = Some(elapsed);
        self.event_count = self.event_count.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(frame.len() as u64);

        let mut captured_first_delta = None;
        if let Ok(event_type_val) = sonic_rs::get_from_slice(frame, &["type"])
            && let Some(event_type) = event_type_val.as_str()
        {
            match event_type {
                "response.created" | "response.in_progress" => {
                    self.stream_message_start_ms.get_or_insert(elapsed);
                }
                "response.output_item.added" | "response.content_part.added" => {
                    self.stream_content_block_start_ms.get_or_insert(elapsed);
                }
                "response.completed" | "response.incomplete" | "response.failed" => {
                    if self.stream_message_stop_ms.is_none() {
                        self.stream_message_stop_ms = Some(elapsed);
                    }
                }
                other if ws_semantic_content_delta(frame, other) => {
                    if self.stream_first_content_delta_ms.is_none() {
                        self.stream_first_content_delta_ms = Some(elapsed);
                        captured_first_delta = Some(elapsed);
                    }
                    self.stream_last_content_delta_ms = Some(elapsed);
                    self.content_delta_count = self.content_delta_count.saturating_add(1);
                }
                _ => {}
            }
        }

        if self.provider_session_id.is_none() {
            let bounded = |value: Option<sonic_rs::LazyValue<'_>>| {
                let value = value.and_then(|value| value.as_str().map(str::to_owned))?;
                (!value.is_empty() && value.len() <= 512).then_some(value)
            };
            let response_id = sonic_rs::get_from_slice(frame, &["response", "id"]).ok();
            let fallback_id = sonic_rs::get_from_slice(frame, &["response_id"]).ok();
            self.provider_session_id = bounded(response_id).or_else(|| bounded(fallback_id));
        }
        ObservedFrameOutcome {
            heartbeat_due: self.maybe_record_heartbeat(now, heartbeat_interval_ms),
            first_content_delta_ms: captured_first_delta,
        }
    }

    fn latency(&self, status: u16) -> StreamLatency {
        let stream_total_ms = self
            .relay_started
            .map_or(0, |start| duration_to_ms(start.elapsed()));
        let inter_output_avg_ms = match (self.first_output_ms, self.last_output_ms) {
            (Some(first), Some(last)) if self.event_count > 1 => {
                Some(last.saturating_sub(first) / (self.event_count - 1))
            }
            _ => None,
        };
        let inter_token_avg_ms = match (
            self.stream_first_content_delta_ms,
            self.stream_last_content_delta_ms,
        ) {
            (Some(first), Some(last)) if self.content_delta_count > 1 => {
                Some(last.saturating_sub(first) / (self.content_delta_count - 1))
            }
            _ => None,
        };
        StreamLatency {
            status,
            stream_first_chunk_ms: self.first_output_ms,
            stream_message_start_ms: self.stream_message_start_ms,
            stream_content_block_start_ms: self.stream_content_block_start_ms,
            stream_first_content_delta_ms: self.stream_first_content_delta_ms,
            stream_last_content_delta_ms: self.stream_last_content_delta_ms,
            stream_message_stop_ms: self.stream_message_stop_ms,
            stream_last_chunk_ms: self.last_output_ms,
            stream_first_output_ms: self.first_output_ms,
            stream_last_output_ms: self.last_output_ms,
            stream_event_count: self.event_count,
            stream_inter_output_avg_ms: inter_output_avg_ms,
            provider_session_id: self.provider_session_id.clone(),
            provider_connection_id: None,
            stream_total_ms,
            sse_event_count: 0,
            content_delta_count: self.content_delta_count,
            ping_count: self.ping_count,
            inter_token_avg_ms,
            total_bytes: self.total_bytes,
        }
    }
}

type TransformProviderFrameResult =
    Result<(Option<u64>, Option<Vec<Bytes>>), Box<(Option<u64>, WebSocketError)>>;

const PENDING_ERROR_TERMINAL_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

struct PendingErrorTerminal {
    turn_id: u64,
    turn: Turn,
    error: Option<WebSocketError>,
    missing_status: bool,
    expires_at: std::time::Instant,
}

struct SuppressedFailoverError {
    error: WebSocketError,
    upstream_id: Option<Uuid>,
    upstream_name: String,
    previous_session_upstream: Option<Uuid>,
    charged_bytes: usize,
}

fn websocket_error_retained_bytes(error: &WebSocketError) -> usize {
    let extra = error.extra.as_deref().map_or(0, |extra| {
        std::mem::size_of::<WebSocketErrorExtra>()
            .saturating_add(extra.response_id.as_deref().map_or(0, str::len))
            .saturating_add(
                extra
                    .provider_headers
                    .iter()
                    .fold(0usize, |acc, (name, value)| {
                        acc.saturating_add(name.len()).saturating_add(value.len())
                    }),
            )
            .saturating_add(extra.raw_provider_frames.as_deref().map_or(0, |frames| {
                frames.iter().fold(0usize, |acc, frame| {
                    acc.saturating_add(std::mem::size_of::<WebSocketWireFrame>())
                        .saturating_add(frame.bytes.len())
                })
            }))
    });
    error
        .message
        .len()
        .saturating_add(error.native_code.as_deref().map_or(0, str::len))
        .saturating_add(error.stream_id.as_deref().map_or(0, str::len))
        .saturating_add(error.param.as_deref().map_or(0, str::len))
        .saturating_add(extra)
}

fn suppressed_failover_retained_bytes(error: &WebSocketError, upstream_name: &str) -> usize {
    std::mem::size_of::<SuppressedFailoverError>()
        .saturating_add(websocket_error_retained_bytes(error))
        .saturating_add(upstream_name.len())
}

struct Turn {
    auth: Authenticated,
    prepared: PreparedWebSocketTurn,
    /// Signer and captured credential revision per prepared upstream.
    prepared_signers: HashMap<Uuid, (Arc<dyn Signer>, Option<u64>)>,
    initial_selected_upstream_id: Option<Uuid>,
    candidate_oauth: HashMap<Uuid, bool>,
    body: Arc<Value>,
    frame: Bytes,
    lane: Option<String>,
    connection_id: Option<u64>,
    upstream_id: Option<Uuid>,
    pinned: Option<(u64, Uuid)>,
    response_id: Option<String>,
    previous_response_id: Option<String>,
    steer_parent: Option<String>,
    steer_submissions: usize,
    accepted_steers: HashSet<String>,
    controls: VecDeque<Bytes>,
    sent: bool,
    attempted: bool,
    attempt_num: u32,
    charged_bytes: usize,
    body_charged_bytes: usize,
    usage: Option<UsageCounts>,
    usage_complete: bool,
    incomplete_reason: Option<Option<String>>,
    plugin_request: Option<(Uuid, WebSocketPluginRequest)>,
    sent_service_tier: Option<String>,
    metrics: ResponsesStreamMetrics,
    echo_metadata: Option<Value>,
    funding_ambiguous: bool,
    matched_funding: Option<cc_lb_request_log::RequestFunding>,
    matched_funding_response_id: Option<String>,
    response_created: bool,
    output_recorded: bool,
    overload_recorded: bool,
    provider_frame_forwarded: bool,
    unknown_reasoning_retry: Option<WsUnknownReasoningRetry>,
    unknown_reasoning_retried: bool,
    pending_affinity_keys: Vec<UpstreamAffinityKey>,
    deferred_unestablished: Option<DeferredUnestablishedReasoning>,
    has_any_oauth_candidate: bool,
    all_candidates_oauth: bool,
    admitted_session_upstream: Option<Uuid>,
    owner_failover_replacement: bool,
    owner_failover_requires_api_key: bool,
    owner_failover_fallback: Option<WsOwnerFailoverFallback>,
    live_failover_candidates: Vec<WebSocketCandidate>,
    suppressed_failover_error: Option<SuppressedFailoverError>,
    rate_limit_epoch: u64,
}

impl Turn {
    fn shaped_frame_bytes(&self) -> usize {
        self.plugin_request.as_ref().map_or(0, |(_, request)| {
            distinct_frame_bytes(&self.frame, &request.frame)
        })
    }

    fn release_bytes(&mut self, used: &mut usize, bytes: usize) {
        let released = bytes.min(self.charged_bytes);
        self.charged_bytes -= released;
        *used = used.saturating_sub(released);
    }

    // The response hook outlives the send. A retry shapes a new request from
    // the original wire bytes for the new credential.
    fn finish_write(&mut self, used: &mut usize) {
        let released = self.shaped_frame_bytes();
        if let Some((_, request)) = self.plugin_request.as_mut() {
            request.frame = Bytes::new();
            request.headers = HeaderMap::new();
            request.provenance_headers = HeaderMap::new();
        }
        self.release_bytes(used, released);
    }

    fn can_replay(&self) -> bool {
        self.response_id.is_none() && !self.response_created && !self.provider_frame_forwarded
    }

    fn finish_replay(&mut self, used: &mut usize) {
        self.finish_write(used);
        self.release_bytes(used, self.frame.len());
        self.frame = Bytes::new();
        let body_released = std::mem::take(&mut self.body_charged_bytes);
        self.release_bytes(used, body_released);
        if let Some(deferred) = self.deferred_unestablished.take()
            && deferred.currently_stripped
        {
            self.release_bytes(used, deferred.original_bytes);
        }
        self.body = compact_owner_body(&self.body);
        self.unknown_reasoning_retry = None;
        self.owner_failover_fallback = None;
        self.live_failover_candidates = Vec::new();
        self.prepared.deferred_limit_context = None;
        self.prepared_signers.clear();
    }

    #[cfg(test)]
    fn sent_service_tier(&self) -> Option<&str> {
        self.sent_service_tier.as_deref()
    }

    fn ensure_credential_eligible(&self, is_api_key: bool) -> Result<(), WebSocketError> {
        if self.owner_failover_requires_api_key && !is_api_key {
            return Err(WebSocketError::new(
                409,
                error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
                "This turn requires an OpenAI API-key upstream",
            )
            .with_stream(self.lane.clone()));
        }
        Ok(())
    }
}

struct SignedWsResignContext {
    lifecycle: Arc<Lifecycle>,
    shaped: cc_lb_upstream::ShapedRequest,
    provenance_headers: HeaderMap,
    strip_proxy_headers: Arc<[http::HeaderName]>,
    auth_strip_headers: Arc<[http::HeaderName]>,
}

/// Signed WebSocket connection metadata produced off the relay loop.
pub struct SignedWsConnection {
    pub url: Url,
    pub headers: HeaderMap,
    pub signer: Arc<dyn Signer>,
    pub prepare_signer_ms: f64,
    pub sign_ms: u64,
    /// Upstream revision captured before signing; fences API-key stops.
    pub credential_revision: Option<u64>,
    resign_ctx: Option<SignedWsResignContext>,
}

impl SignedWsConnection {
    /// Attempts a single credential refresh and request re-sign after an upstream HTTP 401
    /// during the WebSocket upgrade handshake.
    pub async fn resign_after_unauthorized(
        &self,
        status: u16,
        body: Option<Bytes>,
    ) -> Result<Option<SignedWsConnection>, WebSocketError> {
        let Some(ctx) = &self.resign_ctx else {
            return Ok(None);
        };
        let status = http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::UNAUTHORIZED);
        let cc_lb_upstream::RetryDecision::Refresh { new_signer } = self
            .signer
            .on_unauthorized(&cc_lb_upstream::UpstreamError::Unauthorized { status, body })
            .await
        else {
            return Ok(None);
        };
        let sign_started = std::time::Instant::now();
        let signed = cc_lb_upstream::sign_request(new_signer.as_ref(), ctx.shaped.clone())
            .await
            .map_err(|error| {
                WebSocketError::new(502, "upstream_signing_failed", error.to_string())
            })?;
        let sign_ms = duration_to_ms(sign_started.elapsed());
        let mut url = signed.url().clone();
        let scheme = match url.scheme() {
            "https" | "wss" => "wss",
            "http" | "ws" => "ws",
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
        crate::strip_hop_by_hop(&mut headers);
        let extra_sets: [&[http::HeaderName]; 2] =
            [&ctx.strip_proxy_headers, &ctx.auth_strip_headers];
        ctx.lifecycle.strip_configured_proxy_headers_from_ingress(
            &mut headers,
            &ctx.provenance_headers,
            &extra_sets,
        );
        Ok(Some(SignedWsConnection {
            url,
            headers,
            signer: new_signer,
            prepare_signer_ms: self.prepare_signer_ms,
            sign_ms,
            credential_revision: self.credential_revision,
            resign_ctx: None,
        }))
    }
}

impl Lifecycle {
    /// Whether `upstream_id`'s current credential carries an API-key stop.
    pub(crate) fn websocket_api_key_stopped(&self, upstream_id: Uuid) -> bool {
        let view = self.dynamic_view().load();
        view.upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id)
            .is_some_and(|record| view.api_key_stops.is_blocked(record))
    }

    /// Revision of `upstream_id` in the serving view. Captured before signing
    /// a WebSocket connection so a later rejection is attributed only to the
    /// credential that connection actually used.
    pub fn websocket_credential_revision(&self, upstream_id: Uuid) -> Option<u64> {
        self.dynamic_view()
            .load()
            .upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id)
            .map(|record| record.revision)
    }

    /// Records a durable API-key stop when a stored-secret API-key upstream
    /// rejected a WebSocket handshake with explicit invalid-key or billing
    /// evidence. `revision` is the credential revision the connection was
    /// signed with; a rotated credential is never blocked by an older
    /// rejection. Returns whether the upstream is now blocked.
    pub fn record_websocket_api_key_stop(
        &self,
        upstream_id: Uuid,
        revision: u64,
        model: &str,
        status: u16,
        body: &[u8],
    ) -> bool {
        (400..500).contains(&status)
            && self.record_websocket_api_key_stop_with(upstream_id, revision, model, |kind| {
                cc_lb_control::api_key_stop::classify(kind, status, body)
            })
    }

    /// [`Self::record_websocket_api_key_stop`] for an already parsed provider
    /// error frame, avoiding a second parse on the relay loop.
    pub(crate) fn record_websocket_api_key_stop_value(
        &self,
        upstream_id: Uuid,
        revision: u64,
        model: &str,
        status: u16,
        value: &Value,
    ) -> bool {
        (400..500).contains(&status)
            && self.record_websocket_api_key_stop_with(upstream_id, revision, model, |kind| {
                cc_lb_control::api_key_stop::classify_value(kind, status, value)
            })
    }

    fn record_websocket_api_key_stop_with(
        &self,
        upstream_id: Uuid,
        revision: u64,
        model: &str,
        classify: impl FnOnce(
            cc_lb_storage_api::UpstreamKind,
        ) -> Option<cc_lb_storage_api::ApiKeyStopReason>,
    ) -> bool {
        let view = self.dynamic_view().load();
        let Some(record) = view
            .upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id)
        else {
            return false;
        };
        if record.revision != revision
            || record.credential_mode != cc_lb_domain::CredentialMode::StoredSecret
        {
            return false;
        }
        let Some(reason) = classify(record.kind) else {
            return false;
        };
        view.api_key_stops.record(record, reason, model);
        true
    }
}

/// Pre-output provider failure that permits live failover of a replayable turn.
#[derive(Clone, Copy)]
enum PreOutputFailure {
    RateLimited,
    Overloaded(u16),
    ApiKeyStopped,
}

/// Self-contained connection preparation job executed inside a bounded connect
/// task so OAuth refresh and request signing never stall active WebSocket lanes.
pub struct PreparedWsConnectJob {
    lifecycle: Arc<Lifecycle>,
    turn_id: u64,
    candidate: WebSocketCandidate,
    model: String,
    ingress_headers: HeaderMap,
    provenance_headers: HeaderMap,
    strip_proxy_headers: Arc<[http::HeaderName]>,
    sign_headers: HeaderMap,
    query: Option<String>,
    frame: Bytes,
    body: Arc<Value>,
    codex_backend: bool,
    capability: ProviderCapability,
    reject_exhausted: bool,
    expected_principal_id: String,
    expected_key_id: String,
    reservation_id: Option<String>,
    deferred_limit_context: Option<DeferredWebSocketLimitContext>,
    observer: Option<LifecycleContext>,
}

impl PreparedWsConnectJob {
    pub fn turn_id(&self) -> u64 {
        self.turn_id
    }

    pub fn upstream_id(&self) -> Uuid {
        self.candidate.upstream_id
    }

    /// Effective model of the turn this connection is prepared for.
    pub fn model(&self) -> &str {
        &self.model
    }

    pub async fn run(self) -> Result<SignedWsConnection, WebSocketError> {
        let auth = self
            .lifecycle
            .authenticate(&self.ingress_headers)
            .await
            .map_err(|error| {
                WebSocketError::new(
                    error.http_status(),
                    "authentication_error",
                    error.to_string(),
                )
            })?;
        if auth.principal_id() != self.expected_principal_id
            || auth.key_id() != self.expected_key_id
        {
            return Err(WebSocketError::new(
                401,
                "authentication_error",
                "The client identity changed before connection",
            ));
        }
        self.lifecycle
            .validate_websocket_turn_with_policy(
                &auth,
                WebSocketIngress {
                    headers: &self.ingress_headers,
                    frame: &self.frame,
                    query: self.query.as_deref(),
                },
                &self.body,
                self.candidate.upstream_id,
                self.codex_backend,
                self.reject_exhausted,
                self.capability,
            )
            .await?;
        if let (Some(deferred_ctx), Some(reservation_id)) = (
            self.deferred_limit_context.as_ref(),
            self.reservation_id.as_deref(),
        ) && deferred_ctx.needs_resize(self.candidate.upstream_id)
        {
            let _ = self
                .lifecycle
                .resize_websocket_deferred_limit(
                    &auth,
                    &self.ingress_headers,
                    deferred_ctx,
                    self.candidate.upstream_id,
                    &self.body,
                    Some(reservation_id),
                    self.observer.as_ref(),
                )
                .await?;
        }
        let extra_sets: [&[http::HeaderName]; 2] =
            [&self.strip_proxy_headers, auth.strip_proxy_headers()];
        let credential_revision = self
            .lifecycle
            .websocket_credential_revision(self.candidate.upstream_id);
        let mut sign_headers = self.sign_headers;
        self.lifecycle.strip_configured_proxy_headers_from_ingress(
            &mut sign_headers,
            &self.provenance_headers,
            &extra_sets,
        );
        let (url, mut headers, signer, prepare_signer_ms, sign_ms, shaped) = self
            .lifecycle
            .sign_websocket_connection_with_signer(
                &auth,
                &sign_headers,
                &self.candidate,
                self.query.as_deref(),
                self.capability,
            )
            .await?;
        self.lifecycle.strip_configured_proxy_headers_from_ingress(
            &mut headers,
            &self.provenance_headers,
            &extra_sets,
        );
        Ok(SignedWsConnection {
            url,
            headers,
            signer,
            prepare_signer_ms,
            sign_ms,
            credential_revision,
            resign_ctx: Some(SignedWsResignContext {
                lifecycle: Arc::clone(&self.lifecycle),
                shaped,
                provenance_headers: self.provenance_headers,
                strip_proxy_headers: self.strip_proxy_headers,
                auth_strip_headers: Arc::from(auth.strip_proxy_headers()),
            }),
        })
    }
}

/// A session owns no authenticated proof until a fresh client check succeeds.
/// In-flight turns retain their original proof; a later revocation affects new
/// dispatches, not already admitted provider output.
pub struct ResponsesWebSocketGateway {
    lifecycle: Arc<Lifecycle>,
    provider: Option<cc_lb_domain::Provider>,
    codex_backend: bool,
    headers: HeaderMap,
    strip_proxy_headers: Arc<[http::HeaderName]>,
    query: Option<String>,
    max_frame_bytes: usize,
    byte_cap: usize,
    slot_cap: usize,
    used_bytes: usize,
    control_slots: usize,
    next_turn_id: u64,
    lanes: HashMap<Option<String>, Lane>,
    turns: HashMap<u64, Turn>,
    pending_error_terminals: HashMap<String, PendingErrorTerminal>,
    pending_eviction_errors: Vec<WebSocketError>,
    retired_terminals: VecDeque<(u64, Option<String>, String)>,
    owners: HashMap<String, ResponseOwner>,
    recent: HashMap<(u64, Option<String>), String>,
    connections: HashMap<u64, Uuid>,
    connection_oauth: HashMap<u64, bool>,
    connection_lanes: HashMap<u64, Option<String>>,
    session_upstream: Option<Uuid>,
    session_oauth: bool,
    xai_connection: Option<(u64, Uuid)>,
    session_rate_limited_upstreams: HashSet<Uuid>,
    session_overloaded_upstreams: HashSet<Uuid>,
    connection_signers: HashMap<u64, Arc<dyn Signer>>,
    /// Credential revision each provider connection was signed with.
    connection_credential_revisions: HashMap<u64, u64>,
    successors: HashMap<String, u64>,
    activity_heartbeat_interval_ms: u64,
}
impl ResponsesWebSocketGateway {
    pub fn new(
        lifecycle: Arc<Lifecycle>,
        authenticated: &Authenticated,
        original_headers: HeaderMap,
        budget_bytes: usize,
        slots: usize,
    ) -> Self {
        Self {
            lifecycle,
            provider: None,
            codex_backend: false,
            headers: original_headers,
            strip_proxy_headers: Arc::from(authenticated.strip_proxy_headers()),
            query: None,
            max_frame_bytes: budget_bytes,
            byte_cap: budget_bytes,
            slot_cap: slots,
            used_bytes: 0,
            control_slots: 0,
            next_turn_id: 0,
            lanes: HashMap::new(),
            turns: HashMap::new(),
            pending_error_terminals: HashMap::new(),
            pending_eviction_errors: Vec::new(),
            retired_terminals: VecDeque::new(),
            owners: HashMap::new(),
            recent: HashMap::new(),
            connection_lanes: HashMap::new(),
            session_upstream: None,
            session_oauth: false,
            xai_connection: None,
            session_rate_limited_upstreams: HashSet::new(),
            session_overloaded_upstreams: HashSet::new(),
            connections: HashMap::new(),
            connection_oauth: HashMap::new(),
            connection_signers: HashMap::new(),
            connection_credential_revisions: HashMap::new(),
            successors: HashMap::new(),
            activity_heartbeat_interval_ms:
                cc_lb_lifecycle::DEFAULT_STREAM_ACTIVITY_HEARTBEAT_INTERVAL
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
        }
    }

    fn is_session_oauth_effective(&self) -> bool {
        self.session_oauth
            || (!self.turns.is_empty() && self.turns.values().all(|turn| turn.all_candidates_oauth))
    }

    fn session_excluded_upstreams(&self) -> std::borrow::Cow<'_, HashSet<Uuid>> {
        if self.session_overloaded_upstreams.is_empty() {
            std::borrow::Cow::Borrowed(&self.session_rate_limited_upstreams)
        } else {
            let mut combined = self.session_rate_limited_upstreams.clone();
            combined.extend(self.session_overloaded_upstreams.iter().copied());
            std::borrow::Cow::Owned(combined)
        }
    }

    pub fn record_session_overloaded(&mut self, upstream_id: Uuid) {
        if !self.is_xai() {
            self.session_overloaded_upstreams.insert(upstream_id);
        }
    }

    pub fn record_session_overloaded_for_turn(&mut self, turn_id: u64, upstream_id: Uuid) {
        self.record_session_overloaded(upstream_id);
        if !self.is_xai()
            && let Some(turn) = self.turns.get(&turn_id)
        {
            self.lifecycle.clear_openai_session_hint_if_matches(
                turn.auth.principal_id(),
                &self.headers,
                &turn.body,
                upstream_id,
            );
        }
    }

    fn record_turn_overload_and_session_exclusion(
        &mut self,
        turn_id: u64,
        value: &Value,
        status: u16,
        is_xai: bool,
    ) {
        let Some(turn) = self.turns.get_mut(&turn_id) else {
            return;
        };
        let Some(upstream_id) = turn.upstream_id else {
            return;
        };
        if !turn.overload_recorded {
            turn.overload_recorded = true;
            let classified = crate::error_envelope::classify_provider_error(value, status, None);
            self.lifecycle.record_upstream_overload(
                upstream_id,
                classified.retry_after,
                crate::upstream_health::HealthDegradationReason::Overload,
            );
        }
        if !is_xai {
            self.session_overloaded_upstreams.insert(upstream_id);
            self.lifecycle.clear_openai_session_hint_if_matches(
                turn.auth.principal_id(),
                &self.headers,
                &turn.body,
                upstream_id,
            );
        }
    }

    /// Preserve the downstream upgrade query after removing API-key parameters.
    pub fn with_downstream_query(mut self, query: Option<String>) -> Self {
        self.query = query.and_then(|query| match cc_lb_upstream::scrub_query_api_key(&query) {
            std::borrow::Cow::Borrowed(_) => Some(query),
            std::borrow::Cow::Owned(clean) if clean.is_empty() => None,
            std::borrow::Cow::Owned(clean) => Some(clean),
        });
        self
    }

    pub fn with_provider(mut self, provider: Option<cc_lb_domain::Provider>) -> Self {
        self.provider = provider;
        self
    }

    fn is_xai(&self) -> bool {
        self.provider == Some(cc_lb_domain::Provider::Xai)
    }

    fn capability(&self) -> ProviderCapability {
        if self.is_xai() {
            ProviderCapability::XaiResponses
        } else {
            ProviderCapability::OpenaiResponses
        }
    }

    fn request_path(&self) -> &'static str {
        if self.is_xai() {
            "/xai/v1/responses"
        } else {
            "/v1/responses"
        }
    }
    pub fn with_codex_backend(mut self, codex_backend: bool) -> Self {
        self.codex_backend = codex_backend;
        self
    }

    pub fn with_session_byte_cap(mut self, session_byte_cap: usize) -> Self {
        self.byte_cap = session_byte_cap;
        self
    }

    fn successor_for_parent(&self, parent: &str) -> Option<u64> {
        self.successors.get(parent).copied().or_else(|| {
            self.turns.iter().find_map(|(id, turn)| {
                (turn.steer_parent.as_deref() == Some(parent)).then_some(*id)
            })
        })
    }
    pub async fn authenticate(&self) -> Result<Authenticated, BuiltinAuthError> {
        self.lifecycle.authenticate(&self.headers).await
    }

    pub fn reject_authentication(&self, error: &BuiltinAuthError) -> WebSocketError {
        let (observer, _) = self.lifecycle.websocket_observer(self.request_path());
        if let Some(observer) = observer.as_ref() {
            observer.mark_authn_reached();
        }
        let _ = crate::authn_rail::reject_unauthenticated_for_route(
            error,
            &http::Method::GET,
            self.request_path(),
            self.provider,
            observer.as_ref(),
        );
        WebSocketError::new(
            error.http_status(),
            "authentication_error",
            error.to_string(),
        )
    }

    pub fn reject_protocol(&self, error: &WebSocketError) {
        let (observer, _) = self.lifecycle.websocket_observer(self.request_path());
        if let Some(observer) = observer.as_ref() {
            observer.mark_authn_reached();
            observer.set_protocol(cc_lb_request_log::RequestProtocol::Websocket);
            terminate_error(observer, error);
        }
    }

    pub async fn client_message(
        &mut self,
        auth: Authenticated,
        frame: Bytes,
    ) -> Result<Option<WebSocketDispatch>, WebSocketError> {
        let turn_started = std::time::Instant::now();
        let parse_started = std::time::Instant::now();
        let body = parse_client_frame(&auth, &frame, self.max_frame_bytes);
        let json_parse_ms = Some(parse_started.elapsed().as_secs_f64() * 1_000.0);
        let kind_str = body
            .as_ref()
            .ok()
            .and_then(|body| body.get("type").and_then(Value::as_str));
        let repeated_steer = !self.is_xai()
            && kind_str == Some("response.steer")
            && body.as_ref().ok().is_some_and(|body| {
                body.get("previous_response_id")
                    .and_then(Value::as_str)
                    .is_some_and(|parent| self.successor_for_parent(parent).is_some())
            });
        let is_interrupt = !self.is_xai() && kind_str == Some("response.interrupt");
        let control_without_turn = repeated_steer || is_interrupt;
        let (observer, request_id) = self.lifecycle.websocket_observer(self.request_path());
        let mut auth_info = observer
            .as_ref()
            .map(|_| self.lifecycle.websocket_auth_info(&auth));
        if !control_without_turn
            && let (Some(observer), Some(info)) = (observer.as_ref(), auth_info.take())
        {
            observe_authenticated_frame(observer, info);
            self.lifecycle
                .record_authentication_completed(&auth, observer);
        }
        let result = match body {
            Ok(body) => {
                self.admit_client(
                    auth,
                    frame,
                    body,
                    if control_without_turn {
                        None
                    } else {
                        observer.clone()
                    },
                    &request_id,
                    turn_started,
                    json_parse_ms,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result.as_ref()
            && let Some(observer) = observer.as_ref()
        {
            if let Some(info) = auth_info.take() {
                observe_authenticated_frame(observer, info);
            }
            terminate_error(observer, error);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn admit_client(
        &mut self,
        auth: Authenticated,
        frame: Bytes,
        body: Value,
        observer: Option<LifecycleContext>,
        request_id: &str,
        turn_started: std::time::Instant,
        json_parse_ms: Option<f64>,
    ) -> Result<Option<WebSocketDispatch>, WebSocketError> {
        if self.pinned_upstream_lost() {
            return Err(WebSocketError::new(
                502,
                "upstream_connection_closed",
                "The provider WebSocket connection was closed",
            ));
        }
        let kind = body.get("type").and_then(Value::as_str).ok_or_else(|| {
            WebSocketError::new(
                400,
                "invalid_request_error",
                "WebSocket client message requires a type",
            )
        })?;
        if !self.is_xai() && kind == "response.steer" {
            return self
                .admit_steer(
                    auth,
                    frame,
                    body,
                    observer,
                    request_id,
                    turn_started,
                    json_parse_ms,
                )
                .await;
        }
        if !self.is_xai() && kind == "response.interrupt" {
            return self.admit_interrupt(auth, frame, body);
        }
        if kind != "response.create" {
            let safe_kind = sanitize_client_event_type(kind);
            let message = if safe_kind.is_empty() {
                "Unsupported Responses WebSocket client event".to_owned()
            } else {
                format!("Unsupported Responses WebSocket client event: {safe_kind}")
            };
            return Err(WebSocketError::new(400, "invalid_request_error", message));
        }
        // xAI handles one turn at a time on a single socket. A client field
        // named stream_id does not create another lane or alter its wire bytes.
        let lane = if self.is_xai() {
            None
        } else {
            stream_id(&body)?
        };
        let previous = body
            .get("previous_response_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let owner = previous
            .as_ref()
            .and_then(|id| self.owners.get(id))
            .filter(|owner| !owner.evicted_for_continuation)
            .cloned();
        let request_path = self.request_path();
        let session_oauth = self.is_session_oauth_effective();
        if session_oauth
            && let Some(owner) = owner.as_ref()
            && owner.lane.as_deref() != lane.as_deref()
        {
            if let Some(observer) = observer.as_ref() {
                observe_admission_parsed_frame(observer, request_path, &frame, &body);
            }
            return Err(WebSocketError::new(
                400,
                "previous_response_not_found",
                "The previous response belongs to another WebSocket lane",
            )
            .with_stream(lane.clone()));
        }
        if owner.is_none() && session_oauth && previous.as_deref().is_some_and(|id| !id.is_empty())
        {
            if let Some(observer) = observer.as_ref() {
                observe_admission_parsed_frame(observer, request_path, &frame, &body);
            }
            return Err(WebSocketError::new(
                400,
                "previous_response_not_found",
                "The previous response is not available on this connection",
            )
            .with_stream(lane.clone()));
        }
        if owner
            .as_ref()
            .is_some_and(|owner| owner.principal_id != auth.principal_id())
        {
            if let Some(observer) = observer.as_ref() {
                observe_admission_parsed_frame(observer, request_path, &frame, &body);
            }
            return Err(WebSocketError::new(
                400,
                "previous_response_not_found",
                "The previous response is not owned by this client",
            )
            .with_stream(lane));
        }
        if self.codex_backend
            && let Some(owner_ref) = owner.as_ref()
            && previous.as_deref().is_some_and(|id| !id.is_empty())
            && self
                .lifecycle
                .has_healthy_codex_ws_replacement(
                    &auth,
                    WebSocketIngress {
                        headers: &self.headers,
                        frame: &frame,
                        query: self.query.as_deref(),
                    },
                    &body,
                    owner_ref.upstream_id,
                    &self.session_excluded_upstreams(),
                    true,
                )
                .await
        {
            if let Some(observer) = observer.as_ref() {
                observe_admission_parsed_frame(observer, request_path, &frame, &body);
            }
            tracing::info!(
                request_id,
                owner_upstream_id = %owner_ref.upstream_id,
                previous_response_id = previous.as_deref().unwrap_or(""),
                model = body
                    .get("model")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(""),
                "evicting Codex WebSocket response owner at admission for failover",
            );
            self.evict_upstream_for_failover(owner_ref.upstream_id);
            return Err(WebSocketError::new(
                400,
                "previous_response_not_found",
                "The previous response owner is unavailable; replay full history",
            )
            .with_stream(lane));
        }
        let charge = frame
            .len()
            .saturating_add(json_owned_bytes(&body))
            .saturating_add(std::mem::size_of::<Turn>())
            .saturating_add(lane.as_ref().map_or(0, String::len))
            .saturating_add(previous.as_ref().map_or(0, String::len))
            .saturating_add(auth.principal_id().len())
            .saturating_add(auth.key_id().len())
            .saturating_add(
                body.get("model")
                    .and_then(Value::as_str)
                    .map_or(0, str::len),
            )
            .saturating_add(
                body.get("service_tier")
                    .and_then(Value::as_str)
                    .map_or(0, str::len),
            );
        self.check_admission(&lane, charge)?;

        // A required tool result is an explicit create with its own settings.
        // Retire the never-created successor before reserving this explicit one.
        if let Some(parent) = previous.as_ref()
            && let Some(successor) = self.successors.remove(parent)
        {
            let error = WebSocketError::new(
                409,
                "steering_requires_explicit_response",
                "Steering will continue through the explicit response.create",
            );
            self.finish_turn(successor, Some(&error));
        }
        let body = Arc::new(body);
        let routing_owner = match owner.as_ref() {
            Some(owner) if !self.is_xai() && is_prewarm_body(&owner.body) => {
                WebSocketTurnOwner::PrewarmResponse(owner.upstream_id)
            }
            Some(owner) => WebSocketTurnOwner::Response(owner.upstream_id),
            None if let Some((_, upstream_id)) = self.xai_connection => {
                WebSocketTurnOwner::Response(upstream_id)
            }
            None => self
                .session_oauth
                .then_some(self.session_upstream)
                .flatten()
                .map_or(WebSocketTurnOwner::None, WebSocketTurnOwner::SessionHint),
        };
        let session_unpinned = self.session_upstream.is_none();
        let other_turns_active = !self.turns.is_empty();
        let session_excluded = self.session_excluded_upstreams().into_owned();
        let mut prepared = self
            .lifecycle
            .prepare_websocket_turn_with_surface_and_session(
                &auth,
                WebSocketIngress {
                    headers: &self.headers,
                    frame: &frame,
                    query: self.query.as_deref(),
                },
                body.clone(),
                routing_owner,
                observer,
                request_id,
                self.codex_backend,
                self.capability(),
                session_unpinned,
                other_turns_active,
                &session_excluded,
            )
            .await
            .map_err(|error| error.with_stream(lane.clone()))?;
        if let Some(prev_session_upstream) = self.session_upstream
            && prepared
                .candidates
                .first()
                .is_some_and(|candidate| candidate.upstream_id != prev_session_upstream)
            && (matches!(
                prepared.unknown_reasoning_plan,
                WsUnknownReasoningPlan::StrippedUpfront {
                    owner_failover: true,
                    ..
                } | WsUnknownReasoningPlan::PortableOwner { .. }
            ) || prepared.reconciled_body.is_some()
                || !prepared.has_explicit_affinity)
        {
            self.session_upstream = None;
        }
        let owner_failover_fallback = prepared.owner_failover_fallback.take();
        let (body, frame) = prepared.reconciled_body.take().unwrap_or((body, frame));
        let (
            body,
            frame,
            unknown_reasoning_retry,
            pending_affinity_keys,
            deferred_unestablished,
            owner_failover_replacement,
            owner_failover_requires_api_key,
        ) = match std::mem::replace(
            &mut prepared.unknown_reasoning_plan,
            WsUnknownReasoningPlan::None,
        ) {
            WsUnknownReasoningPlan::None => (body, frame, None, Vec::new(), None, false, false),
            WsUnknownReasoningPlan::StrippedUpfront {
                body: stripped_body,
                frame: stripped_frame,
                owner_failover,
                requires_api_key,
            } => (
                stripped_body,
                stripped_frame,
                None,
                Vec::new(),
                None,
                owner_failover,
                requires_api_key,
            ),
            WsUnknownReasoningPlan::RetryStripAll { unknown_keys } => (
                body,
                frame,
                Some(WsUnknownReasoningRetry::All),
                unknown_keys,
                None,
                false,
                false,
            ),
            WsUnknownReasoningPlan::DeferredUnestablished { unknown_keys } => {
                let original_bytes = frame.len().saturating_add(json_owned_bytes(&body));
                (
                    body.clone(),
                    frame.clone(),
                    None,
                    Vec::new(),
                    Some(DeferredUnestablishedReasoning {
                        original_body: body,
                        original_frame: frame,
                        original_bytes,
                        stripped_extra_bytes: 0,
                        unknown_keys,
                        currently_stripped: false,
                    }),
                    false,
                    false,
                )
            }
            WsUnknownReasoningPlan::RetryStripPending {
                pending_digests,
                pending_keys,
            } => (
                body,
                frame,
                Some(WsUnknownReasoningRetry::Pending(pending_digests)),
                pending_keys,
                None,
                false,
                false,
            ),
            WsUnknownReasoningPlan::PortableOwner {
                retry_digests,
                pending_keys,
                replacement,
            } => (
                body,
                frame,
                Some(retry_digests.map_or(
                    WsUnknownReasoningRetry::PortablePeer,
                    WsUnknownReasoningRetry::Pending,
                )),
                pending_keys,
                None,
                replacement,
                false,
            ),
        };
        let initial_service_tier = body
            .get("service_tier")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let body_charged_bytes = json_owned_bytes(&body);
        let actual_charge = frame
            .len()
            .saturating_add(body_charged_bytes)
            .saturating_add(std::mem::size_of::<Turn>())
            .saturating_add(lane.as_ref().map_or(0, String::len))
            .saturating_add(previous.as_ref().map_or(0, String::len))
            .saturating_add(auth.principal_id().len())
            .saturating_add(auth.key_id().len())
            .saturating_add(
                body.get("model")
                    .and_then(Value::as_str)
                    .map_or(0, str::len),
            )
            .saturating_add(sent_service_tier_bytes(initial_service_tier.as_deref()));
        let charge = actual_charge;
        if let Some(stream_id) = lane.as_deref() {
            prepared.span.record("cc_lb.responses.stream_id", stream_id);
        }
        let mut setup_timings = prepared.setup_timings;
        if json_parse_ms.is_some() {
            setup_timings.json_parse_ms = json_parse_ms;
        }
        let metrics = ResponsesStreamMetrics::new_with_setup(
            turn_started,
            Some(duration_to_ms(turn_started.elapsed())),
            setup_timings,
        );
        self.next_turn_id = self.next_turn_id.checked_add(1).ok_or_else(|| {
            WebSocketError::new(
                503,
                "overloaded_error",
                "WebSocket turn identifier space is exhausted",
            )
            .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
        })?;
        let turn_id = self.next_turn_id;
        let initial_selected_upstream_id = Some(prepared.route_info.upstream_id);
        let candidate_oauth = prepared
            .candidates
            .iter()
            .map(|candidate| (candidate.upstream_id, candidate.socket_per_lane))
            .collect();
        self.used_bytes = self.used_bytes.saturating_add(charge);
        let all_candidates_oauth = !prepared.candidates.is_empty()
            && prepared
                .candidates
                .iter()
                .all(|candidate| candidate.socket_per_lane);
        self.turns.insert(
            turn_id,
            Turn {
                auth,
                prepared,
                prepared_signers: HashMap::new(),
                initial_selected_upstream_id,
                candidate_oauth,
                body,
                frame,
                lane: lane.clone(),
                connection_id: owner.as_ref().map(|owner| owner.connection_id),
                upstream_id: owner.as_ref().map(|owner| owner.upstream_id),
                pinned: owner
                    .as_ref()
                    .map(|owner| (owner.connection_id, owner.upstream_id)),
                response_id: None,
                previous_response_id: previous,
                steer_parent: None,
                attempted: false,
                attempt_num: 0,
                steer_submissions: 0,
                accepted_steers: HashSet::new(),
                sent: false,
                controls: VecDeque::new(),
                charged_bytes: charge,
                body_charged_bytes,
                usage: None,
                usage_complete: false,
                incomplete_reason: None,
                plugin_request: None,
                sent_service_tier: initial_service_tier,
                echo_metadata: None,
                metrics,
                funding_ambiguous: false,
                matched_funding: None,
                matched_funding_response_id: None,
                response_created: false,
                output_recorded: false,
                overload_recorded: false,
                provider_frame_forwarded: false,
                unknown_reasoning_retry,
                unknown_reasoning_retried: false,
                pending_affinity_keys,
                deferred_unestablished,
                has_any_oauth_candidate: false,
                all_candidates_oauth,
                admitted_session_upstream: self.session_upstream,
                owner_failover_replacement,
                owner_failover_requires_api_key,
                owner_failover_fallback,
                live_failover_candidates: Vec::new(),
                suppressed_failover_error: None,
                rate_limit_epoch: self
                    .lifecycle
                    .upstream_availability()
                    .current_rate_limit_epoch(),
            },
        );
        if !self.lanes.contains_key(&lane) {
            self.used_bytes = self.used_bytes.saturating_add(lane_bytes(&lane));
        }
        let lane_state = self.lanes.entry(lane).or_default();
        lane_state.queued.push_back(turn_id);
        if lane_state.active.is_none() {
            let next = lane_state
                .queued
                .pop_front()
                .expect("newly queued turn exists");
            lane_state.active = Some(next);
            match self.try_dispatch(next) {
                Ok(dispatched) => Ok(dispatched),
                Err(error) => {
                    self.finish_turn(next, Some(&error));
                    Err(error)
                }
            }
        } else {
            Ok(None)
        }
    }

    fn check_admission(&self, lane: &Option<String>, bytes: usize) -> Result<(), WebSocketError> {
        let lane_bytes = if self.lanes.contains_key(lane) {
            0
        } else {
            std::mem::size_of::<Lane>().saturating_add(lane.as_ref().map_or(0, String::len))
        };
        if self.slot_cap == 0
            || self.turns.len() >= self.slot_cap
            || (!self.lanes.contains_key(lane) && self.lanes.len() >= self.slot_cap)
            || bytes.saturating_add(lane_bytes) > self.byte_cap.saturating_sub(self.used_bytes)
        {
            return Err(WebSocketError::new(
                503,
                "overloaded_error",
                "WebSocket session admission budget is full",
            )
            .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
            .with_stream(lane.clone()));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn admit_steer(
        &mut self,
        auth: Authenticated,
        frame: Bytes,
        control: Value,
        observer: Option<LifecycleContext>,
        request_id: &str,
        turn_started: std::time::Instant,
        json_parse_ms: Option<f64>,
    ) -> Result<Option<WebSocketDispatch>, WebSocketError> {
        let parent = control
            .get("previous_response_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                WebSocketError::new(
                    400,
                    "invalid_request_error",
                    "response.steer requires previous_response_id",
                )
            })?
            .to_owned();
        let owner = self
            .owners
            .get(&parent)
            .filter(|owner| !owner.evicted_for_continuation)
            .cloned()
            .ok_or_else(|| {
                WebSocketError::new(
                    400,
                    "response_not_found",
                    "The steering target is not available on this WebSocket connection",
                )
            })?;
        if owner.principal_id != auth.principal_id() {
            return Err(WebSocketError::new(
                400,
                "response_not_found",
                "The steering target is not owned by this client",
            ));
        }
        let lane = owner.lane.clone();
        if let Some(successor) = self.successor_for_parent(&parent) {
            let Some(turn) = self.turns.get_mut(&successor) else {
                return Err(WebSocketError::new(
                    502,
                    "invalid_upstream_response",
                    "Steering successor ownership is unavailable",
                ));
            };
            let charge = queued_control_bytes(&frame);
            if charge > self.byte_cap.saturating_sub(self.used_bytes)
                || (!turn.sent && self.control_slots >= self.slot_cap)
            {
                return Err(WebSocketError::new(
                    503,
                    "overloaded_error",
                    "WebSocket steering budget is full",
                )
                .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                .with_stream(lane));
            }
            turn.steer_submissions = turn.steer_submissions.saturating_add(1);
            // Multiple controls now share this successor and the upstream response
            // frames cannot attribute which control committed it, so clear any
            // earlier control's sent tier fallback.
            if let Some(stale_tier) = turn.sent_service_tier.take() {
                let released = sent_service_tier_bytes(Some(&stale_tier)).min(turn.charged_bytes);
                self.used_bytes = self.used_bytes.saturating_sub(released);
                turn.charged_bytes = turn.charged_bytes.saturating_sub(released);
            }
            if !turn.sent {
                self.control_slots += 1;
                self.used_bytes = self.used_bytes.saturating_add(charge);
                turn.charged_bytes = turn.charged_bytes.saturating_add(charge);
                turn.controls.push_back(frame);
                return Ok(None);
            }
            return Ok(Some(WebSocketDispatch {
                turn_id: successor,
                frame,
                connection_id: Some(owner.connection_id),
                candidates: Vec::new(),
                stream_id: lane,
                control: false,
                prefer_api_key_on_final_attempt: false,
                has_explicit_affinity: false,
                is_failover_recovery: false,
                is_prewarm: false,
            }));
        }
        let body = owner.body.clone();
        let initial_service_tier = control
            .get("service_tier")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let charge = frame
            .len()
            .saturating_add(std::mem::size_of::<Turn>())
            .saturating_add(parent.len().saturating_mul(3))
            .saturating_add(lane.as_ref().map_or(0, String::len))
            .saturating_add(auth.principal_id().len())
            .saturating_add(auth.key_id().len())
            .saturating_add(sent_service_tier_bytes(initial_service_tier.as_deref()));
        self.check_admission(&lane, charge)?;
        let prepared = self
            .lifecycle
            .prepare_websocket_turn_with_input_floor(
                &auth,
                WebSocketIngress {
                    headers: &self.headers,
                    frame: &frame,
                    query: self.query.as_deref(),
                },
                body.clone(),
                WebSocketTurnOwner::Response(owner.upstream_id),
                observer,
                request_id,
                self.codex_backend,
                owner.input_tokens_estimate,
            )
            .await
            .map_err(|error| error.with_stream(lane.clone()))?;
        if let Some(stream_id) = lane.as_deref() {
            prepared.span.record("cc_lb.responses.stream_id", stream_id);
        }
        let mut setup_timings = prepared.setup_timings;
        if json_parse_ms.is_some() {
            setup_timings.json_parse_ms = json_parse_ms;
        }
        let metrics = ResponsesStreamMetrics::new_with_setup(
            turn_started,
            Some(duration_to_ms(turn_started.elapsed())),
            setup_timings,
        );
        self.next_turn_id = self.next_turn_id.checked_add(1).ok_or_else(|| {
            WebSocketError::new(
                503,
                "overloaded_error",
                "WebSocket turn identifier space is exhausted",
            )
            .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
        })?;
        let turn_id = self.next_turn_id;
        let initial_selected_upstream_id = Some(prepared.route_info.upstream_id);
        let candidate_oauth = prepared
            .candidates
            .iter()
            .map(|candidate| (candidate.upstream_id, candidate.socket_per_lane))
            .collect();
        self.used_bytes = self.used_bytes.saturating_add(charge);
        let all_candidates_oauth = !prepared.candidates.is_empty()
            && prepared
                .candidates
                .iter()
                .all(|candidate| candidate.socket_per_lane);
        self.successors.insert(parent.clone(), turn_id);
        self.turns.insert(
            turn_id,
            Turn {
                auth,
                prepared,
                prepared_signers: HashMap::new(),
                initial_selected_upstream_id,
                candidate_oauth,
                body,
                frame,
                lane: lane.clone(),
                connection_id: Some(owner.connection_id),
                upstream_id: Some(owner.upstream_id),
                response_id: None,
                pinned: Some((owner.connection_id, owner.upstream_id)),
                previous_response_id: Some(parent.clone()),
                steer_parent: Some(parent),
                attempted: false,
                attempt_num: 0,
                steer_submissions: 1,
                accepted_steers: HashSet::new(),
                sent: false,
                controls: VecDeque::new(),
                charged_bytes: charge,
                body_charged_bytes: 0,
                usage: None,
                usage_complete: false,
                incomplete_reason: None,
                plugin_request: None,
                sent_service_tier: initial_service_tier,
                echo_metadata: None,
                metrics,
                funding_ambiguous: false,
                matched_funding: None,
                matched_funding_response_id: None,
                response_created: false,
                output_recorded: false,
                overload_recorded: false,
                provider_frame_forwarded: false,
                unknown_reasoning_retry: None,
                unknown_reasoning_retried: false,
                pending_affinity_keys: Vec::new(),
                deferred_unestablished: None,
                has_any_oauth_candidate: false,
                all_candidates_oauth,
                admitted_session_upstream: self.session_upstream,
                owner_failover_replacement: false,
                owner_failover_requires_api_key: false,
                owner_failover_fallback: None,
                live_failover_candidates: Vec::new(),
                suppressed_failover_error: None,
                rate_limit_epoch: self
                    .lifecycle
                    .upstream_availability()
                    .current_rate_limit_epoch(),
            },
        );
        let lane_state = self.lanes.entry(lane).or_default();
        match lane_state.active {
            None => {
                lane_state.active = Some(turn_id);
                Ok(self.dispatch(turn_id))
            }
            Some(active) if active == owner.turn_id => Ok(self.dispatch(turn_id)),
            Some(_) => {
                lane_state.queued.push_back(turn_id);
                Ok(None)
            }
        }
    }

    /// Admit a `response.interrupt` control frame for an already-owned response
    /// without starting a new turn or failing over across connections.
    fn admit_interrupt(
        &self,
        auth: Authenticated,
        frame: Bytes,
        control: Value,
    ) -> Result<Option<WebSocketDispatch>, WebSocketError> {
        let requested_lane = stream_id(&control)?;
        let response_id = control
            .get("response_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                WebSocketError::new(
                    400,
                    "invalid_request_error",
                    "response.interrupt requires response_id",
                )
                .with_stream(requested_lane.clone())
            })?;
        let owner = self.owners.get(response_id).cloned().ok_or_else(|| {
            WebSocketError::new(
                400,
                "response_not_found",
                "The interrupt target is not available on this WebSocket connection",
            )
            .with_stream(requested_lane.clone())
        })?;
        if requested_lane.is_some() && requested_lane != owner.lane {
            return Err(WebSocketError::new(
                400,
                "response_not_found",
                "The interrupt target belongs to another WebSocket lane",
            )
            .with_stream(requested_lane));
        }
        if owner.principal_id != auth.principal_id() {
            return Err(WebSocketError::new(
                400,
                "response_not_found",
                "The interrupt target is not owned by this client",
            )
            .with_stream(owner.lane));
        }
        if self.connections.get(&owner.connection_id) != Some(&owner.upstream_id) {
            return Err(WebSocketError::new(
                400,
                "response_not_found",
                "The interrupt target connection is no longer available",
            )
            .with_stream(owner.lane));
        }
        Ok(Some(WebSocketDispatch {
            turn_id: owner.turn_id,
            frame,
            connection_id: Some(owner.connection_id),
            candidates: Vec::new(),
            stream_id: owner.lane,
            control: true,
            prefer_api_key_on_final_attempt: false,
            has_explicit_affinity: false,
            is_failover_recovery: false,
            is_prewarm: false,
        }))
    }

    fn apply_unestablished_reasoning(
        &mut self,
        turn_id: u64,
        pinned_to_single_owner: bool,
    ) -> Result<Option<Bytes>, WebSocketError> {
        let Some((currently_stripped, turn_lane)) = self.turns.get(&turn_id).and_then(|turn| {
            turn.deferred_unestablished
                .as_ref()
                .map(|deferred| (deferred.currently_stripped, turn.lane.clone()))
        }) else {
            return Ok(None);
        };
        if !pinned_to_single_owner {
            if !currently_stripped {
                let (
                    stripped_body,
                    stripped_frame,
                    stripped_bytes,
                    next_tier,
                    next_tier_bytes,
                    old_plugin_and_tier,
                ) = {
                    let Some(turn) = self.turns.get(&turn_id) else {
                        return Ok(None);
                    };
                    let Some(deferred) = turn.deferred_unestablished.as_ref() else {
                        return Ok(None);
                    };
                    let Some(stripped) =
                        strip_openai_reasoning_encrypted_items(&deferred.original_body, None)
                    else {
                        return Ok(None);
                    };
                    let Ok(bytes) = serde_json::to_vec(&stripped) else {
                        return Ok(None);
                    };
                    let next_tier = stripped
                        .get("service_tier")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let next_tier_bytes = sent_service_tier_bytes(next_tier.as_deref());
                    let stripped_body = Arc::new(stripped);
                    let stripped_frame = Bytes::from(bytes);
                    let stripped_bytes = stripped_frame
                        .len()
                        .saturating_add(json_owned_bytes(&stripped_body));
                    let old_plugin_and_tier = turn
                        .shaped_frame_bytes()
                        .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref()));
                    (
                        stripped_body,
                        stripped_frame,
                        stripped_bytes,
                        next_tier,
                        next_tier_bytes,
                        old_plugin_and_tier,
                    )
                };
                if stripped_bytes.saturating_add(next_tier_bytes)
                    > self
                        .byte_cap
                        .saturating_sub(self.used_bytes)
                        .saturating_add(old_plugin_and_tier)
                {
                    return Err(WebSocketError::new(
                        503,
                        "overloaded_error",
                        "Stripped WebSocket frame exceeds the session budget",
                    )
                    .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                    .with_stream(turn_lane));
                }
                let Some(turn) = self.turns.get_mut(&turn_id) else {
                    return Ok(None);
                };
                turn.plugin_request = None;
                let added_charge = stripped_bytes.saturating_add(next_tier_bytes);
                let released_charge = old_plugin_and_tier.min(turn.charged_bytes);
                self.used_bytes = self
                    .used_bytes
                    .saturating_sub(released_charge)
                    .saturating_add(added_charge);
                turn.charged_bytes = turn
                    .charged_bytes
                    .saturating_sub(released_charge)
                    .saturating_add(added_charge);
                turn.body_charged_bytes = json_owned_bytes(&stripped_body);
                turn.body = stripped_body;
                turn.frame = stripped_frame;
                turn.sent_service_tier = next_tier;
                if let Some(deferred) = turn.deferred_unestablished.as_mut() {
                    deferred.currently_stripped = true;
                    deferred.stripped_extra_bytes = stripped_bytes;
                }
            }
            let Some(turn) = self.turns.get_mut(&turn_id) else {
                return Ok(None);
            };
            turn.unknown_reasoning_retry = None;
            turn.pending_affinity_keys.clear();
            return Ok(Some(turn.frame.clone()));
        }
        if currently_stripped {
            let (
                old_plugin_and_tier,
                stripped_extra,
                restored_tier,
                restored_tier_bytes,
                turn_lane,
            ) = {
                let Some(turn) = self.turns.get(&turn_id) else {
                    return Ok(None);
                };
                let old_plugin_and_tier = turn
                    .shaped_frame_bytes()
                    .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref()));
                let (stripped_extra, restored_tier) = turn
                    .deferred_unestablished
                    .as_ref()
                    .map(|deferred| {
                        (
                            deferred.stripped_extra_bytes,
                            deferred
                                .original_body
                                .get("service_tier")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        )
                    })
                    .unwrap_or((0, None));
                let restored_tier_bytes = sent_service_tier_bytes(restored_tier.as_deref());
                (
                    old_plugin_and_tier,
                    stripped_extra,
                    restored_tier,
                    restored_tier_bytes,
                    turn.lane.clone(),
                )
            };
            if restored_tier_bytes
                > self
                    .byte_cap
                    .saturating_sub(self.used_bytes)
                    .saturating_add(old_plugin_and_tier)
                    .saturating_add(stripped_extra)
            {
                return Err(WebSocketError::new(
                    503,
                    "overloaded_error",
                    "Restored WebSocket frame exceeds the session budget",
                )
                .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                .with_stream(turn_lane));
            }
            let Some(turn) = self.turns.get_mut(&turn_id) else {
                return Ok(None);
            };
            turn.plugin_request = None;
            if let Some(deferred) = turn.deferred_unestablished.as_mut() {
                deferred.stripped_extra_bytes = 0;
                turn.body_charged_bytes = json_owned_bytes(&deferred.original_body);
                turn.body = Arc::clone(&deferred.original_body);
                turn.frame = deferred.original_frame.clone();
                deferred.currently_stripped = false;
            }
            turn.sent_service_tier = restored_tier;
            let total_released = old_plugin_and_tier
                .saturating_add(stripped_extra)
                .min(turn.charged_bytes);
            self.used_bytes = self
                .used_bytes
                .saturating_sub(total_released)
                .saturating_add(restored_tier_bytes);
            turn.charged_bytes = turn
                .charged_bytes
                .saturating_sub(total_released)
                .saturating_add(restored_tier_bytes);
        }
        let Some(turn) = self.turns.get_mut(&turn_id) else {
            return Ok(None);
        };
        if let Some(deferred) = turn.deferred_unestablished.as_ref() {
            turn.unknown_reasoning_retry = Some(WsUnknownReasoningRetry::All);
            turn.pending_affinity_keys = deferred.unknown_keys.clone();
        }
        Ok(Some(turn.frame.clone()))
    }

    /// Resolve any deferred unestablished encrypted-reasoning plan once the
    /// final candidate selection decides between stripping (failover / API-key)
    /// and verbatim preservation with `RetryStripAll` (pinned single owner).
    pub fn finalize_dispatch_reasoning(
        &mut self,
        dispatch: &mut WebSocketDispatch,
        pinned_to_single_owner: bool,
    ) -> Result<(), WebSocketError> {
        if dispatch.control {
            return Ok(());
        }
        if let Some(frame) =
            self.apply_unestablished_reasoning(dispatch.turn_id, pinned_to_single_owner)?
        {
            dispatch.frame = frame;
        }
        Ok(())
    }

    fn try_dispatch(&mut self, turn_id: u64) -> Result<Option<WebSocketDispatch>, WebSocketError> {
        self.dispatch_inner(turn_id, true)
    }

    fn dispatch(&mut self, turn_id: u64) -> Option<WebSocketDispatch> {
        self.dispatch_inner(turn_id, false).ok().flatten()
    }

    fn dispatch_inner(
        &mut self,
        turn_id: u64,
        fail_on_budget: bool,
    ) -> Result<Option<WebSocketDispatch>, WebSocketError> {
        if let Some((connection_id, upstream_id)) = self.xai_connection
            && let Some(turn) = self.turns.get_mut(&turn_id)
        {
            // Turns queued before the first upstream handshake must also use the
            // original socket. Revalidation checks their request against its owner.
            turn.pinned = Some((connection_id, upstream_id));
            turn.connection_id = Some(connection_id);
            return Ok(Some(WebSocketDispatch {
                turn_id,
                frame: turn.frame.clone(),
                connection_id: Some(connection_id),
                has_explicit_affinity: true,
                candidates: Vec::new(),
                stream_id: None,
                control: false,
                prefer_api_key_on_final_attempt: false,
                is_failover_recovery: false,
                is_prewarm: false,
            }));
        }
        let Some((should_reapply_pin, turn_lane, has_explicit_affinity)) =
            self.turns.get(&turn_id).map(|turn| {
                (
                    self.session_oauth
                        && turn.pinned.is_none()
                        && !turn.prepared.has_explicit_affinity
                        && turn.admitted_session_upstream.is_none()
                        && !turn.owner_failover_replacement
                        && !turn.owner_failover_requires_api_key,
                    turn.lane.clone(),
                    turn.prepared.has_explicit_affinity,
                )
            })
        else {
            return Ok(None);
        };
        let session_owner = should_reapply_pin
            .then_some(self.session_upstream)
            .flatten();
        let owner_fallback = session_owner.and_then(|owner| {
            self.lifecycle
                .websocket_candidate_for_upstream(owner, self.codex_backend)
        });
        let (candidates, current_has_any_oauth_candidate) = {
            let Some(turn) = self.turns.get_mut(&turn_id) else {
                return Ok(None);
            };
            let mut candidates = std::mem::take(&mut turn.prepared.candidates);
            if let Some(owner) = session_owner {
                let existing_pos = candidates
                    .iter()
                    .position(|candidate| candidate.upstream_id == owner);
                let owner_cand = existing_pos
                    .map(|pos| candidates.remove(pos))
                    .or(owner_fallback);
                if let Some(ref owner_cand) = owner_cand {
                    turn.candidate_oauth
                        .insert(owner, owner_cand.socket_per_lane);
                    turn.initial_selected_upstream_id = Some(owner);
                }
                if !is_prewarm_body(&turn.body) {
                    candidates.clear();
                    if let Some(owner_cand) = owner_cand {
                        candidates.push(owner_cand);
                    }
                } else if let Some(owner_cand) = owner_cand {
                    candidates.insert(0, owner_cand);
                }
            }
            let has_any_oauth_candidate = candidates.iter().any(|c| !c.is_api_key);
            turn.has_any_oauth_candidate = has_any_oauth_candidate;
            (candidates, has_any_oauth_candidate)
        };
        let defer_for_other_oauth_owner = current_has_any_oauth_candidate
            && self.session_upstream.is_none()
            && !has_explicit_affinity
            && self.turns.iter().any(|(other_id, other)| {
                *other_id != turn_id
                    && other.lane != turn_lane
                    && self
                        .lanes
                        .get(&other.lane)
                        .is_some_and(|l| l.active == Some(*other_id))
                    && other.upstream_id.is_none()
                    && other.has_any_oauth_candidate
            });
        let live_failover_candidates = {
            let Some(turn) = self.turns.get(&turn_id) else {
                return Ok(None);
            };
            if turn.pinned.is_none() && !turn.prepared.has_explicit_affinity {
                candidates.clone()
            } else {
                Vec::new()
            }
        };
        let reasoning_res = if candidates.len() <= 1 {
            self.apply_unestablished_reasoning(turn_id, true)
        } else if !defer_for_other_oauth_owner {
            self.apply_unestablished_reasoning(turn_id, false)
        } else {
            Ok(None)
        };
        if let Err(error) = reasoning_res
            && fail_on_budget
        {
            return Err(error);
        }
        let is_xai = self.is_xai();
        let Some(turn) = self.turns.get_mut(&turn_id) else {
            return Ok(None);
        };
        if !live_failover_candidates.is_empty() {
            turn.live_failover_candidates = live_failover_candidates;
        }
        let prefer_api_key_on_final_attempt = !self.codex_backend && turn.pinned.is_none();
        let is_prewarm = !is_xai && is_prewarm_body(&turn.body);
        Ok(Some(WebSocketDispatch {
            turn_id,
            frame: turn.frame.clone(),
            connection_id: turn.connection_id,
            candidates,
            stream_id: turn.lane.clone(),
            control: false,
            prefer_api_key_on_final_attempt,
            has_explicit_affinity,
            is_failover_recovery: false,
            is_prewarm,
        }))
    }

    fn reject_exhausted_fallback(turn: &Turn, upstream_id: Uuid) -> bool {
        turn.pinned.is_none()
            && (turn.owner_failover_replacement
                || Some(upstream_id) != turn.initial_selected_upstream_id)
    }

    /// Revalidate an unpinned fallback candidate's fresh quota and routing
    /// eligibility before reusing an existing socket or opening a new one.
    pub async fn validate_fallback_candidate(
        &mut self,
        dispatch: &WebSocketDispatch,
        candidate: &WebSocketCandidate,
    ) -> Result<(), WebSocketError> {
        let (turn_frame, turn_body, reject_exhausted, principal_id, key_id, reservation_active) = {
            let turn = self.turns.get(&dispatch.turn_id).ok_or_else(|| {
                WebSocketError::new(
                    409,
                    "response_not_found",
                    "The admitted response is no longer available",
                )
            })?;
            turn.ensure_credential_eligible(candidate.is_api_key)?;
            let reject_exhausted = Self::reject_exhausted_fallback(turn, candidate.upstream_id);
            if !reject_exhausted {
                return Ok(());
            }
            (
                turn.frame.clone(),
                turn.body.clone(),
                reject_exhausted,
                turn.prepared.principal_id.clone(),
                turn.prepared.key_id.clone(),
                turn.prepared
                    .reservation
                    .as_ref()
                    .is_none_or(|reservation| reservation.is_active()),
            )
        };
        let auth = self.authenticate().await.map_err(|error| {
            WebSocketError::new(
                error.http_status(),
                "authentication_error",
                error.to_string(),
            )
        })?;
        if auth.principal_id() != principal_id || auth.key_id() != key_id {
            return Err(WebSocketError::new(
                401,
                "authentication_error",
                "The client identity changed before connection",
            ));
        }
        if !reservation_active {
            return Err(WebSocketError::new(
                503,
                "reservation_expired",
                "The queued response reservation is no longer active",
            ));
        }
        self.lifecycle
            .validate_websocket_turn_with_policy(
                &auth,
                WebSocketIngress {
                    headers: &self.headers,
                    frame: &turn_frame,
                    query: self.query.as_deref(),
                },
                &turn_body,
                candidate.upstream_id,
                self.codex_backend,
                reject_exhausted,
                self.capability(),
            )
            .await
    }

    /// Return the OAuth upstream currently pinned for this downstream session, if any.
    pub fn session_upstream(&self) -> Option<Uuid> {
        self.session_upstream
    }

    /// Record that `upstream_id` returned a 429/rate-limit rejection during this
    /// WebSocket session so subsequent turns avoid re-selecting it when a healthy
    /// replacement exists.
    pub fn record_session_rate_limited(&mut self, upstream_id: Uuid) {
        self.record_session_rate_limited_with_retry_after(upstream_id, None);
    }

    pub fn record_session_rate_limited_with_retry_after(
        &mut self,
        upstream_id: Uuid,
        retry_after_secs: Option<u64>,
    ) {
        self.session_rate_limited_upstreams.insert(upstream_id);
        self.lifecycle
            .record_ws_rate_limit_cooldown(upstream_id, None, retry_after_secs);
    }

    /// Evict in-session continuation lookups, unsent steer successors, and
    /// session pin state bound to `upstream_id` while preserving live response
    /// attribution for active turns and parked delayed error terminals, and
    /// reclaim `owner_bytes` once owners are unreferenced.
    fn evict_upstream_for_failover(&mut self, upstream_id: Uuid) {
        let mut evicted_ids = Vec::new();
        for (id, owner) in &mut self.owners {
            if owner.upstream_id == upstream_id {
                owner.evicted_for_continuation = true;
                evicted_ids.push(id.clone());
            }
        }
        let evicted_set: HashSet<&str> = evicted_ids.iter().map(String::as_str).collect();
        self.recent
            .retain(|_, resp_id| !evicted_set.contains(resp_id.as_str()));
        let mut pending_unsent_successors = Vec::new();
        for id in &evicted_ids {
            if let Some(successor_id) = self.successors.remove(id)
                && self.turns.get(&successor_id).is_some_and(|turn| !turn.sent)
            {
                pending_unsent_successors.push(successor_id);
            }
        }
        for successor_id in pending_unsent_successors {
            let lane = self
                .turns
                .get(&successor_id)
                .and_then(|turn| turn.lane.clone());
            let error = WebSocketError::new(
                400,
                "previous_response_not_found",
                "The previous response is no longer available",
            )
            .with_stream(lane);
            self.finish_turn(successor_id, Some(&error));
        }
        for id in &evicted_ids {
            self.collect_owner(Some(id));
        }
        self.prune_empty_lanes();
        if self.session_upstream == Some(upstream_id) {
            self.session_upstream = None;
        }
    }

    /// Synchronously prepare plugin request state on the relay loop and return a
    /// self-contained job that performs auth, validation, OAuth token refresh,
    /// and request signing inside the caller's connect task.
    pub fn begin_connection_prepare(
        &mut self,
        dispatch: &WebSocketDispatch,
        candidate: &WebSocketCandidate,
    ) -> Result<PreparedWsConnectJob, WebSocketError> {
        let (
            turn_frame,
            turn_body,
            model,
            reject_exhausted,
            expected_principal_id,
            expected_key_id,
            reservation_id,
            deferred_limit_context,
            observer,
        ) = {
            let turn = self.turns.get(&dispatch.turn_id).ok_or_else(|| {
                WebSocketError::new(
                    409,
                    "response_not_found",
                    "The admitted response is no longer available",
                )
            })?;
            turn.ensure_credential_eligible(candidate.is_api_key)?;
            if turn
                .prepared
                .reservation
                .as_ref()
                .is_some_and(|reservation| !reservation.is_active())
            {
                return Err(WebSocketError::new(
                    503,
                    "reservation_expired",
                    "The queued response reservation is no longer active",
                ));
            }
            (
                turn.frame.clone(),
                turn.body.clone(),
                turn.prepared.model.clone(),
                Self::reject_exhausted_fallback(turn, candidate.upstream_id),
                turn.prepared.principal_id.clone(),
                turn.prepared.key_id.clone(),
                turn.prepared
                    .reservation
                    .as_ref()
                    .map(|reservation| reservation.id().to_owned()),
                turn.prepared.deferred_limit_context.clone(),
                turn.prepared.observer.clone(),
            )
        };
        self.prepare_plugin_request(dispatch.turn_id, candidate.upstream_id)?;
        let (sign_headers, provenance_headers) = self
            .turns
            .get(&dispatch.turn_id)
            .and_then(|turn| turn.plugin_request.as_ref())
            .map_or_else(
                || {
                    let mut fallback = self.headers.clone();
                    self.lifecycle
                        .strip_ingress_headers_with_extra(&mut fallback, &self.strip_proxy_headers);
                    (fallback.clone(), fallback)
                },
                |(_, request)| {
                    let extra_sets: [&[http::HeaderName]; 1] = [&self.strip_proxy_headers];
                    let mut shaped = request.headers.clone();
                    self.lifecycle.strip_configured_proxy_headers_from_ingress(
                        &mut shaped,
                        &request.provenance_headers,
                        &extra_sets,
                    );
                    (shaped, request.provenance_headers.clone())
                },
            );
        Ok(PreparedWsConnectJob {
            lifecycle: self.lifecycle.clone(),
            turn_id: dispatch.turn_id,
            candidate: candidate.clone(),
            model,
            ingress_headers: self.headers.clone(),
            provenance_headers,
            strip_proxy_headers: Arc::clone(&self.strip_proxy_headers),
            sign_headers,
            query: self.query.clone(),
            frame: turn_frame,
            body: turn_body,
            codex_backend: self.codex_backend,
            capability: self.capability(),
            reject_exhausted,
            expected_principal_id,
            expected_key_id,
            reservation_id,
            deferred_limit_context,
            observer,
        })
    }

    /// Record the signer and signing timings produced off the relay loop.
    pub fn record_prepared_signer(
        &mut self,
        turn_id: u64,
        upstream_id: Uuid,
        signer: Arc<dyn Signer>,
        credential_revision: Option<u64>,
        prepare_signer_ms: f64,
        sign_ms: u64,
    ) {
        if let Some(turn) = self.turns.get_mut(&turn_id) {
            turn.metrics.setup_timings.prepare_signer_ms = Some(prepare_signer_ms);
            turn.metrics.sign_ms = Some(sign_ms);
            turn.prepared_signers
                .insert(upstream_id, (signer, credential_revision));
        }
    }

    pub async fn prepare_connection(
        &mut self,
        dispatch: &WebSocketDispatch,
        candidate: &WebSocketCandidate,
    ) -> Result<(Url, HeaderMap), WebSocketError> {
        let job = self.begin_connection_prepare(dispatch, candidate)?;
        let turn_id = job.turn_id();
        let upstream_id = job.upstream_id();
        let signed = job.run().await?;
        self.record_prepared_signer(
            turn_id,
            upstream_id,
            signed.signer,
            signed.credential_revision,
            signed.prepare_signer_ms,
            signed.sign_ms,
        );
        Ok((signed.url, signed.headers))
    }

    fn prepare_plugin_request(
        &mut self,
        turn_id: u64,
        upstream_id: Uuid,
    ) -> Result<(), WebSocketError> {
        let (auth, frame, body, request_id, observer, turn_body_tier, old_charge) = {
            let turn = self.turns.get(&turn_id).ok_or_else(|| {
                WebSocketError::new(
                    409,
                    "response_not_found",
                    "The admitted response is no longer available",
                )
            })?;
            if turn
                .plugin_request
                .as_ref()
                .is_some_and(|(id, _)| *id == upstream_id)
            {
                return Ok(());
            }
            (
                turn.auth.clone(),
                turn.frame.clone(),
                Arc::clone(&turn.body),
                turn.prepared.request_id.clone(),
                turn.prepared.observer.clone(),
                turn.body
                    .get("service_tier")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                turn.shaped_frame_bytes()
                    .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref())),
            )
        };
        let shape_started = std::time::Instant::now();
        let mut sanitized_headers = self.headers.clone();
        self.lifecycle
            .strip_ingress_headers_with_extra(&mut sanitized_headers, &self.strip_proxy_headers);
        let mut request = self.lifecycle.shape_websocket_frame_with_surface(
            &auth,
            WebSocketIngress {
                headers: &sanitized_headers,
                frame: &frame,
                query: self.query.as_deref(),
            },
            upstream_id,
            &request_id,
            observer.as_ref(),
            self.codex_backend,
            &body,
        )?;
        let shape_ms = duration_to_ms(shape_started.elapsed());
        let next_sent_service_tier = match request.as_mut() {
            Some(request) => request.sent_service_tier.take(),
            None => turn_body_tier,
        };
        let new_charge = request
            .as_ref()
            .map_or(0, |request| distinct_frame_bytes(&frame, &request.frame))
            .saturating_add(sent_service_tier_bytes(next_sent_service_tier.as_deref()));
        if new_charge
            > self
                .byte_cap
                .saturating_sub(self.used_bytes)
                .saturating_add(old_charge)
        {
            return Err(WebSocketError::new(
                503,
                "overloaded_error",
                "Shaped WebSocket frame exceeds the session budget",
            )
            .with_origin(WebSocketErrorOrigin::LocalProxyBudget));
        }
        let turn = self.turns.get_mut(&turn_id).expect("turn remains admitted");
        let released = old_charge.min(turn.charged_bytes);
        self.used_bytes = self
            .used_bytes
            .saturating_sub(released)
            .saturating_add(new_charge);
        turn.metrics.shape_ms = Some(shape_ms);
        turn.charged_bytes = turn
            .charged_bytes
            .saturating_sub(released)
            .saturating_add(new_charge);
        turn.prepared.oauth_compat = request.as_ref().is_some_and(|request| request.oauth_compat);
        turn.echo_metadata = request
            .as_mut()
            .and_then(|request| request.echo_metadata.take());
        turn.sent_service_tier = next_sent_service_tier;
        turn.plugin_request = request.map(|request| (upstream_id, request));
        Ok(())
    }

    /// Shape each create once for the actual connection owner. Steering controls
    /// keep their native wire format; their successor retains the response hook.
    pub fn frame_for_send(
        &mut self,
        dispatch: &WebSocketDispatch,
    ) -> Result<Bytes, WebSocketError> {
        if dispatch.control {
            return Ok(dispatch.frame.clone());
        }
        let (upstream_id, steer) = {
            let turn = self.turns.get(&dispatch.turn_id).ok_or_else(|| {
                WebSocketError::new(
                    409,
                    "response_not_found",
                    "The admitted response is no longer available",
                )
            })?;
            (
                turn.upstream_id.ok_or_else(|| {
                    WebSocketError::new(
                        502,
                        "upstream_unavailable",
                        "No upstream owns this dispatch",
                    )
                })?,
                turn.steer_parent.is_some(),
            )
        };
        if steer {
            return Ok(dispatch.frame.clone());
        }
        self.prepare_plugin_request(dispatch.turn_id, upstream_id)?;
        let turn = self
            .turns
            .get(&dispatch.turn_id)
            .expect("turn remains admitted");
        // OpenAI OAuth frames are always shaped (stream_id removed, public
        // rules applied) by `shape_websocket_frame`.
        Ok(turn.plugin_request.as_ref().map_or_else(
            || dispatch.frame.clone(),
            |(_, request)| request.frame.clone(),
        ))
    }

    /// Report whether `connection_id` is currently owned by `upstream_id`.
    pub fn owns_connection(&self, connection_id: u64, upstream_id: Uuid) -> bool {
        self.connections.get(&connection_id) == Some(&upstream_id)
    }
    pub fn assign_connection(
        &mut self,
        turn_id: u64,
        connection_id: u64,
        upstream_id: Uuid,
        upstream_name: &str,
    ) {
        self.connection_lanes
            .entry(connection_id)
            .or_insert_with(|| self.turns.get(&turn_id).and_then(|turn| turn.lane.clone()));
        let is_oauth = self
            .connection_oauth
            .get(&connection_id)
            .copied()
            .or_else(|| {
                self.turns
                    .get(&turn_id)
                    .and_then(|turn| turn.candidate_oauth.get(&upstream_id).copied())
            })
            .or_else(|| self.lifecycle.is_openai_oauth_upstream(upstream_id))
            .unwrap_or_else(|| {
                self.turns
                    .get(&turn_id)
                    .is_some_and(|turn| turn.prepared.oauth_transport)
            });
        let is_prewarm = self
            .turns
            .get(&turn_id)
            .is_some_and(|turn| is_prewarm_body(&turn.body));
        self.connection_oauth
            .entry(connection_id)
            .or_insert(is_oauth);
        if is_oauth {
            if is_prewarm {
                self.session_upstream.get_or_insert(upstream_id);
            } else {
                self.session_upstream = Some(upstream_id);
            }
            self.session_oauth = true;
        }
        self.connections.entry(connection_id).or_insert(upstream_id);
        let is_xai = self.is_xai();
        if is_xai {
            self.xai_connection
                .get_or_insert((connection_id, upstream_id));
        }
        if let Some(turn) = self.turns.get_mut(&turn_id) {
            turn.prepared.oauth_transport = is_oauth;
            turn.prepared.store = turn.prepared.explicit_store.unwrap_or(!is_oauth);
            if let Some((signer, credential_revision)) = turn.prepared_signers.remove(&upstream_id)
                && let std::collections::hash_map::Entry::Vacant(entry) =
                    self.connection_signers.entry(connection_id)
            {
                entry.insert(signer);
                if let Some(revision) = credential_revision {
                    self.connection_credential_revisions
                        .insert(connection_id, revision);
                }
            }
            turn.connection_id = Some(connection_id);
            turn.upstream_id = Some(upstream_id);
            if let Some(context) = turn.prepared.prompt_cache_observation_context.as_mut() {
                context.upstream_id = upstream_id;
            }
            turn.prepared
                .span
                .record("cc_lb.responses.connection_id", connection_id);
            turn.prepared
                .span
                .record("cc_lb.upstream.id", tracing::field::display(upstream_id));
            if turn.prepared.route_info.upstream_id != upstream_id {
                turn.prepared.route_info.upstream_id = upstream_id;
                turn.prepared.route_info.upstream_name = upstream_name.to_owned();
                turn.prepared.route_info.routing_trace = None;
                let upstream_kind = if is_xai {
                    self.lifecycle.xai_websocket_upstream_kind(upstream_id)
                } else if is_oauth {
                    Some("openai_oauth")
                } else {
                    Some("openai_api_key")
                };
                turn.prepared.route_info.upstream_kind = upstream_kind.map(str::to_owned);
                turn.prepared.route_info.route_ms = None;
                turn.prepared.route_info.predicted_cache_read_tokens = None;
                turn.prepared.route_info.matched_v3_cache_key = None;
                turn.prepared.route_info.breakpoint_content_block_index = None;
                turn.prepared.route_info.matched_content_block_index = None;
                turn.prepared.route_info.lookback_distance = None;
                turn.prepared.route_info.predicted_cache_creation_tokens_5m = None;
                turn.prepared.route_info.predicted_cache_creation_tokens_1h = None;
                turn.prepared.route_info.token_estimate_source = None;
                turn.prepared.route_info.cache_value_micros = None;
                turn.prepared.route_info.formula_winner_upstream_id = None;
                turn.prepared.route_info.kept_upstream_id = None;
                turn.prepared.route_info.quota_urgency_5h = None;
                turn.prepared.route_info.quota_urgency_7d = None;
                turn.prepared.route_info.quota_urgency_combined = None;
                turn.prepared.route_info.quota_warning_multiplier = None;
                if let Some(observer) = turn.prepared.observer.as_ref() {
                    observer.emit_lifecycle(LifecycleEvent::RouteCompleted {
                        event_id: observer.event_id().to_owned(),
                        result: Ok(turn.prepared.route_info.clone()),
                        routing_trace: None,
                    });
                }
            }
        }
    }

    /// Read-only pre-send validation for a turn and candidate upstream, suitable
    /// for rechecking fresh quota, auth, and reservation state before committing
    /// connection ownership or session pinning.
    pub async fn validate_candidate_for_send(
        &mut self,
        turn_id: u64,
        upstream_id: Uuid,
        existing_connection_id: Option<u64>,
        has_remaining_candidates: bool,
    ) -> Result<(), WebSocketError> {
        let Some(turn) = self.turns.get(&turn_id) else {
            return Err(WebSocketError::new(
                409,
                "response_not_found",
                "The queued response is no longer available",
            ));
        };
        let auth = self.authenticate().await.map_err(|error| {
            // The already-owned turn reports this authentication failure. Do not
            // construct another observer, which would duplicate the request row.
            WebSocketError::new(
                error.http_status(),
                "authentication_error",
                error.to_string(),
            )
            .with_stream(turn.lane.clone())
        })?;
        if auth.principal_id() != turn.prepared.principal_id
            || auth.key_id() != turn.prepared.key_id
        {
            return Err(WebSocketError::new(
                401,
                "authentication_error",
                "The client identity changed before dispatch",
            )
            .with_stream(turn.lane.clone()));
        }
        if let Some(connection_id) = existing_connection_id
            && self.connections.get(&connection_id) != Some(&upstream_id)
        {
            return Err(WebSocketError::new(
                409,
                "upstream_affinity_unavailable",
                "The selected provider connection is no longer owned by this upstream",
            )
            .with_stream(turn.lane.clone())
            .with_turn_id(turn_id));
        }
        if self.is_xai() {
            if turn.prepared.has_explicit_affinity
                && turn.initial_selected_upstream_id != Some(upstream_id)
            {
                return Err(WebSocketError::new(
                    409,
                    "upstream_affinity_unavailable",
                    "provider state belongs to a different upstream",
                ));
            }
            if !self.lifecycle.is_xai_host_eligible_upstream(upstream_id) {
                return Err(WebSocketError::new(
                    409,
                    "upstream_affinity_unavailable",
                    "the selected xAI upstream is not host-eligible for WebSocket turns",
                )
                .with_stream(turn.lane.clone())
                .with_turn_id(turn_id));
            }
        }
        if turn.pinned.is_some_and(|(connection, upstream)| {
            existing_connection_id.is_some_and(|conn| conn != connection) || upstream_id != upstream
        }) {
            return Err(WebSocketError::new(
                409,
                "upstream_affinity_unavailable",
                "A continuation cannot move to another provider connection",
            )
            .with_stream(turn.lane.clone())
            .with_turn_id(turn_id));
        }
        let is_candidate_oauth = turn
            .candidate_oauth
            .get(&upstream_id)
            .copied()
            .or_else(|| self.lifecycle.is_openai_oauth_upstream(upstream_id))
            .unwrap_or(false);
        turn.ensure_credential_eligible(!is_candidate_oauth)?;
        if self.session_oauth
            && is_candidate_oauth
            && !turn.prepared.has_explicit_affinity
            && turn.admitted_session_upstream.is_none()
            && let Some(owner) = self.session_upstream.filter(|owner| *owner != upstream_id)
        {
            if is_prewarm_body(&turn.body) {
                if self
                    .lifecycle
                    .validate_websocket_turn_with_policy(
                        &auth,
                        WebSocketIngress {
                            headers: &self.headers,
                            frame: &turn.frame,
                            query: self.query.as_deref(),
                        },
                        &turn.body,
                        owner,
                        self.codex_backend,
                        true,
                        self.capability(),
                    )
                    .await
                    .is_ok()
                {
                    return Err(WebSocketError::new(
                        409,
                        "upstream_affinity_unavailable",
                        "The session is pinned to another OAuth account",
                    )
                    .with_stream(turn.lane.clone())
                    .with_turn_id(turn_id));
                }
            } else {
                return Err(WebSocketError::new(
                    409,
                    "upstream_affinity_unavailable",
                    "The session is pinned to another OAuth account",
                )
                .with_stream(turn.lane.clone())
                .with_turn_id(turn_id));
            }
        }
        let reject_exhausted = Self::reject_exhausted_fallback(turn, upstream_id)
            || (turn.pinned.is_none() && has_remaining_candidates);
        self.lifecycle
            .validate_websocket_turn_with_policy(
                &auth,
                WebSocketIngress {
                    headers: &self.headers,
                    frame: &turn.frame,
                    query: self.query.as_deref(),
                },
                &turn.body,
                upstream_id,
                self.codex_backend,
                reject_exhausted,
                self.capability(),
            )
            .await
            .map_err(|error| error.with_stream(turn.lane.clone()))?;
        let turn = self.turns.get(&turn_id).ok_or_else(|| {
            WebSocketError::new(
                409,
                "response_not_found",
                "The admitted response is no longer available",
            )
        })?;
        if turn
            .prepared
            .reservation
            .as_ref()
            .is_some_and(|reservation| !reservation.is_active())
        {
            return Err(WebSocketError::new(
                503,
                "reservation_expired",
                "The queued response reservation is no longer active",
            )
            .with_stream(turn.lane.clone()));
        }
        if let Some((deferred_ctx, turn_body, observer, reservation_id, lane)) = turn
            .prepared
            .deferred_limit_context
            .as_ref()
            .filter(|deferred_ctx| deferred_ctx.needs_resize(upstream_id))
            .map(|deferred_ctx| {
                (
                    deferred_ctx.clone(),
                    Arc::clone(&turn.body),
                    turn.prepared.observer.clone(),
                    turn.prepared
                        .reservation
                        .as_ref()
                        .map(|reservation| reservation.id().to_owned()),
                    turn.lane.clone(),
                )
            })
        {
            let resized = self
                .lifecycle
                .resize_websocket_deferred_limit(
                    &auth,
                    &self.headers,
                    &deferred_ctx,
                    upstream_id,
                    &turn_body,
                    reservation_id.as_deref(),
                    observer.as_ref(),
                )
                .await
                .map_err(|error| error.with_stream(lane))?;
            let turn = self.turns.get_mut(&turn_id).ok_or_else(|| {
                WebSocketError::new(
                    409,
                    "response_not_found",
                    "The admitted response is no longer available",
                )
            })?;
            turn.prepared.prompt_cache_observation_context = resized.cache_context;
            if let Some(deferred) = turn.prepared.deferred_limit_context.as_mut() {
                deferred.reserved_upstream_id = upstream_id;
                if turn.deferred_unestablished.is_none() {
                    deferred.body_resize_pending = false;
                }
            }
        }
        Ok(())
    }

    fn clear_suppressed_failover_error_on_turn(
        used_bytes: &mut usize,
        turn: &mut Turn,
    ) -> Option<SuppressedFailoverError> {
        let suppressed = turn.suppressed_failover_error.take()?;
        let released = suppressed.charged_bytes.min(turn.charged_bytes);
        *used_bytes = used_bytes.saturating_sub(released);
        turn.charged_bytes = turn.charged_bytes.saturating_sub(released);
        Some(suppressed)
    }

    pub fn commit_send_attempt(&mut self, turn_id: u64) {
        let rl_epoch = self
            .lifecycle
            .upstream_availability()
            .current_rate_limit_epoch();
        if let Some(turn) = self.turns.get_mut(&turn_id)
            && !turn.attempted
            && let Some(upstream_id) = turn.upstream_id
        {
            Self::clear_suppressed_failover_error_on_turn(&mut self.used_bytes, turn);
            turn.rate_limit_epoch = rl_epoch;
            turn.attempted = true;
            turn.attempt_num = turn.attempt_num.saturating_add(1);
            turn.funding_ambiguous = false;
            turn.matched_funding = None;
            turn.matched_funding_response_id = None;
            if let Some(deferred) = turn.prepared.deferred_limit_context.as_mut() {
                deferred.reserved_upstream_id = upstream_id;
                deferred.body_resize_pending = false;
            }
            if let Some(deferred) = turn.deferred_unestablished.take()
                && deferred.currently_stripped
            {
                let released = deferred.original_bytes;
                self.used_bytes = self.used_bytes.saturating_sub(released);
                turn.charged_bytes = turn.charged_bytes.saturating_sub(released);
            }
            if let Some(observer) = turn.prepared.observer.as_ref() {
                observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
                    event_id: observer.event_id().to_owned(),
                    attempt_num: turn.attempt_num,
                    upstream_id,
                });
            }
        }
    }

    pub fn mark_failover_replacement_dialed(&mut self, turn_id: u64) {
        if let Some(turn) = self.turns.get_mut(&turn_id) {
            Self::clear_suppressed_failover_error_on_turn(&mut self.used_bytes, turn);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_suppressed_live_failover_error(
        &self,
        connection_id: u64,
        kind: &str,
        value: &Value,
        lane: &Option<String>,
        raw_frame: &Bytes,
        raw_text: bool,
        public_frame: Option<&Bytes>,
        transformed_frames: Option<&[Bytes]>,
    ) -> WebSocketError {
        let signer = self.connection_signers.get(&connection_id).map(Arc::as_ref);
        let (classified, _) = classify_terminal_frame(kind, value, lane, signer);
        let mut suppressed =
            classified.unwrap_or_else(|| native_terminal_error_with_signer(value, lane, signer));
        let outbound_frames: Option<Vec<WebSocketWireFrame>> =
            if let Some(frames) = transformed_frames {
                frames
                    .iter()
                    .all(|bytes| std::str::from_utf8(bytes).is_ok())
                    .then(|| {
                        frames
                            .iter()
                            .cloned()
                            .map(|bytes| WebSocketWireFrame { bytes, text: true })
                            .collect()
                    })
            } else if !self.codex_backend
                && let Some(public) = public_frame
            {
                std::str::from_utf8(public).is_ok().then(|| {
                    vec![WebSocketWireFrame {
                        bytes: public.clone(),
                        text: true,
                    }]
                })
            } else {
                (!raw_text || std::str::from_utf8(raw_frame).is_ok()).then(|| {
                    vec![WebSocketWireFrame {
                        bytes: raw_frame.clone(),
                        text: raw_text,
                    }]
                })
            };
        if let Some(frames) = outbound_frames {
            suppressed = suppressed.with_raw_provider_frames(frames);
        }
        suppressed
    }

    fn record_suppressed_failover_error(
        &mut self,
        turn_id: u64,
        failed_upstream_id: Uuid,
        failed_upstream_name: String,
        previous_session_upstream: Option<Uuid>,
        error: WebSocketError,
        charged_bytes: usize,
    ) {
        let previous_session_upstream =
            previous_session_upstream.filter(|_| self.session_upstream.is_none());
        if let Some(turn) = self.turns.get_mut(&turn_id) {
            Self::clear_suppressed_failover_error_on_turn(&mut self.used_bytes, turn);
            self.used_bytes = self.used_bytes.saturating_add(charged_bytes);
            turn.charged_bytes = turn.charged_bytes.saturating_add(charged_bytes);
            turn.suppressed_failover_error = Some(SuppressedFailoverError {
                error,
                upstream_id: Some(failed_upstream_id),
                upstream_name: failed_upstream_name,
                previous_session_upstream,
                charged_bytes,
            });
        }
    }

    pub async fn validate_send(&mut self, turn_id: u64) -> Result<(), WebSocketError> {
        if self
            .turns
            .get(&turn_id)
            .is_some_and(|turn| turn.deferred_unestablished.is_some())
        {
            self.apply_unestablished_reasoning(turn_id, true)?;
        }
        let Some(turn) = self.turns.get(&turn_id) else {
            return Err(WebSocketError::new(
                409,
                "response_not_found",
                "The queued response is no longer available",
            ));
        };
        let upstream_id = turn.upstream_id.ok_or_else(|| {
            WebSocketError::new(
                502,
                "upstream_unavailable",
                "No upstream owns this dispatch",
            )
        })?;
        let connection_id = turn.connection_id.ok_or_else(|| {
            WebSocketError::new(
                409,
                "upstream_affinity_unavailable",
                "The selected provider connection is no longer owned by this upstream",
            )
            .with_stream(turn.lane.clone())
            .with_turn_id(turn_id)
        })?;
        self.validate_candidate_for_send(turn_id, upstream_id, Some(connection_id), false)
            .await?;
        self.commit_send_attempt(turn_id);
        Ok(())
    }

    pub fn record_dispatch_timings(&mut self, turn_id: u64, timings: ResponsesDispatchTimings) {
        if let Some(turn) = self.turns.get_mut(&turn_id) {
            turn.metrics.record_dispatch_timings(timings);
        }
    }

    pub fn sent(&mut self, turn_id: u64) -> Vec<WebSocketDispatch> {
        let connection = self.turns.get(&turn_id).and_then(|turn| turn.connection_id);
        if let Some(connection) = connection
            && self.turns.iter().any(|(id, turn)| {
                *id != turn_id && turn.sent && turn.connection_id == Some(connection)
            })
        {
            for (id, turn) in &mut self.turns {
                if turn.connection_id == Some(connection) && (*id == turn_id || turn.sent) {
                    turn.funding_ambiguous = true;
                    turn.matched_funding = None;
                    turn.matched_funding_response_id = None;
                    if let Some(observer) = turn.prepared.observer.as_ref() {
                        observer.emit_lifecycle(LifecycleEvent::RequestFundingObserved {
                            event_id: observer.event_id().to_owned(),
                            attempt_num: turn.attempt_num.max(1),
                            funding: None,
                            response_id: turn.response_id.clone(),
                            ambiguous: true,
                        });
                    }
                }
            }
        }
        let Some(turn) = self.turns.get_mut(&turn_id) else {
            return Vec::new();
        };
        turn.sent = true;
        turn.finish_write(&mut self.used_bytes);
        let mut ready = Vec::with_capacity(turn.controls.len());
        while let Some(frame) = turn.controls.pop_front() {
            let charge = queued_control_bytes(&frame);
            self.used_bytes = self.used_bytes.saturating_sub(charge);
            turn.charged_bytes = turn.charged_bytes.saturating_sub(charge);
            self.control_slots = self.control_slots.saturating_sub(1);
            ready.push(WebSocketDispatch {
                turn_id,
                frame,
                connection_id: turn.connection_id,
                candidates: Vec::new(),
                stream_id: turn.lane.clone(),
                control: false,
                prefer_api_key_on_final_attempt: false,
                has_explicit_affinity: false,
                is_failover_recovery: false,
                is_prewarm: false,
            });
        }
        ready
    }

    pub fn sent_with_timings(
        &mut self,
        turn_id: u64,
        timings: ResponsesDispatchTimings,
        send_started: std::time::Instant,
    ) -> Vec<WebSocketDispatch> {
        if let Some(turn) = self.turns.get_mut(&turn_id) {
            turn.metrics.mark_sent(timings, send_started);
        }
        self.sent(turn_id)
    }

    pub fn begin_downstream_send(&mut self, connection_id: u64) {
        let now = std::time::Instant::now();
        for turn in self.turns.values_mut() {
            if turn.connection_id == Some(connection_id)
                && turn.sent
                && turn.metrics.relay_started.is_some()
            {
                turn.metrics.io_timing.transition_at(
                    Some(crate::body_io_timing::BodyIoPhase::DownstreamPollGap),
                    now,
                );
            }
        }
    }

    pub fn finish_downstream_send(&mut self, connection_id: u64) {
        let now = std::time::Instant::now();
        for turn in self.turns.values_mut() {
            if turn.connection_id == Some(connection_id)
                && turn.sent
                && turn.metrics.relay_started.is_some()
            {
                turn.metrics
                    .io_timing
                    .transition_at(Some(crate::body_io_timing::BodyIoPhase::Wait), now);
            }
        }
    }

    fn sent_xai_turn(&self, connection_id: u64) -> Option<u64> {
        // xAI can reuse a response ID across continuations. Attribute frames
        // to the serial turn already sent on this connection.
        let turn_id = self.lanes.get(&None)?.active?;
        self.turns
            .get(&turn_id)
            .is_some_and(|turn| turn.connection_id == Some(connection_id) && turn.sent)
            .then_some(turn_id)
    }

    fn resolve_provider_turn_id(
        &self,
        connection_id: u64,
        response_id: Option<&str>,
        parent_response_id: Option<&str>,
        lane: Option<&str>,
        is_error: bool,
    ) -> Option<u64> {
        let mut turn_id = response_id
            .and_then(|id| self.owners.get(id))
            .map(|owner| owner.turn_id);
        if turn_id.is_none() && !is_error {
            let active = self
                .lanes
                .iter()
                .find_map(|(candidate, lane_state)| {
                    (candidate.as_deref() == lane).then_some(lane_state.active)
                })
                .flatten();
            turn_id = parent_response_id
                .and_then(|parent| self.successor_for_parent(parent))
                .or_else(|| {
                    active
                        .and_then(|active| self.turns.get(&active))
                        .and_then(|active| active.response_id.as_deref())
                        .and_then(|parent| self.successor_for_parent(parent))
                })
                .or(active);
        }
        if is_error && turn_id.is_none() {
            turn_id = self
                .lanes
                .iter()
                .find_map(|(candidate, lane_state)| {
                    (candidate.as_deref() == lane).then_some(lane_state.active)
                })
                .flatten()
                .filter(|id| {
                    self.turns
                        .get(id)
                        .is_some_and(|turn| turn.connection_id == Some(connection_id) && turn.sent)
                });
        }
        turn_id
    }

    fn observe_provider_metrics(&mut self, connection_id: u64, frame: &Bytes) -> Option<u64> {
        let (turn_id, lane, response_id) = if self.is_xai() {
            (self.sent_xai_turn(connection_id)?, None, None)
        } else {
            let bounded = |value: Option<sonic_rs::LazyValue<'_>>, max_len| {
                value.and_then(|value| {
                    let value = value.as_str()?;
                    (!value.is_empty() && value.len() <= max_len).then(|| value.to_owned())
                })
            };
            let lane = bounded(sonic_rs::get_from_slice(frame, &["stream_id"]).ok(), 256);
            let response_id = bounded(
                sonic_rs::get_from_slice(frame, &["response", "id"]).ok(),
                512,
            )
            .or_else(|| bounded(sonic_rs::get_from_slice(frame, &["response_id"]).ok(), 512));
            let parent_response_id = bounded(
                sonic_rs::get_from_slice(frame, &["response", "previous_response_id"]).ok(),
                512,
            )
            .or_else(|| {
                bounded(
                    sonic_rs::get_from_slice(frame, &["steer", "previous_response_id"]).ok(),
                    512,
                )
            });
            let is_error = sonic_rs::get_from_slice(frame, &["type"])
                .is_ok_and(|value| value.as_str() == Some("error"));
            if let Some(id) = response_id.as_deref()
                && !self.pending_error_terminals.contains_key(id)
                && !self.turns.values().any(|turn| {
                    turn.connection_id == Some(connection_id)
                        && turn.response_id.as_deref() == Some(id)
                })
                && self.is_retired_terminal(connection_id, &lane, id)
            {
                return None;
            }
            let turn_id = self.resolve_provider_turn_id(
                connection_id,
                response_id.as_deref(),
                parent_response_id.as_deref(),
                lane.as_deref(),
                is_error,
            )?;
            (turn_id, lane, response_id)
        };
        if let Some(turn) = self.turns.get_mut(&turn_id)
            && turn.connection_id == Some(connection_id)
            && turn.sent
        {
            let now = std::time::Instant::now();
            let outcome = turn
                .metrics
                .observe_at(frame, now, self.activity_heartbeat_interval_ms);
            if let Some(observer) = turn.prepared.observer.as_ref() {
                if !turn.metrics.upstream_started_emitted {
                    turn.metrics.upstream_started_emitted = true;
                    observer.set_attempt_bulkhead_wait_ms(turn.metrics.bulkhead_wait_ms);
                    observer.set_attempt_connection_timings(
                        turn.metrics.dns_ms,
                        turn.metrics.connect_ms,
                        turn.metrics.connection_reused,
                    );
                    observer.set_attempt_timings(
                        turn.metrics.shape_ms,
                        turn.metrics.sign_ms,
                        turn.metrics.upstream_ttfb_ms,
                    );
                    observer.emit_lifecycle(LifecycleEvent::UpstreamResponseStarted {
                        event_id: observer.event_id().to_owned(),
                        status: StatusCode::SWITCHING_PROTOCOLS.as_u16(),
                        headers: Default::default(),
                        bulkhead_wait_ms: turn.metrics.bulkhead_wait_ms,
                        dns_ms: turn.metrics.dns_ms,
                        connect_ms: turn.metrics.connect_ms,
                        connection_reused: turn.metrics.connection_reused,
                        shape_ms: turn.metrics.shape_ms,
                        sign_ms: turn.metrics.sign_ms,
                        upstream_ttfb_ms: turn.metrics.upstream_ttfb_ms,
                        observed_at_unix_millis: None,
                        protocol: Some(cc_lb_request_log::RequestProtocol::Websocket),
                    });
                }
                if let Some(first_delta_ms) = outcome.first_content_delta_ms {
                    observer.set_first_content_delta_ms(first_delta_ms);
                }
                if outcome.heartbeat_due {
                    observer.emit_request_activity();
                }
            }
            if response_id.is_some() && response_id == turn.response_id && lane == turn.lane {
                return Some(turn_id);
            }
        } else if let Some(pending) = response_id
            .as_deref()
            .and_then(|id| self.pending_error_terminals.get_mut(id))
            && pending.turn_id == turn_id
            && pending.turn.connection_id == Some(connection_id)
            && pending.turn.sent
        {
            pending.turn.metrics.observe_at(
                frame,
                std::time::Instant::now(),
                self.activity_heartbeat_interval_ms,
            );
        }
        None
    }

    /// Record provider WebSocket keepalive `Ping` activity for active turns on
    /// `connection_id` so long silent pauses with periodic pings still refresh
    /// lifecycle and reservation idle TTLs.
    pub fn observe_provider_ping(&mut self, connection_id: u64) {
        let heartbeat_interval_ms = self.activity_heartbeat_interval_ms;
        for turn in self.turns.values_mut() {
            if turn.connection_id == Some(connection_id) && turn.sent {
                turn.metrics.ping_count = turn.metrics.ping_count.saturating_add(1);
                if turn.metrics.observe_heartbeat_only(heartbeat_interval_ms)
                    && let Some(observer) = turn.prepared.observer.as_ref()
                {
                    observer.emit_request_activity();
                }
            }
        }
    }

    /// Returns whether any WebSocket turn is still open (in-flight or queued
    /// behind an earlier turn in a serialized lane).
    pub fn has_active_turns(&self) -> bool {
        !self.turns.is_empty()
    }

    /// Returns whether `connection_id` currently owns an open turn.
    pub fn connection_has_active_turn(&self, connection_id: u64) -> bool {
        self.turns
            .values()
            .any(|turn| turn.connection_id == Some(connection_id))
    }

    /// Emit throttled activity heartbeats for active turns even when neither
    /// upstream frames nor provider `Ping`s arrive during long silent reasoning.
    pub fn observe_active_turns_heartbeat(&mut self) {
        let heartbeat_interval_ms = self.activity_heartbeat_interval_ms;
        for turn in self.turns.values_mut() {
            if turn.metrics.observe_heartbeat_only(heartbeat_interval_ms)
                && let Some(observer) = turn.prepared.observer.as_ref()
            {
                observer.emit_request_activity();
            }
        }
    }

    pub async fn provider_message(
        &mut self,
        connection_id: u64,
        frame: &Bytes,
    ) -> Result<WebSocketEventResult, WebSocketError> {
        self.provider_message_with_pool(connection_id, frame, &WsRelayPoolSnapshot::default())
            .await
    }

    pub async fn provider_message_with_pool(
        &mut self,
        connection_id: u64,
        frame: &Bytes,
        relay_pool: &WsRelayPoolSnapshot,
    ) -> Result<WebSocketEventResult, WebSocketError> {
        self.provider_message_with_pool_and_opcode(connection_id, frame, true, relay_pool)
            .await
    }

    pub async fn provider_message_with_pool_and_opcode(
        &mut self,
        connection_id: u64,
        frame: &Bytes,
        text: bool,
        relay_pool: &WsRelayPoolSnapshot,
    ) -> Result<WebSocketEventResult, WebSocketError> {
        let is_xai = self.is_xai();
        let public_frame = if is_xai {
            None
        } else {
            self.oauth_public_frame(connection_id, frame)
        };
        let native_frame = self
            .codex_backend
            .then(|| self.native_observation_frame(connection_id, frame));
        let processing_frame = native_frame
            .as_ref()
            .or(public_frame.as_ref())
            .unwrap_or(frame);
        let quota_turn = self.observe_provider_metrics(connection_id, processing_frame);
        if public_frame.as_ref().is_some_and(Bytes::is_empty) {
            return Ok(WebSocketEventResult::default());
        }
        let transformed = self.transform_provider_frame(connection_id, processing_frame);
        let transformed_frames = transformed
            .as_ref()
            .ok()
            .and_then(|(_, frames)| frames.as_deref());
        let mut result = self
            .observe_provider_message(
                connection_id,
                processing_frame,
                frame,
                text,
                public_frame.as_ref(),
                transformed_frames,
                transformed.as_ref().err().map(|boxed| &boxed.1),
                quota_turn,
                relay_pool,
            )
            .await?;
        let mut pending_errors = self.take_pending_errors();
        if !pending_errors.is_empty() {
            pending_errors.append(&mut result.errors);
            result.errors = pending_errors;
        }
        match transformed {
            Ok((_, Some(frames))) => {
                if result.forward {
                    result.forward = false;
                    result.frames = Some(frames);
                }
            }
            Ok((_, None)) => {
                if result.forward
                    && !self.codex_backend
                    && let Some(public_frame) = public_frame
                {
                    result.forward = false;
                    result.frames = Some(vec![public_frame]);
                }
            }
            Err(boxed) => {
                let (target_turn_id, error) = *boxed;
                result.forward = false;
                result.errors.push(error.clone());
                if let Some(turn_id) = target_turn_id
                    && self.turns.contains_key(&turn_id)
                {
                    // A non-terminal transform failure aborts an active response
                    // whose upstream stream is still running; retire the socket
                    // before queued or subsequent turns can collide with late frames.
                    self.finish_turn(turn_id, Some(&error));
                    let closed = self.connection_closed(connection_id, &error.message);
                    result.dispatches.extend(closed.dispatches);
                    result.errors.extend(closed.errors);
                    result.retire_connections.push(connection_id);
                }
            }
        }
        Ok(result)
    }
    fn native_observation_frame(&self, connection_id: u64, frame: &Bytes) -> Bytes {
        if frame.windows(11).any(|w| w == b"\"stream_id\"") {
            return frame.clone();
        }
        let Some(lane) = self
            .connection_lanes
            .get(&connection_id)
            .and_then(Option::as_ref)
        else {
            return frame.clone();
        };
        let Ok(encoded) = serde_json::to_vec(lane) else {
            return frame.clone();
        };
        if frame.first() != Some(&b'{') {
            return frame.clone();
        }
        let mut output = Vec::with_capacity(frame.len() + encoded.len() + 14);
        output.extend_from_slice(b"{\"stream_id\":");
        output.extend_from_slice(&encoded);
        if frame.len() > 1 {
            output.push(b',');
            output.extend_from_slice(&frame[1..]);
        } else {
            output.push(b'}');
        }
        Bytes::from(output)
    }

    fn oauth_public_frame(&self, connection_id: u64, frame: &Bytes) -> Option<Bytes> {
        let frame_response_id = sonic_rs::get_from_slice(frame, &["response", "id"])
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .or_else(|| {
                sonic_rs::get_from_slice(frame, &["response_id"])
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
            });
        let (oauth_transport, oauth_compat, echo_metadata, lane) = if let Some(pending) =
            frame_response_id
                .as_deref()
                .and_then(|id| self.pending_error_terminals.get(id))
                .filter(|pending| pending.turn.connection_id == Some(connection_id))
        {
            (
                pending.turn.prepared.oauth_transport,
                pending.turn.prepared.oauth_compat,
                pending.turn.echo_metadata.as_ref(),
                pending.turn.lane.clone(),
            )
        } else if let Some(owner) = frame_response_id
            .as_deref()
            .and_then(|id| self.owners.get(id))
            .filter(|owner| {
                owner.connection_id == connection_id
                    && matches!(
                        owner.terminal_delivery,
                        TerminalDelivery::ErrorAwaitingResponseFailed { .. }
                    )
            })
        {
            (
                owner.oauth_transport,
                owner.oauth_compat,
                owner.echo_metadata.as_ref(),
                owner.lane.clone(),
            )
        } else {
            let lane = self.connection_lanes.get(&connection_id)?.clone();
            let turn = self.turns.values().find(|turn| {
                turn.connection_id == Some(connection_id) && turn.sent && turn.lane == lane
            })?;
            (
                turn.prepared.oauth_transport,
                turn.prepared.oauth_compat,
                turn.echo_metadata.as_ref(),
                lane,
            )
        };
        if !oauth_transport || self.codex_backend {
            return None;
        }
        if !oauth_compat {
            return lane
                .as_deref()
                .filter(|_| !frame.windows(11).any(|w| w == b"\"stream_id\""))
                .map(|lane| {
                    let encoded = serde_json::to_vec(lane).expect("lane is JSON");
                    let mut output = Vec::with_capacity(frame.len() + encoded.len() + 14);
                    if frame.first() == Some(&b'{') {
                        output.extend_from_slice(b"{\"stream_id\":");
                        output.extend_from_slice(&encoded);
                        if frame.len() > 1 {
                            output.push(b',');
                            output.extend_from_slice(&frame[1..]);
                        } else {
                            output.push(b'}');
                        }
                        Bytes::from(output)
                    } else {
                        frame.clone()
                    }
                });
        }
        let mut value: Value = sonic_rs::from_slice(frame).ok()?;
        if value.get("type").and_then(Value::as_str) == Some("response.metadata") {
            return Some(Bytes::new());
        }
        let mut changed = false;
        if let Some(lane) = lane.as_ref()
            && value.get("stream_id").is_none()
            && let Some(object) = value.as_object_mut()
        {
            object.insert("stream_id".to_owned(), Value::String(lane.clone()));
            changed = true;
        }
        if let Some(metadata) = echo_metadata
            && value.get("response").is_some_and(Value::is_object)
        {
            crate::openai_compat::response::echo_metadata_into(&mut value, metadata);
            changed = true;
        }
        changed
            .then(|| serde_json::to_vec(&value).ok().map(Bytes::from))
            .flatten()
    }

    fn transform_provider_frame(
        &self,
        connection_id: u64,
        frame: &Bytes,
    ) -> TransformProviderFrameResult {
        let has_turn_hook = self.turns.values().any(|turn| {
            turn.connection_id == Some(connection_id)
                && turn.plugin_request.as_ref().is_some_and(|(_, request)| {
                    request
                        .context
                        .effective_sse_event_transform_hook()
                        .is_some()
                })
        });
        let has_pending_hook = self.pending_error_terminals.values().any(|pending| {
            pending.turn.connection_id == Some(connection_id)
                && pending
                    .turn
                    .plugin_request
                    .as_ref()
                    .is_some_and(|(_, request)| {
                        request
                            .context
                            .effective_sse_event_transform_hook()
                            .is_some()
                    })
        });
        if !has_turn_hook && !has_pending_hook {
            return Ok((None, None));
        }
        let lane = sonic_rs::get_from_slice(frame, &["stream_id"])
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned));
        let response_id = sonic_rs::get_from_slice(frame, &["response_id"])
            .ok()
            .or_else(|| sonic_rs::get_from_slice(frame, &["response", "id"]).ok());
        let response_id_str = response_id.as_ref().and_then(|id| id.as_str());
        let terminal_event = sonic_rs::get_from_slice(frame, &["type"]).is_ok_and(|value| {
            matches!(
                value.as_str(),
                Some("response.completed" | "response.failed" | "response.incomplete" | "error")
            )
        });
        if terminal_event
            && let Some(id) = response_id_str
            && !self.pending_error_terminals.contains_key(id)
            && !self.turns.values().any(|turn| {
                turn.connection_id == Some(connection_id) && turn.response_id.as_deref() == Some(id)
            })
            && self.is_retired_terminal(connection_id, &lane, id)
        {
            return Ok((None, None));
        }
        let owned_turn = response_id_str.and_then(|id| self.owners.get(id));
        let (target_turn_id, turn) = match owned_turn {
            Some(owner) => (
                Some(owner.turn_id),
                self.turns.get(&owner.turn_id).or_else(|| {
                    response_id_str
                        .and_then(|id| self.pending_error_terminals.get(id))
                        .filter(|pending| pending.turn_id == owner.turn_id)
                        .map(|pending| &pending.turn)
                }),
            ),
            None => match response_id_str.and_then(|id| self.pending_error_terminals.get(id)) {
                Some(pending) => (Some(pending.turn_id), Some(&pending.turn)),
                None => match self
                    .lanes
                    .get(&lane)
                    .and_then(|lane| lane.active)
                    .or_else(|| {
                        self.is_xai()
                            .then(|| self.sent_xai_turn(connection_id))
                            .flatten()
                    }) {
                    Some(id) => (Some(id), self.turns.get(&id)),
                    None => (None, None),
                },
            },
        };
        let Some(turn) = turn.filter(|turn| turn.connection_id == Some(connection_id) && turn.sent)
        else {
            return Ok((target_turn_id, None));
        };
        let Some((_, request)) = turn.plugin_request.as_ref() else {
            return Ok((target_turn_id, None));
        };
        transform_websocket_event(
            &request.context,
            &turn.prepared.request_id,
            &turn.prepared.model,
            frame,
            self.max_frame_bytes,
        )
        .map(|frames| (target_turn_id, frames))
        .map_err(|error| Box::new((target_turn_id, error.with_stream(lane))))
    }

    #[allow(clippy::too_many_arguments)]
    async fn observe_provider_message(
        &mut self,
        connection_id: u64,
        frame: &Bytes,
        raw_frame: &Bytes,
        raw_text: bool,
        public_frame: Option<&Bytes>,
        transformed_frames: Option<&[Bytes]>,
        transform_error: Option<&WebSocketError>,
        quota_turn: Option<u64>,
        relay_pool: &WsRelayPoolSnapshot,
    ) -> Result<WebSocketEventResult, WebSocketError> {
        // A borrowed lazy discriminator is the only work for deltas. It does
        // not construct a Value, copy payload bytes, or record observations.
        let is_xai = self.is_xai();
        let capability = self.capability();
        let kind = {
            let event_type = sonic_rs::get_from_slice(frame, &["type"]);
            match event_type.as_ref().ok().and_then(|value| value.as_str()) {
                Some("response.created") => "response.created",
                Some("response.queued") => "response.queued",
                Some("response.in_progress") => "response.in_progress",
                Some("response.completed") => "response.completed",
                Some("response.failed") => "response.failed",
                Some("response.incomplete") => "response.incomplete",
                Some("response.output_item.done") => "response.output_item.done",
                Some("error") => "error",
                Some(
                    "api_error"
                    | "websocket_connection_limit_reached"
                    | "previous_response_not_found",
                ) if is_xai => "error",
                Some("response.steer.accepted") => "response.steer.accepted",
                Some("response.steer.pending") => "response.steer.pending",
                Some("response.steer.failed") => "response.steer.failed",
                Some("codex.rate_limits") => {
                    if frame.len() <= self.max_frame_bytes
                        && let Some(upstream_id) = self.connections.get(&connection_id).copied()
                    {
                        let multi_active_on_connection = self
                            .turns
                            .values()
                            .filter(|other| {
                                other.sent && other.connection_id == Some(connection_id)
                            })
                            .take(2)
                            .count()
                            != 1;
                        let matched_turn_id = (!multi_active_on_connection)
                            .then(|| {
                                quota_turn.filter(|id| {
                                    self.turns.get(id).is_some_and(|turn| {
                                        !turn.funding_ambiguous
                                            && turn.response_created
                                            && turn.connection_id == Some(connection_id)
                                    })
                                })
                            })
                            .flatten();
                        let parsed_funding = if matched_turn_id.is_some() {
                            sonic_rs::from_slice::<serde_json::Value>(frame)
                                .ok()
                                .and_then(|value| cc_lb_request_log::codex_ws_frame_funding(&value))
                        } else {
                            None
                        };
                        let (evidence_event_id, evidence_response_id) = if let Some(turn_id) =
                            matched_turn_id
                            && let Some(turn) = self.turns.get_mut(&turn_id)
                            && let Some(response_id) = turn.response_id.clone()
                        {
                            if let Some(inner_funding) = parsed_funding {
                                if inner_funding.is_none() && turn.matched_funding.is_some() {
                                    turn.funding_ambiguous = true;
                                    turn.matched_funding = None;
                                    turn.matched_funding_response_id = None;
                                } else {
                                    turn.matched_funding = inner_funding;
                                    turn.matched_funding_response_id = Some(response_id.clone());
                                }
                                if let Some(observer) = turn.prepared.observer.as_ref() {
                                    observer.record_attempt_funding(
                                        turn.attempt_num.max(1),
                                        turn.matched_funding,
                                        turn.matched_funding_response_id.clone(),
                                    );
                                }
                            }
                            (
                                turn.prepared
                                    .observer
                                    .as_ref()
                                    .map(|observer| observer.event_id().to_owned()),
                                Some(response_id),
                            )
                        } else {
                            (None, None)
                        };
                        let linked_event_id = evidence_event_id
                            .as_deref()
                            .filter(|_| evidence_response_id.is_some());
                        let linked_response_id = evidence_response_id
                            .as_deref()
                            .filter(|_| linked_event_id.is_some());
                        self.lifecycle.observe_websocket_quota_frame(
                            upstream_id,
                            frame.clone(),
                            linked_event_id,
                            linked_response_id,
                        );
                    }
                    return Ok(WebSocketEventResult {
                        forward: true,
                        ..Default::default()
                    });
                }
                Some(_) => {
                    return Ok(WebSocketEventResult {
                        forward: true,
                        ..Default::default()
                    });
                }
                None if is_xai
                    && sonic_rs::get_from_slice(frame, &["error"])
                        .is_ok_and(|error| error.is_object() || error.is_str()) =>
                {
                    // Use the regular turn error path for xAI's typeless nested
                    // or flat error envelope without changing its wire bytes.
                    "error"
                }
                None => {
                    return Err(WebSocketError::new(
                        502,
                        "invalid_upstream_response",
                        if event_type.is_err() {
                            "Upstream WebSocket event has no valid type"
                        } else {
                            "Upstream event type is not a string"
                        },
                    ));
                }
            }
        };
        if frame.len() > self.max_frame_bytes {
            return Err(WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Upstream control exceeds the configured message cap",
            ));
        }
        let value: Value = sonic_rs::from_slice(frame).map_err(|_| {
            WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Upstream control is not valid JSON",
            )
        })?;
        let lane = if is_xai {
            None
        } else {
            stream_id(&value).map_err(|_| {
                WebSocketError::new(
                    502,
                    "invalid_upstream_response",
                    "Upstream control carries an invalid stream_id",
                )
            })?
        };
        if kind == "error"
            && (value.pointer("/error/code").and_then(Value::as_str)
                == Some("websocket_connection_limit_reached")
                || (is_xai
                    && ["type", "code"].iter().any(|key| {
                        value.get(*key).and_then(Value::as_str)
                            == Some("websocket_connection_limit_reached")
                    })))
        {
            return Err(WebSocketError::new(
                400,
                "websocket_connection_limit_reached",
                value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("The provider WebSocket reached its connection limit"),
            ));
        }
        if kind.starts_with("response.steer.") {
            return self.steering_event(connection_id, kind, &value, lane);
        }
        let response = value.get("response");
        let response_id = if is_xai && kind == "error" {
            None
        } else {
            response
                .and_then(|response| response.get("id"))
                .and_then(Value::as_str)
                .or_else(|| value.get("response_id").and_then(Value::as_str))
        };
        let terminal = matches!(
            kind,
            "response.completed" | "response.failed" | "response.incomplete" | "error"
        );
        if terminal && kind != "error" && response_id.is_none() {
            return Err(WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Upstream terminal has no response identity",
            )
            .with_stream(lane));
        }
        if !is_xai
            && terminal
            && let Some(id) = response_id
            && !self.pending_error_terminals.contains_key(id)
            && !self.turns.values().any(|turn| {
                turn.connection_id == Some(connection_id) && turn.response_id.as_deref() == Some(id)
            })
            && self.is_retired_terminal(connection_id, &lane, id)
        {
            return Ok(WebSocketEventResult::default());
        }
        let turn_id = if is_xai {
            self.sent_xai_turn(connection_id)
        } else {
            let parent_response_id = response
                .and_then(|response| response.get("previous_response_id"))
                .and_then(Value::as_str);
            self.resolve_provider_turn_id(
                connection_id,
                response_id,
                parent_response_id,
                lane.as_deref(),
                kind == "error",
            )
        };
        let turn = turn_id.and_then(|id| self.turns.get(&id));
        if turn.is_none()
            && terminal
            && response_id
                .and_then(|id| self.owners.get(id))
                .is_some_and(|owner| {
                    Some(owner.turn_id) == turn_id
                        && owner.connection_id == connection_id
                        && owner.lane == lane
                })
        {
            if kind == "response.failed"
                && let Some(id) = response_id
                && self.pending_error_terminals.contains_key(id)
            {
                // Keep the parked turn registered until affinity binding resolves so
                // cancellation or drain during storage I/O still settles measured usage.
                let is_oauth = self.connection_oauth.get(&connection_id).copied();
                let pending_oauth = self
                    .pending_error_terminals
                    .get(id)
                    .is_some_and(|pending| pending.turn.prepared.oauth_transport);
                let tier_policy = if is_oauth.unwrap_or(pending_oauth) {
                    ServiceTierMergePolicy::OpenaiOauth
                } else {
                    ServiceTierMergePolicy::Standard
                };
                let usage_shape = if is_xai {
                    crate::provider_capability::UsageShape::XaiResponses
                } else {
                    crate::provider_capability::UsageShape::OpenaiResponses
                };
                let usage_update = response.and_then(|resp| {
                    observed_response_usage_for_shape(resp, tier_policy, usage_shape)
                });
                let byte_cap = self.byte_cap;
                let mut usage_overflow: Option<(Box<UsageCounts>, bool)> = None;
                let upstream_result = {
                    let pending = self
                        .pending_error_terminals
                        .get_mut(id)
                        .expect("pending error terminal exists");
                    if let Some(oauth) = is_oauth {
                        pending.turn.prepared.oauth_transport = oauth;
                    }
                    if let Some((mut usage, complete)) = usage_update {
                        if is_oauth.unwrap_or(pending.turn.prepared.oauth_transport) {
                            crate::usage_parser::preserve_prior_openai_oauth_service_tier(
                                pending.turn.usage.as_ref(),
                                &mut usage,
                            );
                        }
                        if let Err(overflow_usage) = update_turn_usage_budget(
                            &mut self.used_bytes,
                            byte_cap,
                            &mut pending.turn,
                            usage,
                            complete,
                        ) {
                            usage_overflow = Some((overflow_usage, complete));
                        }
                    }
                    pending.turn.upstream_id.map(|upstream_id| {
                        let stored = pending.turn.prepared.store
                            && response
                                .and_then(|resp| resp.get("store"))
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                        (pending.turn.auth.clone(), upstream_id, stored)
                    })
                };
                if let Some((overflow_usage, overflow_complete)) = usage_overflow {
                    let mut err = WebSocketError::new(
                        503,
                        "overloaded_error",
                        "WebSocket session buffer capacity exceeded",
                    )
                    .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                    .with_stream(lane)
                    .with_response_id(id);
                    if let Some(owner) = self.owners.get_mut(id) {
                        owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
                    }
                    if let Some(mut pending) = self.pending_error_terminals.remove(id) {
                        err = err.with_turn_id(pending.turn_id);
                        pending.turn.usage = Some(*overflow_usage);
                        pending.turn.usage_complete = overflow_complete;
                        self.settle_turn(pending.turn, Some(&err));
                    }
                    return Err(err);
                }
                if transform_error.is_none()
                    && let Some(resp) = response
                {
                    let (auth, upstream_id, stored) = match upstream_result {
                        Some(tuple) => tuple,
                        None => {
                            let mut err = WebSocketError::new(
                                502,
                                "upstream_unavailable",
                                "Response upstream is unavailable",
                            )
                            .with_stream(lane)
                            .with_response_id(id);
                            if let Some(owner) = self.owners.get_mut(id) {
                                owner.terminal_delivery =
                                    TerminalDelivery::ResponseTerminalDelivered;
                            }
                            if let Some(pending) = self.pending_error_terminals.remove(id) {
                                err = err.with_turn_id(pending.turn_id);
                                self.settle_turn(pending.turn, Some(&err));
                            }
                            return Err(err);
                        }
                    };
                    if let Err(err) = self
                        .lifecycle
                        .bind_websocket_response_with_pending(
                            &auth,
                            upstream_id,
                            resp,
                            None,
                            stored,
                            &[],
                            capability,
                        )
                        .await
                    {
                        let mut err = err.with_stream(lane).with_response_id(id);
                        if let Some(owner) = self.owners.get_mut(id) {
                            owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
                        }
                        if let Some(pending) = self.pending_error_terminals.remove(id) {
                            err = err.with_turn_id(pending.turn_id);
                            self.settle_turn(pending.turn, Some(&err));
                        }
                        return Err(err);
                    }
                }
                if let Some(owner) = self.owners.get_mut(id) {
                    owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
                }
                let pending = self
                    .pending_error_terminals
                    .remove(id)
                    .expect("pending error terminal exists");
                let signer = self.connection_signers.get(&connection_id).map(Arc::as_ref);
                let effective_error = if let Some(error) = transform_error {
                    Some(error.clone())
                } else {
                    let (classified, _) = classify_terminal_frame(kind, &value, &lane, signer);
                    match (pending.error, classified) {
                        (Some(prev), Some(next))
                            if prev.native_code.as_deref() == Some("error")
                                && next.native_code.as_deref() != Some("response.failed") =>
                        {
                            Some(next)
                        }
                        (prev, next) => prev.or(next),
                    }
                };
                self.settle_turn(pending.turn, effective_error.as_ref());
                return Ok(WebSocketEventResult {
                    forward: transform_error.is_none(),
                    ..Default::default()
                });
            }
            return Ok(WebSocketEventResult::default());
        }
        if kind == "error"
            && !turn.is_some_and(|turn| {
                turn.connection_id == Some(connection_id) && turn.lane == lane && turn.sent
            })
        {
            if is_xai {
                return Ok(WebSocketEventResult {
                    forward: true,
                    ..Default::default()
                });
            }
            return Err(WebSocketError::new(
                502,
                "unattributed_upstream_error",
                "The provider reported a connection-level error",
            ));
        }
        let Some(turn_id) = turn_id else {
            // Never open a second settlement from an unowned or replayed id.
            return Err(WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Upstream event cannot be attributed to an admitted response",
            )
            .with_stream(lane));
        };
        let Some(turn) = turn else {
            return Err(WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Upstream response is already terminal",
            )
            .with_stream(lane));
        };
        if turn.connection_id != Some(connection_id) || turn.lane != lane || !turn.sent {
            return Err(WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Upstream response does not match its connection and lane",
            )
            .with_stream(lane));
        }
        // Only retry before any response identity or lifecycle frame (`response.queued`,
        // `response.in_progress`, `response.created`, or other non-terminal output) has
        // been observed/forwarded to the client. Once a response lifecycle frame arrives,
        // `self.owners`, client-visible response identity, and `pending_affinity_keys`
        // have already committed; retrying after that would emit a second response id
        // on the client stream and leave rejected keys bound. Also require explicit status 400
        // so 429/5xx or statusless errors are never swallowed or replayed.
        if kind == "error"
            && value.get("status").and_then(Value::as_u64) == Some(400)
            && transform_error.is_none()
            && turn.can_replay()
            && !turn.unknown_reasoning_retried
            && turn.unknown_reasoning_retry.is_some()
            && is_openai_invalid_encrypted_content_error_value(&value)
            && turn.upstream_id.is_some()
        {
            let only_digests = match turn.unknown_reasoning_retry.as_ref() {
                Some(WsUnknownReasoningRetry::All | WsUnknownReasoningRetry::PortablePeer) => None,
                Some(WsUnknownReasoningRetry::Pending(digests)) => Some(digests),
                None => None,
            };
            if let Some(stripped_body) =
                strip_openai_reasoning_encrypted_items(&turn.body, only_digests)
                && let Ok(stripped_bytes) = serde_json::to_vec(&stripped_body)
            {
                let stripped_frame = Bytes::from(stripped_bytes);
                let stripped_body = Arc::new(stripped_body);
                let next_tier = stripped_body
                    .get("service_tier")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let new_body_bytes = json_owned_bytes(&stripped_body);
                let old_dynamic = turn
                    .frame
                    .len()
                    .saturating_add(turn.body_charged_bytes)
                    .saturating_add(turn.shaped_frame_bytes())
                    .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref()));
                let new_dynamic = stripped_frame
                    .len()
                    .saturating_add(new_body_bytes)
                    .saturating_add(sent_service_tier_bytes(next_tier.as_deref()));
                if new_dynamic
                    <= self
                        .byte_cap
                        .saturating_sub(self.used_bytes)
                        .saturating_add(old_dynamic)
                {
                    let turn = self.turns.get_mut(&turn_id).expect("turn exists");
                    let released = old_dynamic.min(turn.charged_bytes);
                    self.used_bytes = self
                        .used_bytes
                        .saturating_sub(released)
                        .saturating_add(new_dynamic);
                    turn.charged_bytes = turn
                        .charged_bytes
                        .saturating_sub(released)
                        .saturating_add(new_dynamic);
                    turn.body_charged_bytes = new_body_bytes;
                    let original_body = std::mem::replace(&mut turn.body, stripped_body);
                    turn.frame = stripped_frame.clone();
                    turn.plugin_request = None;
                    turn.sent_service_tier = next_tier;
                    turn.echo_metadata = None;
                    turn.sent = false;
                    turn.attempted = false;
                    turn.metrics.reset_for_retry();
                    turn.unknown_reasoning_retried = true;
                    match turn.unknown_reasoning_retry.take() {
                        Some(WsUnknownReasoningRetry::All) => {
                            turn.pending_affinity_keys.clear();
                        }
                        Some(WsUnknownReasoningRetry::PortablePeer) => {
                            let removed = collect_openai_pending_reasoning_digests(
                                ProviderCapability::OpenaiResponses,
                                &original_body,
                                &turn.pending_affinity_keys,
                            );
                            turn.pending_affinity_keys
                                .retain(|key| !removed.contains(&key.value_sha256));
                        }
                        Some(WsUnknownReasoningRetry::Pending(digests)) => {
                            turn.pending_affinity_keys.retain(|key| {
                                !(key.provider == "openai"
                                    && key.kind
                                        == cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId
                                    && digests.contains(&key.value_sha256))
                            });
                        }
                        None => {}
                    }
                    let retry_is_prewarm = self
                        .turns
                        .get(&turn_id)
                        .is_some_and(|t| !self.is_xai() && is_prewarm_body(&t.body));
                    let retry_connection_id = Some(connection_id);
                    let retry_dispatch = WebSocketDispatch {
                        turn_id,
                        frame: stripped_frame,
                        connection_id: retry_connection_id,
                        candidates: Vec::new(),
                        stream_id: lane,
                        control: false,
                        prefer_api_key_on_final_attempt: false,
                        has_explicit_affinity: false,
                        is_failover_recovery: false,
                        is_prewarm: retry_is_prewarm,
                    };
                    return Ok(WebSocketEventResult {
                        forward: false,
                        frames: None,
                        dispatches: vec![retry_dispatch],
                        errors: Vec::new(),
                        ..Default::default()
                    });
                }
            }
        }
        let pre_output_failure = (matches!(kind, "error" | "response.failed")
            && transform_error.is_none()
            && turn.connection_id == Some(connection_id)
            && turn.sent)
            .then(|| {
                let upstream_id = turn.upstream_id?;
                let signer = self.connection_signers.get(&connection_id).map(Arc::as_ref);
                let terminal_err = native_terminal_error_with_signer(&value, &lane, signer);
                // Explicit credential or billing evidence blocks the key even after
                // output was delivered; only a replayable turn may fail over.
                let api_key_stopped = self
                    .connection_credential_revisions
                    .get(&connection_id)
                    .is_some_and(|&revision| {
                        self.lifecycle.record_websocket_api_key_stop_value(
                            upstream_id,
                            revision,
                            &turn.prepared.model,
                            terminal_err.status,
                            &value,
                        )
                    });
                if !turn.can_replay() {
                    return None;
                }
                let classified = crate::error_envelope::classify_provider_error(&value, 502, None);
                let failure = if api_key_stopped {
                    PreOutputFailure::ApiKeyStopped
                } else if classified.is_overload {
                    PreOutputFailure::Overloaded(if matches!(terminal_err.status, 503 | 529) {
                        terminal_err.status
                    } else {
                        503
                    })
                } else if terminal_err.status == 429 {
                    PreOutputFailure::RateLimited
                } else {
                    return None;
                };
                Some((upstream_id, failure))
            })
            .flatten();
        if let Some((failed_upstream_id, failure)) = pre_output_failure {
            match failure {
                PreOutputFailure::RateLimited => {
                    self.session_rate_limited_upstreams
                        .insert(failed_upstream_id);
                    self.lifecycle.record_ws_rate_limit_cooldown(
                        failed_upstream_id,
                        Some(&value),
                        None,
                    );
                }
                PreOutputFailure::Overloaded(failure_status) => {
                    self.record_turn_overload_and_session_exclusion(
                        turn_id,
                        &value,
                        failure_status,
                        is_xai,
                    );
                }
                // The shared stop excludes the key from every later candidate set.
                PreOutputFailure::ApiKeyStopped => {}
            }
            // ADR 0017: xAI WebSockets stay pinned to their first connected
            // upstream; record cooldown for subsequent sessions without
            // entering OpenAI live failover recovery.
            if !is_xai {
                let previous_session_upstream = self.session_upstream;
                let failed_upstream_name = self
                    .turns
                    .get(&turn_id)
                    .map(|turn| turn.prepared.route_info.upstream_name.clone())
                    .unwrap_or_default();
                if let Some((dispatches, recovery_error)) = self
                    .try_recover_codex_previous_response_failover(turn_id, failed_upstream_id)
                    .await
                {
                    let retire_connections = if self.is_connection_idle(connection_id, None) {
                        self.retire_idle_connection(connection_id);
                        vec![connection_id]
                    } else {
                        Vec::new()
                    };
                    return Ok(WebSocketEventResult {
                        forward: false,
                        frames: None,
                        dispatches,
                        errors: vec![recovery_error],
                        retire_connections,
                    });
                }
                let suppressed = self.build_suppressed_live_failover_error(
                    connection_id,
                    kind,
                    &value,
                    &lane,
                    raw_frame,
                    raw_text,
                    public_frame,
                    transformed_frames,
                );
                let suppressed_bytes =
                    suppressed_failover_retained_bytes(&suppressed, &failed_upstream_name);
                let retry_dispatch = if let Some(retry_dispatch) = self
                    .try_owner_reasoning_failover_dispatch(
                        turn_id,
                        failed_upstream_id,
                        Some(connection_id),
                        relay_pool,
                        suppressed_bytes,
                    )
                    .await
                {
                    Some(retry_dispatch)
                } else {
                    self.try_unpinned_live_failover_dispatch(
                        turn_id,
                        failed_upstream_id,
                        Some(connection_id),
                        relay_pool,
                        suppressed_bytes,
                    )
                    .await
                };
                if let Some(retry_dispatch) = retry_dispatch {
                    self.record_suppressed_failover_error(
                        turn_id,
                        failed_upstream_id,
                        failed_upstream_name,
                        previous_session_upstream,
                        suppressed,
                        suppressed_bytes,
                    );
                    let retire_connections = if self.is_connection_idle(connection_id, None) {
                        self.retire_idle_connection(connection_id);
                        vec![connection_id]
                    } else {
                        Vec::new()
                    };
                    return Ok(WebSocketEventResult {
                        forward: false,
                        frames: None,
                        dispatches: vec![retry_dispatch],
                        errors: Vec::new(),
                        retire_connections,
                    });
                }
            }
        }
        let Some(turn) = self.turns.get(&turn_id) else {
            return Ok(WebSocketEventResult::default());
        };
        if let Some(id) = response_id {
            if turn.response_id.as_deref().is_some_and(|bound| bound != id) {
                return Err(WebSocketError::new(
                    502,
                    "invalid_upstream_response",
                    "Upstream changed an admitted response id",
                )
                .with_stream(lane));
            }
            if pre_output_failure.is_none()
                && turn.response_id.is_none()
                && (kind != "error" || response.is_some())
            {
                if !matches!(
                    kind,
                    "response.queued" | "response.created" | "response.in_progress"
                ) {
                    return Err(WebSocketError::new(
                        502,
                        "invalid_upstream_response",
                        "Upstream terminal arrived before response ownership was established",
                    )
                    .with_stream(lane));
                }
                let upstream_id = turn.upstream_id.ok_or_else(|| {
                    WebSocketError::new(
                        502,
                        "upstream_unavailable",
                        "Response upstream is unavailable",
                    )
                })?;
                response.ok_or_else(|| {
                    WebSocketError::new(
                        502,
                        "invalid_upstream_response",
                        "Response identity has no response object",
                    )
                })?;
                // A response identity commits this attempt, even for queued or
                // in-progress events. Reclaim the replay bytes before checking
                // headroom for the owner, not after registering it.
                let turn = self.turns.get_mut(&turn_id).expect("admitted turn");
                turn.finish_replay(&mut self.used_bytes);
                if !is_xai {
                    let principal_id = turn.auth.principal_id().to_owned();
                    let body = turn.body.clone();
                    let oauth_transport = turn.prepared.oauth_transport;
                    let oauth_compat = turn.prepared.oauth_compat;
                    let echo_metadata = turn.echo_metadata.clone();
                    let input_tokens_estimate = turn.prepared.input_tokens_estimate;
                    let previous = turn.previous_response_id.take();
                    self.collect_owner(previous.as_deref());
                    self.bind_owner(
                        id,
                        ResponseOwner {
                            connection_id,
                            upstream_id,
                            turn_id,
                            principal_id,
                            body,
                            lane: lane.clone(),
                            oauth_transport,
                            oauth_compat,
                            echo_metadata,
                            terminal_delivery: TerminalDelivery::None,
                            evicted_for_continuation: false,
                            input_tokens_estimate,
                        },
                        &lane,
                    )?;
                }
                let turn = self
                    .turns
                    .get_mut(&turn_id)
                    .expect("admitted turn remains owned during binding");
                if is_xai {
                    if id.len() > self.byte_cap.saturating_sub(self.used_bytes) {
                        return Err(WebSocketError::new(
                            503,
                            "overloaded_error",
                            "WebSocket session buffer capacity exceeded",
                        )
                        .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                        .with_turn_id(turn_id));
                    }
                    self.used_bytes += id.len();
                    turn.charged_bytes += id.len();
                }
                turn.response_id = Some(id.to_owned());
                if kind == "response.created" {
                    turn.response_created = true;
                }
                turn.prepared.span.record("gen_ai.response.id", id);
                if let Some(parent) = turn.steer_parent.as_ref() {
                    self.successors.remove(parent);
                    let lane = self.lanes.entry(lane.clone()).or_default();
                    if lane.active.is_none() || lane.active == Some(turn_id) {
                        lane.active = Some(turn_id);
                    }
                }
            }
        }
        let is_oauth = self.connection_oauth.get(&connection_id).copied();
        let turn_oauth = self
            .turns
            .get(&turn_id)
            .is_some_and(|turn| is_oauth.unwrap_or(turn.prepared.oauth_transport));
        let tier_policy = if turn_oauth {
            ServiceTierMergePolicy::OpenaiOauth
        } else {
            ServiceTierMergePolicy::Standard
        };
        if let Some(response) = response
            && let Some((mut usage, complete)) =
                observed_response_usage_for_shape(response, tier_policy, capability.usage_shape())
        {
            let byte_cap = self.byte_cap;
            let (usage_overflow, usage_lane, usage_response_id) = {
                let turn = self.turns.get_mut(&turn_id).expect("bound turn exists");
                if let Some(oauth) = is_oauth {
                    turn.prepared.oauth_transport = oauth;
                }
                if is_oauth.unwrap_or(turn.prepared.oauth_transport) {
                    crate::usage_parser::preserve_prior_openai_oauth_service_tier(
                        turn.usage.as_ref(),
                        &mut usage,
                    );
                }
                let overflow = update_turn_usage_budget(
                    &mut self.used_bytes,
                    byte_cap,
                    turn,
                    usage,
                    terminal && complete,
                )
                .err();
                (overflow, turn.lane.clone(), turn.response_id.clone())
            };
            if let Some(overflow_usage) = usage_overflow {
                let mut err = WebSocketError::new(
                    503,
                    "overloaded_error",
                    "WebSocket session buffer capacity exceeded",
                )
                .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                .with_stream(usage_lane)
                .with_turn_id(turn_id);
                if let Some(id) = usage_response_id {
                    err = err.with_response_id(id);
                }
                if let Some(mut turn) = self.detach_turn(turn_id) {
                    turn.usage = Some(*overflow_usage);
                    turn.usage_complete = terminal && complete;
                    self.settle_turn(turn, Some(&err));
                }
                return Err(err);
            }
        }
        // Later snapshots and item.done can introduce reusable reasoning even
        // when the response id itself belongs only to this live connection.
        if !(is_xai && kind == "error")
            && (response.is_some() || kind == "response.output_item.done")
        {
            let (auth, upstream_id, stored, pending_keys) = {
                let turn = self.turns.get_mut(&turn_id).expect("admitted turn exists");
                let upstream_id = turn.upstream_id.ok_or_else(|| {
                    WebSocketError::new(
                        502,
                        "upstream_unavailable",
                        "Response upstream is unavailable",
                    )
                })?;
                let stored = turn.prepared.store
                    && response
                        .and_then(|value| value.get("store"))
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                // Only bind unverified input `pending_affinity_keys` on accepted terminal frames
                // (`response.completed` or error-free `response.incomplete`), matching
                // `classify_terminal_frame`; `response.queued`, `response.in_progress`,
                // `response.failed`, and error-bearing `response.incomplete` must not bind
                // unverified input reasoning.
                let clean_incomplete = kind == "response.incomplete"
                    && !value
                        .pointer("/response/error")
                        .is_some_and(|error| !error.is_null());
                let pending_keys = if transform_error.is_none()
                    && (kind == "response.completed" || clean_incomplete)
                {
                    std::mem::take(&mut turn.pending_affinity_keys)
                } else {
                    Vec::new()
                };
                (turn.auth.clone(), upstream_id, stored, pending_keys)
            };
            self.lifecycle
                .bind_websocket_response_with_pending(
                    &auth,
                    upstream_id,
                    response.unwrap_or(&Value::Null),
                    (kind == "response.output_item.done")
                        .then(|| value.get("item"))
                        .flatten(),
                    stored,
                    &pending_keys,
                    capability,
                )
                .await
                .map_err(|error| error.with_stream(lane.clone()).with_turn_id(turn_id))?;
        }
        if kind == "response.created"
            && let Some(turn) = self.turns.get_mut(&turn_id)
        {
            if turn.can_replay() {
                turn.finish_replay(&mut self.used_bytes);
            }
            turn.response_created = true;
        }
        if !terminal
            && transform_error.is_none()
            && let Some(turn) = self.turns.get_mut(&turn_id)
        {
            if turn.can_replay() {
                turn.finish_replay(&mut self.used_bytes);
            }
            turn.provider_frame_forwarded = true;
            if !turn.output_recorded
                && !(!is_xai && is_prewarm_body(&turn.body))
                && matches!(
                    crate::openai_compat::response::classify_early_event(&value),
                    crate::openai_compat::response::EarlyEvent::Output
                )
            {
                turn.output_recorded = true;
                let rate_limit_epoch = turn.rate_limit_epoch;
                if let Some(upstream_id) = turn.upstream_id {
                    self.lifecycle
                        .record_upstream_success_with_epoch(upstream_id, rate_limit_epoch);
                }
            }
        }
        let mut result = WebSocketEventResult {
            forward: true,
            ..Default::default()
        };
        if terminal {
            let bound_response_id = self
                .turns
                .get(&turn_id)
                .and_then(|turn| turn.response_id.clone());
            let missing_status = kind == "error"
                && transform_error.is_none()
                && value.get("status").and_then(Value::as_u64).is_none();
            if let Some(resp_id) = bound_response_id.as_deref()
                && let Some(owner) = self.owners.get_mut(resp_id)
            {
                if !is_xai && kind == "error" && transform_error.is_none() {
                    owner.terminal_delivery =
                        TerminalDelivery::ErrorAwaitingResponseFailed { missing_status };
                } else {
                    owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
                }
            }
            if !is_xai
                && kind == "error"
                && transform_error.is_none()
                && let Some(resp_id) = bound_response_id
            {
                let signer = self.connection_signers.get(&connection_id).map(Arc::as_ref);
                let (failure, _) = classify_terminal_frame(kind, &value, &lane, signer);
                if let Some(err) = failure.as_ref()
                    && err.is_overload_status_or_code()
                {
                    self.record_turn_overload_and_session_exclusion(
                        turn_id,
                        &value,
                        if matches!(err.status, 503 | 529) {
                            err.status
                        } else {
                            503
                        },
                        is_xai,
                    );
                }
                result.errors.extend(self.park_pending_error_terminal(
                    turn_id,
                    resp_id,
                    failure,
                    missing_status,
                ));
            } else if let Some(error) = transform_error {
                self.finish_turn(turn_id, Some(error));
            } else {
                let signer = self.connection_signers.get(&connection_id).map(Arc::as_ref);
                let (failure, incomplete_reason) = classify_terminal_frame(
                    if is_xai && kind == "error" {
                        value.get("type").and_then(Value::as_str).unwrap_or(kind)
                    } else {
                        kind
                    },
                    &value,
                    &lane,
                    signer,
                );
                if failure.is_none() && matches!(kind, "response.completed" | "response.incomplete")
                {
                    let (upstream_id, should_record_success, rate_limit_epoch) =
                        if let Some(turn) = self.turns.get_mut(&turn_id) {
                            let should =
                                !turn.output_recorded && !(!is_xai && is_prewarm_body(&turn.body));
                            turn.output_recorded = true;
                            (turn.upstream_id, should, turn.rate_limit_epoch)
                        } else {
                            (None, false, 0)
                        };
                    if let Some(upstream_id) = upstream_id {
                        if should_record_success {
                            self.lifecycle
                                .record_upstream_success_with_epoch(upstream_id, rate_limit_epoch);
                        }
                        if let Some(turn) = self.turns.get(&turn_id) {
                            if is_xai {
                                self.lifecycle.record_xai_session_hint(
                                    turn.auth.principal_id(),
                                    &self.headers,
                                    &turn.body,
                                    upstream_id,
                                );
                            } else {
                                self.lifecycle.record_openai_session_hint(
                                    turn.auth.principal_id(),
                                    &self.headers,
                                    &turn.body,
                                    upstream_id,
                                );
                            }
                        }
                    }
                } else if let Some(err) = failure.as_ref()
                    && err.is_overload_status_or_code()
                {
                    self.record_turn_overload_and_session_exclusion(
                        turn_id,
                        &value,
                        if matches!(err.status, 503 | 529) {
                            err.status
                        } else {
                            503
                        },
                        is_xai,
                    );
                }
                if let Some(turn) = self.turns.get_mut(&turn_id) {
                    turn.incomplete_reason = incomplete_reason;
                }
                self.finish_turn(turn_id, failure.as_ref());
            }
            if let Some(dispatch) = self.next_in_lane(&lane) {
                result.dispatches.push(dispatch);
            }
        }
        Ok(result)
    }

    pub fn take_pending_errors(&mut self) -> Vec<WebSocketError> {
        std::mem::take(&mut self.pending_eviction_errors)
    }

    fn reclaimable_pending_owner_budget(&self) -> (usize, usize) {
        let mut slots = 0_usize;
        let mut bytes = 0_usize;
        let mut reclaimable = HashSet::new();
        for (id, pending) in &self.pending_error_terminals {
            bytes = bytes.saturating_add(pending.turn.charged_bytes);
            for candidate in [
                Some(id.as_str()),
                pending.turn.response_id.as_deref(),
                pending.turn.previous_response_id.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                let still_pinned = self.turns.values().any(|turn| {
                    turn.response_id.as_deref() == Some(candidate)
                        || turn.previous_response_id.as_deref() == Some(candidate)
                }) || self.recent.values().any(|recent| recent == candidate);
                if !still_pinned && self.owners.contains_key(candidate) {
                    reclaimable.insert(candidate);
                }
            }
        }
        if reclaimable.is_empty() {
            return (0, bytes);
        }
        for id in reclaimable {
            if let Some(owner) = self.owners.get(id) {
                slots += 1;
                bytes = bytes.saturating_add(owner_metadata_bytes(id, owner));
            }
        }
        (slots, bytes)
    }

    fn bind_owner(
        &mut self,
        id: &str,
        owner: ResponseOwner,
        lane: &Option<String>,
    ) -> Result<(), WebSocketError> {
        if let Some(existing) = self.owners.get(id) {
            if existing.turn_id == owner.turn_id && existing.connection_id == owner.connection_id {
                return Ok(());
            }
            return Err(WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Response id is already owned by another turn",
            )
            .with_stream(lane.clone()));
        }
        let recent_key = (owner.connection_id, lane.clone());
        let old = self.recent.remove(&recent_key);
        self.collect_owner(old.as_deref());
        let cost = owner_metadata_bytes(id, &owner);
        let needed_slots = (self.owners.len() + 1).saturating_sub(self.slot_cap);
        let available_bytes = self.byte_cap.saturating_sub(self.used_bytes);
        let needed_bytes = cost.saturating_sub(available_bytes);
        if needed_slots > 0 || needed_bytes > 0 {
            let (reclaimable_slots, reclaimable_bytes) = self.reclaimable_pending_owner_budget();
            if reclaimable_slots < needed_slots || reclaimable_bytes < needed_bytes {
                return Err(WebSocketError::new(
                    503,
                    "overloaded_error",
                    "WebSocket response ownership budget is full",
                )
                .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                .with_stream(lane.clone())
                .with_turn_id(owner.turn_id));
            }
            while self.owners.len() >= self.slot_cap
                || cost > self.byte_cap.saturating_sub(self.used_bytes)
            {
                let Some(emitted) = self.evict_oldest_pending_error_terminal() else {
                    break;
                };
                if let Some(err) = emitted {
                    self.pending_eviction_errors.push(err);
                }
            }
        }
        if self.owners.len() >= self.slot_cap
            || cost > self.byte_cap.saturating_sub(self.used_bytes)
        {
            return Err(WebSocketError::new(
                503,
                "overloaded_error",
                "WebSocket response ownership budget is full",
            )
            .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
            .with_stream(lane.clone())
            .with_turn_id(owner.turn_id));
        }
        self.used_bytes = self.used_bytes.saturating_add(cost);
        self.recent.insert(recent_key, id.to_owned());
        self.owners.insert(id.to_owned(), owner);
        Ok(())
    }

    fn collect_owner(&mut self, id: Option<&str>) {
        let Some(id) = id else { return };
        let referenced = self.turns.values().any(|turn| {
            turn.response_id.as_deref() == Some(id)
                || turn.previous_response_id.as_deref() == Some(id)
        }) || self.recent.values().any(|recent| recent == id)
            || self.pending_error_terminals.contains_key(id);
        if !referenced && let Some(owner) = self.owners.remove(id) {
            self.used_bytes = self
                .used_bytes
                .saturating_sub(owner_metadata_bytes(id, &owner));
        }
    }

    fn steering_event(
        &mut self,
        connection_id: u64,
        kind: &str,
        value: &Value,
        lane: Option<String>,
    ) -> Result<WebSocketEventResult, WebSocketError> {
        let parent = value
            .get("steer")
            .and_then(|steer| steer.get("previous_response_id"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                WebSocketError::new(
                    502,
                    "invalid_upstream_response",
                    "Steering control has no parent response",
                )
            })?;
        let turn_id = self.successor_for_parent(parent).ok_or_else(|| {
            WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Steering control has no reserved successor",
            )
        })?;
        let turn = self.turns.get_mut(&turn_id).ok_or_else(|| {
            WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Steering successor is unavailable",
            )
        })?;
        if turn.connection_id != Some(connection_id) || turn.lane != lane {
            return Err(WebSocketError::new(
                502,
                "invalid_upstream_response",
                "Steering control changed its owning connection or lane",
            ));
        }
        let steer_id = value
            .get("steer")
            .and_then(|steer| steer.get("id"))
            .and_then(Value::as_str);
        let mut result = WebSocketEventResult {
            forward: true,
            ..Default::default()
        };
        if kind == "response.steer.accepted" {
            if let Some(id) = steer_id {
                let charge = steering_id_bytes(id);
                if !turn.accepted_steers.contains(id) {
                    if self.control_slots >= self.slot_cap
                        || charge > self.byte_cap.saturating_sub(self.used_bytes)
                    {
                        return Err(WebSocketError::new(
                            503,
                            "overloaded_error",
                            "WebSocket steering ownership budget is full",
                        )
                        .with_origin(WebSocketErrorOrigin::LocalProxyBudget)
                        .with_stream(lane.clone())
                        .with_turn_id(turn_id));
                    }
                    turn.accepted_steers.insert(id.to_owned());
                    self.control_slots += 1;
                    self.used_bytes = self.used_bytes.saturating_add(charge);
                    turn.charged_bytes = turn.charged_bytes.saturating_add(charge);
                }
            }
        } else if kind == "response.steer.failed" {
            if let Some(id) = steer_id
                && turn.accepted_steers.remove(id)
            {
                let charge = steering_id_bytes(id);
                self.control_slots = self.control_slots.saturating_sub(1);
                self.used_bytes = self.used_bytes.saturating_sub(charge);
                turn.charged_bytes = turn.charged_bytes.saturating_sub(charge);
            }
            turn.steer_submissions = turn.steer_submissions.saturating_sub(1);
            if turn.steer_submissions == 0 && turn.response_id.is_none() {
                let error = WebSocketError::new(
                    400,
                    "steering_failed",
                    "The provider did not commit the steering successor",
                )
                .with_stream(lane.clone());
                self.finish_turn(turn_id, Some(&error));
                if let Some(dispatch) = self.next_in_lane(&lane) {
                    result.dispatches.push(dispatch);
                }
            }
        }
        Ok(result)
    }

    fn finish_turn(&mut self, turn_id: u64, error: Option<&WebSocketError>) {
        if let Some(turn) = self.detach_turn(turn_id) {
            self.settle_turn(turn, error);
        }
    }

    fn detach_turn(&mut self, turn_id: u64) -> Option<Turn> {
        let mut turn = self.turns.remove(&turn_id)?;
        self.control_slots = self.control_slots.saturating_sub(
            turn.controls
                .len()
                .saturating_add(turn.accepted_steers.len()),
        );
        turn.controls.clear();
        turn.accepted_steers.clear();
        if let Some(parent) = turn.steer_parent.as_ref()
            && self.successors.get(parent) == Some(&turn_id)
        {
            self.successors.remove(parent);
        }
        let successor = turn
            .response_id
            .as_ref()
            .and_then(|id| self.successor_for_parent(id))
            .filter(|id| {
                self.turns
                    .get(id)
                    .is_some_and(|successor| successor.sent && successor.lane == turn.lane)
            });
        if let Some(lane) = self.lanes.get_mut(&turn.lane) {
            if lane.active == Some(turn_id) {
                lane.active = successor.filter(|successor| !lane.queued.contains(successor));
            }
            lane.queued.retain(|id| *id != turn_id);
        }
        Some(turn)
    }

    fn settle_turn(&mut self, mut turn: Turn, error: Option<&WebSocketError>) {
        self.used_bytes = self.used_bytes.saturating_sub(turn.charged_bytes);
        let complete = error.is_none();
        let local_rejection = error
            .filter(|error| error.is_local_admission_rejection() || error.is_local_proxy_budget());
        let status = local_rejection.map_or(StatusCode::SWITCHING_PROTOCOLS, |error| {
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY)
        });
        let (outcome, cause) = match error {
            None => (
                StreamTerminationOutcome::Completed,
                StreamTerminationCause::None,
            ),
            Some(_) if local_rejection.is_some() => (
                StreamTerminationOutcome::ProxyError,
                StreamTerminationCause::None,
            ),
            Some(error) if error.code == "client_closed_request" => (
                StreamTerminationOutcome::ClientCancelled,
                StreamTerminationCause::None,
            ),
            Some(error)
                if error.native_code.is_some() || error.code == "upstream_connection_closed" =>
            {
                (
                    StreamTerminationOutcome::UpstreamError,
                    StreamTerminationCause::ProviderError,
                )
            }
            Some(_) => (
                StreamTerminationOutcome::ProxyError,
                StreamTerminationCause::TransportError,
            ),
        };
        record_stream_termination_metric(
            outcome,
            cause,
            resolve_turn_upstream_label(
                outcome,
                turn.upstream_id,
                &turn.prepared.route_info.upstream_name,
                turn.prepared
                    .candidates
                    .first()
                    .map(|candidate| candidate.upstream_name.as_str()),
            ),
            Some(&turn.prepared.model),
        );
        record_websocket_terminal_span(
            &turn.prepared.span,
            outcome,
            cause,
            error.map(|error| error.code),
            error.map(|error| error.message.as_str()),
        );
        turn.metrics.io_timing.stop();
        let finalize_started = std::time::Instant::now();
        let latency = turn.metrics.latency(status.as_u16());
        latency.record_on_span(&turn.prepared.span);
        let is_oauth = turn
            .connection_id
            .and_then(|cid| self.connection_oauth.get(&cid).copied())
            .unwrap_or(turn.prepared.oauth_transport);
        if is_oauth && let Some(usage) = turn.usage.as_mut() {
            let now_unix_secs = self.lifecycle.now_unix_secs();
            let effective_sent = turn.sent_service_tier.as_deref().filter(|tier| {
                let Some(upstream_id) = turn.upstream_id else {
                    return true;
                };
                !self
                    .lifecycle
                    .dynamic_view()
                    .load()
                    .codex_model_catalog_cache
                    .read()
                    .is_tier_known_unsupported(
                        upstream_id,
                        turn.prepared.model.as_str(),
                        tier,
                        now_unix_secs,
                    )
            });
            crate::usage_parser::apply_openai_oauth_service_tier(usage, effective_sent);
        }
        if let (Some(context), Some(usage)) = (
            turn.prepared.prompt_cache_observation_context.take(),
            turn.usage.as_ref(),
        ) {
            self.lifecycle
                .publish_websocket_provider_cache_observation(&context, usage);
        }
        if let Some(observer) = turn.prepared.observer.as_ref() {
            let usage = turn.usage.take();
            if let Some(usage) = usage.as_ref() {
                observer.set_usage_counts(usage, complete && turn.usage_complete);
                observer.emit_lifecycle(LifecycleEvent::UsageObserved {
                    event_id: observer.event_id().to_owned(),
                    usage: usage_snapshot(usage.clone()),
                    source: UsageSource::NonStreamBody,
                });
            }
            if complete && let Some(incomplete_reason) = turn.incomplete_reason.take() {
                observer.emit_lifecycle(LifecycleEvent::UpstreamStreamDiagnosticsObserved {
                    event_id: observer.event_id().to_owned(),
                    diagnostics: cc_lb_lifecycle::UpstreamStreamDiagnostics {
                        body_bytes: latency.total_bytes,
                        warning_type: Some("response.incomplete".to_owned()),
                        warning_message: incomplete_reason,
                        ..Default::default()
                    },
                });
            }
            observer.set_attempt_bulkhead_wait_ms(turn.metrics.bulkhead_wait_ms);
            observer.set_attempt_connection_timings(
                turn.metrics.dns_ms,
                turn.metrics.connect_ms,
                turn.metrics.connection_reused,
            );
            observer.set_attempt_timings(
                turn.metrics.shape_ms,
                turn.metrics.sign_ms,
                turn.metrics.upstream_ttfb_ms,
            );
            observer.set_setup_timings(turn.metrics.setup_timings);
            observer.set_io_timings(turn.metrics.io_timing.snapshot());
            observer.set_termination_timings(
                turn.metrics.proxy_setup_ms,
                Some(latency.stream_total_ms),
                latency.stream_first_output_ms,
            );
            if let Some(delta_ms) = latency.stream_first_content_delta_ms {
                observer.set_first_content_delta_ms(delta_ms);
            }
            // Stream errors populate upstream diagnostics. A local rejection
            // belongs only in the terminal outcome.
            if local_rejection.is_none() {
                observer.emit_lifecycle(LifecycleEvent::StreamCompleted {
                    event_id: observer.event_id().to_owned(),
                    result: if complete {
                        Ok(cc_lb_lifecycle::StreamSuccess {
                            usage: usage
                                .as_ref()
                                .map(|usage| usage_snapshot(usage.clone()))
                                .unwrap_or_default(),
                            usage_present: usage.is_some(),
                            sse_event_count: 0,
                            body_bytes: Some(latency.total_bytes),
                            body_chunk_count: Some(latency.stream_event_count),
                            first_body_chunk_ms: latency.stream_first_output_ms,
                            stream_message_start_ms: latency.stream_message_start_ms,
                            stream_content_block_start_ms: latency.stream_content_block_start_ms,
                            stream_first_content_delta_ms: latency.stream_first_content_delta_ms,
                            stream_last_content_delta_ms: latency.stream_last_content_delta_ms,
                            stream_message_stop_ms: latency.stream_message_stop_ms,
                            stream_last_chunk_ms: latency.stream_last_output_ms,
                            stream_total_ms: Some(latency.stream_total_ms),
                            content_delta_count: Some(latency.content_delta_count),
                            ping_count: Some(latency.ping_count),
                            stream_inter_output_avg_ms: latency.stream_inter_output_avg_ms,
                            inter_token_avg_ms: latency.inter_token_avg_ms,
                            provider_session_id: latency.provider_session_id.clone(),
                            provider_connection_id: latency.provider_connection_id.clone(),
                        })
                    } else {
                        Err(cc_lb_lifecycle::StreamError {
                            error_type: error
                                .map(|error| error.native_code.as_deref().unwrap_or(error.code))
                                .unwrap_or("responses_stream_incomplete")
                                .to_owned(),
                            error_message: error.map(|error| error.message.clone()).unwrap_or_else(
                                || "Responses WebSocket stream ended before completion".to_owned(),
                            ),
                            body_bytes: Some(latency.total_bytes),
                            body_chunk_count: Some(latency.stream_event_count),
                            first_body_chunk_ms: latency.stream_first_output_ms,
                            stream_last_chunk_ms: latency.stream_last_output_ms,
                            stream_total_ms: Some(latency.stream_total_ms),
                            ping_count: Some(latency.ping_count),
                            stream_inter_output_avg_ms: latency.stream_inter_output_avg_ms,
                            provider_session_id: latency.provider_session_id.clone(),
                            provider_connection_id: latency.provider_connection_id.clone(),
                            ..Default::default()
                        })
                    },
                });
            }
            // The subscriber owns settlement from this point, including an
            // interrupted response with measured usage. Drop must not refund it.
            if let Some(reservation) = turn.prepared.reservation.take() {
                reservation.handoff_after_response();
            }
            match error {
                Some(error) if local_rejection.is_some() => observer.set_failure(InternalFailure {
                    status,
                    error_code: error.code,
                    error: cc_lb_domain::InternalError {
                        stage: if error.origin == WebSocketErrorOrigin::LocalAuth {
                            cc_lb_domain::InternalErrorStage::Authn
                        } else if error.origin == WebSocketErrorOrigin::LocalProxyBudget {
                            cc_lb_domain::InternalErrorStage::Relay
                        } else {
                            cc_lb_domain::InternalErrorStage::Router
                        },
                        kind: if status.is_server_error() {
                            cc_lb_domain::InternalErrorKind::Unavailable
                        } else {
                            cc_lb_domain::InternalErrorKind::InvalidInput
                        },
                        message: Some(error.message.clone()),
                    },
                }),
                Some(error) if error.code == "client_closed_request" => {
                    observer.set_client_closed(StatusCode::SWITCHING_PROTOCOLS);
                }
                Some(error)
                    if error.native_code.is_some()
                        || error.code == "upstream_connection_closed" =>
                {
                    observer.set_upstream_error(
                        StatusCode::SWITCHING_PROTOCOLS,
                        UpstreamErrorCode::StreamError,
                    );
                }
                Some(_) => observer.set_failure(InternalFailure {
                    status: StatusCode::SWITCHING_PROTOCOLS,
                    error_code: UpstreamErrorCode::StreamError.as_str(),
                    error: cc_lb_domain::InternalError {
                        stage: cc_lb_domain::InternalErrorStage::Relay,
                        kind: cc_lb_domain::InternalErrorKind::Unavailable,
                        message: Some("Responses WebSocket relay failed".to_owned()),
                    },
                }),
                None => observer.set_success_status(StatusCode::SWITCHING_PROTOCOLS),
            }
            observer.finalize_attempt_funding(
                turn.attempt_num.max(1),
                latency.provider_session_id.as_deref(),
            );
            observer.set_finalize_ms(duration_to_ms(finalize_started.elapsed()));
            observer.finish();
            if let Some(dispatch) = tracing::enabled!(
                target: "cc_lb_engine::lifecycle",
                tracing::Level::DEBUG
            )
            .then(|| tracing::dispatcher::get_default(|dispatch| dispatch.clone()))
            {
                let _ = turn
                    .prepared
                    .completion_observer
                    .enqueue(StreamCompletionLog::new(
                        turn.prepared.request_id.clone(),
                        &turn.prepared.span,
                        latency,
                        dispatch,
                    ));
            }
        } else if let Some(reservation) = turn.prepared.reservation.take() {
            // No event bus exists for this embedded caller. Settle business
            // counters directly; normal server traffic always uses the worker.
            if let (Some(engine), Some(usage)) =
                (turn.prepared.limit_engine.as_ref(), turn.usage.as_ref())
            {
                let pricing_context = if turn.prepared.oauth_transport {
                    let matched_funding = (!turn.funding_ambiguous
                        && turn
                            .matched_funding_response_id
                            .as_deref()
                            .is_some_and(|id| latency.provider_session_id.as_deref() == Some(id)))
                    .then_some(turn.matched_funding)
                    .flatten();
                    cc_lb_pricing::PricingContext::openai_subscription(matched_funding)
                } else if self.is_xai() {
                    cc_lb_pricing::PricingContext::Xai
                } else {
                    cc_lb_pricing::PricingContext::Api
                };
                let cost = cc_lb_pricing::compute_usage_snapshot_cost_with_context(
                    &turn.prepared.model,
                    &usage_snapshot(usage.clone()),
                    true,
                    pricing_context,
                );
                engine.reconcile(
                    reservation,
                    usage.input_tokens,
                    usage.output_tokens,
                    (cost.pricing_status == cc_lb_pricing::PricingStatus::Known)
                        .then_some(cost.total_micros),
                );
            }
        }
        if !self.is_xai() {
            self.collect_owner(turn.previous_response_id.as_deref());
            self.collect_owner(turn.response_id.as_deref());
            if let (Some(connection_id), Some(response_id)) =
                (turn.connection_id, turn.response_id.take())
                && self.connections.contains_key(&connection_id)
            {
                self.record_retired_terminal(connection_id, turn.lane.clone(), response_id);
            }
        }
        // Retain only bounded, connection-local most-recent control metadata.
        // Other stored ids resolve through the existing durable affinity store.
        self.prune_empty_lanes();
    }

    fn retired_terminal_cap(&self) -> usize {
        if self.slot_cap == 0 {
            0
        } else {
            self.slot_cap.saturating_mul(2).clamp(8, 64)
        }
    }

    fn record_retired_terminal(
        &mut self,
        connection_id: u64,
        lane: Option<String>,
        response_id: String,
    ) {
        let cap = self.retired_terminal_cap();
        if cap == 0 || response_id.is_empty() || response_id.len() > 512 {
            return;
        }
        if self.is_retired_terminal(connection_id, &lane, &response_id) {
            return;
        }
        while self.retired_terminals.len() >= cap {
            self.retired_terminals.pop_front();
        }
        self.retired_terminals
            .push_back((connection_id, lane, response_id));
    }

    fn is_retired_terminal(
        &self,
        connection_id: u64,
        lane: &Option<String>,
        response_id: &str,
    ) -> bool {
        let effective_lane = if lane.is_none()
            && !self.codex_backend
            && self
                .connection_oauth
                .get(&connection_id)
                .copied()
                .unwrap_or(false)
        {
            self.connection_lanes.get(&connection_id).unwrap_or(lane)
        } else {
            lane
        };
        self.retired_terminals
            .iter()
            .any(|(conn, retired_lane, retired_id)| {
                *conn == connection_id
                    && retired_lane == effective_lane
                    && retired_id == response_id
            })
    }

    fn synthetic_terminal_error(
        response_id: &str,
        lane: Option<String>,
        error: Option<WebSocketError>,
    ) -> WebSocketError {
        error
            .unwrap_or_else(|| {
                WebSocketError::new(
                    502,
                    "upstream_connection_closed",
                    "Upstream response failed without a terminal event",
                )
            })
            .with_stream(lane)
            .with_response_id(response_id)
    }

    fn terminal_error_for_pending(
        response_id: &str,
        pending: &PendingErrorTerminal,
    ) -> Option<WebSocketError> {
        pending.missing_status.then(|| {
            Self::synthetic_terminal_error(
                response_id,
                pending.turn.lane.clone(),
                pending.error.clone(),
            )
        })
    }

    fn prune_empty_lanes(&mut self) {
        let mut released = 0_usize;
        self.lanes.retain(|id, lane| {
            let keep = lane.active.is_some()
                || !lane.queued.is_empty()
                || self.recent.keys().any(|(_, recent_lane)| recent_lane == id);
            if !keep {
                released = released.saturating_add(lane_bytes(id));
            }
            keep
        });
        self.used_bytes = self.used_bytes.saturating_sub(released);
    }

    fn activate_next_turn(lane: &mut Lane) -> Option<u64> {
        if lane.active.is_some() {
            return None;
        }
        let next = lane.queued.pop_front()?;
        lane.active = Some(next);
        Some(next)
    }

    fn next_in_lane(&mut self, lane_id: &Option<String>) -> Option<WebSocketDispatch> {
        let lane = self.lanes.get_mut(lane_id)?;
        let next = Self::activate_next_turn(lane)?;
        self.dispatch(next)
    }

    async fn try_recover_codex_previous_response_failover(
        &mut self,
        turn_id: u64,
        failed_upstream_id: Uuid,
    ) -> Option<(Vec<WebSocketDispatch>, WebSocketError)> {
        if !self.codex_backend {
            return None;
        }
        let (auth, body, lane) = self.turns.get(&turn_id).and_then(|turn| {
            turn.previous_response_id
                .is_some()
                .then(|| (turn.auth.clone(), Arc::clone(&turn.body), turn.lane.clone()))
        })?;
        let dummy_frame = Bytes::new();
        let has_replacement = self
            .lifecycle
            .has_healthy_codex_ws_replacement(
                &auth,
                WebSocketIngress {
                    headers: &self.headers,
                    frame: &dummy_frame,
                    query: self.query.as_deref(),
                },
                &body,
                failed_upstream_id,
                &self.session_excluded_upstreams(),
                false,
            )
            .await;
        if !has_replacement || !self.turns.contains_key(&turn_id) {
            return None;
        }
        self.evict_upstream_for_failover(failed_upstream_id);
        tracing::warn!(
            owner_upstream_id = %failed_upstream_id,
            "evicting Codex WebSocket response owner and returning previous_response_not_found for full-history failover"
        );
        let recovery_error = WebSocketError::new(
            400,
            "previous_response_not_found",
            "The previous response owner is unavailable; replay full history",
        )
        .with_stream(lane.clone());
        self.finish_turn(turn_id, Some(&recovery_error));
        let dispatches = self.next_in_lane(&lane).into_iter().collect();
        Some((dispatches, recovery_error))
    }

    fn is_connection_idle(&self, connection_id: u64, ignore_turn_id: Option<u64>) -> bool {
        !self.turns.iter().any(|(id, turn)| {
            Some(*id) != ignore_turn_id && turn.connection_id == Some(connection_id)
        }) && !self
            .owners
            .values()
            .any(|owner| owner.connection_id == connection_id)
            && !self
                .pending_error_terminals
                .values()
                .any(|pending| pending.turn.connection_id == Some(connection_id))
    }

    fn retire_idle_connection(&mut self, connection_id: u64) {
        self.connections.remove(&connection_id);
        self.connection_lanes.remove(&connection_id);
        self.connection_oauth.remove(&connection_id);
        self.connection_signers.remove(&connection_id);
        self.connection_credential_revisions.remove(&connection_id);
        self.retired_terminals
            .retain(|(conn, _, _)| *conn != connection_id);
        self.recent
            .retain(|(connection, _), _| *connection != connection_id);
        self.prune_empty_lanes();
    }

    fn is_reclaimable_idle_connection(
        &self,
        conn_id: u64,
        uid: Uuid,
        needed_upstream_id: Uuid,
        needed_socket_per_lane: bool,
        needed_lane: &Option<String>,
        reserved_connections: &HashSet<u64>,
    ) -> bool {
        let needed_existing = uid == needed_upstream_id
            && (!needed_socket_per_lane
                || self.connection_lanes.get(&conn_id) == Some(needed_lane));
        !needed_existing
            && !reserved_connections.contains(&conn_id)
            && self.session_upstream != Some(uid)
            && self.is_connection_idle(conn_id, None)
    }

    /// Count idle provider connections that can currently be reclaimed for `needed_upstream_id`
    /// without disturbing reserved sockets or the active session owner.
    pub fn count_reclaimable_idle_connections_for_failover(
        &self,
        needed_upstream_id: Uuid,
        needed_socket_per_lane: bool,
        needed_lane: &Option<String>,
        reserved_connections: &HashSet<u64>,
    ) -> usize {
        self.connections
            .iter()
            .filter(|(conn_id, uid)| {
                self.is_reclaimable_idle_connection(
                    **conn_id,
                    **uid,
                    needed_upstream_id,
                    needed_socket_per_lane,
                    needed_lane,
                    reserved_connections,
                )
            })
            .count()
    }

    /// Reclaim the oldest idle provider connection not needed for `needed_upstream_id`
    /// and not currently pinned as the session owner, freeing a WebSocket slot for failover.
    pub fn reclaim_idle_connection_for_failover(
        &mut self,
        needed_upstream_id: Uuid,
        needed_socket_per_lane: bool,
        needed_lane: &Option<String>,
        reserved_connections: &HashSet<u64>,
    ) -> Option<u64> {
        let retire_id = self
            .connections
            .iter()
            .filter_map(|(conn_id, uid)| {
                self.is_reclaimable_idle_connection(
                    *conn_id,
                    *uid,
                    needed_upstream_id,
                    needed_socket_per_lane,
                    needed_lane,
                    reserved_connections,
                )
                .then_some(*conn_id)
            })
            .min()?;
        self.retire_idle_connection(retire_id);
        Some(retire_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn retain_viable_failover_candidates(
        &self,
        failed_connection_id: Option<u64>,
        failed_upstream_id: Uuid,
        owner_upstream_id: Option<Uuid>,
        turn_id: u64,
        lane: &Option<String>,
        candidates: &mut Vec<WebSocketCandidate>,
        relay_pool: &WsRelayPoolSnapshot,
    ) -> bool {
        let capacity = self.slot_cap.max(1);
        let total_in_use = self
            .connections
            .len()
            .saturating_add(relay_pool.pending_connects);
        let reclaimable_idle_excluding = |protected_conn_id: Option<u64>| {
            self.connections
                .iter()
                .filter(|(conn_id, uid)| {
                    Some(**conn_id) != protected_conn_id
                        && !relay_pool.reserved_connections.contains(conn_id)
                        && self.is_connection_idle(**conn_id, Some(turn_id))
                        && (failed_connection_id == Some(**conn_id)
                            || self.session_upstream != Some(**uid)
                            || **uid == failed_upstream_id
                            || owner_upstream_id == Some(**uid))
                })
                .count()
        };
        let can_open_new_dial = !relay_pool.dial_attempts_exhausted
            && total_in_use.saturating_sub(reclaimable_idle_excluding(None)) < capacity;
        if can_open_new_dial {
            return !candidates.is_empty();
        }
        candidates.retain(|candidate| {
            (!candidate.socket_per_lane
                && relay_pool
                    .coalescable_upstreams
                    .contains(&candidate.upstream_id))
                || self.connections.iter().any(|(conn_id, uid)| {
                    *uid == candidate.upstream_id
                        && (!candidate.socket_per_lane
                            || self.connection_lanes.get(conn_id) == Some(lane))
                        && total_in_use.saturating_sub(reclaimable_idle_excluding(Some(*conn_id)))
                            <= capacity
                })
        });
        !candidates.is_empty()
    }

    async fn try_owner_reasoning_failover_dispatch(
        &mut self,
        turn_id: u64,
        failed_upstream_id: Uuid,
        failed_connection_id: Option<u64>,
        relay_pool: &WsRelayPoolSnapshot,
        extra_retained_bytes: usize,
    ) -> Option<WebSocketDispatch> {
        if relay_pool.connect_budget_expired {
            return None;
        }
        let turn = self.turns.get(&turn_id)?;
        let fallback = turn.owner_failover_fallback.as_ref()?;
        let owner_id = fallback.owner_upstream_id;
        let requires_api_key = fallback.requires_api_key;
        let mut excluded = self.session_excluded_upstreams().into_owned();
        excluded.insert(failed_upstream_id);
        excluded.insert(owner_id);
        excluded.extend(relay_pool.excluded_upstreams.iter().copied());

        // A key stop is not evidence that the owner's encrypted reasoning is
        // disposable: only a peer that replays it verbatim may take the turn.
        let key_stopped = self.lifecycle.websocket_api_key_stopped(failed_upstream_id)
            || self.lifecycle.websocket_api_key_stopped(owner_id);
        let mut selection = None;
        let pools = fallback
            .mode
            .preserves_on_oauth()
            .then_some((OpenaiReasoningPool::Oauth, true))
            .into_iter()
            .chain(
                fallback
                    .mode
                    .stripped_pool()
                    .filter(|_| !key_stopped)
                    .map(|pool| (pool, false)),
            );
        for (pool, preserve) in pools {
            if !fallback
                .candidates
                .iter()
                .any(|c| pool.contains(c.socket_per_lane))
            {
                continue;
            }
            let rewrite = if preserve {
                None
            } else {
                let stripped = strip_openai_reasoning_encrypted_items(&turn.body, None)?;
                let frame = Bytes::from(serde_json::to_vec(&stripped).ok()?);
                Some((stripped, frame))
            };
            let (body, frame) = rewrite
                .as_ref()
                .map_or((&*turn.body, &turn.frame), |(body, frame)| (body, frame));
            let tier = body.get("service_tier").and_then(Value::as_str);
            let mut released = turn
                .shaped_frame_bytes()
                .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref()));
            let mut charge = sent_service_tier_bytes(tier);
            if !preserve {
                released = released
                    .saturating_add(turn.frame.len())
                    .saturating_add(turn.body_charged_bytes);
                charge = charge
                    .saturating_add(frame.len())
                    .saturating_add(json_owned_bytes(body));
            }
            if let Some(deferred) = turn.deferred_unestablished.as_ref()
                && deferred.currently_stripped
            {
                released = released.saturating_add(deferred.original_bytes);
            }
            let released = released.min(turn.charged_bytes);
            if charge.saturating_add(extra_retained_bytes)
                > self
                    .byte_cap
                    .saturating_sub(self.used_bytes)
                    .saturating_add(released)
            {
                continue;
            }
            let mut available = self
                .lifecycle
                .filter_available_ws_owner_failover_candidates(
                    &turn.auth,
                    WebSocketIngress {
                        headers: &self.headers,
                        frame,
                        query: self.query.as_deref(),
                    },
                    body,
                    &fallback.candidates,
                    self.codex_backend,
                    requires_api_key,
                    pool,
                    &excluded,
                )
                .await;
            if self.retain_viable_failover_candidates(
                failed_connection_id,
                failed_upstream_id,
                Some(owner_id),
                turn_id,
                &turn.lane,
                &mut available,
                relay_pool,
            ) {
                selection = Some((
                    available,
                    tier.map(str::to_owned),
                    rewrite,
                    released,
                    charge,
                ));
                break;
            }
        }
        let (available, next_tier, rewrite, released, new_dynamic) = selection?;
        let preserved = rewrite.is_none();
        let is_xai = self.is_xai();
        let turn = self.turns.get_mut(&turn_id)?;
        turn.owner_failover_fallback = None;
        let model = turn.prepared.model.clone();
        self.used_bytes = self
            .used_bytes
            .saturating_sub(released)
            .saturating_add(new_dynamic);
        turn.charged_bytes = turn
            .charged_bytes
            .saturating_sub(released)
            .saturating_add(new_dynamic);
        turn.deferred_unestablished = None;
        if let Some((stripped, frame)) = rewrite {
            turn.body_charged_bytes = json_owned_bytes(&stripped);
            turn.body = Arc::new(stripped);
            turn.frame = frame;
            if let Some(deferred) = turn.prepared.deferred_limit_context.as_mut() {
                deferred.body_resize_pending = true;
            }
            turn.unknown_reasoning_retry = None;
            turn.pending_affinity_keys.clear();
        } else {
            turn.unknown_reasoning_retry = Some(WsUnknownReasoningRetry::PortablePeer);
        }
        turn.plugin_request = None;
        turn.sent_service_tier = next_tier;
        turn.echo_metadata = None;
        turn.pinned = None;
        turn.connection_id = None;
        turn.upstream_id = None;
        turn.sent = false;
        turn.attempted = false;
        turn.response_created = false;
        turn.output_recorded = false;
        turn.overload_recorded = false;
        turn.provider_frame_forwarded = false;
        turn.funding_ambiguous = false;
        turn.matched_funding = None;
        turn.matched_funding_response_id = None;
        turn.metrics.reset_for_retry();
        turn.admitted_session_upstream = None;
        turn.prepared.has_explicit_affinity = false;
        turn.owner_failover_replacement = true;
        turn.owner_failover_requires_api_key = requires_api_key;
        turn.initial_selected_upstream_id = Some(available[0].upstream_id);
        turn.candidate_oauth = available
            .iter()
            .map(|candidate| (candidate.upstream_id, candidate.socket_per_lane))
            .collect();
        turn.has_any_oauth_candidate = available.iter().any(|candidate| !candidate.is_api_key);
        turn.all_candidates_oauth =
            !available.is_empty() && available.iter().all(|candidate| candidate.socket_per_lane);
        turn.prepared.candidates = available.clone();
        turn.live_failover_candidates = available.clone();
        let is_prewarm = !is_xai && is_prewarm_body(&turn.body);
        if self.session_upstream == Some(failed_upstream_id)
            || self.session_upstream == Some(owner_id)
        {
            self.session_upstream = None;
        }
        tracing::warn!(
            owner_upstream_id = %owner_id,
            failed_upstream_id = %failed_upstream_id,
            model = %model,
            preserved,
            "failing over WebSocket OpenAI encrypted reasoning turn on upstream failure"
        );
        Some(WebSocketDispatch {
            turn_id,
            frame: turn.frame.clone(),
            connection_id: None,
            candidates: available,
            stream_id: turn.lane.clone(),
            control: false,
            prefer_api_key_on_final_attempt: !self.codex_backend && !requires_api_key && !preserved,
            has_explicit_affinity: false,
            is_failover_recovery: true,
            is_prewarm,
        })
    }

    async fn try_unpinned_live_failover_dispatch(
        &mut self,
        turn_id: u64,
        failed_upstream_id: Uuid,
        failed_connection_id: Option<u64>,
        relay_pool: &WsRelayPoolSnapshot,
        extra_retained_bytes: usize,
    ) -> Option<WebSocketDispatch> {
        if relay_pool.connect_budget_expired {
            return None;
        }
        let (
            auth,
            frame,
            body,
            candidates,
            requires_api_key,
            reasoning_pool,
            lane,
            released_plugin,
            next_tier_bytes,
        ) = {
            let turn = self.turns.get(&turn_id)?;
            let portable = matches!(
                turn.unknown_reasoning_retry,
                Some(WsUnknownReasoningRetry::PortablePeer)
            );
            // Owner-bound reasoning that its stopped owner could not hand to a
            // preserving peer must not reach a generic candidate either.
            if turn.owner_failover_fallback.is_some()
                && self.lifecycle.websocket_api_key_stopped(failed_upstream_id)
            {
                return None;
            }
            if turn.pinned.is_some()
                || turn.prepared.has_explicit_affinity
                || turn.previous_response_id.is_some()
                || turn.attempt_num >= 3
                || turn.live_failover_candidates.is_empty()
                || turn.deferred_unestablished.is_some()
                || openai_responses_has_account_owned_reference(&turn.body)
                || (!portable
                    && (turn.unknown_reasoning_retry.is_some()
                        || !turn.pending_affinity_keys.is_empty()
                        || turn
                            .body
                            .get("input")
                            .is_some_and(input_has_compaction_item)))
            {
                return None;
            }
            let explicit_store_true = !self.codex_backend
                && turn.body.get("store").and_then(Value::as_bool) == Some(true);
            let failed_is_api_key = turn
                .live_failover_candidates
                .iter()
                .find(|candidate| candidate.upstream_id == failed_upstream_id)
                .map(|candidate| candidate.is_api_key)
                .or_else(|| {
                    failed_connection_id
                        .and_then(|cid| self.connection_oauth.get(&cid).map(|is_oauth| !*is_oauth))
                })
                .or_else(|| {
                    self.lifecycle
                        .websocket_candidate_for_upstream(failed_upstream_id, self.codex_backend)
                        .map(|candidate| candidate.is_api_key)
                })
                .unwrap_or(true);
            let requires_api_key =
                turn.owner_failover_requires_api_key || (explicit_store_true && failed_is_api_key);
            let released_plugin = turn
                .shaped_frame_bytes()
                .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref()));
            let next_tier_bytes =
                sent_service_tier_bytes(turn.body.get("service_tier").and_then(Value::as_str));
            (
                turn.auth.clone(),
                turn.frame.clone(),
                Arc::clone(&turn.body),
                turn.live_failover_candidates.clone(),
                requires_api_key,
                if portable {
                    OpenaiReasoningPool::Oauth
                } else {
                    OpenaiReasoningPool::Any
                },
                turn.lane.clone(),
                released_plugin,
                next_tier_bytes,
            )
        };
        let headroom = self
            .byte_cap
            .saturating_sub(self.used_bytes)
            .saturating_add(released_plugin);
        if next_tier_bytes.saturating_add(extra_retained_bytes) > headroom {
            return None;
        }
        let mut excluded = self.session_excluded_upstreams().into_owned();
        excluded.insert(failed_upstream_id);
        excluded.extend(relay_pool.excluded_upstreams.iter().copied());
        let mut available = self
            .lifecycle
            .filter_available_ws_owner_failover_candidates(
                &auth,
                WebSocketIngress {
                    headers: &self.headers,
                    frame: &frame,
                    query: self.query.as_deref(),
                },
                &body,
                &candidates,
                self.codex_backend,
                requires_api_key,
                reasoning_pool,
                &excluded,
            )
            .await;
        if !self.retain_viable_failover_candidates(
            failed_connection_id,
            failed_upstream_id,
            None,
            turn_id,
            &lane,
            &mut available,
            relay_pool,
        ) {
            return None;
        }
        let (old_released, next_tier, new_tier_bytes) = {
            let turn = self.turns.get(&turn_id)?;
            let next_tier = turn
                .body
                .get("service_tier")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let old_released = turn
                .shaped_frame_bytes()
                .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref()))
                .min(turn.charged_bytes);
            let new_tier_bytes = sent_service_tier_bytes(next_tier.as_deref());
            (old_released, next_tier, new_tier_bytes)
        };
        if new_tier_bytes.saturating_add(extra_retained_bytes)
            > self
                .byte_cap
                .saturating_sub(self.used_bytes)
                .saturating_add(old_released)
        {
            return None;
        }
        let is_xai = self.is_xai();
        let turn = self.turns.get_mut(&turn_id)?;
        let is_prewarm = !is_xai && is_prewarm_body(&turn.body);
        turn.connection_id = None;
        turn.upstream_id = None;
        turn.sent = false;
        turn.attempted = false;
        turn.response_created = false;
        turn.output_recorded = false;
        turn.overload_recorded = false;
        turn.provider_frame_forwarded = false;
        turn.funding_ambiguous = false;
        turn.matched_funding = None;
        turn.matched_funding_response_id = None;
        turn.plugin_request = None;
        let released = old_released.min(turn.charged_bytes);
        self.used_bytes = self
            .used_bytes
            .saturating_sub(released)
            .saturating_add(new_tier_bytes);
        turn.charged_bytes = turn
            .charged_bytes
            .saturating_sub(released)
            .saturating_add(new_tier_bytes);
        turn.sent_service_tier = next_tier;
        turn.echo_metadata = None;
        turn.metrics.reset_for_retry();
        turn.admitted_session_upstream = None;
        turn.owner_failover_replacement = true;
        turn.owner_failover_requires_api_key = requires_api_key;
        turn.candidate_oauth = available
            .iter()
            .map(|candidate| (candidate.upstream_id, candidate.socket_per_lane))
            .collect();
        turn.has_any_oauth_candidate = available.iter().any(|candidate| !candidate.is_api_key);
        turn.all_candidates_oauth =
            !available.is_empty() && available.iter().all(|candidate| candidate.socket_per_lane);
        turn.prepared.candidates = available.clone();
        turn.live_failover_candidates = available.clone();
        if self.session_upstream == Some(failed_upstream_id) {
            self.session_upstream = None;
        }
        Some(WebSocketDispatch {
            turn_id,
            frame,
            connection_id: None,
            candidates: available,
            stream_id: lane,
            control: false,
            prefer_api_key_on_final_attempt: !self.codex_backend && !requires_api_key,
            has_explicit_affinity: false,
            is_failover_recovery: true,
            is_prewarm,
        })
    }

    pub async fn fail_dispatch(
        &mut self,
        turn_id: u64,
        error: &WebSocketError,
    ) -> Vec<WebSocketDispatch> {
        let lane = self.turns.get(&turn_id).map(|turn| turn.lane.clone());
        self.finish_turn(turn_id, Some(error));
        lane.and_then(|lane| self.next_in_lane(&lane))
            .into_iter()
            .collect()
    }

    pub async fn fail_dispatch_with_recovery(
        &mut self,
        turn_id: u64,
        failed_upstream_id: Option<Uuid>,
        error: &WebSocketError,
    ) -> (Vec<WebSocketDispatch>, Option<WebSocketError>) {
        self.fail_dispatch_with_recovery_and_pool(
            turn_id,
            failed_upstream_id,
            error,
            &WsRelayPoolSnapshot::default(),
        )
        .await
    }

    pub async fn fail_dispatch_with_recovery_and_pool(
        &mut self,
        turn_id: u64,
        failed_upstream_id: Option<Uuid>,
        error: &WebSocketError,
        relay_pool: &WsRelayPoolSnapshot,
    ) -> (Vec<WebSocketDispatch>, Option<WebSocketError>) {
        if error.is_upstream_connect_failure()
            && let Some(turn) = self.turns.get(&turn_id)
            && !turn.sent
            && turn.can_replay()
            && turn.suppressed_failover_error.is_none()
            && let Some(failed_id) = failed_upstream_id
                .or(turn.upstream_id)
                .or(turn.initial_selected_upstream_id)
        {
            if let Some((ready, recovery_error)) = self
                .try_recover_codex_previous_response_failover(turn_id, failed_id)
                .await
            {
                return (ready, Some(recovery_error));
            }
            let previous_session_upstream = self.session_upstream;
            let failed_upstream_name = self
                .turns
                .get(&turn_id)
                .map(|turn| {
                    turn.prepared
                        .candidates
                        .iter()
                        .find(|candidate| candidate.upstream_id == failed_id)
                        .map(|candidate| candidate.upstream_name.clone())
                        .unwrap_or_else(|| turn.prepared.route_info.upstream_name.clone())
                })
                .unwrap_or_default();
            let failed_conn = self.turns.get(&turn_id).and_then(|t| t.connection_id);
            let suppressed_bytes = suppressed_failover_retained_bytes(error, &failed_upstream_name);
            if let Some(retry_dispatch) = self
                .try_owner_reasoning_failover_dispatch(
                    turn_id,
                    failed_id,
                    failed_conn,
                    relay_pool,
                    suppressed_bytes,
                )
                .await
            {
                self.record_suppressed_failover_error(
                    turn_id,
                    failed_id,
                    failed_upstream_name,
                    previous_session_upstream,
                    error.clone(),
                    suppressed_bytes,
                );
                return (vec![retry_dispatch], None);
            }
        }
        if !error.is_local_admission_rejection()
            && !error.is_local_proxy_budget()
            && error.code != "authentication_error"
            && let Some(suppressed) = self.turns.get_mut(&turn_id).and_then(|turn| {
                Self::clear_suppressed_failover_error_on_turn(&mut self.used_bytes, turn)
            })
        {
            if self.session_upstream.is_none() {
                self.session_upstream = suppressed.previous_session_upstream;
            }
            if let Some(turn) = self.turns.get_mut(&turn_id) {
                if let Some(uid) = suppressed.upstream_id {
                    turn.upstream_id = Some(uid);
                }
                if !suppressed.upstream_name.is_empty() {
                    turn.prepared.route_info.upstream_name = suppressed.upstream_name;
                }
            }
            let ready = self.fail_dispatch(turn_id, &suppressed.error).await;
            return (ready, Some(suppressed.error));
        }
        let ready = self.fail_dispatch(turn_id, error).await;
        (ready, Some(error.clone()))
    }

    fn evict_oldest_pending_error_terminal(&mut self) -> Option<Option<WebSocketError>> {
        let oldest_id = self
            .pending_error_terminals
            .iter()
            .min_by_key(|(_, pending)| (pending.expires_at, pending.turn_id))
            .map(|(id, _)| id.clone())?;
        let pending = self.pending_error_terminals.remove(&oldest_id)?;
        let emitted = Self::terminal_error_for_pending(&oldest_id, &pending);
        if let Some(owner) = self.owners.get_mut(&oldest_id) {
            owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
        }
        self.settle_turn(pending.turn, pending.error.as_ref());
        Some(emitted)
    }

    fn park_pending_error_terminal(
        &mut self,
        turn_id: u64,
        resp_id: String,
        error: Option<WebSocketError>,
        missing_status: bool,
    ) -> Vec<WebSocketError> {
        let Some(mut turn) = self.detach_turn(turn_id) else {
            return Vec::new();
        };
        // Lane work has completed and the next queued turn may be dispatched now;
        // release concurrency slots while retaining token/cost liability for
        // trailing `response.failed` usage settlement.
        if let Some(reservation) = turn.prepared.reservation.as_ref() {
            reservation.release_concurrent_guards();
        }
        if self.slot_cap == 0 {
            if let Some(owner) = self.owners.get_mut(&resp_id) {
                owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
            }
            let emitted = missing_status
                .then(|| Self::synthetic_terminal_error(&resp_id, turn.lane.clone(), error.clone()))
                .into_iter()
                .collect();
            self.settle_turn(turn, error.as_ref());
            return emitted;
        }
        // OpenAI retained the body charge on the owner at bind time. xAI
        // has no connection-local response owner.
        turn.finish_replay(&mut self.used_bytes);
        if self.is_xai() {
            turn.release_bytes(&mut self.used_bytes, json_owned_bytes(&turn.body));
        }
        turn.body = Arc::new(Value::Null);
        let mut emitted = Vec::new();
        while self.pending_error_terminals.len() >= self.slot_cap {
            let Some(evicted_error) = self.evict_oldest_pending_error_terminal() else {
                break;
            };
            if let Some(err) = evicted_error {
                emitted.push(err);
            }
        }
        let expires_at = std::time::Instant::now() + PENDING_ERROR_TERMINAL_WINDOW;
        self.pending_error_terminals.insert(
            resp_id,
            PendingErrorTerminal {
                turn_id,
                turn,
                error,
                missing_status,
                expires_at,
            },
        );
        emitted
    }

    pub fn next_pending_error_deadline(&self) -> Option<std::time::Instant> {
        self.pending_error_terminals
            .values()
            .map(|pending| pending.expires_at)
            .min()
    }

    pub fn expire_pending_error_terminals(
        &mut self,
        now: std::time::Instant,
    ) -> Vec<WebSocketError> {
        let mut expired: Vec<_> = self
            .pending_error_terminals
            .iter()
            .filter(|(_, pending)| pending.expires_at <= now)
            .map(|(id, pending)| (pending.expires_at, pending.turn_id, id.clone()))
            .collect();
        expired.sort_by_key(|(expires_at, turn_id, _)| (*expires_at, *turn_id));
        let mut emitted = Vec::new();
        for (_, _, id) in expired {
            if let Some(pending) = self.pending_error_terminals.remove(&id) {
                if let Some(err) = Self::terminal_error_for_pending(&id, &pending) {
                    emitted.push(err);
                }
                if let Some(owner) = self.owners.get_mut(&id) {
                    owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
                }
                self.settle_turn(pending.turn, pending.error.as_ref());
            }
        }
        emitted
    }

    /// xAI connection-owned state cannot move to a replacement socket.
    pub fn closes_with_upstream(&self, connection_id: u64) -> bool {
        self.xai_connection
            .is_some_and(|(id, _)| id == connection_id)
    }

    /// Whether the relay has lost the provider connection that owns this session.
    pub fn pinned_upstream_lost(&self) -> bool {
        self.xai_connection
            .is_some_and(|(id, _)| !self.connections.contains_key(&id))
    }

    pub fn connection_closed(&mut self, connection_id: u64, reason: &str) -> WebSocketEventResult {
        self.connection_closed_inner(connection_id, reason, None)
    }

    pub fn connection_closed_with_error(
        &mut self,
        connection_id: u64,
        cause: &WebSocketError,
    ) -> WebSocketEventResult {
        self.connection_closed_inner(connection_id, &cause.message, Some(cause))
    }

    fn connection_closed_inner(
        &mut self,
        connection_id: u64,
        reason: &str,
        cause: Option<&WebSocketError>,
    ) -> WebSocketEventResult {
        self.connections.remove(&connection_id);
        self.connection_lanes.remove(&connection_id);
        self.connection_oauth.remove(&connection_id);
        self.retired_terminals
            .retain(|(conn, _, _)| *conn != connection_id);
        let closes_session = self.closes_with_upstream(connection_id);
        let turn_ids: Vec<_> = self
            .turns
            .iter()
            .filter_map(|(id, turn)| {
                (closes_session || turn.connection_id == Some(connection_id)).then_some(*id)
            })
            .collect();
        let mut result = WebSocketEventResult::default();
        for id in turn_ids {
            let lane = self.turns.get(&id).map(|turn| turn.lane.clone());
            let error = if let Some(cause) =
                cause.filter(|c| c.is_local_proxy_budget() && c.turn_id() == Some(id))
            {
                cause.clone()
            } else {
                WebSocketError::new(502, "upstream_connection_closed", reason)
                    .with_stream(lane.clone().flatten())
                    .with_turn_id(id)
            };
            self.finish_turn(id, Some(&error));
            result.errors.push(error);
        }
        self.connection_signers.remove(&connection_id);
        self.connection_credential_revisions.remove(&connection_id);
        let dead_owners: Vec<_> = self
            .owners
            .iter()
            .filter_map(|(id, owner)| {
                (owner.connection_id == connection_id).then_some((
                    id.clone(),
                    owner.lane.clone(),
                    owner.terminal_delivery,
                    owner.turn_id,
                ))
            })
            .collect();
        self.recent
            .retain(|(connection, _), _| *connection != connection_id);
        for (id, lane, terminal_delivery, owner_turn_id) in dead_owners {
            if matches!(
                terminal_delivery,
                TerminalDelivery::ErrorAwaitingResponseFailed {
                    missing_status: true
                }
            ) {
                result.errors.push(
                    WebSocketError::new(502, "upstream_connection_closed", reason)
                        .with_stream(lane)
                        .with_response_id(&id)
                        .with_turn_id(owner_turn_id),
                );
            }
            self.collect_owner(Some(&id));
        }
        let pending_ids: Vec<_> = self
            .pending_error_terminals
            .iter()
            .filter(|(_, pending)| pending.turn.connection_id == Some(connection_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in pending_ids {
            if let Some(pending) = self.pending_error_terminals.remove(&id) {
                if let Some(owner) = self.owners.get_mut(&id) {
                    owner.terminal_delivery = TerminalDelivery::ResponseTerminalDelivered;
                }
                self.settle_turn(pending.turn, pending.error.as_ref());
            }
        }
        if let Some(session_upstream) = self.session_upstream {
            let still_used = self.connections.values().any(|id| *id == session_upstream)
                || self
                    .owners
                    .values()
                    .any(|owner| owner.upstream_id == session_upstream)
                || self
                    .turns
                    .values()
                    .any(|turn| turn.upstream_id == Some(session_upstream))
                || self
                    .pending_error_terminals
                    .values()
                    .any(|pending| pending.turn.upstream_id == Some(session_upstream));
            if !still_used {
                self.session_upstream = None;
            }
        }
        let lanes: Vec<_> = self.lanes.keys().cloned().collect();
        for lane in lanes {
            if let Some(dispatch) = self.next_in_lane(&lane) {
                result.dispatches.push(dispatch);
            }
        }
        self.prune_empty_lanes();
        result
    }

    pub fn drain(&mut self) {
        let error = WebSocketError::new(
            503,
            "draining",
            "The gateway is draining active WebSocket responses",
        );
        self.finish_session(&error);
    }

    pub fn close(&mut self) {
        let error = WebSocketError::new(
            499,
            "client_closed_request",
            "The client WebSocket closed before the response completed",
        );
        self.finish_session(&error);
    }

    fn finish_session(&mut self, error: &WebSocketError) {
        let turn_ids: Vec<_> = self.turns.keys().copied().collect();
        for turn_id in turn_ids {
            self.finish_turn(turn_id, Some(error));
        }
        let pending = std::mem::take(&mut self.pending_error_terminals);
        for (_, item) in pending {
            let effective = item.error.as_ref().unwrap_or(error);
            self.settle_turn(item.turn, Some(effective));
        }
        self.lanes.clear();
        self.pending_eviction_errors.clear();
        self.retired_terminals.clear();
        self.owners.clear();
        self.recent.clear();
        self.connections.clear();
        self.connection_oauth.clear();
        self.connection_signers.clear();
        self.connection_credential_revisions.clear();
        self.session_upstream = None;
        self.xai_connection = None;
        self.session_oauth = false;
        self.session_rate_limited_upstreams.clear();
        self.session_overloaded_upstreams.clear();
        self.successors.clear();
        self.used_bytes = 0;
        self.control_slots = 0;
    }
}

impl Drop for ResponsesWebSocketGateway {
    fn drop(&mut self) {
        self.close();
    }
}

fn transform_websocket_event(
    context: &ResponseTransformContext,
    request_id: &str,
    model: &str,
    frame: &Bytes,
    cap: usize,
) -> Result<Option<Vec<Bytes>>, WebSocketError> {
    let Some(hook) = context.effective_sse_event_transform_hook() else {
        return Ok(None);
    };
    let provider = match &context.upstream {
        cc_lb_domain::Upstream::AnthropicDirect { .. } => cc_lb_domain::Provider::Anthropic,
        cc_lb_domain::Upstream::OpenaiDirect { .. } => cc_lb_domain::Provider::Openai,
        cc_lb_domain::Upstream::GeminiDirect { .. } => cc_lb_domain::Provider::Gemini,
        cc_lb_domain::Upstream::XaiDirect { .. } => cc_lb_domain::Provider::Xai,
    };
    let error = |message: String| WebSocketError::new(502, "response_transform_error", message);
    let typeless_xai_error = provider == cc_lb_domain::Provider::Xai
        && sonic_rs::get_from_slice(frame, &["type"]).is_err()
        && sonic_rs::get_from_slice(frame, &["error"])
            .is_ok_and(|value| value.is_object() || value.is_str());
    let event_name = if typeless_xai_error {
        "error".to_owned()
    } else {
        let kind = sonic_rs::get_from_slice(frame, &["type"])
            .map_err(|_| error("Upstream event has no valid type".to_owned()))?;
        kind.as_str()
            .ok_or_else(|| error("Upstream event type is not a string".to_owned()))?
            .to_owned()
    };
    match hook
        .transform_sse_event(TransformSseEventRequest {
            request_id: request_id.to_owned(),
            principal: context.principal.clone(),
            upstream: context.upstream.clone(),
            request_method: context.request_method.clone(),
            request_path: context.request_path.clone(),
            canonical_model_id: crate::model_resolution::canonical_model_id(provider, model)
                .to_owned(),
            response_status: StatusCode::OK,
            response_headers: HeaderMap::new(),
            event: SseEvent {
                event: event_name,
                data: frame.clone(),
            },
        })
        .map_err(|source| error(source.to_string()))?
    {
        TransformSseEventResult::Unchanged => Ok(None),
        TransformSseEventResult::Drop => Ok(Some(Vec::new())),
        TransformSseEventResult::Replace { events } => {
            let mut frames = Vec::with_capacity(events.len());
            let mut bytes = 0usize;
            for event in events {
                let mut value: Value = sonic_rs::from_slice(&event.data).map_err(|_| {
                    error("Plugin returned an invalid WebSocket JSON event".to_owned())
                })?;
                let object = value.as_object_mut().ok_or_else(|| {
                    error("Plugin returned a non-object WebSocket event".to_owned())
                })?;
                if !event.event.is_empty() {
                    object.insert("type".to_owned(), Value::String(event.event));
                }
                if object.get("type").and_then(Value::as_str).is_none() {
                    return Err(error(
                        "Plugin returned a WebSocket event without a type".to_owned(),
                    ));
                }
                let frame = Bytes::from(
                    serde_json::to_vec(&value).map_err(|source| error(source.to_string()))?,
                );
                bytes = bytes.saturating_add(frame.len());
                if bytes > cap {
                    return Err(error(
                        "Plugin WebSocket output exceeds the message budget".to_owned(),
                    ));
                }
                frames.push(frame);
            }
            Ok(Some(frames))
        }
    }
}

fn resolve_turn_upstream_label<'a>(
    outcome: StreamTerminationOutcome,
    assigned_upstream_id: Option<Uuid>,
    routed_name: &'a str,
    first_candidate_name: Option<&'a str>,
) -> &'a str {
    let candidate =
        if assigned_upstream_id.is_some() || outcome == StreamTerminationOutcome::ClientCancelled {
            Some(routed_name)
        } else {
            first_candidate_name
        };
    candidate
        .filter(|name| !name.is_empty())
        .unwrap_or("unknown")
}

fn extract_incomplete_reason(value: &Value, signer: Option<&dyn Signer>) -> Option<String> {
    let reason = value
        .pointer("/response/incomplete_details/reason")
        .and_then(Value::as_str)
        .filter(|reason| !reason.is_empty())?;
    let scrubbed = signer.map_or(std::borrow::Cow::Borrowed(reason), |signer| {
        signer.scrub_secrets(reason)
    });
    let redacted = cc_lb_observability::RedactionPolicy::default().redact_text(&scrubbed);
    Some(cc_lb_observability::truncate_reason(&redacted))
}

fn classify_terminal_frame(
    kind: &str,
    value: &Value,
    lane: &Option<String>,
    signer: Option<&dyn Signer>,
) -> (Option<WebSocketError>, Option<Option<String>>) {
    match kind {
        "response.completed" => (None, None),
        "response.incomplete" => {
            let has_response_error = value
                .pointer("/response/error")
                .is_some_and(|error| !error.is_null());
            if !has_response_error {
                (None, Some(extract_incomplete_reason(value, signer)))
            } else {
                let mut error = native_terminal_error_with_signer(value, lane, signer);
                if error.native_code.is_none() {
                    error = error.with_native_code("response.incomplete".to_owned());
                }
                (Some(error), None)
            }
        }
        _ => {
            let mut error = native_terminal_error_with_signer(value, lane, signer);
            if error.native_code.is_none() {
                error = error.with_native_code(kind.to_owned());
            }
            (Some(error), None)
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn native_terminal_error(value: &Value, lane: &Option<String>) -> WebSocketError {
    native_terminal_error_with_signer(value, lane, None)
}

#[cfg(test)]
fn is_openai_rate_or_usage_limit_ws_error(
    value: &Value,
    lane: &Option<String>,
    signer: Option<&dyn Signer>,
) -> bool {
    native_terminal_error_with_signer(value, lane, signer).status == 429
}

fn native_terminal_error_with_signer(
    value: &Value,
    lane: &Option<String>,
    signer: Option<&dyn Signer>,
) -> WebSocketError {
    let classified = crate::error_envelope::classify_provider_error(value, 502, None);
    let raw_message = classified
        .message
        .as_deref()
        .unwrap_or("The provider response did not complete successfully");
    let scrubbed = signer.map_or(std::borrow::Cow::Borrowed(raw_message), |signer| {
        signer.scrub_secrets(raw_message)
    });
    let redacted = cc_lb_observability::RedactionPolicy::default().redact_text(&scrubbed);
    let message = cc_lb_observability::truncate_reason(&redacted);
    let mut error = if classified.native_code.as_deref() == Some("previous_response_not_found")
        || message.contains("Invalid `previous_response_id`")
    {
        WebSocketError::new(400, "previous_response_not_found", message).with_stream(lane.clone())
    } else {
        WebSocketError::new(classified.status, "upstream_stream_error", message)
            .with_stream(lane.clone())
    };
    if let Some(code) = classified.native_code {
        error = error.with_native_code(code);
    }
    error
}

fn stream_id(value: &Value) -> Result<Option<String>, WebSocketError> {
    match value.get("stream_id") {
        None => Ok(None),
        Some(Value::String(id))
            if !id.is_empty()
                && id.len() <= 256
                && id.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                }) =>
        {
            Ok(Some(id.clone()))
        }
        _ => Err(WebSocketError::new(
            400,
            "invalid_stream_id",
            "stream_id must contain 1-256 letters, numbers, underscores, hyphens, or periods",
        )),
    }
}

fn json_owned_bytes(value: &Value) -> usize {
    let own = std::mem::size_of::<Value>();
    match value {
        Value::String(value) => own.saturating_add(value.len()),
        Value::Array(values) => values.iter().fold(own, |total, value| {
            total.saturating_add(json_owned_bytes(value))
        }),
        Value::Object(values) => values.iter().fold(own, |total, (key, value)| {
            total
                .saturating_add(key.len())
                .saturating_add(json_owned_bytes(value))
                .saturating_add(4 * std::mem::size_of::<usize>())
        }),
        _ => own,
    }
}

fn terminate_error(observer: &LifecycleContext, error: &WebSocketError) {
    observer.terminate_failure(InternalFailure {
        status: StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
        error_code: error.code,
        error: cc_lb_domain::InternalError {
            stage: if error.code == "authentication_error" {
                cc_lb_domain::InternalErrorStage::Authn
            } else {
                cc_lb_domain::InternalErrorStage::Relay
            },
            kind: if error.status < 500 {
                cc_lb_domain::InternalErrorKind::InvalidInput
            } else {
                cc_lb_domain::InternalErrorKind::Unavailable
            },
            message: Some(error.message.clone()),
        },
    });
}

fn usage_snapshot(usage: UsageCounts) -> UsageSnapshot {
    UsageSnapshot {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        input_image_tokens: usage.input_image_tokens,
        output_image_tokens: usage.output_image_tokens,
        cache_creation_input_tokens: usage.cache_creation_input_tokens,
        cache_creation_input_tokens_5m: usage.cache_creation_input_tokens_5m,
        cache_creation_input_tokens_1h: usage.cache_creation_input_tokens_1h,
        cache_read_input_tokens: usage.cache_read_input_tokens,
        cache_write_input_tokens: usage.cache_write_input_tokens,
        cache_write_evidence: match usage.cache_write_evidence {
            crate::usage_parser::CacheTokenEvidence::Unreported => None,
            crate::usage_parser::CacheTokenEvidence::Zero => {
                Some(cc_lb_request_log::RequestCacheEvidence::Zero)
            }
            crate::usage_parser::CacheTokenEvidence::Positive => {
                Some(cc_lb_request_log::RequestCacheEvidence::Positive)
            }
            crate::usage_parser::CacheTokenEvidence::Invalid => {
                Some(cc_lb_request_log::RequestCacheEvidence::Invalid)
            }
        },
        cache_write_input_tokens_30m: usage.cache_write_input_tokens_30m,
        cache_write_input_tokens_12h: usage.cache_write_input_tokens_12h,
        cache_read_evidence: match usage.cache_read_evidence {
            crate::usage_parser::CacheTokenEvidence::Unreported => None,
            crate::usage_parser::CacheTokenEvidence::Zero => {
                Some(cc_lb_request_log::RequestCacheEvidence::Zero)
            }
            crate::usage_parser::CacheTokenEvidence::Positive => {
                Some(cc_lb_request_log::RequestCacheEvidence::Positive)
            }
            crate::usage_parser::CacheTokenEvidence::Invalid => {
                Some(cc_lb_request_log::RequestCacheEvidence::Invalid)
            }
        },
        cache_creation_evidence: match usage.cache_creation_evidence {
            crate::usage_parser::CacheTokenEvidence::Unreported => None,
            crate::usage_parser::CacheTokenEvidence::Zero => {
                Some(cc_lb_request_log::RequestCacheEvidence::Zero)
            }
            crate::usage_parser::CacheTokenEvidence::Positive => {
                Some(cc_lb_request_log::RequestCacheEvidence::Positive)
            }
            crate::usage_parser::CacheTokenEvidence::Invalid => {
                Some(cc_lb_request_log::RequestCacheEvidence::Invalid)
            }
        },
        thinking_tokens: usage.thinking_tokens,
        tool_use_prompt_tokens: usage.tool_use_prompt_tokens,
        service_tier: usage.service_tier,
        iterations: usage.iterations,
        pricing_slices: usage.pricing_slices,
        provider_cost_usd_ticks: usage.provider_cost_usd_ticks,
        num_server_side_tools_used: usage.num_server_side_tools_used,
        num_sources_used: usage.num_sources_used,
        server_side_tool_usage: usage.server_side_tool_usage,
        prefer_provider_cost_when_zero_token: usage.prefer_provider_cost_when_zero_token,
    }
}

fn lane_bytes(lane: &Option<String>) -> usize {
    std::mem::size_of::<Lane>().saturating_add(lane.as_ref().map_or(0, String::len))
}

fn distinct_frame_bytes(original: &Bytes, shaped: &Bytes) -> usize {
    if original.as_ptr() == shaped.as_ptr() && original.len() == shaped.len() {
        0
    } else {
        shaped.len()
    }
}

const MAX_COMPACT_METADATA_BYTES: usize = 4096;

/// Extract only the small, bounded scalar/routing metadata from a request body
/// so committed turns and `ResponseOwner` entries never retain multi-megabyte
/// `input`, `instructions`, or `tools` payloads.
fn compact_owner_body(body: &Value) -> Arc<Value> {
    let mut map = serde_json::Map::new();
    if let Some(obj) = body.as_object() {
        for key in [
            "model",
            "service_tier",
            "prompt_cache_key",
            "safety_identifier",
            "user",
            "session_id",
        ] {
            if let Some(Value::String(s)) = obj.get(key)
                && s.len() <= 512
            {
                map.insert(key.to_owned(), Value::String(s.clone()));
            }
        }
        for key in ["store", "generate"] {
            if let Some(Value::Bool(b)) = obj.get(key) {
                map.insert(key.to_owned(), Value::Bool(*b));
            }
        }
        for key in ["max_output_tokens", "max_completion_tokens"] {
            if let Some(Value::Number(n)) = obj.get(key) {
                map.insert(key.to_owned(), Value::Number(n.clone()));
            }
        }
        if let Some(effort) = obj
            .get("reasoning")
            .and_then(|r| r.get("effort"))
            .and_then(Value::as_str)
            && effort.len() <= 128
        {
            let mut reasoning = serde_json::Map::new();
            reasoning.insert("effort".to_owned(), Value::String(effort.to_owned()));
            map.insert("reasoning".to_owned(), Value::Object(reasoning));
        }
        if let Some(val) = obj.get("metadata")
            && let Some(meta_obj) = val.as_object()
        {
            if json_owned_bytes(val) <= MAX_COMPACT_METADATA_BYTES {
                map.insert("metadata".to_owned(), val.clone());
            } else {
                let mut compact_meta = serde_json::Map::new();
                for (k, max_len) in [("user_id", 1024), ("session_id", 512), ("sessionId", 512)] {
                    if let Some(Value::String(s)) = meta_obj.get(k)
                        && s.len() <= max_len
                    {
                        compact_meta.insert(k.to_owned(), Value::String(s.clone()));
                    }
                }
                if !compact_meta.is_empty() {
                    map.insert("metadata".to_owned(), Value::Object(compact_meta));
                }
            }
        }
        if let Some(val) = obj.get("client_metadata")
            && let Some(cm_obj) = val.as_object()
        {
            if json_owned_bytes(val) <= MAX_COMPACT_METADATA_BYTES {
                map.insert("client_metadata".to_owned(), val.clone());
            } else {
                let mut compact_cm = serde_json::Map::new();
                for k in ["session_id", "session-id"] {
                    if let Some(Value::String(s)) = cm_obj.get(k)
                        && s.len() <= 512
                    {
                        compact_cm.insert(k.to_owned(), Value::String(s.clone()));
                    }
                }
                if !compact_cm.is_empty() {
                    map.insert("client_metadata".to_owned(), Value::Object(compact_cm));
                }
            }
        }
    }
    Arc::new(Value::Object(map))
}

#[cfg(test)]
fn owner_bytes(id: &str, owner: &ResponseOwner) -> usize {
    owner_metadata_bytes(id, owner)
}

fn owner_metadata_bytes(id: &str, owner: &ResponseOwner) -> usize {
    std::mem::size_of::<ResponseOwner>()
        .saturating_add(owner.principal_id.len())
        .saturating_add(std::mem::size_of::<(u64, Option<String>)>())
        .saturating_add(id.len().saturating_mul(3))
        .saturating_add(owner.lane.as_ref().map_or(0, String::len).saturating_mul(2))
        .saturating_add(json_owned_bytes(&owner.body))
        .saturating_add(owner.echo_metadata.as_ref().map_or(0, json_owned_bytes))
}

fn parse_client_frame(
    _authenticated: &Authenticated,
    frame: &Bytes,
    cap: usize,
) -> Result<Value, WebSocketError> {
    if frame.len() > cap {
        return Err(WebSocketError::new(
            413,
            "request_too_large",
            "WebSocket message exceeds the configured body cap",
        ));
    }
    sonic_rs::from_slice(frame).map_err(|_| {
        WebSocketError::new(
            400,
            "invalid_json",
            "WebSocket client message must be valid JSON",
        )
    })
}

fn observe_authenticated_frame(observer: &LifecycleContext, info: cc_lb_lifecycle::AuthInfo) {
    observer.mark_authn_reached();
    observer.set_protocol(cc_lb_request_log::RequestProtocol::Websocket);
    observer.emit_request_started(true);
    observer.emit_lifecycle(LifecycleEvent::AuthCompleted {
        event_id: observer.event_id().to_owned(),
        result: Ok(info),
    });
}

fn observe_admission_parsed_frame(
    observer: &LifecycleContext,
    path: &str,
    frame: &Bytes,
    body: &Value,
) {
    observer.emit_lifecycle(LifecycleEvent::ParseCompleted {
        event_id: observer.event_id().to_owned(),
        result: Ok(cc_lb_lifecycle::ParseInfo {
            path: path.to_owned(),
            method: "GET".to_owned(),
            model: body.get("model").and_then(Value::as_str).map(str::to_owned),
            stream: true,
            body_bytes: frame.len() as u64,
            thinking_budget_tokens: None,
            reasoning_effort: crate::responses_wire::reasoning_effort_from_responses_body(body),
            thinking_level: None,
            cache_breakpoints: Vec::new(),
            cache_prefix_hash: None,
            thread_id: None,
            observed_session_id: None,
            request_kind: None,
            claude_agent_id: None,
            claude_parent_agent_id: None,
            parent_session_id: None,
            client_app: None,
            session_id_source: None,
            harness_identity: None,
            message_id: None,
            message_index: None,
            message_count: None,
            cache_control_message_indices: Vec::new(),
            native_cache: None,
            keepalive_session_key_hash: None,
        }),
    });
}

fn queued_control_bytes(frame: &Bytes) -> usize {
    frame.len().saturating_add(std::mem::size_of::<Bytes>())
}

fn steering_id_bytes(id: &str) -> usize {
    id.len()
        .saturating_add(std::mem::size_of::<String>())
        .saturating_add(2 * std::mem::size_of::<usize>())
}

fn sanitize_client_event_type(kind: &str) -> String {
    const MAX_CHARS: usize = 64;
    let redacted = cc_lb_observability::RedactionPolicy::default().redact_text(kind);
    let mut out = String::with_capacity(redacted.len().min(MAX_CHARS + 3));
    for (count, ch) in redacted.chars().enumerate() {
        if count == MAX_CHARS {
            out.push_str("...");
            break;
        }
        out.push(if ch.is_control() { '?' } else { ch });
    }
    out
}

#[cfg(test)]
fn observed_response_usage(
    response: &Value,
    policy: ServiceTierMergePolicy,
) -> Option<(UsageCounts, bool)> {
    observed_response_usage_for_shape(response, policy, UsageShape::OpenaiResponses)
}

fn observed_response_usage_for_shape(
    response: &Value,
    policy: ServiceTierMergePolicy,
    shape: UsageShape,
) -> Option<(UsageCounts, bool)> {
    let reported = response
        .get("usage")
        .or_else(|| {
            response
                .get("response")
                .and_then(|value| value.get("usage"))
        })?
        .as_object()?;
    let input = reported.get("input_tokens").and_then(Value::as_u64);
    let output = reported.get("output_tokens").and_then(Value::as_u64);
    if input.is_none() && output.is_none() {
        return None;
    }
    let mut usage =
        observe_non_stream_json_value_for_shape_with_policy(response, shape, policy).usage;
    if policy == ServiceTierMergePolicy::Standard
        && let Some(tier) = response
            .get("service_tier")
            .and_then(Value::as_str)
            .or_else(|| {
                response
                    .get("response")
                    .and_then(|value| value.get("service_tier"))
                    .and_then(Value::as_str)
            })
    {
        usage.service_tier = Some(tier.to_owned());
    }
    Some((usage, input.is_some() && output.is_some()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use cc_lb_clock::Clock as _;
    use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
    use std::fmt::Debug;
    use std::sync::{Arc, Mutex};

    use cc_lb_control::api_keys::limit_engine::{ApiKeyUsageHandle, RejectReason};
    use cc_lb_control::api_keys::principal_view::PrincipalView;
    use cc_lb_storage_api::principal::{Limit, LimitKind};
    use cc_lb_storage_api::{ApiKeyUsageBucketQuery, MetaStore, Storage, StoredApiKeyRecord};
    use tracing::{Event, Level, Subscriber};
    use tracing_subscriber::layer::{Context, SubscriberExt as _};
    use tracing_subscriber::{Layer, Registry};

    #[test]
    fn resolve_turn_upstream_label_handles_assigned_queued_and_empty_names() {
        use StreamTerminationOutcome::{ClientCancelled, Completed, ProxyError};
        for (outcome, assigned, routed, candidate, expected) in [
            (
                Completed,
                Some(Uuid::nil()),
                "assigned",
                Some("first"),
                "assigned",
            ),
            (Completed, Some(Uuid::nil()), "reused", None, "reused"),
            (ProxyError, None, "unassigned", Some("queued"), "queued"),
            (ProxyError, None, "openai", None, "unknown"),
            (ClientCancelled, None, "openai", None, "openai"),
            (ClientCancelled, None, "openai", Some("queued"), "openai"),
            (ClientCancelled, None, "", None, "unknown"),
            (ProxyError, None, "unassigned", Some(""), "unknown"),
            (Completed, Some(Uuid::nil()), "", Some("first"), "unknown"),
        ] {
            assert_eq!(
                resolve_turn_upstream_label(outcome, assigned, routed, candidate),
                expected
            );
        }
    }

    #[test]
    fn incomplete_terminal_classification_distinguishes_clean_and_error_payloads() {
        let lane = Some("main".to_owned());
        for response in [
            serde_json::json!({"incomplete_details": {"reason": "max_output_tokens"}}),
            serde_json::json!({"error": null, "incomplete_details": {"reason": "max_output_tokens"}}),
        ] {
            let (failure, reason) = classify_terminal_frame(
                "response.incomplete",
                &serde_json::json!({"response": response}),
                &lane,
                None,
            );
            assert!(failure.is_none());
            assert_eq!(reason, Some(Some("max_output_tokens".to_owned())));
        }
        for (payload, code) in [
            (
                serde_json::json!({"code": "provider_code"}),
                "provider_code",
            ),
            (
                serde_json::json!({"type": "provider_type"}),
                "provider_type",
            ),
            (
                serde_json::json!({"message": "failed"}),
                "response.incomplete",
            ),
            (serde_json::json!({}), "response.incomplete"),
            (serde_json::json!("boom"), "response.incomplete"),
            (serde_json::json!(true), "response.incomplete"),
            (serde_json::json!(0), "response.incomplete"),
        ] {
            let (failure, reason) = classify_terminal_frame(
                "response.incomplete",
                &serde_json::json!({"response": {"error": payload}}),
                &lane,
                None,
            );
            let failure = failure.expect("every non-null error is a provider failure");
            assert_eq!(failure.code, "upstream_stream_error");
            assert_eq!(failure.native_code.as_deref(), Some(code));
            assert_eq!(reason, None);
        }
        let (failure, reason) =
            classify_terminal_frame("response.completed", &serde_json::json!({}), &lane, None);
        assert!(failure.is_none() && reason.is_none());
        for kind in ["response.failed", "error"] {
            let (failure, reason) =
                classify_terminal_frame(kind, &serde_json::json!({}), &lane, None);
            assert!(failure.is_some() && reason.is_none());
        }
    }

    fn terminal_fixture_gateway(
        fixture: &DirectAccountingFixture,
        observer: Option<LifecycleContext>,
    ) -> ResponsesWebSocketGateway {
        let mut gateway = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            HeaderMap::new(),
            16_384,
            8,
        );
        gateway.turns.insert(
            1,
            Turn {
                auth: fixture.auth.clone(),
                prepared_signers: HashMap::new(),
                initial_selected_upstream_id: Some(Uuid::nil()),
                candidate_oauth: HashMap::new(),
                prepared: PreparedWebSocketTurn {
                    oauth_compat: false,
                    oauth_transport: false,
                    explicit_store: Some(false),
                    candidates: Vec::new(),
                    observer,
                    completion_observer: Arc::new(
                        crate::completion_observer::CompletionObserver::new(),
                    ),
                    prompt_cache_observation_context: None,
                    reservation: None,
                    deferred_limit_context: None,
                    limit_engine: None,
                    principal_id: DIRECT_PRINCIPAL.to_owned(),
                    key_id: fixture.record.key_hash_b64.clone(),
                    model: "gpt-test".to_owned(),
                    store: false,
                    span: Span::none(),
                    setup_timings: Default::default(),
                    route_info: serde_json::from_value(serde_json::json!({
                        "upstream_id": Uuid::nil(), "upstream_name": "assigned", "model": "gpt-test"
                    }))
                    .unwrap(),
                    request_id: "terminal-fixture".to_owned(),
                    unknown_reasoning_plan: WsUnknownReasoningPlan::None,
                    has_explicit_affinity: false,
                    owner_failover_fallback: None,
                    reconciled_body: None,
                },
                body: Arc::new(serde_json::json!({})),
                frame: Bytes::new(),
                lane: None,
                connection_id: Some(1),
                upstream_id: Some(Uuid::nil()),
                pinned: None,
                response_id: Some("resp_fixture".to_owned()),
                previous_response_id: None,
                steer_parent: None,
                steer_submissions: 0,
                accepted_steers: HashSet::new(),
                controls: VecDeque::new(),
                sent: true,
                attempted: true,
                attempt_num: 1,
                charged_bytes: 0,
                usage: None,
                usage_complete: false,
                incomplete_reason: None,
                plugin_request: None,
                sent_service_tier: None,
                echo_metadata: None,
                metrics: ResponsesStreamMetrics::new(),
                funding_ambiguous: false,
                matched_funding: None,
                matched_funding_response_id: None,
                response_created: false,
                output_recorded: false,
                overload_recorded: false,
                provider_frame_forwarded: false,
                unknown_reasoning_retry: None,
                unknown_reasoning_retried: false,
                pending_affinity_keys: Vec::new(),
                deferred_unestablished: None,
                has_any_oauth_candidate: false,
                all_candidates_oauth: false,
                admitted_session_upstream: None,
                owner_failover_replacement: false,
                owner_failover_requires_api_key: false,
                owner_failover_fallback: None,
                live_failover_candidates: Vec::new(),
                suppressed_failover_error: None,
                rate_limit_epoch: 0,
            },
        );
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );
        gateway
    }

    fn install_api_key_stop_upstreams(
        lifecycle: &Lifecycle,
        records: Vec<cc_lb_storage_api::UpstreamRecord>,
    ) {
        let holder = lifecycle.dynamic_view();
        let current = holder.load();
        holder.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&current)
                .upstream_records(records)
                .build(),
        );
    }

    fn api_key_stop_upstream(
        id: u128,
        kind: cc_lb_storage_api::UpstreamKind,
        revision: u64,
        credential_mode: cc_lb_domain::CredentialMode,
    ) -> cc_lb_storage_api::UpstreamRecord {
        cc_lb_storage_api::UpstreamRecord {
            id: Uuid::from_u128(id),
            name: format!("api-key-stop-{id}"),
            kind,
            enabled: true,
            revision,
            credential_mode,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn websocket_api_key_stop_requires_explicit_evidence_and_signed_revision() {
        use cc_lb_domain::CredentialMode;
        use cc_lb_storage_api::{ApiKeyStopReason, UpstreamKind};

        let fixture = DirectAccountingFixture::new().await;
        let invalid_body: &[u8] =
            br#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error","code":"invalid_api_key"}}"#;
        let billing_body: &[u8] =
            br#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota","code":"insufficient_quota"}}"#;
        let malformed_body: &[u8] =
            br#"{"error":{"message":"Unknown parameter","type":"invalid_request_error","code":"unknown_parameter"}}"#;
        let generic_401_body: &[u8] =
            br#"{"error":{"message":"Unauthorized","type":"invalid_request_error"}}"#;
        let rate_body: &[u8] =
            br#"{"error":{"message":"Rate limit reached","type":"requests","code":"rate_limit_exceeded"}}"#;
        // (case, kind, record revision, credential mode, signed revision, status, body, expected)
        let cases = [
            (
                "invalid key",
                UpstreamKind::OpenaiApiKey,
                3,
                CredentialMode::StoredSecret,
                3,
                401,
                invalid_body,
                Some(ApiKeyStopReason::Invalid),
            ),
            (
                "billing stop",
                UpstreamKind::OpenaiApiKey,
                3,
                CredentialMode::StoredSecret,
                3,
                429,
                billing_body,
                Some(ApiKeyStopReason::Billing),
            ),
            (
                "rotated credential",
                UpstreamKind::OpenaiApiKey,
                4,
                CredentialMode::StoredSecret,
                3,
                401,
                invalid_body,
                None,
            ),
            (
                "malformed request",
                UpstreamKind::OpenaiApiKey,
                3,
                CredentialMode::StoredSecret,
                3,
                400,
                malformed_body,
                None,
            ),
            (
                "generic unauthorized",
                UpstreamKind::OpenaiApiKey,
                3,
                CredentialMode::StoredSecret,
                3,
                401,
                generic_401_body,
                None,
            ),
            (
                "ordinary rate limit",
                UpstreamKind::OpenaiApiKey,
                3,
                CredentialMode::StoredSecret,
                3,
                429,
                rate_body,
                None,
            ),
            (
                "server error",
                UpstreamKind::OpenaiApiKey,
                3,
                CredentialMode::StoredSecret,
                3,
                503,
                invalid_body,
                None,
            ),
            (
                "oauth upstream",
                UpstreamKind::OpenaiOauth,
                3,
                CredentialMode::Oauth,
                3,
                401,
                invalid_body,
                None,
            ),
            (
                "workload identity credential",
                UpstreamKind::OpenaiApiKey,
                3,
                CredentialMode::Wif,
                3,
                401,
                invalid_body,
                None,
            ),
        ];
        let records: Vec<_> = cases
            .iter()
            .enumerate()
            .map(|(index, (_, kind, revision, mode, ..))| {
                api_key_stop_upstream(index as u128 + 1, *kind, *revision, *mode)
            })
            .collect();
        install_api_key_stop_upstreams(&fixture.lifecycle, records.clone());
        for ((case, _, _, _, signed_revision, status, body, expected), record) in
            cases.iter().zip(&records)
        {
            let recorded = fixture.lifecycle.record_websocket_api_key_stop(
                record.id,
                *signed_revision,
                "gpt-test",
                *status,
                body,
            );
            let stop = fixture
                .lifecycle
                .dynamic_view()
                .load()
                .api_key_stops
                .pending()
                .into_iter()
                .find(|row| row.upstream_id == record.id);
            assert_eq!(recorded, expected.is_some(), "{case}");
            assert_eq!(stop.as_ref().map(|stop| stop.reason), *expected, "{case}");
            if *expected == Some(ApiKeyStopReason::Billing) {
                assert_eq!(stop.map(|stop| stop.model).as_deref(), Some("gpt-test"));
            }
        }
    }

    #[tokio::test]
    async fn websocket_turn_error_frame_records_api_key_stop_on_signed_revision_only() {
        use cc_lb_domain::CredentialMode;
        use cc_lb_storage_api::{ApiKeyStopReason, UpstreamKind};

        let billing_frame = Bytes::from_static(
            br#"{"type":"error","status":429,"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"You exceeded your current quota"}}"#,
        );
        let failed_frame = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_fixture","status":"failed","error":{"type":"insufficient_quota","code":"insufficient_quota","message":"You exceeded your current quota"}}}"#,
        );
        let rate_frame = Bytes::from_static(
            br#"{"type":"error","status":429,"error":{"type":"requests","code":"rate_limit_exceeded","message":"Rate limit reached"}}"#,
        );
        // (case, frame, connection revision, expected stop, expect rate-limit cooldown)
        let cases = [
            (
                "billing error frame",
                &billing_frame,
                Some(7),
                Some(ApiKeyStopReason::Billing),
                false,
            ),
            (
                "billing response.failed",
                &failed_frame,
                Some(7),
                Some(ApiKeyStopReason::Billing),
                false,
            ),
            (
                "connection signed before rotation",
                &billing_frame,
                Some(6),
                None,
                true,
            ),
            (
                "connection without captured revision",
                &billing_frame,
                None,
                None,
                true,
            ),
            ("ordinary rate limit", &rate_frame, Some(7), None, true),
        ];
        for (case, frame, connection_revision, expected, expect_cooldown) in cases {
            let fixture = DirectAccountingFixture::new().await;
            let record = api_key_stop_upstream(
                0,
                UpstreamKind::OpenaiApiKey,
                7,
                CredentialMode::StoredSecret,
            );
            install_api_key_stop_upstreams(&fixture.lifecycle, vec![record.clone()]);
            let mut gateway = terminal_fixture_gateway(&fixture, None);
            gateway.connection_lanes.insert(1, None);
            gateway.connections.insert(1, record.id);
            if let Some(revision) = connection_revision {
                gateway.connection_credential_revisions.insert(1, revision);
            }
            // A response.failed terminal names the already committed response.
            // A standalone error may arrive before any response identity.
            if frame != &failed_frame {
                gateway.turns.get_mut(&1).expect("fixture turn").response_id = None;
            }
            let _ = gateway
                .observe_provider_message(
                    1,
                    frame,
                    frame,
                    true,
                    None,
                    None,
                    None,
                    None,
                    &WsRelayPoolSnapshot::default(),
                )
                .await;
            let stop = fixture
                .lifecycle
                .dynamic_view()
                .load()
                .api_key_stops
                .pending()
                .into_iter()
                .find(|row| row.upstream_id == record.id);
            assert_eq!(stop.map(|stop| stop.reason), expected, "{case}");
            assert_eq!(
                gateway.session_rate_limited_upstreams.contains(&record.id),
                expect_cooldown,
                "{case}: an API-key stop is not a rate-limit cooldown"
            );
        }
    }

    #[tokio::test]
    async fn oauth_public_frame_uses_normalized_echo_metadata() {
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = terminal_fixture_gateway(&fixture, None);
        gateway.connection_lanes.insert(1, None);
        let frame = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_fixture"}}"#,
        );
        {
            let turn = gateway.turns.get_mut(&1).expect("fixture turn");
            turn.prepared.oauth_transport = true;
            turn.prepared.oauth_compat = true;
            turn.body = Arc::new(serde_json::json!({"metadata":{"raw":"must not echo"}}));
            turn.echo_metadata = None;
        }
        assert!(gateway.oauth_public_frame(1, &frame).is_none());

        gateway
            .turns
            .get_mut(&1)
            .expect("fixture turn")
            .echo_metadata = Some(serde_json::json!({"normalized":"echo"}));
        let output = gateway
            .oauth_public_frame(1, &frame)
            .expect("normalized echo frame");
        let output: Value = sonic_rs::from_slice(&output).expect("JSON frame");
        assert_eq!(
            output["response"]["metadata"],
            serde_json::json!({"normalized":"echo"})
        );
    }

    #[tokio::test]
    async fn extract_incomplete_reason_redacts_and_bounds_utf8() {
        assert_eq!(
            extract_incomplete_reason(&serde_json::json!({}), None),
            None
        );
        for reason in [Value::Null, serde_json::json!(""), serde_json::json!(42)] {
            assert_eq!(
                extract_incomplete_reason(
                    &serde_json::json!({"response": {"incomplete_details": {"reason": reason}}}),
                    None,
                ),
                None
            );
        }
        let extract = |reason: String| {
            extract_incomplete_reason(
                &serde_json::json!({"response": {"incomplete_details": {"reason": reason}}}),
                None,
            )
            .unwrap()
        };
        assert_eq!(extract("a".repeat(600)), "a".repeat(600));
        let unicode = extract("한".repeat(600));
        assert!(unicode.len() <= 1024);
        assert!(unicode.ends_with("...[truncated]"));
        assert!(std::str::from_utf8(unicode.as_bytes()).is_ok());
        let secret = "sk-secret-abcdefghijklmnopqrstuvwxyz123456789";
        let reason = format!("{} Bearer {secret} {}", "x".repeat(990), "z".repeat(200));
        let sanitized = extract(reason.clone());
        assert_eq!(
            sanitized,
            cc_lb_observability::truncate_reason(
                &cc_lb_observability::RedactionPolicy::default().redact_text(&reason)
            )
        );
        assert!(!sanitized.contains("sk-secret"));
        assert!(!sanitized.contains("abcdefghijklmnopqrstuvwxyz"));
        assert!(sanitized.len() <= 1024);
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = terminal_fixture_gateway(&fixture, None);
        let delta = Bytes::from_static(
            br#"{"type":"response.output_text.delta","delta":"unchanged","response":{"incomplete_details":{"reason":"not terminal"}}}"#
        );
        assert!(
            gateway
                .observe_provider_message(
                    1,
                    &delta,
                    &delta,
                    true,
                    None,
                    None,
                    None,
                    None,
                    &WsRelayPoolSnapshot::default(),
                )
                .await
                .unwrap()
                .forward
        );
        assert_eq!(gateway.turns[&1].incomplete_reason, None);
    }

    #[test]
    fn incomplete_reason_scrubs_exact_secret_before_redaction_and_truncation() {
        use cc_lb_signers::{ProviderKeyKind, ProviderKeySigner};

        let secret = "opaque_custom_cred_xyz987";
        let signer = ProviderKeySigner::new(ProviderKeyKind::Openai, secret).unwrap();
        let policy = cc_lb_observability::RedactionPolicy::default();
        assert_eq!(policy.redact_text(secret), secret);
        for prefix_len in [0, 990, 1000, 1015] {
            let reason = format!(
                "{}{secret} Bearer sk-secret-abcdefghijklmnopqrstuvwxyz123456789 {}",
                "x".repeat(prefix_len),
                "한".repeat(200)
            );
            let value = serde_json::json!({
                "response": {"incomplete_details": {"reason": reason}}
            });
            let sanitized = extract_incomplete_reason(&value, Some(&signer)).unwrap();
            let expected = cc_lb_observability::truncate_reason(
                &policy.redact_text(&reason.replace(secret, "[REDACTED]")),
            );
            assert_eq!(sanitized, expected, "prefix length {prefix_len}");
            assert!(!sanitized.contains("opaque"));
            assert!(!sanitized.contains("sk-secret"));
            assert!(sanitized.len() <= 1024);
            assert!(std::str::from_utf8(sanitized.as_bytes()).is_ok());
        }
    }

    #[tokio::test]
    async fn assigned_connection_retains_signer_until_connection_or_session_closes() {
        use cc_lb_signers::{ProviderKeyKind, ProviderKeySigner};

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.attach_lifecycle_assembler(16);
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("exact-secret-terminal".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        let secret = "opaque_custom_cred_xyz987";
        let signer: Arc<dyn Signer> =
            Arc::new(ProviderKeySigner::new(ProviderKeyKind::Openai, secret).unwrap());
        gateway
            .turns
            .get_mut(&1)
            .unwrap()
            .prepared_signers
            .insert(Uuid::nil(), (signer.clone(), None));
        gateway.assign_connection(1, 1, Uuid::nil(), "assigned");
        assert!(Arc::ptr_eq(&gateway.connection_signers[&1], &signer));
        let rotated_signer: Arc<dyn Signer> = Arc::new(
            ProviderKeySigner::new(ProviderKeyKind::Openai, "rotated_custom_cred_abc123").unwrap(),
        );
        gateway
            .turns
            .get_mut(&1)
            .unwrap()
            .prepared_signers
            .insert(Uuid::nil(), (rotated_signer, None));
        gateway.assign_connection(1, 1, Uuid::nil(), "assigned");
        assert!(Arc::ptr_eq(&gateway.connection_signers[&1], &signer));
        assert!(gateway.turns[&1].prepared_signers.is_empty());
        let frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.incomplete",
                "response": {
                    "id": "resp_fixture",
                    "incomplete_details": {"reason": secret},
                    "usage": {"input_tokens": 12, "output_tokens": 16}
                }
            }))
            .unwrap(),
        );
        let original_frame = frame.clone();
        let result = gateway
            .observe_provider_message(
                1,
                &frame,
                &frame,
                true,
                None,
                None,
                None,
                None,
                &WsRelayPoolSnapshot::default(),
            )
            .await
            .unwrap();
        assert!(result.forward);
        assert!(result.frames.is_none());
        assert!(result.errors.is_empty());
        assert_eq!(frame, original_frame);
        let mut warnings = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let LifecycleEvent::UpstreamStreamDiagnosticsObserved { diagnostics, .. } = event {
                warnings.push(diagnostics.warning_message);
            }
        }
        assert_eq!(warnings, vec![Some("[REDACTED]".to_owned())]);
        assert!(gateway.turns.is_empty());
        assert!(gateway.connection_signers.contains_key(&1));
        gateway.connection_closed(1, "provider closed");
        assert!(gateway.connection_signers.is_empty());
        gateway.connection_signers.insert(2, signer);
        gateway.close();
        assert!(gateway.connection_signers.is_empty());
    }

    #[tokio::test]
    async fn terminal_transform_error_overrides_incomplete_completion() {
        use cc_lb_control::RequestEventBus;
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let mut assembler_events = bus.attach_lifecycle_assembler(16);
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("transform-terminal".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        let frame = Bytes::from_static(
            br#"{"type":"response.incomplete","response":{"id":"resp_fixture","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":12,"output_tokens":16}}}"#
        );
        let error = WebSocketError::new(502, "plugin_transform_error", "transform rejected");
        gateway
            .observe_provider_message(
                1,
                &frame,
                &frame,
                true,
                None,
                None,
                Some(&error),
                None,
                &WsRelayPoolSnapshot::default(),
            )
            .await
            .unwrap();
        let mut completions = 0;
        while let Ok(event) = events.try_recv() {
            if let LifecycleEvent::StreamCompleted { result, .. } = event {
                completions += 1;
                assert_eq!(result.unwrap_err().error_type, "plugin_transform_error");
            }
        }
        while let Ok(event) = assembler_events.try_recv() {
            assert!(
                !matches!(
                    event,
                    LifecycleEvent::UpstreamStreamDiagnosticsObserved { .. }
                ),
                "transform failure must not emit incomplete-completion diagnostics"
            );
        }
        assert_eq!(completions, 1);
        assert!(gateway.turns.is_empty());
    }

    pub(crate) static DIRECT_PRICING_LOCK: tokio::sync::Mutex<()> =
        tokio::sync::Mutex::const_new(());
    pub(crate) const DIRECT_PRINCIPAL: &str = "observerless-ws-principal";

    pub(crate) fn install_direct_pricing() {
        use cc_lb_pricing::{
            CatalogSnapshot, CatalogStatus, NativePricingProvider, NativePricingRate, Pricing,
            ProviderNativePricing, TierRate, UsdPerMillion,
        };
        use std::collections::BTreeMap;

        let mut snapshot = CatalogSnapshot::empty_cost_disabled();
        snapshot.status = CatalogStatus::Ok;
        for (model, provider, read_rate) in [
            (
                "ws-openai-known",
                NativePricingProvider::OpenAi,
                Some(100_000),
            ),
            ("ws-openai-unknown", NativePricingProvider::OpenAi, None),
            (
                "ws-gemini-known",
                NativePricingProvider::Gemini,
                Some(100_000),
            ),
            ("ws-gemini-unknown", NativePricingProvider::Gemini, None),
        ] {
            let mut native = ProviderNativePricing::unknown(provider);
            native.ordinary_input = NativePricingRate::known(UsdPerMillion::from_whole_usd(2));
            native.cached_input_read = read_rate.map_or_else(NativePricingRate::unknown, |rate| {
                NativePricingRate::known(UsdPerMillion::from_micros_usd(rate))
            });
            snapshot.models.insert(
                model.to_owned(),
                Pricing {
                    model: model.to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: Default::default(),
                    native: Some(native),
                },
            );
        }
        snapshot.models.insert(
            "ws-openai-priority-known".to_owned(),
            Pricing {
                model: "ws-openai-priority-known".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::from([(
                    "priority".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(4),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(20),
                    },
                )]),
                native: None,
            },
        );
        cc_lb_pricing::global_catalog().install_snapshot(snapshot);
    }

    struct UnusedSignerFactory;

    impl cc_lb_upstream::ApiKeyAwareSignerFactory for UnusedSignerFactory {
        fn with_router_choice(&self, _name: String) -> Arc<dyn cc_lb_upstream::SignerFactory> {
            unreachable!("settling an admitted turn does not sign requests")
        }
    }

    pub(crate) struct DirectAccountingFixture {
        pub(crate) engine: Arc<LimitEngine>,
        pub(crate) view: Arc<PrincipalView>,
        pub(crate) record: StoredApiKeyRecord,
        pub(crate) concurrency: Arc<KeyConcurrencyManager>,
        pub(crate) lifecycle: Arc<Lifecycle>,
        pub(crate) auth: Authenticated,
        storage: Arc<dyn Storage>,
        usage_handle: ApiKeyUsageHandle,
    }

    impl DirectAccountingFixture {
        pub(crate) async fn new() -> Self {
            use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
            use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
            use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};

            let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
            let storage = Arc::new(
                cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                    .await
                    .expect("open in-memory websocket accounting database"),
            );
            storage
                .initialize()
                .await
                .expect("migrate accounting database");
            let keys = Arc::new(KeyStore::new(storage.clone()));
            let (record, secret) = keys
                .create(
                    DIRECT_PRINCIPAL,
                    CreateParams {
                        label: "observerless-websocket".to_owned(),
                        description: None,
                        expires_at_unix_secs: None,
                        limit_overrides: Vec::new(),
                    },
                )
                .await
                .expect("issue websocket fixture key");
            let view = Arc::new(PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                vec![
                    Limit {
                        kind: LimitKind::CostUsd,
                        window_secs: 60,
                        cap_micros: 100_000,
                    },
                    Limit {
                        kind: LimitKind::TotalTokens,
                        window_secs: 60,
                        cap_micros: 100_000,
                    },
                    Limit {
                        kind: LimitKind::Concurrent,
                        window_secs: 0,
                        cap_micros: 1,
                    },
                ],
                HashMap::new(),
            ));
            let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-api-key",
                secret.expose().parse().expect("fixture key header"),
            );
            let auth = crate::authenticate_first(&authn, &headers, &view)
                .await
                .expect("authenticate embedded websocket caller");
            let dynamic = DynamicViewBuilder::new(0)
                .signer_factory(Arc::new(UnusedSignerFactory))
                .principal_view(view.clone())
                .build();
            struct UnusedDispatcher;
            #[async_trait::async_trait]
            impl crate::UpstreamDispatch for UnusedDispatcher {
                async fn dispatch(
                    &self,
                    _request: cc_lb_upstream::SignedRequest,
                ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                    unreachable!("unused dispatcher in websocket accounting test")
                }
            }
            let lifecycle = Arc::new(Lifecycle::new_with_dynamic_view(
                authn,
                Arc::new(DynamicViewHolder::new(dynamic)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock.clone(),
            ));
            let concurrency = Arc::new(KeyConcurrencyManager::new());
            let engine = LimitEngine::new(concurrency.clone(), clock);
            let usage_handle = engine
                .start_durable_usage_sync(storage.clone())
                .await
                .expect("start durable embedded accounting");
            Self {
                engine,
                view,
                record,
                concurrency,
                lifecycle,
                auth,
                storage,
                usage_handle,
            }
        }

        pub(crate) fn reserve(&self, model: &str) -> Reservation {
            let reservation = self
                .engine
                .reserve(
                    &self.view,
                    &self.record,
                    DIRECT_PRINCIPAL,
                    model,
                    Some(1_000),
                    1_000,
                    Some(8_010),
                )
                .expect("admit original estimated websocket liability");
            assert_eq!(self.concurrency.current(&self.record.key_hash_b64), 1);
            reservation
        }

        pub(crate) async fn assert_settled(
            self,
            reservation_id: &str,
            model: &str,
            cost: i64,
            input: u64,
            output: u64,
        ) {
            assert_eq!(self.concurrency.current(&self.record.key_hash_b64), 0);
            assert!(
                !self.engine.refund_by_id(reservation_id),
                "finish consumed the reservation"
            );
            assert!(!self.engine.reconcile_by_id(reservation_id, 0, 0, Some(0)));
            // These current-thread tests do not yield between starting durable
            // sync and this oracle, so admission still uses its documented 10%
            // cold allowance. Settlement must preserve the exact balance there.
            let remaining = 10_000 - cost;
            assert!(
                matches!(
                    self.engine.reserve(
                        &self.view,
                        &self.record,
                        DIRECT_PRINCIPAL,
                        model,
                        Some(0),
                        0,
                        Some(remaining + 1)
                    ),
                    Err(RejectReason::CostRateLimit)
                ),
                "one micro above the remaining monetary budget must be rejected"
            );
            let probe = self
                .engine
                .reserve(
                    &self.view,
                    &self.record,
                    DIRECT_PRINCIPAL,
                    model,
                    Some(0),
                    0,
                    Some(remaining),
                )
                .expect("exact remaining budget must be admissible after concurrency release");
            drop(probe);
            let tokens = self
                .engine
                .headers_for(&self.record.key_hash_b64, DIRECT_PRINCIPAL)
                .into_iter()
                .find(|(name, _)| name == "anthropic-ratelimit-tokens-remaining")
                .expect("measured token budget header");
            assert_eq!(tokens.1, (100_000 - input - output).to_string());
            self.usage_handle.shutdown().await;
            let buckets = self
                .storage
                .query_api_key_usage_buckets(&ApiKeyUsageBucketQuery {
                    key_ids: vec![self.record.key_hash_b64.clone()],
                    since_unix_secs: 1_800_000_000,
                    until_unix_secs: 1_800_000_001,
                    exclude_writer_epoch: Uuid::nil(),
                })
                .await
                .expect("read durably settled usage");
            assert_eq!(buckets.len(), 1);
            assert_eq!(buckets[0].usage.requests, 1, "finish settles exactly once");
            assert_eq!(buckets[0].usage.input_tokens, input as i64);
            assert_eq!(buckets[0].usage.output_tokens, output as i64);
            assert_eq!(buckets[0].usage.cost_usd_micros, cost);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn observerless_finish_settles_native_cache_unknown_and_zero_cost() {
        let _guard = DIRECT_PRICING_LOCK.lock().await;
        install_direct_pricing();
        for (model, response, expected_cost, expected_input, expected_output) in [
            (
                "ws-openai-known",
                serde_json::json!({
                    "usage": {
                        "input_tokens": 21_000,
                        "output_tokens": 1,
                        "input_tokens_details": { "cached_tokens": 20_000 }
                    }
                }),
                4_010,
                1_000,
                1,
            ),
            (
                "ws-openai-unknown",
                serde_json::json!({
                    "usage": {
                        "input_tokens": 21_000,
                        "output_tokens": 1,
                        "input_tokens_details": { "cached_tokens": 20_000 }
                    }
                }),
                8_010,
                1_000,
                1,
            ),
            (
                "ws-openai-known",
                serde_json::json!({
                    "usage": {
                        "input_tokens": 0,
                        "output_tokens": 0,
                        "input_tokens_details": { "cached_tokens": 0 }
                    }
                }),
                0,
                0,
                0,
            ),
            (
                "ws-openai-known",
                serde_json::json!({
                    "usage": {
                        "input_tokens": 1_200,
                        "output_tokens": 0,
                        "input_tokens_details": {
                            "cached_tokens": 0,
                            "cache_write_tokens": 300,
                            "cache_write_tokens_details": {
                                "ttl_30m_tokens": 200,
                                "ttl_12h_tokens": 100
                            }
                        }
                    }
                }),
                // 900*2 + 200*(2*5/4) + 100*(2*5/2).
                2_800,
                900,
                0,
            ),
            (
                "ws-openai-known",
                serde_json::json!({
                    "usage": {
                        "input_tokens": 1_200,
                        "output_tokens": 0,
                        "input_tokens_details": {
                            "cached_tokens": 0,
                            "cache_write_tokens": 300
                        }
                    }
                }),
                8_010,
                900,
                0,
            ),
        ] {
            let fixture = DirectAccountingFixture::new().await;
            let reservation = fixture.reserve(model);
            let reservation_id = reservation.id().to_owned();
            let (usage, usage_complete) =
                observed_response_usage(&response, ServiceTierMergePolicy::Standard).unwrap();
            let mut gateway = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                1_024,
                1,
            );
            gateway.turns.insert(
                1,
                Turn {
                    auth: fixture.auth.clone(),
                    prepared_signers: HashMap::new(),
                    initial_selected_upstream_id: None,
                    candidate_oauth: HashMap::new(),
                    prepared: PreparedWebSocketTurn {
                        oauth_compat: false,
                        oauth_transport: false,
                        explicit_store: None,
                        candidates: Vec::new(),
                        observer: None,
                        completion_observer: Arc::new(
                            crate::completion_observer::CompletionObserver::new(),
                        ),
                        prompt_cache_observation_context: None,
                        reservation: Some(reservation),
                        deferred_limit_context: None,
                        limit_engine: Some(fixture.engine.clone()),
                        principal_id: DIRECT_PRINCIPAL.to_owned(),
                        key_id: fixture.record.key_hash_b64.clone(),
                        model: model.to_owned(),
                        store: false,
                        span: Span::none(),
                        setup_timings: Default::default(),
                        route_info: serde_json::from_value(serde_json::json!({
                            "upstream_id": Uuid::nil(), "upstream_name": "embedded", "model": model
                        }))
                        .expect("fixture route info"),
                        request_id: "embedded-turn".to_owned(),
                        unknown_reasoning_plan: WsUnknownReasoningPlan::None,
                        has_explicit_affinity: false,
                        owner_failover_fallback: None,
                        reconciled_body: None,
                    },
                    body: Arc::new(serde_json::json!({})),
                    frame: Bytes::new(),
                    lane: None,
                    connection_id: None,
                    upstream_id: None,
                    pinned: None,
                    response_id: None,
                    previous_response_id: None,
                    steer_parent: None,
                    steer_submissions: 0,
                    accepted_steers: HashSet::new(),
                    controls: VecDeque::new(),
                    sent: true,
                    attempted: true,
                    attempt_num: 1,
                    charged_bytes: 0,
                    usage: Some(usage),
                    usage_complete,
                    incomplete_reason: None,
                    plugin_request: None,
                    sent_service_tier: None,
                    echo_metadata: None,
                    metrics: ResponsesStreamMetrics::new(),
                    funding_ambiguous: false,
                    matched_funding: None,
                    matched_funding_response_id: None,
                    response_created: false,
                    output_recorded: false,
                    overload_recorded: false,
                    provider_frame_forwarded: false,
                    unknown_reasoning_retry: None,
                    unknown_reasoning_retried: false,
                    pending_affinity_keys: Vec::new(),
                    deferred_unestablished: None,
                    has_any_oauth_candidate: false,
                    all_candidates_oauth: false,
                    admitted_session_upstream: None,
                    owner_failover_replacement: false,
                    owner_failover_requires_api_key: false,
                    owner_failover_fallback: None,
                    live_failover_candidates: Vec::new(),
                    suppressed_failover_error: None,
                    rate_limit_epoch: 0,
                },
            );
            gateway.finish_turn(1, None);
            gateway.finish_turn(1, None);
            assert!(gateway.turns.is_empty());
            drop(gateway);
            fixture
                .assert_settled(
                    &reservation_id,
                    model,
                    expected_cost,
                    expected_input,
                    expected_output,
                )
                .await;
        }
    }

    #[test]
    fn native_cache_write_response_usage_preserves_provider_fields() {
        let (usage, complete) = observed_response_usage(
            &serde_json::json!({
                "usage": {
                    "input_tokens": 1200, "output_tokens": 1,
                    "input_tokens_details": {
                        "cached_tokens": 0,
                        "cache_write_tokens": 300,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 200, "ttl_12h_tokens": 100
                        }
                    }
                }
            }),
            ServiceTierMergePolicy::Standard,
        )
        .expect("complete provider usage");
        assert!(complete);
        assert_eq!(usage.cache_creation_input_tokens, 0);
        assert_eq!(usage.cache_write_input_tokens, Some(300));
        assert_eq!(usage.cache_write_input_tokens_30m, Some(200));
        assert_eq!(usage.cache_write_input_tokens_12h, Some(100));
        assert_eq!(usage.input_tokens, 900);
    }

    #[test]
    fn absent_null_and_empty_usage_remain_unknown_not_zero() {
        for value in [
            serde_json::json!({}),
            serde_json::json!({"usage": null}),
            serde_json::json!({"usage": {}}),
            serde_json::json!({"usage": {"input_tokens": null, "output_tokens": null}}),
        ] {
            assert!(observed_response_usage(&value, ServiceTierMergePolicy::Standard).is_none());
        }
        let (zero, complete) = observed_response_usage(
            &serde_json::json!({"usage": {"input_tokens": 0, "output_tokens": 0}}),
            ServiceTierMergePolicy::Standard,
        )
        .expect("explicit numeric zero is a real observation");
        assert!(zero.present && complete);
        assert_eq!((zero.input_tokens, zero.output_tokens), (0, 0));
        let (partial, complete) = observed_response_usage(
            &serde_json::json!({"usage": {"input_tokens": 7}}),
            ServiceTierMergePolicy::Standard,
        )
        .expect("measured input is retained on interruption");
        assert_eq!(partial.input_tokens, 7);
        assert!(
            !complete,
            "an unreported output count is not a complete zero snapshot"
        );
        let (tiered, _) = observed_response_usage(
            &serde_json::json!({"service_tier": "priority", "usage": {"input_tokens": 7, "output_tokens": 11}}),
            ServiceTierMergePolicy::Standard,
        )
        .unwrap();
        assert_eq!(
            tiered.service_tier.as_deref(),
            Some("priority"),
            "pricing uses the provider's resolved tier"
        );
    }

    #[test]
    fn named_and_default_lanes_remain_distinct() {
        assert_eq!(stream_id(&serde_json::json!({})).unwrap(), None);
        assert_eq!(
            stream_id(&serde_json::json!({"stream_id":"agent.main-1"}))
                .unwrap()
                .as_deref(),
            Some("agent.main-1")
        );
        for value in [
            Value::Null,
            Value::String(String::new()),
            Value::String("a/b".to_owned()),
        ] {
            assert_eq!(
                stream_id(&serde_json::json!({"stream_id":value}))
                    .unwrap_err()
                    .code,
                "invalid_stream_id"
            );
        }
    }

    #[test]
    fn response_failed_uses_native_error_details() {
        let error = native_terminal_error(
            &serde_json::json!({
                "type": "response.failed",
                "status": 200,
                "response": {
                    "error": {
                        "code": "server_error",
                        "message": "native failure"
                    }
                }
            }),
            &Some("main".to_owned()),
        );
        assert_eq!(error.code, "upstream_stream_error");
        assert_eq!(error.native_code.as_deref(), Some("server_error"));
        assert_eq!(error.message, "native failure");
        assert_eq!(error.stream_id.as_deref(), Some("main"));
    }

    #[test]
    fn local_admission_origin_preserves_wire_bytes_and_stops_failover() {
        assert!(
            std::mem::size_of::<WebSocketError>() <= 14 * std::mem::size_of::<usize>(),
            "error origin must fit in existing padding"
        );
        let error = WebSocketError::new(
            403,
            error_codes::MODEL_NOT_ALLOWED,
            "model is not allowed for this principal",
        );
        let original_wire = error.to_bytes();
        let error = error.with_origin(WebSocketErrorOrigin::LocalPolicyOrValidation);

        assert!(error.is_local_admission_rejection());
        assert!(error.is_fatal_connect());
        assert!(!error.is_upstream_connect_failure());
        assert_eq!(error.to_bytes(), original_wire);

        let error = WebSocketError::new(
            429,
            error_codes::LIMIT_UNSATISFIABLE,
            "request cannot fit configured cap",
        );
        assert!(error.is_upstream_connect_failure());
        let error = error.with_origin(WebSocketErrorOrigin::LocalQuotaLimit);
        assert!(error.is_fatal_connect());
        assert!(!error.is_upstream_connect_failure());
    }

    #[test]
    fn protocol_error_keeps_provider_error_shape_and_default_lane_absent() {
        let error = WebSocketError::new(503, "overloaded_error", "configured budget is full");
        let value: Value = sonic_rs::from_slice(&error.to_bytes()).unwrap();
        assert_eq!(value["type"], "error");
        assert_eq!(value["status"], 503);
        assert_eq!(value["error"]["code"], "overloaded_error");
        assert!(value.get("stream_id").is_none());
        let value: Value =
            sonic_rs::from_slice(&error.with_stream(Some("main".to_owned())).to_bytes()).unwrap();
        assert_eq!(value["stream_id"], "main");
    }

    #[test]
    fn borrowed_delta_discriminator_does_not_construct_or_rewrite_payload() {
        let raw = Bytes::from_static(
            br#"{"type":"response.output_text.delta","delta":"opaque payload","stream_id":"main"}"#,
        );
        let pointer = raw.as_ptr();
        let event_type = sonic_rs::get_from_slice(&raw, &["type"]).unwrap();
        assert_eq!(event_type.as_str(), Some("response.output_text.delta"));
        assert_eq!(raw.as_ptr(), pointer);
        assert_eq!(
            raw.as_ref(),
            br#"{"type":"response.output_text.delta","delta":"opaque payload","stream_id":"main"}"#
        );
    }

    const UNKNOWN_ALIAS_MESSAGE: &str = "unknown model alias, returning unchanged";

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct CapturedWarning {
        message: String,
        model: Option<String>,
    }

    #[derive(Default)]
    struct EventFields {
        message: Option<String>,
        model: Option<String>,
    }

    impl tracing::field::Visit for EventFields {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn Debug) {
            let value = format!("{value:?}");
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .map_or(value.clone(), str::to_owned);
            self.record(field, value);
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.record(field, value.to_owned());
        }
    }

    impl EventFields {
        fn record(&mut self, field: &tracing::field::Field, value: String) {
            match field.name() {
                "message" => self.message = Some(value),
                "model" => self.model = Some(value),
                _ => {}
            }
        }
    }

    #[derive(Clone)]
    struct WarningLayer {
        warnings: Arc<Mutex<Vec<CapturedWarning>>>,
    }

    impl<S> Layer<S> for WarningLayer
    where
        S: Subscriber,
    {
        fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
            if *event.metadata().level() != Level::WARN {
                return;
            }
            let mut fields = EventFields::default();
            event.record(&mut fields);
            let Some(message) = fields.message else {
                return;
            };
            self.warnings
                .lock()
                .expect("warning capture lock")
                .push(CapturedWarning {
                    message,
                    model: fields.model,
                });
        }
    }

    fn capture_warnings<R>(operation: impl FnOnce() -> R) -> (R, Vec<CapturedWarning>) {
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let layer = WarningLayer {
            warnings: Arc::clone(&warnings),
        };
        let result = tracing::subscriber::with_default(Registry::default().with(layer), operation);
        let warnings = warnings.lock().expect("warning capture lock").clone();
        (result, warnings)
    }

    struct TestWebSocketTransformDialect {
        result: TransformSseEventResult,
        canonical_models: Arc<Mutex<Vec<String>>>,
    }

    impl cc_lb_upstream::UpstreamDialect for TestWebSocketTransformDialect {
        fn shape(
            &self,
            _context: &cc_lb_upstream::DialectShapeContext,
            _upstream: &cc_lb_domain::Upstream,
            _principal: &cc_lb_domain::Principal,
            _builder: &mut cc_lb_upstream::ShapedRequestBuilder,
        ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
            unreachable!("the websocket transform test does not shape a request")
        }

        fn sse_event_transform_hook(&self) -> Option<&dyn cc_lb_upstream::SseEventTransformHook> {
            Some(self)
        }
    }

    impl cc_lb_upstream::SseEventTransformHook for TestWebSocketTransformDialect {
        fn transform_sse_event(
            &self,
            request: cc_lb_upstream::TransformSseEventRequest,
        ) -> Result<TransformSseEventResult, cc_lb_upstream::ResponseTransformError> {
            self.canonical_models
                .lock()
                .expect("canonical model capture lock")
                .push(request.canonical_model_id);
            Ok(self.result.clone())
        }
    }

    fn websocket_transform_context(
        result: TransformSseEventResult,
        canonical_models: Arc<Mutex<Vec<String>>>,
    ) -> ResponseTransformContext {
        ResponseTransformContext {
            principal: cc_lb_domain::Principal {
                id: "principal".to_owned(),
                kind: cc_lb_domain::PrincipalKind::InternalKey,
            },
            upstream: cc_lb_domain::Upstream::OpenaiDirect { base_url: None },
            request_method: http::Method::POST,
            request_path: "/v1/responses".to_owned(),
            dialect: Arc::new(TestWebSocketTransformDialect {
                result,
                canonical_models,
            }),
            gemini_oauth: false,
            vertex: false,
            codex_backend: false,
            vertex_location: None,
            bypass_plugin_response_transform: false,
        }
    }

    #[test]
    fn websocket_sse_transform_maps_replace_drop_and_event_type() {
        let canonical_models = Arc::new(Mutex::new(Vec::new()));
        let ((replacement, dropped), warnings) = capture_warnings(|| {
            let replacement = transform_websocket_event(
                &websocket_transform_context(
                    TransformSseEventResult::Replace {
                        events: vec![SseEvent {
                            event: "response.output_text.delta".to_owned(),
                            data: Bytes::from_static(br#"{"delta":"rewritten"}"#),
                        }],
                    },
                    Arc::clone(&canonical_models),
                ),
                "request",
                "gpt-test",
                &Bytes::from_static(br#"{"type":"response.output_text.delta","delta":"raw"}"#),
                1024,
            )
            .expect("replacement succeeds")
            .expect("replacement emits frames");
            let dropped = transform_websocket_event(
                &websocket_transform_context(
                    TransformSseEventResult::Drop,
                    Arc::clone(&canonical_models),
                ),
                "request",
                "gpt-test",
                &Bytes::from_static(br#"{"type":"response.completed"}"#),
                1024,
            )
            .expect("drop succeeds");
            (replacement, dropped)
        });
        let value: Value = sonic_rs::from_slice(&replacement[0]).expect("frame is JSON");
        assert_eq!(value["type"], "response.output_text.delta");
        assert_eq!(value["delta"], "rewritten");
        assert_eq!(dropped, Some(Vec::new()));
        assert_eq!(
            canonical_models
                .lock()
                .expect("canonical model capture lock")
                .as_slice(),
            ["gpt-test", "gpt-test"]
        );
        assert_eq!(
            warnings
                .iter()
                .filter(|warning| {
                    warning.message == UNKNOWN_ALIAS_MESSAGE
                        && warning.model.as_deref() == Some("gpt-test")
                })
                .count(),
            0,
            "native OpenAI transform models emitted alias warnings: {warnings:?}"
        );
    }

    #[test]
    fn xai_transform_websocket_event_passes_xai_canonical_model_id() {
        let canonical_models = Arc::new(Mutex::new(Vec::new()));
        let mut context = websocket_transform_context(
            TransformSseEventResult::Replace {
                events: vec![SseEvent {
                    event: "response.output_text.delta".to_owned(),
                    data: Bytes::from_static(br#"{"delta":"xai-rewritten"}"#),
                }],
            },
            Arc::clone(&canonical_models),
        );
        context.upstream = cc_lb_domain::Upstream::XaiDirect { base_url: None };
        context.request_path = "/xai/v1/responses".to_owned();
        let replacement = transform_websocket_event(
            &context,
            "request-xai",
            "grok-4.7",
            &Bytes::from_static(br#"{"type":"response.output_text.delta","delta":"raw"}"#),
            1024,
        )
        .expect("xAI replacement succeeds")
        .expect("xAI replacement emits frames");
        let value: Value = sonic_rs::from_slice(&replacement[0]).expect("frame is JSON");
        assert_eq!(value["delta"], "xai-rewritten");
        assert_eq!(
            canonical_models
                .lock()
                .expect("canonical model capture lock")
                .as_slice(),
            ["grok-4.7"]
        );
    }

    #[test]
    fn xai_ws_flat_error_maps_rate_limit_and_typeless_transform_handles_error_frames() {
        let rate_limit = serde_json::json!({
            "code": "resource-exhausted",
            "error": "Too many requests"
        });
        assert!(is_openai_rate_or_usage_limit_ws_error(
            &rate_limit,
            &None,
            None
        ));
        let spend = serde_json::json!({
            "code": "personal-team-blocked:spending-limit",
            "error": "Team blocked"
        });
        let spend_err = native_terminal_error(&spend, &None);
        assert_eq!(spend_err.status, 403);
        assert_eq!(
            spend_err.native_code.as_deref(),
            Some("personal-team-blocked:spending-limit")
        );

        let canonical_models = Arc::new(Mutex::new(Vec::new()));
        let mut context = websocket_transform_context(
            TransformSseEventResult::Unchanged,
            Arc::clone(&canonical_models),
        );
        context.upstream = cc_lb_domain::Upstream::XaiDirect { base_url: None };
        context.request_path = "/xai/v1/responses".to_owned();
        for typeless_frame in [
            br#"{"code":"resource-exhausted","error":"flat error"}"#.as_slice(),
            br#"{"error":{"message":"nested error"}}"#.as_slice(),
        ] {
            let outcome = transform_websocket_event(
                &context,
                "request-xai-err",
                "grok-4.7",
                &Bytes::from_static(typeless_frame),
                1024,
            )
            .expect("typeless xAI error frame must not trigger response_transform_error");
            assert_eq!(outcome, None);
        }
    }

    #[test]
    fn terminal_transform_failure_advances_named_and_default_lanes() {
        for lane_id in [None, Some("main".to_owned())] {
            let mut lane = Lane {
                active: None,
                queued: VecDeque::from([11, 12]),
            };
            assert_eq!(
                ResponsesWebSocketGateway::activate_next_turn(&mut lane),
                Some(11)
            );
            assert_eq!(lane.active, Some(11));
            lane.active = None;
            assert_eq!(
                ResponsesWebSocketGateway::activate_next_turn(&mut lane),
                Some(12)
            );
            assert_eq!(lane.active, Some(12));
            assert!(lane_id.is_none() || lane_id.as_deref() == Some("main"));
        }
    }

    #[test]
    fn responses_metrics_keep_provider_neutral_timing_and_identity() {
        let mut metrics = ResponsesStreamMetrics::new();
        metrics.observe(br#"{"response":{"id":"resp_123"}}"#, 0);
        metrics.observe(br#"{"type":"response.output_text.delta","delta":"ok"}"#, 0);
        let latency = metrics.latency(101);
        assert_eq!(latency.stream_event_count, 2);
        assert!(latency.stream_first_output_ms.is_some());
        assert!(latency.stream_last_output_ms.is_some());
        assert_eq!(latency.provider_session_id.as_deref(), Some("resp_123"));
        assert_eq!(latency.sse_event_count, 0);
        assert_eq!(latency.content_delta_count, 1);
    }

    #[test]
    fn responses_metrics_bound_provider_response_ids() {
        let oversized = "x".repeat(513);
        let mut metrics = ResponsesStreamMetrics::new();
        let frame = format!(r#"{{"response":{{"id":"{oversized}"}},"response_id":"fallback"}}"#);
        metrics.observe(frame.as_bytes(), 0);
        assert_eq!(
            metrics.provider_session_id.as_deref(),
            Some("fallback"),
            "an oversized primary ID must not block a bounded fallback ID",
        );

        let mut metrics = ResponsesStreamMetrics::new();
        let frame = format!(r#"{{"response_id":"{oversized}"}}"#);
        metrics.observe(frame.as_bytes(), 0);
        assert_eq!(metrics.provider_session_id, None);

        let accepted = "y".repeat(512);
        let mut metrics = ResponsesStreamMetrics::new();
        let frame = format!(r#"{{"response":{{"id":"{accepted}"}}}}"#);
        metrics.observe(frame.as_bytes(), 0);
        assert_eq!(
            metrics.provider_session_id.as_deref(),
            Some(accepted.as_str())
        );
    }

    #[test]
    fn responses_timing_tracks_output_events_and_separated_ttfb_clock() {
        let now = std::time::Instant::now();
        let base = now
            .checked_sub(std::time::Duration::from_millis(500))
            .expect("500ms sub must not underflow");
        let mut metrics = ResponsesStreamMetrics::new_with_setup(
            base,
            Some(2),
            cc_lb_lifecycle::RequestSetupTimings::default(),
        );
        metrics.mark_sent(
            ResponsesDispatchTimings {
                connection_reused: Some(false),
                bulkhead_wait_ms: Some(5),
                dns_ms: Some(10),
                connect_ms: Some(25),
            },
            base + std::time::Duration::from_millis(45),
        );
        let t_first = base + std::time::Duration::from_millis(95);
        metrics.observe_at(
            br#"{"type":"response.created","response":{"id":"resp-native"}}"#,
            t_first,
            0,
        );
        metrics.observe_at(
            br#"{"type":"response.output_item.added"}"#,
            t_first + std::time::Duration::from_millis(4),
            0,
        );
        metrics.observe_at(
            br#"{"type":"response.output_text.delta","delta":"a"}"#,
            t_first + std::time::Duration::from_millis(10),
            0,
        );
        metrics.observe_at(
            br#"{"type":"response.function_call_arguments.delta","delta":"{\"x\":1}"}"#,
            t_first + std::time::Duration::from_millis(20),
            0,
        );
        metrics.observe_at(
            br#"{"type":"response.completed","response":{"id":"resp-native"}}"#,
            t_first + std::time::Duration::from_millis(30),
            0,
        );
        metrics.ping_count = 2;
        let latency = metrics.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.provider_session_id.as_deref(), Some("resp-native"));
        assert_eq!(latency.stream_event_count, 5);
        assert_eq!(latency.stream_first_output_ms, Some(0));
        assert_eq!(latency.stream_last_output_ms, Some(30));
        assert_eq!(latency.stream_message_start_ms, Some(0));
        assert_eq!(latency.stream_content_block_start_ms, Some(4));
        assert_eq!(latency.stream_first_content_delta_ms, Some(10));
        assert_eq!(latency.stream_last_content_delta_ms, Some(20));
        assert_eq!(latency.stream_message_stop_ms, Some(30));
        assert_eq!(latency.sse_event_count, 0);
        assert_eq!(latency.content_delta_count, 2);
        assert_eq!(latency.ping_count, 2);
        assert_eq!(latency.inter_token_avg_ms, Some(10));
        // bulkhead(5) + dns(10) + connect(25) + wait(95-45=50) == 90ms
        assert_eq!(metrics.upstream_ttfb_ms, Some(90));
        assert!(
            latency.stream_total_ms < duration_to_ms(metrics.turn_started.elapsed()),
            "relay clock ({}) must start on first provider frame, not turn admission ({})",
            latency.stream_total_ms,
            duration_to_ms(metrics.turn_started.elapsed()),
        );
    }

    #[test]
    fn sanitize_client_event_type_redacts_strips_control_and_truncates() {
        assert_eq!(
            sanitize_client_event_type("response.future_event"),
            "response.future_event"
        );
        assert_eq!(sanitize_client_event_type(""), "");
        assert_eq!(
            sanitize_client_event_type("a\nb\rc\td"),
            "a?b?c?d",
            "control characters must be replaced safely"
        );
        let overlong = "x".repeat(70);
        assert_eq!(
            sanitize_client_event_type(&overlong),
            format!("{}...", "x".repeat(64))
        );
        let bearer_secret = sanitize_client_event_type("Bearer super-secret-token-1234567890");
        assert!(
            !bearer_secret.contains("super-secret-token-1234567890"),
            "bearer secret must be redacted: {bearer_secret}"
        );
        assert!(bearer_secret.contains("[REDACTED]"));
        let api_key_secret =
            sanitize_client_event_type("sk-ant-abcdefghijklmnopqrstuvwxyz1234567890");
        assert!(
            !api_key_secret.contains("abcdefghijklmnopqrstuvwxyz"),
            "API key secret must be redacted: {api_key_secret}"
        );
        assert!(api_key_secret.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn provider_stream_and_ping_emit_throttled_request_activity() {
        use cc_lb_control::RequestEventBus;
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-activity".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let expected_event_id = observer.event_id().to_owned();
        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));

        let aged_65s = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(65))
            .expect("65s sub must not underflow");
        {
            let metrics = &mut gateway.turns.get_mut(&1).unwrap().metrics;
            metrics.turn_started = aged_65s;
            metrics.last_activity_heartbeat_at = aged_65s;
        }
        let created =
            Bytes::from_static(br#"{"type":"response.created","response":{"id":"resp_fixture"}}"#);
        gateway.provider_message(1, &created).await.unwrap();
        // Immediate ping inside the same 60s window must be throttled.
        gateway.observe_provider_ping(1);

        let aged_130s = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(130))
            .expect("130s sub must not underflow");
        {
            let metrics = &mut gateway.turns.get_mut(&1).unwrap().metrics;
            metrics.last_activity_heartbeat_at = aged_130s;
        }
        gateway.observe_provider_ping(1);

        let mut activity_count = 0usize;
        while let Ok(event) = events.try_recv() {
            if let LifecycleEvent::RequestActivity { event_id } = event {
                assert_eq!(event_id, expected_event_id);
                activity_count += 1;
            }
        }
        assert_eq!(
            activity_count, 2,
            "expected one throttled activity from frame and one from later ping"
        );
    }

    #[tokio::test]
    async fn short_single_frame_turn_emits_no_request_activity() {
        use cc_lb_control::RequestEventBus;
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-short".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));

        let completed = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_fixture","usage":{"input_tokens":5,"output_tokens":3}}}"#,
        );
        gateway.provider_message(1, &completed).await.unwrap();
        gateway.observe_provider_ping(1);

        while let Ok(event) = events.try_recv() {
            assert!(
                !matches!(event, LifecycleEvent::RequestActivity { .. }),
                "short turn must not emit RequestActivity before heartbeat interval"
            );
        }
    }

    #[tokio::test]
    async fn silent_active_turn_heartbeat_tracks_turn_lifecycle() {
        use cc_lb_control::RequestEventBus;
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-silent".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let expected_event_id = observer.event_id().to_owned();
        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        assert!(gateway.has_active_turns());

        let aged_65s = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(65))
            .expect("65s sub must not underflow");
        {
            let metrics = &mut gateway.turns.get_mut(&1).unwrap().metrics;
            metrics.turn_started = aged_65s;
            metrics.last_activity_heartbeat_at = aged_65s;
        }
        gateway.observe_active_turns_heartbeat();
        // Second immediate tick inside same 60s window must be throttled.
        gateway.observe_active_turns_heartbeat();

        let mut activity_count = 0usize;
        while let Ok(event) = events.try_recv() {
            if let LifecycleEvent::RequestActivity { event_id } = event {
                assert_eq!(event_id, expected_event_id);
                activity_count += 1;
            }
        }
        assert_eq!(activity_count, 1);

        let completed = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_fixture","usage":{"input_tokens":5,"output_tokens":3}}}"#,
        );
        gateway.provider_message(1, &completed).await.unwrap();
        assert!(!gateway.has_active_turns());
    }

    #[tokio::test]
    async fn error_followed_by_response_failed_forwards_both_once_and_settles_once() {
        use cc_lb_control::RequestEventBus;

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-err-failed".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        gateway.turns.get_mut(&1).unwrap().response_id = None;

        let created = Bytes::from_static(
            br#"{"type":"response.created","sequence_number":0,"response":{"id":"resp_overload","object":"response","status":"in_progress","store":false,"output":[]}}"#,
        );
        let res_created = gateway.provider_message(1, &created).await.unwrap();
        assert!(res_created.forward);

        let in_progress = Bytes::from_static(
            br#"{"type":"response.in_progress","sequence_number":2,"response":{"id":"resp_overload","object":"response","status":"in_progress","store":false,"output":[]}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &in_progress)
                .await
                .unwrap()
                .forward
        );

        let err_frame = Bytes::from_static(
            br#"{"type":"error","sequence_number":3,"response_id":"resp_overload","error":{"message":"Our servers are currently overloaded. Please try again later.","type":"service_unavailable_error","param":null,"code":"server_is_overloaded","headers":{"retry-after":"360","retry-after-ms":"360000"}}}"#,
        );
        let res_err = gateway.provider_message(1, &err_frame).await.unwrap();
        assert!(res_err.forward, "in-response error frame must forward");
        assert!(!gateway.has_active_turns(), "turn finishes once on error");

        let timing = Bytes::from_static(
            br#"{"type":"responsesapi.websocket_timing","timing_metrics":{"execute_duration_ms":42}}"#,
        );
        assert!(gateway.provider_message(1, &timing).await.unwrap().forward);

        let failed_frame = Bytes::from_static(
            br#"{"type":"response.failed","sequence_number":4,"response":{"id":"resp_overload","object":"response","status":"failed","output":[],"error":{"type":"service_unavailable_error","param":null,"code":"server_is_overloaded","message":"Our servers are currently overloaded. Please try again later."}}}"#,
        );
        let res_failed = gateway.provider_message(1, &failed_frame).await.unwrap();
        assert!(
            res_failed.forward,
            "follow-up response.failed after in-response error must forward once"
        );
        assert!(res_failed.errors.is_empty());

        let duplicate_failed = gateway.provider_message(1, &failed_frame).await.unwrap();
        assert!(
            !duplicate_failed.forward,
            "duplicate response.failed must remain suppressed"
        );
        let duplicate_err = gateway.provider_message(1, &err_frame).await.unwrap();
        assert!(
            !duplicate_err.forward,
            "duplicate error after response.failed must remain suppressed"
        );

        let mut completed_count = 0usize;
        let mut terminated_count = 0usize;
        while let Ok(event) = events.try_recv() {
            match event {
                LifecycleEvent::StreamCompleted { result, .. } => {
                    completed_count += 1;
                    let stream_err = result.expect_err("overloaded error settles as stream error");
                    assert_eq!(stream_err.error_type, "server_is_overloaded");
                    assert_eq!(
                        stream_err.error_message,
                        "Our servers are currently overloaded. Please try again later."
                    );
                }
                LifecycleEvent::RequestTerminated {
                    reason,
                    internal_errors,
                    ..
                } => {
                    terminated_count += 1;
                    assert_eq!(
                        reason,
                        cc_lb_lifecycle::TerminationReason::ErrorCode(
                            "upstream_stream_error".to_owned()
                        )
                    );
                    assert!(
                        internal_errors.is_empty(),
                        "upstream error must not emit Relay InternalFailure: {internal_errors:?}"
                    );
                }
                _ => {}
            }
        }
        assert_eq!(completed_count, 1, "turn must settle exactly once");
        assert_eq!(terminated_count, 1, "turn must terminate exactly once");
    }

    #[tokio::test]
    async fn statusless_error_followed_by_connection_closed_emits_close_error_without_double_settlement()
     {
        use cc_lb_control::RequestEventBus;

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-statusless-close".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        gateway.turns.get_mut(&1).unwrap().response_id = None;

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_statusless","status":"in_progress","store":false}}"#,
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);

        let statusless_err = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_statusless","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &statusless_err)
                .await
                .unwrap()
                .forward
        );

        let closed = gateway.connection_closed(1, "provider closed early");
        assert_eq!(
            closed.errors.len(),
            1,
            "premature close after statusless error must emit one synthetic close error"
        );
        assert_eq!(closed.errors[0].status, 502);
        assert_eq!(closed.errors[0].code, "upstream_connection_closed");

        let mut terminated = 0usize;
        while let Ok(event) = events.try_recv() {
            if matches!(event, LifecycleEvent::RequestTerminated { .. }) {
                terminated += 1;
            }
        }
        assert_eq!(terminated, 1, "connection_closed must not double-settle");
    }

    #[test]
    fn native_terminal_error_extracts_top_level_error_fields_and_scrubs_secrets() {
        use cc_lb_signers::{ProviderKeyKind, ProviderKeySigner};

        let overload = native_terminal_error_with_signer(
            &serde_json::json!({
                "type": "error",
                "response_id": "resp_1",
                "error": {
                    "type": "service_unavailable_error",
                    "code": "server_is_overloaded",
                    "message": "Our servers are currently overloaded."
                }
            }),
            &Some("main".to_owned()),
            None,
        );
        assert_eq!(overload.status, 503);
        assert_eq!(overload.code, "upstream_stream_error");
        assert_eq!(
            overload.native_code.as_deref(),
            Some("server_is_overloaded")
        );
        assert_eq!(overload.message, "Our servers are currently overloaded.");
        assert_eq!(overload.stream_id.as_deref(), Some("main"));

        let secret = "opaque_custom_err_secret_123";
        let signer = ProviderKeySigner::new(ProviderKeyKind::Openai, secret).unwrap();
        let scrubbed = native_terminal_error_with_signer(
            &serde_json::json!({
                "type": "error",
                "status": 400,
                "error": {
                    "type": "invalid_request_error",
                    "message": format!("rejected {secret}")
                }
            }),
            &None,
            Some(&signer),
        );
        assert_eq!(scrubbed.status, 400);
        assert_eq!(
            scrubbed.native_code.as_deref(),
            Some("invalid_request_error")
        );
        assert!(!scrubbed.message.contains(secret));
        assert!(scrubbed.message.contains("[REDACTED]"));

        let (bare_err, _) = classify_terminal_frame(
            "error",
            &serde_json::json!({"type": "error", "code": "bad_gateway", "message": "upstream err"}),
            &None,
            None,
        );
        let bare_err = bare_err.expect("bare error produces WebSocketError");
        assert_eq!(bare_err.native_code.as_deref(), Some("bad_gateway"));
        assert_eq!(bare_err.message, "upstream err");

        let (fallback_err, _) =
            classify_terminal_frame("error", &serde_json::json!({"type": "error"}), &None, None);
        assert_eq!(
            fallback_err.unwrap().native_code.as_deref(),
            Some("error"),
            "missing native code must fall back to terminal frame kind"
        );
    }

    #[tokio::test]
    async fn oauth_public_frame_restores_stream_id_and_metadata_on_followup_response_failed() {
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = terminal_fixture_gateway(&fixture, None);
        gateway.lanes.remove(&None);
        gateway.lanes.insert(
            Some("lane-pub".to_owned()),
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );
        gateway
            .connection_lanes
            .insert(1, Some("lane-pub".to_owned()));
        {
            let turn = gateway.turns.get_mut(&1).expect("fixture turn");
            turn.lane = Some("lane-pub".to_owned());
            turn.response_id = None;
            turn.prepared.oauth_transport = true;
            turn.prepared.oauth_compat = true;
            turn.echo_metadata = Some(serde_json::json!({"trace": "kept"}));
        }

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_pub","status":"in_progress"}}"#,
        );
        let res_created = gateway.provider_message(1, &created).await.unwrap();
        let created_out: Value =
            sonic_rs::from_slice(res_created.frames.unwrap().first().unwrap()).unwrap();
        assert_eq!(created_out["stream_id"], "lane-pub");
        assert_eq!(created_out["response"]["metadata"]["trace"], "kept");

        let err_frame = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_pub","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"overloaded"}}"#,
        );
        let res_err = gateway.provider_message(1, &err_frame).await.unwrap();
        let err_out: Value =
            sonic_rs::from_slice(res_err.frames.unwrap().first().unwrap()).unwrap();
        assert_eq!(err_out["stream_id"], "lane-pub");
        assert!(!gateway.has_active_turns());

        let failed_frame = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_pub","status":"failed","error":{"code":"server_is_overloaded","message":"overloaded"}}}"#,
        );
        let res_failed = gateway.provider_message(1, &failed_frame).await.unwrap();
        assert!(!res_failed.forward);
        let failed_frames = res_failed
            .frames
            .expect("public compat rewrites failed frame");
        let failed_out: Value = sonic_rs::from_slice(&failed_frames[0]).unwrap();
        assert_eq!(failed_out["type"], "response.failed");
        assert_eq!(failed_out["stream_id"], "lane-pub");
        assert_eq!(failed_out["response"]["metadata"]["trace"], "kept");
    }

    #[tokio::test]
    async fn connection_closed_clears_session_upstream_when_unused_but_keeps_session_oauth_rejection()
     {
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = terminal_fixture_gateway(&fixture, None);
        let upstream_a = Uuid::from_u128(0xAA01);
        gateway.session_oauth = true;
        gateway.session_upstream = Some(upstream_a);
        gateway.connections.insert(1, upstream_a);
        gateway.connections.insert(2, upstream_a);
        gateway.connection_lanes.insert(1, Some("a".to_owned()));
        gateway.connection_lanes.insert(2, Some("b".to_owned()));
        gateway.turns.clear();
        gateway.lanes.clear();

        // Closing one of two connections still using upstream_a keeps session_upstream pinned.
        gateway.connection_closed(1, "lane a closed");
        assert_eq!(gateway.session_upstream, Some(upstream_a));
        assert!(gateway.session_oauth);

        // Closing the final connection clears session_upstream while preserving session_oauth.
        gateway.connection_closed(2, "lane b closed");
        assert_eq!(gateway.session_upstream, None);
        assert!(
            gateway.session_oauth,
            "session_oauth must remain true so stale previous_response_id still returns 400"
        );

        let err = gateway
            .client_message(
                fixture.auth.clone(),
                Bytes::from_static(
                    br#"{"type":"response.create","model":"gpt-test","previous_response_id":"resp_dead","store":false,"input":[]}"#,
                ),
            )
            .await
            .expect_err("stale previous_response_id on OAuth WS must still fail closed");
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "previous_response_not_found");
    }

    fn make_synthetic_turn(
        fixture: &DirectAccountingFixture,
        observer: Option<LifecycleContext>,
        lane: Option<String>,
        sent: bool,
        oauth_transport: bool,
        explicit_store: Option<bool>,
        mut plugin_request: Option<(Uuid, WebSocketPluginRequest)>,
    ) -> Turn {
        let sent_service_tier = plugin_request
            .as_mut()
            .and_then(|(_, req)| req.sent_service_tier.take());
        Turn {
            auth: fixture.auth.clone(),
            prepared_signers: HashMap::new(),
            initial_selected_upstream_id: Some(Uuid::nil()),
            candidate_oauth: HashMap::new(),
            prepared: PreparedWebSocketTurn {
                oauth_compat: false,
                oauth_transport,
                explicit_store,
                candidates: Vec::new(),
                observer,
                completion_observer: Arc::new(crate::completion_observer::CompletionObserver::new()),
                prompt_cache_observation_context: None,
                reservation: None,
                deferred_limit_context: None,
                limit_engine: None,
                principal_id: DIRECT_PRINCIPAL.to_owned(),
                key_id: fixture.record.key_hash_b64.clone(),
                model: "gpt-test".to_owned(),
                store: explicit_store.unwrap_or(!oauth_transport),
                span: Span::none(),
                setup_timings: Default::default(),
                route_info: serde_json::from_value(serde_json::json!({
                    "upstream_id": Uuid::nil(), "upstream_name": "assigned", "model": "gpt-test"
                }))
                .unwrap(),
                request_id: "synthetic-turn".to_owned(),
                unknown_reasoning_plan: WsUnknownReasoningPlan::None,
                has_explicit_affinity: false,
                owner_failover_fallback: None,
                reconciled_body: None,
            },
            body: Arc::new(serde_json::json!({})),
            frame: Bytes::new(),
            lane,
            connection_id: sent.then_some(1),
            upstream_id: Some(Uuid::nil()),
            pinned: None,
            response_id: None,
            previous_response_id: None,
            steer_parent: None,
            steer_submissions: 0,
            accepted_steers: HashSet::new(),
            controls: VecDeque::new(),
            sent,
            attempted: sent,
            attempt_num: u32::from(sent),
            charged_bytes: 0,
            usage: None,
            usage_complete: false,
            incomplete_reason: None,
            sent_service_tier,
            plugin_request,
            echo_metadata: None,
            metrics: ResponsesStreamMetrics::new(),
            funding_ambiguous: false,
            matched_funding: None,
            matched_funding_response_id: None,
            response_created: false,
            output_recorded: false,
            overload_recorded: false,
            provider_frame_forwarded: false,
            unknown_reasoning_retry: None,
            unknown_reasoning_retried: false,
            pending_affinity_keys: Vec::new(),
            deferred_unestablished: None,
            has_any_oauth_candidate: false,
            all_candidates_oauth: false,
            admitted_session_upstream: None,
            owner_failover_replacement: false,
            owner_failover_requires_api_key: false,
            owner_failover_fallback: None,
            live_failover_candidates: Vec::new(),
            suppressed_failover_error: None,
            rate_limit_epoch: 0,
        }
    }

    #[tokio::test]
    async fn steering_cannot_evict_a_pending_parent_to_reclaim_its_shared_body() {
        let fixture = DirectAccountingFixture::new().await;
        let mut gw = terminal_fixture_gateway(&fixture, None);
        gw.connections.insert(1, Uuid::nil());
        gw.connection_lanes.insert(1, None);
        let parent = gw.turns.get_mut(&1).unwrap();
        parent.response_id = None;
        parent.body = Arc::new(serde_json::json!({"model": "gpt-5.4", "input": "x".repeat(4096)}));
        parent.charged_bytes = 0;
        gw.used_bytes = lane_bytes(&None);
        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"parent","status":"in_progress"}}"#,
        );
        gw.provider_message(1, &created).await.unwrap();
        assert!(
            gw.owners["parent"].body.get("input").is_none(),
            "committed ResponseOwner must drop request input payload"
        );
        gw.park_pending_error_terminal(1, "parent".to_owned(), None, true);
        let mut child = make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
        child.body = Arc::clone(&gw.owners["parent"].body);
        child.steer_parent = Some("parent".to_owned());
        child.previous_response_id = Some("parent".to_owned());
        gw.turns.insert(2, child);
        gw.lanes.get_mut(&None).unwrap().active = Some(2);
        let before = gw.used_bytes;
        gw.byte_cap = before;
        let child_created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"child_longer_than_parent","status":"in_progress"}}"#,
        );
        let Err(err) = gw.provider_message(1, &child_created).await else {
            panic!("parent metadata alone cannot cover the larger child id");
        };
        assert_eq!(err.code, "overloaded_error");
        assert!(err.is_local_proxy_budget());
        assert!(gw.pending_error_terminals.contains_key("parent"));
        assert_eq!(gw.used_bytes, before);
        gw.byte_cap = 16_384;
        gw.provider_message(1, &child_created).await.unwrap();
        let child = &gw.owners["child_longer_than_parent"];
        assert_eq!(
            gw.used_bytes,
            before + owner_metadata_bytes("child_longer_than_parent", child)
        );
        let retained = lane_bytes(&None) + owner_bytes("child_longer_than_parent", child);
        gw.evict_oldest_pending_error_terminal()
            .expect("parked parent");
        assert_eq!(gw.used_bytes, retained);
        gw.connection_closed(1, "done");
        assert_eq!(gw.used_bytes, 0);
    }

    #[tokio::test]
    async fn pending_error_survives_queued_successor_binding_and_settles_response_failed_usage() {
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.attach_lifecycle_assembler(32);
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);

        let obs_a = LifecycleContext::new("turn-a".to_owned(), bus.clone(), &clock);
        obs_a.mark_authn_reached();
        let event_a = obs_a.event_id().to_owned();
        let obs_b = LifecycleContext::new("turn-b".to_owned(), bus, &clock);
        obs_b.mark_authn_reached();
        let event_b = obs_b.event_id().to_owned();

        let mut gateway = terminal_fixture_gateway(&fixture, Some(obs_a));
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.get_mut(&1).unwrap().response_id = None;

        let mut turn_b =
            make_synthetic_turn(&fixture, Some(obs_b), None, false, false, Some(false), None);
        turn_b.connection_id = None;
        gateway.turns.insert(2, turn_b);
        gateway.lanes.get_mut(&None).unwrap().queued.push_back(2);

        let created_a = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_a","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_a)
                .await
                .unwrap()
                .forward
        );

        // Turn A gets `error` without usage -> parks in `pending_error_terminals` and dispatches Turn B.
        let err_a = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_a","status":503,"error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        let res_err_a = gateway.provider_message(1, &err_a).await.unwrap();
        assert!(res_err_a.forward);
        assert_eq!(res_err_a.dispatches.len(), 1);
        assert_eq!(res_err_a.dispatches[0].turn_id, 2);

        // Turn B sends and binds `resp_b` BEFORE Turn A's delayed `response.failed` arrives.
        gateway.assign_connection(2, 1, Uuid::nil(), "assigned");
        gateway.sent(2);
        let created_b = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_b","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_b)
                .await
                .unwrap()
                .forward
        );
        assert!(
            gateway.owners.contains_key("resp_a"),
            "binding Turn B must not evict pending Turn A owner"
        );

        // Turn A's delayed `response.failed` arrives carrying measured usage.
        let failed_a = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_a","status":"failed","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"},"usage":{"input_tokens":42,"output_tokens":7}}}"#,
        );
        let res_failed_a = gateway.provider_message(1, &failed_a).await.unwrap();
        assert!(
            res_failed_a.forward,
            "delayed response.failed for Turn A must forward after Turn B bound resp_b"
        );
        assert!(res_failed_a.errors.is_empty());
        assert!(
            !gateway.owners.contains_key("resp_a"),
            "Turn A owner must be collected once response.failed settles"
        );

        // Duplicate `response.failed` and `error` for retired Turn A must suppress cleanly without
        // falling back to active Turn B or closing B's provider connection.
        let dup_failed_a = gateway.provider_message(1, &failed_a).await.unwrap();
        assert!(!dup_failed_a.forward && dup_failed_a.errors.is_empty());
        let dup_err_a = gateway.provider_message(1, &err_a).await.unwrap();
        assert!(!dup_err_a.forward && dup_err_a.errors.is_empty());

        // Turn B completes normally without interference.
        let completed_b = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_b","status":"completed","usage":{"input_tokens":10,"output_tokens":2}}}"#,
        );
        let res_completed_b = gateway.provider_message(1, &completed_b).await.unwrap();
        assert!(res_completed_b.forward);

        let mut usage_by_event = HashMap::new();
        let mut completions = HashMap::new();
        while let Ok(event) = events.try_recv() {
            match event {
                LifecycleEvent::UsageObserved {
                    event_id, usage, ..
                } => {
                    usage_by_event.insert(event_id, (usage.input_tokens, usage.output_tokens));
                }
                LifecycleEvent::StreamCompleted {
                    event_id, result, ..
                } => {
                    completions.insert(event_id, result.is_ok());
                }
                _ => {}
            }
        }
        assert_eq!(usage_by_event.get(&event_a), Some(&(42, 7)));
        assert_eq!(usage_by_event.get(&event_b), Some(&(10, 2)));
        assert_eq!(completions.get(&event_a), Some(&false));
        assert_eq!(completions.get(&event_b), Some(&true));
    }

    #[tokio::test]
    async fn pending_error_terminal_expires_after_bounded_window_and_suppresses_late_failed() {
        use cc_lb_control::RequestEventBus;

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("turn-expire".to_owned(), bus, &clock);
        observer.mark_authn_reached();

        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.get_mut(&1).unwrap().response_id = None;
        gateway.turns.get_mut(&1).unwrap().charged_bytes = 256;
        gateway.used_bytes = 256;

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_exp","status":"in_progress","store":false}}"#,
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);
        let err_frame = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_exp","status":503,"error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &err_frame)
                .await
                .unwrap()
                .forward
        );
        let deadline = gateway
            .next_pending_error_deadline()
            .expect("pending error exposes bounded expiration deadline");

        gateway.expire_pending_error_terminals(deadline + std::time::Duration::from_secs(1));
        assert!(gateway.next_pending_error_deadline().is_none());

        // Late `response.failed` after expiry must be suppressed without double settlement.
        let late_failed = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_exp","status":"failed","error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
        );
        let res = gateway.provider_message(1, &late_failed).await.unwrap();
        assert!(!res.forward);

        let mut terminated = 0usize;
        while let Ok(event) = events.try_recv() {
            if matches!(event, LifecycleEvent::RequestTerminated { .. }) {
                terminated += 1;
            }
        }
        assert_eq!(terminated, 1);
    }

    #[tokio::test]
    async fn pending_error_terminal_runs_original_hook_and_isolates_successor_hook() {
        struct CountingDialect {
            result: Result<TransformSseEventResult, &'static str>,
            calls: Arc<Mutex<Vec<String>>>,
        }
        impl cc_lb_upstream::UpstreamDialect for CountingDialect {
            fn shape(
                &self,
                _context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                _builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                unreachable!("not used")
            }

            fn sse_event_transform_hook(
                &self,
            ) -> Option<&dyn cc_lb_upstream::SseEventTransformHook> {
                Some(self)
            }
        }
        impl cc_lb_upstream::SseEventTransformHook for CountingDialect {
            fn transform_sse_event(
                &self,
                request: cc_lb_upstream::TransformSseEventRequest,
            ) -> Result<TransformSseEventResult, cc_lb_upstream::ResponseTransformError>
            {
                self.calls
                    .lock()
                    .expect("hook calls lock")
                    .push(request.event.event);
                match &self.result {
                    Ok(res) => Ok(res.clone()),
                    Err(msg) => Err(cc_lb_upstream::ResponseTransformError::Runtime {
                        reason: (*msg).to_owned(),
                    }),
                }
            }
        }

        let make_plugin_req = |result: Result<TransformSseEventResult, &'static str>,
                               calls: Arc<Mutex<Vec<String>>>| {
            Some((
                Uuid::nil(),
                WebSocketPluginRequest {
                    frame: Bytes::new(),
                    headers: HeaderMap::new(),
                    provenance_headers: HeaderMap::new(),
                    context: ResponseTransformContext {
                        principal: cc_lb_domain::Principal {
                            id: DIRECT_PRINCIPAL.to_owned(),
                            kind: cc_lb_domain::PrincipalKind::InternalKey,
                        },
                        upstream: cc_lb_domain::Upstream::OpenaiDirect { base_url: None },
                        request_method: http::Method::POST,
                        request_path: "/v1/responses".to_owned(),
                        dialect: Arc::new(CountingDialect { result, calls }),
                        gemini_oauth: false,
                        vertex: false,
                        codex_backend: false,
                        vertex_location: None,
                        bypass_plugin_response_transform: false,
                    },
                    oauth_compat: false,
                    echo_metadata: None,
                    sent_service_tier: None,
                },
            ))
        };

        // Case 1: Original hook `Replace` applies to delayed `response.failed`; successor hook not invoked.
        // Case 2: Original hook `Drop` drops delayed `response.failed`.
        // Case 3: Original hook `Err` settles pending Turn A with error without killing active Turn B.
        for (case_idx, hook_result) in [
            Ok(TransformSseEventResult::Replace {
                events: vec![SseEvent {
                    event: "response.failed".to_owned(),
                    data: Bytes::from_static(br#"{"rewritten":true}"#),
                }],
            }),
            Ok(TransformSseEventResult::Drop),
            Err("hook_rejected_failed"),
        ]
        .into_iter()
        .enumerate()
        {
            let fixture = DirectAccountingFixture::new().await;
            let mut gateway = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            gateway.connections.insert(1, Uuid::nil());
            gateway.connection_lanes.insert(1, None);
            let calls_a = Arc::new(Mutex::new(Vec::new()));
            let calls_b = Arc::new(Mutex::new(Vec::new()));

            gateway.turns.insert(
                1,
                make_synthetic_turn(
                    &fixture,
                    None,
                    None,
                    true,
                    false,
                    Some(false),
                    make_plugin_req(hook_result, calls_a.clone()),
                ),
            );
            gateway.turns.insert(
                2,
                make_synthetic_turn(
                    &fixture,
                    None,
                    None,
                    false,
                    false,
                    Some(false),
                    make_plugin_req(Ok(TransformSseEventResult::Unchanged), calls_b.clone()),
                ),
            );
            gateway.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    queued: VecDeque::from([2]),
                },
            );

            let created_a = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_a","status":"in_progress","store":false}}"#,
            );
            assert!(
                !gateway
                    .provider_message(1, &created_a)
                    .await
                    .unwrap()
                    .errors
                    .is_empty()
                    == (case_idx == 2)
            );
            if case_idx == 2 {
                // `Err` hook would have failed `created_a` above if installed upfront; install hook
                // after `created_a` completes in a clean gateway for Case 3 below.
                continue;
            }
            let err_a = Bytes::from_static(
                br#"{"type":"error","response_id":"resp_a","status":503,"error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
            );
            let res_err = gateway.provider_message(1, &err_a).await.unwrap();
            assert_eq!(res_err.dispatches[0].turn_id, 2);
            gateway.assign_connection(2, 1, Uuid::nil(), "assigned");
            gateway.sent(2);
            let created_b = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_b","status":"in_progress","store":false}}"#,
            );
            let _ = gateway.provider_message(1, &created_b).await.unwrap();
            let calls_b_before = calls_b.lock().unwrap().len();

            let failed_a = Bytes::from_static(
                br#"{"type":"response.failed","response":{"id":"resp_a","status":"failed"}}"#,
            );
            let res_failed = gateway.provider_message(1, &failed_a).await.unwrap();
            assert_eq!(
                calls_b.lock().unwrap().len(),
                calls_b_before,
                "successor hook must never run for Turn A's delayed response.failed"
            );
            assert!(
                calls_a
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|ev| ev == "response.failed"),
                "original hook must inspect Turn A's delayed response.failed"
            );
            if case_idx == 0 {
                let frames = res_failed
                    .frames
                    .expect("Replace hook emits replaced frame");
                let out: Value = sonic_rs::from_slice(&frames[0]).unwrap();
                assert_eq!(out["rewritten"], true);
            } else {
                assert_eq!(
                    res_failed.frames,
                    Some(Vec::new()),
                    "Drop hook suppresses frame"
                );
            }
        }

        // Verify Case 3 separately where Turn A's hook errors specifically on `response.failed`.
        struct FailOnResponseFailedDialect(Arc<Mutex<Vec<String>>>);
        impl cc_lb_upstream::UpstreamDialect for FailOnResponseFailedDialect {
            fn shape(
                &self,
                _context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                _builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                unreachable!("not used")
            }

            fn sse_event_transform_hook(
                &self,
            ) -> Option<&dyn cc_lb_upstream::SseEventTransformHook> {
                Some(self)
            }
        }
        impl cc_lb_upstream::SseEventTransformHook for FailOnResponseFailedDialect {
            fn transform_sse_event(
                &self,
                request: cc_lb_upstream::TransformSseEventRequest,
            ) -> Result<TransformSseEventResult, cc_lb_upstream::ResponseTransformError>
            {
                self.0.lock().unwrap().push(request.event.event.clone());
                if request.event.event == "response.failed" {
                    Err(cc_lb_upstream::ResponseTransformError::Runtime {
                        reason: "failed hook".to_owned(),
                    })
                } else {
                    Ok(TransformSseEventResult::Unchanged)
                }
            }
        }

        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            HeaderMap::new(),
            65_536,
            8,
        );
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        let calls_a = Arc::new(Mutex::new(Vec::new()));
        let calls_b = Arc::new(Mutex::new(Vec::new()));
        let plugin_a = Some((
            Uuid::nil(),
            WebSocketPluginRequest {
                frame: Bytes::new(),
                headers: HeaderMap::new(),
                provenance_headers: HeaderMap::new(),
                context: ResponseTransformContext {
                    principal: cc_lb_domain::Principal {
                        id: DIRECT_PRINCIPAL.to_owned(),
                        kind: cc_lb_domain::PrincipalKind::InternalKey,
                    },
                    upstream: cc_lb_domain::Upstream::OpenaiDirect { base_url: None },
                    request_method: http::Method::POST,
                    request_path: "/v1/responses".to_owned(),
                    dialect: Arc::new(FailOnResponseFailedDialect(calls_a.clone())),
                    gemini_oauth: false,
                    vertex: false,
                    codex_backend: false,
                    vertex_location: None,
                    bypass_plugin_response_transform: false,
                },
                oauth_compat: false,
                echo_metadata: None,
                sent_service_tier: None,
            },
        ));
        gateway.turns.insert(
            1,
            make_synthetic_turn(&fixture, None, None, true, false, Some(false), plugin_a),
        );
        gateway.turns.insert(
            2,
            make_synthetic_turn(
                &fixture,
                None,
                None,
                false,
                false,
                Some(false),
                make_plugin_req(Ok(TransformSseEventResult::Unchanged), calls_b),
            ),
        );
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                queued: VecDeque::from([2]),
            },
        );
        let _ = gateway
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_a","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        let _ = gateway
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","response_id":"resp_a","status":503,"error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
                ),
            )
            .await
            .unwrap();
        gateway.assign_connection(2, 1, Uuid::nil(), "assigned");
        gateway.sent(2);
        let _ = gateway
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_b","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        let err_res = gateway
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.failed","response":{"id":"resp_a","status":"failed"}}"#,
                ),
            )
            .await
            .unwrap();
        assert!(!err_res.forward);
        assert_eq!(err_res.errors.len(), 1);
        assert!(
            gateway.turns.contains_key(&2),
            "Turn A response.failed hook error must not terminate active Turn B"
        );
    }

    #[tokio::test]
    async fn assign_connection_derives_credential_kind_and_store_from_connected_candidate() {
        let fixture = DirectAccountingFixture::new().await;
        let oauth_id = Uuid::from_u128(0x0A01);
        let api_key_id = Uuid::from_u128(0xAB01);
        let mut gateway = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            HeaderMap::new(),
            65_536,
            8,
        );

        let mut turn1 = make_synthetic_turn(&fixture, None, None, false, true, None, None);
        turn1.initial_selected_upstream_id = Some(oauth_id);
        turn1.candidate_oauth = HashMap::from([(oauth_id, true), (api_key_id, false)]);
        turn1.prepared.candidates = vec![
            WebSocketCandidate {
                upstream_id: oauth_id,
                upstream_name: "oauth-primary".to_owned(),
                socket_per_lane: true,
                is_api_key: false,
            },
            WebSocketCandidate {
                upstream_id: api_key_id,
                upstream_name: "api-key-fallback".to_owned(),
                socket_per_lane: false,
                is_api_key: true,
            },
        ];
        gateway.turns.insert(1, turn1);
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );

        // `dispatch` drains `turn.prepared.candidates`; `assign_connection` must still resolve API key!
        let dispatched = gateway.dispatch(1).unwrap();
        assert!(dispatched.candidates.is_empty() || dispatched.candidates.len() == 2);
        assert!(gateway.turns[&1].prepared.candidates.is_empty());

        gateway.assign_connection(1, 10, api_key_id, "api-key-fallback");
        assert!(
            !gateway.session_oauth,
            "failing over to API-key candidate must not pin session as OAuth"
        );
        assert!(gateway.session_upstream.is_none());
        assert!(!gateway.turns[&1].prepared.oauth_transport);
        assert_eq!(
            gateway.turns[&1]
                .prepared
                .route_info
                .upstream_kind
                .as_deref(),
            Some("openai_api_key")
        );
        assert!(
            gateway.turns[&1].prepared.store,
            "failing over to API-key candidate with omitted store must restore durable store=true"
        );

        // Reusing connection 10 for Turn 2 (also admitted with OAuth primary + explicit_store = None)
        // must also preserve non-OAuth transport and durable store=true.
        let mut turn2 = make_synthetic_turn(&fixture, None, None, false, true, None, None);
        turn2.initial_selected_upstream_id = Some(oauth_id);
        turn2.candidate_oauth = HashMap::from([(oauth_id, true), (api_key_id, false)]);
        gateway.turns.insert(2, turn2);
        gateway.assign_connection(2, 10, api_key_id, "api-key-fallback");
        assert!(!gateway.session_oauth);
        assert!(!gateway.turns[&2].prepared.oauth_transport);
        assert_eq!(
            gateway.turns[&2]
                .prepared
                .route_info
                .upstream_kind
                .as_deref(),
            Some("openai_api_key")
        );
        assert!(gateway.turns[&2].prepared.store);

        // Switching to an OAuth candidate must preserve `openai_oauth` on route_info.upstream_kind.
        let mut turn2_oauth = make_synthetic_turn(&fixture, None, None, false, false, None, None);
        turn2_oauth.prepared.route_info.upstream_id = api_key_id;
        turn2_oauth.prepared.route_info.upstream_kind = Some("openai_api_key".to_owned());
        turn2_oauth.candidate_oauth = HashMap::from([(oauth_id, true), (api_key_id, false)]);
        gateway.turns.insert(20, turn2_oauth);
        gateway.assign_connection(20, 20, oauth_id, "oauth-primary");
        assert!(gateway.turns[&20].prepared.oauth_transport);
        assert_eq!(
            gateway.turns[&20]
                .prepared
                .route_info
                .upstream_kind
                .as_deref(),
            Some("openai_oauth")
        );

        // Explicit `store: false` must still be honored on API-key fallback.
        let mut turn3 = make_synthetic_turn(&fixture, None, None, false, true, Some(false), None);
        turn3.candidate_oauth = HashMap::from([(oauth_id, true), (api_key_id, false)]);
        gateway.turns.insert(3, turn3);
        gateway.assign_connection(3, 10, api_key_id, "api-key-fallback");
        assert!(!gateway.turns[&3].prepared.store);
    }

    #[tokio::test]
    async fn statusless_pending_error_expiry_emits_terminal_and_suppresses_late_failed_and_close_duplicate()
     {
        use cc_lb_control::RequestEventBus;

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("turn-statusless-exp".to_owned(), bus, &clock);
        observer.mark_authn_reached();

        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.get_mut(&1).unwrap().response_id = None;

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_sl_exp","status":"in_progress","store":false}}"#,
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);
        let err_frame = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_sl_exp","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &err_frame)
                .await
                .unwrap()
                .forward
        );
        let deadline = gateway
            .next_pending_error_deadline()
            .expect("pending error exposes expiration deadline");

        let expired_errors =
            gateway.expire_pending_error_terminals(deadline + std::time::Duration::from_secs(1));
        assert_eq!(
            expired_errors.len(),
            1,
            "statusless pending expiry must emit a status-bearing client terminal"
        );
        assert_eq!(expired_errors[0].status, 503);

        // Late `response.failed` and later `connection_closed` must not double-emit or double-settle.
        let late_failed = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_sl_exp","status":"failed","error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
        );
        let res = gateway.provider_message(1, &late_failed).await.unwrap();
        assert!(!res.forward);
        let closed = gateway.connection_closed(1, "provider closed");
        assert!(
            closed.errors.is_empty(),
            "connection close after statusless expiry must not emit a duplicate error"
        );

        let mut terminated = 0usize;
        while let Ok(event) = events.try_recv() {
            if matches!(event, LifecycleEvent::RequestTerminated { .. }) {
                terminated += 1;
            }
        }
        assert_eq!(terminated, 1);
    }

    #[tokio::test]
    async fn pending_error_delayed_response_failed_binds_provider_output_and_settles_once_on_affinity_error()
     {
        use cc_lb_control::RequestEventBus;
        use cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding;
        use cc_lb_storage_api::{
            StorageError, StorageResult, UpstreamAffinityStore, UpstreamRecordId,
        };

        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

        struct RecordingAffinityStore {
            bindings: Arc<Mutex<Vec<UpstreamAffinityBinding>>>,
            fail_bind: Arc<AtomicBool>,
        }

        #[async_trait::async_trait]
        impl UpstreamAffinityStore for RecordingAffinityStore {
            async fn read_upstream_owner_epoch(
                &self,
                _upstream_id: UpstreamRecordId,
                _expected_spec_revision: u64,
            ) -> StorageResult<Option<u64>> {
                Ok(Some(0))
            }

            async fn resolve_upstream_affinities(
                &self,
                _keys: &[UpstreamAffinityKey],
                _now_unix_secs: u64,
                _ttl_secs: u64,
            ) -> StorageResult<Vec<UpstreamAffinityBinding>> {
                Ok(Vec::new())
            }

            async fn bind_upstream_affinities(
                &self,
                bindings: &[UpstreamAffinityBinding],
                _now_unix_secs: u64,
                _ttl_secs: u64,
            ) -> StorageResult<()> {
                if self.fail_bind.load(AtomicOrdering::SeqCst) {
                    return Err(StorageError::Unavailable {
                        message: "affinity store unavailable".to_owned(),
                    });
                }
                self.bindings.lock().unwrap().extend_from_slice(bindings);
                Ok(())
            }

            async fn purge_expired_upstream_affinities(
                &self,
                _now_unix_secs: u64,
                _ttl_secs: u64,
                _batch_size: usize,
            ) -> StorageResult<u64> {
                Ok(0)
            }
        }

        let make_lifecycle_with_store =
            |lifecycle: Arc<Lifecycle>,
             store: Arc<dyn UpstreamAffinityStore>,
             bus: Arc<cc_lb_control::InMemoryBus>| {
                Arc::new(
                    Arc::try_unwrap(lifecycle)
                        .unwrap_or_else(|_| panic!("single lifecycle owner"))
                        .with_event_bus(bus)
                        .with_upstream_affinity_store(store),
                )
            };

        // Case 1: Delayed `response.failed` binds provider-emitted output before forwarding and
        // excludes unverified request-side pending keys.
        let fixture = DirectAccountingFixture::new().await;
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let store = Arc::new(RecordingAffinityStore {
            bindings: recorded.clone(),
            fail_bind: Arc::new(AtomicBool::new(false)),
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut turn = make_synthetic_turn(&fixture, None, None, true, false, Some(true), None);
        turn.pending_affinity_keys.push(UpstreamAffinityKey {
            provider: "openai".to_owned(),
            principal_id: DIRECT_PRINCIPAL.to_owned(),
            kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
            value_sha256: [0xAB_u8; 32],
        });
        let auth = fixture.auth;
        let lifecycle = make_lifecycle_with_store(fixture.lifecycle, store, bus);
        let _keep_fixture = (
            fixture.storage,
            fixture.usage_handle,
            fixture.engine,
            fixture.view,
            fixture.concurrency,
        );
        let mut gateway =
            ResponsesWebSocketGateway::new(lifecycle, &auth, HeaderMap::new(), 65_536, 8);
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.insert(1, turn);
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_aff","status":"in_progress","store":true}}"#,
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);
        let err = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_aff","status":503,"error":{"code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(gateway.provider_message(1, &err).await.unwrap().forward);
        let failed = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_aff","status":"failed","store":true,"output":[{"type":"reasoning","encrypted_content":"gAAAAABprovider_failed_reasoning"}],"error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
        );
        let res_failed = gateway.provider_message(1, &failed).await.unwrap();
        assert!(res_failed.forward);
        {
            let stored = recorded.lock().unwrap();
            assert!(
                !stored.is_empty(),
                "provider-owned output from delayed response.failed must bind before forwarding"
            );
            assert!(
                !stored.iter().any(|b| b.key.value_sha256 == [0xAB_u8; 32]),
                "unverified request-side affinity keys must never bind on response.failed"
            );
        }

        // Case 2: Affinity binding error during delayed `response.failed` fails closed and settles once.
        let fixture = DirectAccountingFixture::new().await;
        let fail_bind = Arc::new(AtomicBool::new(false));
        let store = Arc::new(RecordingAffinityStore {
            bindings: Arc::new(Mutex::new(Vec::new())),
            fail_bind: fail_bind.clone(),
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("turn-aff-fail".to_owned(), bus.clone(), &clock);
        observer.mark_authn_reached();
        let turn = make_synthetic_turn(
            &fixture,
            Some(observer),
            None,
            true,
            false,
            Some(true),
            None,
        );
        let auth = fixture.auth;
        let lifecycle = make_lifecycle_with_store(fixture.lifecycle, store, bus);
        let _keep_fixture = (
            fixture.storage,
            fixture.usage_handle,
            fixture.engine,
            fixture.view,
            fixture.concurrency,
        );
        let mut gateway =
            ResponsesWebSocketGateway::new(lifecycle, &auth, HeaderMap::new(), 65_536, 8);
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.insert(1, turn);
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);
        assert!(gateway.provider_message(1, &err).await.unwrap().forward);
        fail_bind.store(true, AtomicOrdering::SeqCst);
        let Err(bind_err) = gateway.provider_message(1, &failed).await else {
            panic!("expected affinity binding error");
        };
        assert_eq!(bind_err.code, "upstream_affinity_unavailable");
        assert!(gateway.pending_error_terminals.is_empty());
        let closed = gateway.connection_closed(1, "affinity error");
        assert!(closed.errors.is_empty());

        let mut terminated = 0usize;
        while let Ok(event) = events.try_recv() {
            if matches!(event, LifecycleEvent::RequestTerminated { .. }) {
                terminated += 1;
            }
        }
        assert_eq!(terminated, 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn parking_pending_error_releases_concurrent_limit_while_retaining_token_reservation() {
        let _guard = DIRECT_PRICING_LOCK.lock().await;
        install_direct_pricing();
        let fixture = DirectAccountingFixture::new().await;
        let reservation_a = fixture.reserve("ws-openai-known");
        let reservation_a_id = reservation_a.id().to_owned();
        assert!(
            fixture
                .engine
                .reserve(
                    &fixture.view,
                    &fixture.record,
                    DIRECT_PRINCIPAL,
                    "ws-openai-known",
                    Some(100),
                    100,
                    Some(1_000),
                )
                .is_err(),
            "concurrent=1 cap must block second request while Turn A is active"
        );

        let mut gateway = terminal_fixture_gateway(&fixture, None);
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        let turn_a = gateway.turns.get_mut(&1).unwrap();
        turn_a.response_id = None;
        turn_a.prepared.model = "ws-openai-known".to_owned();
        turn_a.prepared.reservation = Some(reservation_a);
        turn_a.prepared.limit_engine = Some(fixture.engine.clone());

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_conc","status":"in_progress","store":false}}"#,
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);

        // Status-bearing error parks Turn A and advances the lane -> concurrent slot must be released
        // while token/cost reservation stays active until delayed `response.failed` settles it.
        let err = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_conc","status":503,"error":{"code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(gateway.provider_message(1, &err).await.unwrap().forward);
        assert_eq!(fixture.concurrency.current(&fixture.record.key_hash_b64), 0);
        assert!(
            gateway.pending_error_terminals["resp_conc"]
                .turn
                .prepared
                .reservation
                .as_ref()
                .is_some_and(Reservation::is_active),
            "token/cost reservation must stay active while awaiting response.failed usage"
        );

        // A small-cost successor now passes because concurrency=1 was released on park, while
        // reserving a second large cost still fails because Turn A's cost reservation remains held.
        assert!(
            fixture
                .engine
                .reserve(
                    &fixture.view,
                    &fixture.record,
                    DIRECT_PRINCIPAL,
                    "ws-openai-known",
                    Some(100),
                    100,
                    Some(8_010),
                )
                .is_err(),
            "retained cost reservation must still block a full overlapping cost allocation"
        );
        let retry_res = fixture
            .engine
            .reserve(
                &fixture.view,
                &fixture.record,
                DIRECT_PRINCIPAL,
                "ws-openai-known",
                Some(100),
                100,
                Some(1_000),
            )
            .expect("released concurrent limit must allow successor within remaining cost budget");
        assert_eq!(fixture.concurrency.current(&fixture.record.key_hash_b64), 1);
        drop(retry_res);
        assert_eq!(fixture.concurrency.current(&fixture.record.key_hash_b64), 0);

        let failed = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_conc","status":"failed","usage":{"input_tokens":21000,"output_tokens":1,"input_tokens_details":{"cached_tokens":20000}}}}"#,
        );
        assert!(gateway.provider_message(1, &failed).await.unwrap().forward);
        fixture
            .assert_settled(&reservation_a_id, "ws-openai-known", 4_010, 1_000, 1)
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pending_error_delayed_response_failed_drop_during_affinity_await_settles_on_close() {
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

        use cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding;
        use cc_lb_storage_api::{StorageResult, UpstreamAffinityStore, UpstreamRecordId};

        let _guard = DIRECT_PRICING_LOCK.lock().await;
        install_direct_pricing();

        struct StallingAffinityStore {
            stall: Arc<AtomicBool>,
            started: Arc<tokio::sync::Notify>,
            blocked: Arc<tokio::sync::Notify>,
        }

        #[async_trait::async_trait]
        impl UpstreamAffinityStore for StallingAffinityStore {
            async fn read_upstream_owner_epoch(
                &self,
                _upstream_id: UpstreamRecordId,
                _expected_spec_revision: u64,
            ) -> StorageResult<Option<u64>> {
                Ok(Some(0))
            }

            async fn resolve_upstream_affinities(
                &self,
                _keys: &[UpstreamAffinityKey],
                _now_unix_secs: u64,
                _ttl_secs: u64,
            ) -> StorageResult<Vec<UpstreamAffinityBinding>> {
                Ok(Vec::new())
            }

            async fn bind_upstream_affinities(
                &self,
                _bindings: &[UpstreamAffinityBinding],
                _now_unix_secs: u64,
                _ttl_secs: u64,
            ) -> StorageResult<()> {
                if self.stall.load(AtomicOrdering::SeqCst) {
                    self.started.notify_one();
                    self.blocked.notified().await;
                }
                Ok(())
            }

            async fn purge_expired_upstream_affinities(
                &self,
                _now_unix_secs: u64,
                _ttl_secs: u64,
                _batch_size: usize,
            ) -> StorageResult<u64> {
                Ok(0)
            }
        }

        let placeholder = DirectAccountingFixture::new().await;
        placeholder.usage_handle.shutdown().await;
        let fixture = DirectAccountingFixture::new().await;
        let reservation = fixture.reserve("ws-openai-known");
        let reservation_id = reservation.id().to_owned();
        let stall = Arc::new(AtomicBool::new(false));
        let started = Arc::new(tokio::sync::Notify::new());
        let blocked = Arc::new(tokio::sync::Notify::new());
        let store = Arc::new(StallingAffinityStore {
            stall: stall.clone(),
            started: started.clone(),
            blocked: blocked.clone(),
        });
        let mut turn = make_synthetic_turn(&fixture, None, None, true, false, Some(true), None);
        turn.response_id = None;
        turn.prepared.model = "ws-openai-known".to_owned();
        turn.prepared.store = true;
        turn.prepared.reservation = Some(reservation);
        turn.prepared.limit_engine = Some(fixture.engine.clone());

        let auth = fixture.auth;
        let lifecycle = Arc::new(
            Arc::try_unwrap(fixture.lifecycle)
                .unwrap_or_else(|_| panic!("single lifecycle owner"))
                .with_upstream_affinity_store(store),
        );
        let mut gateway =
            ResponsesWebSocketGateway::new(lifecycle, &auth, HeaderMap::new(), 65_536, 8);
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.insert(1, turn);
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_stall","status":"in_progress","store":true}}"#,
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);
        let err = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_stall","status":503,"error":{"code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(gateway.provider_message(1, &err).await.unwrap().forward);

        stall.store(true, AtomicOrdering::SeqCst);
        let failed = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_stall","status":"failed","store":true,"output":[{"type":"reasoning","encrypted_content":"gAAAAABstall_reasoning"}],"usage":{"input_tokens":21000,"output_tokens":1,"input_tokens_details":{"cached_tokens":20000}},"error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
        );
        {
            let mut fut = Box::pin(gateway.provider_message(1, &failed));
            tokio::select! {
                res = &mut fut => panic!("affinity await unexpectedly completed (ok={})", res.is_ok()),
                _ = started.notified() => {}
            }
            // Drop `fut` mid-await (simulating relay cancellation / shutdown), while the parked turn
            // with measured usage stays registered for `close()` -> `finish_session`.
        }

        gateway.close();
        drop(gateway);
        let check_fixture = DirectAccountingFixture {
            engine: fixture.engine,
            view: fixture.view,
            record: fixture.record,
            concurrency: fixture.concurrency,
            lifecycle: placeholder.lifecycle,
            auth,
            storage: fixture.storage,
            usage_handle: fixture.usage_handle,
        };
        check_fixture
            .assert_settled(&reservation_id, "ws-openai-known", 4_010, 1_000, 1)
            .await;
    }

    #[tokio::test]
    async fn statusless_pending_error_expiry_identifies_response_id_after_successor_binds() {
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = terminal_fixture_gateway(&fixture, None);
        gateway.connections.insert(1, Uuid::nil());
        gateway
            .connection_lanes
            .insert(1, Some("lane-a".to_owned()));
        let turn_a = gateway.turns.get_mut(&1).unwrap();
        turn_a.lane = Some("lane-a".to_owned());
        turn_a.response_id = None;
        gateway.lanes.clear();
        let mut lane_queue = VecDeque::new();
        lane_queue.push_back(2);
        gateway.lanes.insert(
            Some("lane-a".to_owned()),
            Lane {
                active: Some(1),
                queued: lane_queue,
            },
        );
        let mut turn_b = make_synthetic_turn(
            &fixture,
            None,
            Some("lane-a".to_owned()),
            false,
            false,
            Some(false),
            None,
        );
        turn_b.response_id = None;
        turn_b.upstream_id = None;
        turn_b.connection_id = None;
        gateway.turns.insert(2, turn_b);

        let created_a = Bytes::from_static(
            br#"{"type":"response.created","stream_id":"lane-a","response":{"id":"resp_a_id","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_a)
                .await
                .unwrap()
                .forward
        );
        let statusless_err = Bytes::from_static(
            br#"{"type":"error","stream_id":"lane-a","response_id":"resp_a_id","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        let err_res = gateway.provider_message(1, &statusless_err).await.unwrap();
        assert!(err_res.forward);
        assert_eq!(err_res.dispatches.len(), 1);
        assert_eq!(err_res.dispatches[0].turn_id, 2);

        // Turn B binds and starts on the same lane before A expires.
        gateway.assign_connection(2, 1, Uuid::nil(), "assigned");
        gateway.turns.get_mut(&2).unwrap().sent = true;
        let created_b = Bytes::from_static(
            br#"{"type":"response.created","stream_id":"lane-a","response":{"id":"resp_b_id","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_b)
                .await
                .unwrap()
                .forward
        );

        let deadline =
            gateway.next_pending_error_deadline().unwrap() + std::time::Duration::from_secs(1);
        let expired = gateway.expire_pending_error_terminals(deadline);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].response_id(), Some("resp_a_id"));
        assert_eq!(expired[0].stream_id.as_deref(), Some("lane-a"));
        let wire: Value = serde_json::from_slice(&expired[0].to_bytes()).unwrap();
        assert_eq!(wire["response_id"], "resp_a_id");
        assert_eq!(wire["stream_id"], "lane-a");
        assert!(
            gateway.turns.contains_key(&2),
            "active successor Turn B must remain undisturbed"
        );
    }

    #[tokio::test]
    async fn bind_owner_avoids_futile_eviction_and_preserves_evicted_error_on_late_failure() {
        use cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding;
        use cc_lb_storage_api::{
            StorageError, StorageResult, UpstreamAffinityStore, UpstreamRecordId,
        };

        // Part A: When remaining owners are pinned by `turns`/`recent` (cross-connection),
        // evicting A cannot free enough slots (`slot_cap=1`) -> `bind_owner` must fail upfront
        // with `overloaded_error` without evicting A.
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            HeaderMap::new(),
            65_536,
            1,
        );
        gateway.connections.insert(1, Uuid::nil());
        gateway.connections.insert(2, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.connection_lanes.insert(2, None);
        let mut turn_a = make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
        turn_a.connection_id = Some(1);
        let mut turn_b = make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
        turn_b.connection_id = Some(2);
        turn_b.response_id = None;
        gateway.turns.insert(1, turn_a);
        gateway.turns.insert(2, turn_b);
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );

        let created_a = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_keep","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_a)
                .await
                .unwrap()
                .forward
        );
        let statusless_a = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_keep","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &statusless_a)
                .await
                .unwrap()
                .forward
        );

        gateway.lanes.get_mut(&None).unwrap().active = Some(2);
        let created_b = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_reject","status":"in_progress","store":false}}"#,
        );
        let Err(overload) = gateway.provider_message(2, &created_b).await else {
            panic!(
                "expected overloaded_error when eviction cannot free cross-connection owner slot"
            );
        };
        assert_eq!(overload.code, "overloaded_error");
        assert!(
            gateway.pending_error_terminals.contains_key("resp_keep"),
            "A must stay registered when eviction cannot make room for B"
        );
        let failed_a = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_keep","status":"failed","error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &failed_a)
                .await
                .unwrap()
                .forward
        );

        // Part B: When eviction DOES free A (same recent key, slot_cap=1) and B subsequently
        // fails affinity binding in `observe_provider_message`, A's eviction terminal must be
        // preserved in `take_pending_errors()`.
        struct FailBindStore;
        #[async_trait::async_trait]
        impl UpstreamAffinityStore for FailBindStore {
            async fn read_upstream_owner_epoch(
                &self,
                _upstream_id: UpstreamRecordId,
                _expected_spec_revision: u64,
            ) -> StorageResult<Option<u64>> {
                Ok(Some(0))
            }

            async fn resolve_upstream_affinities(
                &self,
                _keys: &[UpstreamAffinityKey],
                _now_unix_secs: u64,
                _ttl_secs: u64,
            ) -> StorageResult<Vec<UpstreamAffinityBinding>> {
                Ok(Vec::new())
            }

            async fn bind_upstream_affinities(
                &self,
                _bindings: &[UpstreamAffinityBinding],
                _now_unix_secs: u64,
                _ttl_secs: u64,
            ) -> StorageResult<()> {
                Err(StorageError::Unavailable {
                    message: "affinity down".to_owned(),
                })
            }

            async fn purge_expired_upstream_affinities(
                &self,
                _now_unix_secs: u64,
                _ttl_secs: u64,
                _batch_size: usize,
            ) -> StorageResult<u64> {
                Ok(0)
            }
        }

        let fixture = DirectAccountingFixture::new().await;
        let turn_a = make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
        let mut turn_b = make_synthetic_turn(&fixture, None, None, false, false, Some(true), None);
        turn_b.response_id = None;
        turn_b.upstream_id = None;
        turn_b.connection_id = None;
        let auth = fixture.auth;
        let lifecycle = Arc::new(
            Arc::try_unwrap(fixture.lifecycle)
                .unwrap_or_else(|_| panic!("single lifecycle owner"))
                .with_upstream_affinity_store(Arc::new(FailBindStore)),
        );
        let _keep = (
            fixture.storage,
            fixture.usage_handle,
            fixture.engine,
            fixture.view,
            fixture.concurrency,
        );
        let mut gateway =
            ResponsesWebSocketGateway::new(lifecycle, &auth, HeaderMap::new(), 65_536, 1);
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.insert(1, turn_a);
        gateway.turns.insert(2, turn_b);
        let mut q = VecDeque::new();
        q.push_back(2);
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                queued: q,
            },
        );
        let created_a2 = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_evict_me","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_a2)
                .await
                .unwrap()
                .forward
        );
        let statusless_a2 = Bytes::from_static(
            br#"{"type":"error","response_id":"resp_evict_me","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &statusless_a2)
                .await
                .unwrap()
                .forward
        );
        gateway.assign_connection(2, 1, Uuid::nil(), "assigned");
        gateway.turns.get_mut(&2).unwrap().sent = true;
        let created_b2 = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_b_fails_aff","status":"in_progress","store":true}}"#,
        );
        let Err(aff_err) = gateway.provider_message(1, &created_b2).await else {
            panic!("expected affinity error after evicting resp_evict_me");
        };
        assert_eq!(aff_err.code, "upstream_affinity_unavailable");
        let preserved = gateway.take_pending_errors();
        assert_eq!(preserved.len(), 1);
        assert_eq!(preserved[0].response_id(), Some("resp_evict_me"));
    }

    #[tokio::test]
    async fn public_oauth_retired_terminal_matches_connection_lane_when_omitted_and_rejects_mismatch()
     {
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = terminal_fixture_gateway(&fixture, None);
        gateway.codex_backend = false;
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_oauth.insert(1, true);
        gateway
            .connection_lanes
            .insert(1, Some("lane-pub".to_owned()));
        let turn_a = gateway.turns.get_mut(&1).unwrap();
        turn_a.lane = Some("lane-pub".to_owned());
        turn_a.prepared.oauth_transport = true;
        turn_a.response_id = None;
        gateway.lanes.clear();
        let mut q = VecDeque::new();
        q.push_back(2);
        gateway.lanes.insert(
            Some("lane-pub".to_owned()),
            Lane {
                active: Some(1),
                queued: q,
            },
        );
        let mut turn_b = make_synthetic_turn(
            &fixture,
            None,
            Some("lane-pub".to_owned()),
            false,
            true,
            Some(false),
            None,
        );
        turn_b.response_id = None;
        turn_b.upstream_id = None;
        turn_b.connection_id = None;
        gateway.turns.insert(2, turn_b);

        let created_a = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_pub_a","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_a)
                .await
                .unwrap()
                .frames
                .is_some()
        );
        let completed_a = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_pub_a","status":"completed"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &completed_a)
                .await
                .unwrap()
                .frames
                .is_some()
        );

        // Successor B completes on the same lane so the lane is now completely idle and
        // `recent[(1, "lane-pub")]` has moved past `resp_pub_a`.
        gateway.assign_connection(2, 1, Uuid::nil(), "assigned");
        gateway.turns.get_mut(&2).unwrap().sent = true;
        let created_b = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_pub_b","status":"in_progress","store":false}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &created_b)
                .await
                .unwrap()
                .frames
                .is_some()
        );
        let completed_b = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_pub_b","status":"completed"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &completed_b)
                .await
                .unwrap()
                .frames
                .is_some()
        );

        // Duplicate native terminal for A omits `stream_id`; must match via `connection_lanes[1]`.
        let dup_omitted_lane = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_pub_a","status":"failed","error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
        );
        let dup_res = gateway
            .provider_message(1, &dup_omitted_lane)
            .await
            .unwrap();
        assert!(!dup_res.forward);
        assert!(dup_res.frames.is_none());
        assert!(dup_res.errors.is_empty());

        // Explicit mismatched `stream_id` must still be rejected.
        let dup_wrong_lane = Bytes::from_static(
            br#"{"type":"response.failed","stream_id":"other-lane","response":{"id":"resp_pub_a","status":"failed","error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
        );
        assert!(gateway.provider_message(1, &dup_wrong_lane).await.is_err());
    }

    struct PrewarmMultiUpstreamFixture {
        clock: Arc<cc_lb_clock::TestClock>,
        headers: HeaderMap,
        auth: Authenticated,
        lifecycle: Arc<Lifecycle>,
        dynamic_view: Arc<cc_lb_control::dynamic_view::DynamicViewHolder>,
        upstreams: Vec<cc_lb_storage_api::UpstreamRecord>,
        upstream_a: Uuid,
        upstream_b: Uuid,
        quota_cache: Arc<PrewarmQuotaCache>,
        affinity_store: Arc<PrewarmAffinityStore>,
    }

    #[derive(Default)]
    struct PrewarmQuotaCache {
        snapshots: Mutex<HashMap<Uuid, Vec<cc_lb_domain::SubscriptionQuotaCandidateSnapshot>>>,
    }

    impl cc_lb_control::SubscriptionQuotaCacheLike for PrewarmQuotaCache {
        fn upsert_observation(&self, _record: &cc_lb_storage_api::SubscriptionQuotaSample) {}

        fn snapshot_for_upstream(
            &self,
            upstream_id: Uuid,
            _now_unix_millis: u64,
            _max_staleness_secs: u64,
        ) -> Vec<cc_lb_domain::SubscriptionQuotaCandidateSnapshot> {
            self.snapshots
                .lock()
                .expect("prewarm quota cache lock")
                .get(&upstream_id)
                .cloned()
                .unwrap_or_default()
        }
    }

    #[derive(Default)]
    struct PrewarmAffinityStore {
        bindings: Mutex<
            HashMap<
                UpstreamAffinityKey,
                cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding,
            >,
        >,
    }

    #[async_trait::async_trait]
    impl cc_lb_storage_api::UpstreamAffinityStore for PrewarmAffinityStore {
        async fn read_upstream_owner_epoch(
            &self,
            _upstream_id: cc_lb_storage_api::UpstreamRecordId,
            _expected_spec_revision: u64,
        ) -> cc_lb_storage_api::StorageResult<Option<u64>> {
            Ok(Some(0))
        }

        async fn resolve_upstream_affinities(
            &self,
            keys: &[UpstreamAffinityKey],
            _now_unix_secs: u64,
            _ttl_secs: u64,
        ) -> cc_lb_storage_api::StorageResult<
            Vec<cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding>,
        > {
            let bindings = self.bindings.lock().expect("prewarm affinity lock");
            Ok(keys
                .iter()
                .filter_map(|key| bindings.get(key).cloned())
                .collect())
        }

        async fn bind_upstream_affinities(
            &self,
            bindings: &[cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding],
            _now_unix_secs: u64,
            _ttl_secs: u64,
        ) -> cc_lb_storage_api::StorageResult<()> {
            let mut guard = self.bindings.lock().expect("prewarm affinity lock");
            for binding in bindings {
                guard.insert(binding.key.clone(), binding.clone());
            }
            Ok(())
        }

        async fn purge_expired_upstream_affinities(
            &self,
            _now_unix_secs: u64,
            _ttl_secs: u64,
            _batch_size: usize,
        ) -> cc_lb_storage_api::StorageResult<u64> {
            Ok(0)
        }
    }

    fn prewarm_quota_snapshot(
        window: &str,
        utilization: f64,
        status: &str,
        reset: u64,
    ) -> cc_lb_domain::SubscriptionQuotaCandidateSnapshot {
        cc_lb_domain::SubscriptionQuotaCandidateSnapshot {
            window: window.to_owned(),
            state: cc_lb_domain::SubscriptionQuotaDataState::Fresh,
            source: Some("prewarm-test".to_owned()),
            utilization: Some(utilization),
            status: Some(status.to_owned()),
            resets_at_unix_secs: Some(reset),
            surpassed_threshold: None,
            representative_claim: None,
            disabled_reason: None,
            extra_usage_enabled: None,
            extra_usage_monthly_limit: None,
            extra_usage_used_credits: None,
            credits: None,
            observed_at_unix_millis: Some(1_700_000_000 * 1_000),
            max_staleness_secs: 60,
            fallback_available: None,
            overage_in_use: None,
            overage_period_monthly_utilization: None,
            upgrade_paths: None,
        }
    }

    impl PrewarmMultiUpstreamFixture {
        async fn new() -> Self {
            Self::with_owner_policy(cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::default())
                .await
        }

        async fn with_owner_policy(
            unavailable_openai_reasoning_owner: cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy,
        ) -> Self {
            use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
            use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
            use cc_lb_control::api_keys::principal_view::{
                DialectCache, PrincipalRoutingArtifacts, PrincipalView, RouterPipelineCache,
            };
            use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
            use cc_lb_domain::TerminalStrategy;
            use cc_lb_routing::FilterPlugin;
            use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
            use cc_lb_upstream::{
                ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
                SignerError, SignerFactory, SigningCapability, UpstreamError,
            };

            struct DummySignerFactory;
            impl ApiKeyAwareSignerFactory for DummySignerFactory {
                fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                    Arc::new(Self)
                }
            }
            #[async_trait::async_trait]
            impl SignerFactory for DummySignerFactory {
                async fn build(
                    &self,
                    _upstream: &cc_lb_domain::Upstream,
                ) -> Result<Arc<dyn Signer>, SignerError> {
                    Ok(Arc::new(DummySigner))
                }
            }
            struct DummySigner;
            #[async_trait::async_trait]
            impl Signer for DummySigner {
                async fn sign(
                    &self,
                    shaped: ShapedRequest,
                    capability: &mut SigningCapability,
                ) -> Result<SignedRequest, SignerError> {
                    Ok(SignedRequest::from_shaped(shaped, capability))
                }

                async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                    RetryDecision::Fail
                }
            }
            struct UnusedDispatcher;
            #[async_trait::async_trait]
            impl crate::UpstreamDispatch for UnusedDispatcher {
                async fn dispatch(
                    &self,
                    _request: SignedRequest,
                ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                    unreachable!("unused dispatcher in websocket prewarm unit test")
                }
            }

            const NOW_SECS: u64 = 1_700_000_000;
            let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW_SECS));
            let storage = Arc::new(
                cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                    .await
                    .expect("open in-memory prewarm test database"),
            );
            storage
                .initialize()
                .await
                .expect("migrate prewarm test database");
            let keys = Arc::new(KeyStore::new(storage));
            let (_record, secret) = keys
                .create(
                    DIRECT_PRINCIPAL,
                    CreateParams {
                        label: "prewarm-test".to_owned(),
                        description: None,
                        expires_at_unix_secs: None,
                        limit_overrides: Vec::new(),
                    },
                )
                .await
                .expect("issue prewarm fixture key");
            let filter: Arc<dyn FilterPlugin> = Arc::new(
                crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
                    clock.clone(),
                ),
            );
            let pipeline = Arc::new(RouterPipelineCache {
                user_filters: vec![filter],
                terminal: TerminalStrategy::FirstPick,
                instantiation_error: None,
                provider_filters: None,
            });
            let mut chains: HashMap<String, PrincipalRoutingArtifacts> = HashMap::new();
            chains.insert(
                DIRECT_PRINCIPAL.to_owned(),
                (Some(pipeline), DialectCache::Inherit),
            );
            let view = Arc::new(PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains,
            ));
            let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-api-key",
                secret.expose().parse().expect("fixture key header"),
            );
            let auth = crate::authenticate_first(&authn, &headers, &view)
                .await
                .expect("authenticate prewarm fixture caller");

            let upstream_a = Uuid::from_u128(0xAAA1);
            let upstream_b = Uuid::from_u128(0xBBB2);
            let upstreams = vec![
                UpstreamRecord {
                    id: upstream_a,
                    name: "oauth-a".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: true,
                    ..Default::default()
                },
                UpstreamRecord {
                    id: upstream_b,
                    name: "oauth-b".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: true,
                    ..Default::default()
                },
            ];
            let quota_cache = Arc::new(PrewarmQuotaCache::default());
            {
                let mut guard = quota_cache.snapshots.lock().expect("quota cache lock");
                guard.insert(
                    upstream_a,
                    vec![
                        prewarm_quota_snapshot("5h", 0.80, "allowed", NOW_SECS + 10_000),
                        prewarm_quota_snapshot("7d", 0.80, "allowed", NOW_SECS + 100_000),
                    ],
                );
                guard.insert(
                    upstream_b,
                    vec![
                        prewarm_quota_snapshot("5h", 0.10, "allowed", NOW_SECS + 10_000),
                        prewarm_quota_snapshot("7d", 0.10, "allowed", NOW_SECS + 100_000),
                    ],
                );
            }
            let dynamic = DynamicViewBuilder::new(0)
                .signer_factory(Arc::new(DummySignerFactory))
                .principal_view(view)
                .subscription_quota_cache(quota_cache.clone())
                .subscription_quota_routing_max_staleness_secs(60)
                .upstream_records(upstreams.clone())
                .build();
            let dynamic_view = Arc::new(DynamicViewHolder::new(dynamic));
            let affinity_store = Arc::new(PrewarmAffinityStore::default());
            let config = crate::LifecycleConfig {
                unknown_openai_reasoning: cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid,
                unavailable_openai_reasoning_owner,
                ..Default::default()
            };
            let lifecycle = Arc::new(
                Lifecycle::new_with_dynamic_view(
                    authn,
                    Arc::clone(&dynamic_view),
                    Arc::new(UnusedDispatcher),
                    config,
                    clock.clone(),
                )
                .with_upstream_affinity_store(affinity_store.clone()),
            );
            Self {
                clock,
                headers,
                auth,
                lifecycle,
                dynamic_view,
                upstreams,
                upstream_a,
                upstream_b,
                quota_cache,
                affinity_store,
            }
        }

        fn disable_upstream(&self, upstream_id: Uuid) {
            let mut updated = self.upstreams.clone();
            for record in &mut updated {
                if record.id == upstream_id {
                    record.enabled = false;
                }
            }
            let current = self.dynamic_view.load();
            self.dynamic_view.store(
                cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&current)
                    .upstream_records(updated)
                    .build(),
            );
        }

        fn gateway(&self, headers: HeaderMap) -> ResponsesWebSocketGateway {
            ResponsesWebSocketGateway::new(
                self.lifecycle.clone(),
                &self.auth,
                headers,
                1_024 * 1_024,
                16,
            )
            .with_codex_backend(true)
        }

        fn seed_encrypted_content_owner(&self, encrypted_content: &str, owner: Uuid) {
            let body = serde_json::json!({
                "model": "gpt-5",
                "store": false,
                "input": [{
                    "type": "reasoning",
                    "id": "rs_seeded",
                    "summary": [],
                    "content": [],
                    "encrypted_content": encrypted_content
                }]
            });
            let keys = crate::upstream_affinity::extract_request_affinity_keys_with_scope(
                crate::provider_capability::ProviderCapability::OpenaiResponses,
                &body,
                DIRECT_PRINCIPAL,
                crate::upstream_affinity::OpenaiResponseReferenceScope::Durable,
            )
            .expect("affinity keys extract");
            assert!(!keys.is_empty());
            let mut guard = self
                .affinity_store
                .bindings
                .lock()
                .expect("prewarm affinity lock");
            for key in keys {
                guard.insert(
                    key.clone(),
                    cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                        key,
                        upstream_id: owner,
                        owner_epoch: 0,
                        observed_at_unix_secs: 1_700_000_000,
                        expires_at_unix_secs: None,
                    },
                );
            }
        }
    }

    async fn complete_gateway_turn(
        gateway: &mut ResponsesWebSocketGateway,
        dispatch: &WebSocketDispatch,
        conn_id: u64,
        upstream_id: Uuid,
        upstream_name: &str,
        response_id: &str,
    ) {
        gateway.assign_connection(dispatch.turn_id, conn_id, upstream_id, upstream_name);
        gateway.commit_send_attempt(dispatch.turn_id);
        let _ = gateway.sent_with_timings(
            dispatch.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        let created = serde_json::to_vec(&serde_json::json!({
            "type": "response.created",
            "response": {"id": response_id, "status": "in_progress", "store": false}
        }))
        .unwrap();
        gateway
            .provider_message(conn_id, &Bytes::from(created))
            .await
            .unwrap();
        let completed = serde_json::to_vec(&serde_json::json!({
            "type": "response.completed",
            "response": {
                "id": response_id,
                "status": "completed",
                "store": false,
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }
        }))
        .unwrap();
        gateway
            .provider_message(conn_id, &Bytes::from(completed))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn prewarm_uses_session_hint_to_route_to_existing_thread_owner() {
        let fixture = PrewarmMultiUpstreamFixture::new().await;

        // Upstream B has lower utilization than A, so unhinted turns choose B.
        // Establish a non-prewarm turn on upstream A with prompt_cache_key "S".
        let mut gateway_owner = fixture.gateway(HeaderMap::new());
        let seed_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "prompt_cache_key": "session-S",
                "store": false,
                "input": [{"role": "user", "content": "hi"}]
            }))
            .unwrap(),
        );
        let seed_dispatch = gateway_owner
            .client_message(fixture.auth.clone(), seed_frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seed_dispatch.candidates[0].upstream_id, fixture.upstream_b);
        // Simulate failover / assignment to upstream A on the seed turn.
        complete_gateway_turn(
            &mut gateway_owner,
            &seed_dispatch,
            1,
            fixture.upstream_a,
            "oauth-a",
            "resp_seed_a",
        )
        .await;

        // A fresh WebSocket gateway (e.g., subagent / reconnect) sends a prewarm with the same
        // prompt_cache_key; the session hint must steer it proactively to upstream A.
        let mut gateway_prewarm = fixture.gateway(HeaderMap::new());
        let prewarm_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "generate": false,
                "prompt_cache_key": "session-S",
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        let prewarm_dispatch = gateway_prewarm
            .client_message(fixture.auth.clone(), prewarm_frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            prewarm_dispatch.candidates[0].upstream_id,
            fixture.upstream_a
        );
    }

    #[tokio::test]
    async fn prewarm_on_other_upstream_recovers_via_previous_response_not_found_and_session_hint_yields_to_affinity()
     {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let owned_cipher = "gAAAAAB_owned_by_a";
        fixture.seed_encrypted_content_owner(owned_cipher, fixture.upstream_a);

        // Fresh gateway without a session hint sends a prewarm -> routes to B (lower utilization).
        let mut gateway = fixture.gateway(HeaderMap::new());
        let turn1_prewarm = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "generate": false,
                "prompt_cache_key": "thread-prewarm-mismatch",
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        let d1 = gateway
            .client_message(fixture.auth.clone(), turn1_prewarm)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d1.candidates[0].upstream_id, fixture.upstream_b);
        complete_gateway_turn(
            &mut gateway,
            &d1,
            10,
            fixture.upstream_b,
            "oauth-b",
            "resp_prewarm_b",
        )
        .await;
        assert_eq!(gateway.session_upstream, Some(fixture.upstream_b));

        // Turn 2 sends previous_response_id = resp_prewarm_b alongside encrypted_content owned by A.
        // Because the previous owner was a prewarm, it must return previous_response_not_found (400)
        // so Codex retries cleanly without previous_response_id.
        let turn2_conflict = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "previous_response_id": "resp_prewarm_b",
                "prompt_cache_key": "thread-prewarm-mismatch",
                "store": false,
                "input": [{
                    "type": "reasoning",
                    "id": "rs_seeded",
                    "summary": [],
                    "content": [],
                    "encrypted_content": owned_cipher
                }]
            }))
            .unwrap(),
        );
        let err = gateway
            .client_message(fixture.auth.clone(), turn2_conflict)
            .await
            .expect_err("prewarm owner vs durable affinity conflict must return previous_response_not_found");
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "previous_response_not_found");

        // Turn 3 drops previous_response_id on the SAME gateway (where session_upstream == Some(B));
        // SessionHint(B) must yield to durable affinity A, and assigning A must update session_upstream.
        let turn3_retry = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "prompt_cache_key": "thread-prewarm-mismatch",
                "store": false,
                "input": [{
                    "type": "reasoning",
                    "id": "rs_seeded",
                    "summary": [],
                    "content": [],
                    "encrypted_content": owned_cipher
                }]
            }))
            .unwrap(),
        );
        let d3 = gateway
            .client_message(fixture.auth.clone(), turn3_retry)
            .await
            .unwrap()
            .unwrap();
        let candidate_ids: Vec<Uuid> = d3.candidates.iter().map(|c| c.upstream_id).collect();
        assert_eq!(candidate_ids, vec![fixture.upstream_a]);

        gateway.assign_connection(d3.turn_id, 11, fixture.upstream_a, "oauth-a");
        assert_eq!(gateway.session_upstream, Some(fixture.upstream_a));
    }

    #[tokio::test]
    async fn non_prewarm_owner_conflict_still_returns_upstream_affinity_unavailable() {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let owned_cipher = "gAAAAAB_owned_by_a_real";
        fixture.seed_encrypted_content_owner(owned_cipher, fixture.upstream_a);

        let mut gateway = fixture.gateway(HeaderMap::new());
        let turn1_real = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "store": false,
                "input": [{"role": "user", "content": "real turn on B"}]
            }))
            .unwrap(),
        );
        let d1 = gateway
            .client_message(fixture.auth.clone(), turn1_real)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d1.candidates[0].upstream_id, fixture.upstream_b);
        complete_gateway_turn(
            &mut gateway,
            &d1,
            20,
            fixture.upstream_b,
            "oauth-b",
            "resp_real_b",
        )
        .await;

        let turn2_conflict = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "previous_response_id": "resp_real_b",
                "store": false,
                "input": [{
                    "type": "reasoning",
                    "id": "rs_seeded",
                    "summary": [],
                    "content": [],
                    "encrypted_content": owned_cipher
                }]
            }))
            .unwrap(),
        );
        let err = gateway
            .client_message(fixture.auth.clone(), turn2_conflict)
            .await
            .expect_err("non-prewarm owner vs affinity conflict must still return upstream_affinity_unavailable");
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "upstream_affinity_unavailable");
    }

    #[tokio::test]
    async fn xai_ws_uses_session_hint_across_connections_and_yields_to_owner() {
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};

        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let xai_a = Uuid::from_u128(0xAAA1);
        let xai_b = Uuid::from_u128(0xBBB2);
        let xai_upstreams = vec![
            UpstreamRecord {
                id: xai_a,
                name: "xai-a".to_owned(),
                kind: StorageRecordKind::XaiApiKey,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: xai_b,
                name: "xai-b".to_owned(),
                kind: StorageRecordKind::XaiApiKey,
                enabled: true,
                ..Default::default()
            },
        ];
        let current = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&current)
                .upstream_records(xai_upstreams)
                .build(),
        );

        let xai_gateway = |headers: HeaderMap| {
            ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                headers,
                1_024 * 1_024,
                16,
            )
            .with_provider(Some(cc_lb_domain::Provider::Xai))
        };

        // Unhinted FirstPick chooses xai_a (smaller UUID). Record completed turn on xai_b
        // with x-grok-conv-id; a new WS connection must steer to xai_b.
        let mut seed_headers = HeaderMap::new();
        seed_headers.insert("x-grok-conv-id", "xai-ws-conv-1".parse().unwrap());
        let mut gateway_seed = xai_gateway(seed_headers.clone());
        let seed_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "store": true,
                "input": [{"role": "user", "content": "turn 1"}]
            }))
            .unwrap(),
        );
        let seed_dispatch = gateway_seed
            .client_message(fixture.auth.clone(), seed_frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seed_dispatch.candidates[0].upstream_id, xai_a);
        complete_gateway_turn(
            &mut gateway_seed,
            &seed_dispatch,
            1,
            xai_b,
            "xai-b",
            "resp_xai_b_1",
        )
        .await;

        let mut gateway_reconnect = xai_gateway(seed_headers.clone());
        let next_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "store": false,
                "input": [{"role": "user", "content": "turn 2"}]
            }))
            .unwrap(),
        );
        let reconnect_dispatch = gateway_reconnect
            .client_message(fixture.auth.clone(), next_frame.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reconnect_dispatch
                .candidates
                .iter()
                .map(|c| c.upstream_id)
                .collect::<Vec<_>>(),
            vec![xai_b, xai_a],
            "unpinned xAI WS reconnect must try hinted upstream first while keeping fallback candidates"
        );

        // Mandatory owner affinity on xai_a must override a conflicting hint for xai_b.
        let mut gateway_pinned = xai_gateway(seed_headers);
        let pinned_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "previous_response_id": "resp_xai_b_missing_on_a",
                "store": true,
                "input": [{"role": "user", "content": "turn 3"}]
            }))
            .unwrap(),
        );
        // Bind previous_response_id -> xai_a explicitly in affinity store.
        {
            let keys = crate::upstream_affinity::extract_request_affinity_keys_with_scope(
                crate::provider_capability::ProviderCapability::XaiResponses,
                &serde_json::json!({
                    "model": "grok-4.7",
                    "previous_response_id": "resp_xai_b_missing_on_a",
                    "store": true
                }),
                fixture.auth.principal_id(),
                crate::upstream_affinity::OpenaiResponseReferenceScope::Durable,
            )
            .unwrap();
            let mut guard = fixture.affinity_store.bindings.lock().unwrap();
            for key in keys {
                guard.insert(
                    key.clone(),
                    cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                        key,
                        upstream_id: xai_a,
                        owner_epoch: 0,
                        observed_at_unix_secs: 1_700_000_000,
                        expires_at_unix_secs: None,
                    },
                );
            }
        }
        let pinned_dispatch = gateway_pinned
            .client_message(fixture.auth.clone(), pinned_frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            pinned_dispatch
                .candidates
                .iter()
                .map(|c| c.upstream_id)
                .collect::<Vec<_>>(),
            vec![xai_a],
            "mandatory owner affinity must remain strictly pinned"
        );

        // If hinted xai_b is disabled/blocked, fall back to eligible xai_a.
        let updated_only_a = vec![UpstreamRecord {
            id: xai_a,
            name: "xai-a".to_owned(),
            kind: StorageRecordKind::XaiApiKey,
            enabled: true,
            ..Default::default()
        }];
        let cur2 = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&cur2)
                .upstream_records(updated_only_a)
                .build(),
        );
        let mut gateway_fallback = xai_gateway({
            let mut h = HeaderMap::new();
            h.insert("x-grok-conv-id", "xai-ws-conv-1".parse().unwrap());
            h
        });
        let fallback_dispatch = gateway_fallback
            .client_message(fixture.auth.clone(), next_frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fallback_dispatch.candidates[0].upstream_id, xai_a);
    }

    #[tokio::test]
    async fn non_terminal_transform_error_retires_socket_and_protects_queued_turns() {
        struct FailOnEventDialect(&'static str);
        impl cc_lb_upstream::UpstreamDialect for FailOnEventDialect {
            fn shape(
                &self,
                _context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                _builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                unreachable!("not used")
            }

            fn sse_event_transform_hook(
                &self,
            ) -> Option<&dyn cc_lb_upstream::SseEventTransformHook> {
                Some(self)
            }
        }
        impl cc_lb_upstream::SseEventTransformHook for FailOnEventDialect {
            fn transform_sse_event(
                &self,
                request: cc_lb_upstream::TransformSseEventRequest,
            ) -> Result<TransformSseEventResult, cc_lb_upstream::ResponseTransformError>
            {
                if request.event.event == self.0 {
                    Err(cc_lb_upstream::ResponseTransformError::Runtime {
                        reason: "hook rejected non-terminal event".to_owned(),
                    })
                } else {
                    Ok(TransformSseEventResult::Unchanged)
                }
            }
        }

        let make_plugin_req = |provider: cc_lb_domain::Provider, fail_event: &'static str| {
            let upstream = match provider {
                cc_lb_domain::Provider::Xai => cc_lb_domain::Upstream::XaiDirect { base_url: None },
                _ => cc_lb_domain::Upstream::OpenaiDirect { base_url: None },
            };
            Some((
                Uuid::nil(),
                WebSocketPluginRequest {
                    frame: Bytes::new(),
                    headers: HeaderMap::new(),
                    provenance_headers: HeaderMap::new(),
                    context: ResponseTransformContext {
                        principal: cc_lb_domain::Principal {
                            id: DIRECT_PRINCIPAL.to_owned(),
                            kind: cc_lb_domain::PrincipalKind::InternalKey,
                        },
                        upstream,
                        request_method: http::Method::POST,
                        request_path: "/v1/responses".to_owned(),
                        dialect: Arc::new(FailOnEventDialect(fail_event)),
                        gemini_oauth: false,
                        vertex: false,
                        codex_backend: false,
                        vertex_location: None,
                        bypass_plugin_response_transform: false,
                    },
                    oauth_compat: false,
                    echo_metadata: None,
                    sent_service_tier: None,
                },
            ))
        };

        // 1. xAI: hook failure on `response.created` or `response.output_text.delta`
        // must retire the dirty socket, settle queued Turn 2 without dispatching on it,
        // reject later client_create, and never attribute late frames to Turn 2.
        for fail_event in ["response.created", "response.output_text.delta"] {
            let direct_fixture = DirectAccountingFixture::new().await;
            let affinity_fixture = PrewarmMultiUpstreamFixture::new().await;
            let mut gateway = ResponsesWebSocketGateway::new(
                affinity_fixture.lifecycle.clone(),
                &affinity_fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            )
            .with_provider(Some(cc_lb_domain::Provider::Xai));

            let mut turn1 = make_synthetic_turn(
                &direct_fixture,
                None,
                None,
                true,
                false,
                Some(false),
                make_plugin_req(cc_lb_domain::Provider::Xai, fail_event),
            );
            turn1.auth = affinity_fixture.auth.clone();
            turn1.prepared.principal_id = affinity_fixture.auth.principal_id().to_owned();
            turn1.prepared.key_id = affinity_fixture.auth.key_id().to_owned();
            turn1.response_id = None;
            turn1.upstream_id = Some(Uuid::nil());
            let mut turn2 = make_synthetic_turn(
                &direct_fixture,
                None,
                None,
                false,
                false,
                Some(false),
                make_plugin_req(cc_lb_domain::Provider::Xai, fail_event),
            );
            turn2.auth = affinity_fixture.auth.clone();
            turn2.prepared.principal_id = affinity_fixture.auth.principal_id().to_owned();
            turn2.prepared.key_id = affinity_fixture.auth.key_id().to_owned();
            turn2.response_id = None;
            turn2.connection_id = None;
            turn2.upstream_id = None;
            gateway.turns.insert(1, turn1);
            gateway.turns.insert(2, turn2);
            gateway.next_turn_id = 2;
            gateway.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    queued: VecDeque::from([2]),
                },
            );
            gateway.connections.insert(1, Uuid::nil());
            gateway.connection_lanes.insert(1, None);
            gateway.xai_connection = Some((1, Uuid::nil()));

            if fail_event == "response.output_text.delta" {
                let created = Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_xai_1","status":"in_progress","store":false}}"#,
                );
                let ok_created = gateway.provider_message(1, &created).await.unwrap();
                assert!(ok_created.errors.is_empty());
            }

            let failing_frame = if fail_event == "response.created" {
                Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_xai_1","status":"in_progress","store":false}}"#,
                )
            } else {
                Bytes::from_static(br#"{"type":"response.output_text.delta","delta":"hello"}"#)
            };
            let res = gateway.provider_message(1, &failing_frame).await.unwrap();
            assert!(!res.forward);
            assert_eq!(res.retire_connections, vec![1]);
            assert!(
                res.dispatches.is_empty(),
                "queued xAI turn must not dispatch onto retired socket ({fail_event})"
            );
            assert_eq!(res.errors.len(), 2);
            assert_eq!(res.errors[0].code, "response_transform_error");
            assert_eq!(res.errors[1].code, "upstream_connection_closed");
            assert!(gateway.pinned_upstream_lost());
            assert!(gateway.turns.is_empty());
            assert_eq!(gateway.sent_xai_turn(1), None);

            // Late client create cannot dispatch onto the retired xAI connection.
            let later_create = Bytes::from_static(
                br#"{"type":"response.create","model":"grok-4.7","input":"late"}"#,
            );
            let client_err = gateway
                .client_message(affinity_fixture.auth.clone(), later_create)
                .await
                .unwrap_err();
            assert_eq!(client_err.code, "upstream_connection_closed");

            // Late provider frames cannot bind to any queued/subsequent turn.
            let late_completed = Bytes::from_static(
                br#"{"type":"response.completed","response":{"id":"resp_xai_1","status":"completed"}}"#,
            );
            let Err(late_err) = gateway.provider_message(1, &late_completed).await else {
                panic!("expected invalid_upstream_response for late frame on retired socket");
            };
            assert_eq!(late_err.code, "invalid_upstream_response");
        }

        // 2. OpenAI: non-terminal hook failure retires dirty socket 1 and dispatches
        // queued Turn 2 without connection_id so it dials a fresh upstream socket.
        let fixture = DirectAccountingFixture::new().await;
        let mut gateway = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            HeaderMap::new(),
            65_536,
            8,
        );
        let mut turn1 = make_synthetic_turn(
            &fixture,
            None,
            None,
            true,
            false,
            Some(false),
            make_plugin_req(cc_lb_domain::Provider::Openai, "response.created"),
        );
        turn1.response_id = None;
        let mut turn2 = make_synthetic_turn(
            &fixture,
            None,
            None,
            false,
            false,
            Some(false),
            make_plugin_req(cc_lb_domain::Provider::Openai, "response.created"),
        );
        turn2.response_id = None;
        turn2.connection_id = None;
        turn2.upstream_id = None;
        gateway.turns.insert(1, turn1);
        gateway.turns.insert(2, turn2);
        gateway.lanes.insert(
            None,
            Lane {
                active: Some(1),
                queued: VecDeque::from([2]),
            },
        );
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);

        let created_a = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_oai_1","status":"in_progress","store":false}}"#,
        );
        let res = gateway.provider_message(1, &created_a).await.unwrap();
        assert!(!res.forward);
        assert_eq!(res.retire_connections, vec![1]);
        assert_eq!(res.errors.len(), 1);
        assert_eq!(res.errors[0].code, "response_transform_error");
        assert_eq!(res.dispatches.len(), 1);
        assert_eq!(res.dispatches[0].turn_id, 2);
        assert_eq!(
            res.dispatches[0].connection_id, None,
            "queued OpenAI turn must dial a fresh socket rather than reusing retired socket 1"
        );
    }

    #[tokio::test]
    async fn xai_ws_external_resource_single_owner_and_incompatible_later_turn_fail_locally() {
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};

        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let xai_a = Uuid::from_u128(0xAAA1);
        let xai_b = Uuid::from_u128(0xBBB2);
        let xai_oauth_cli = Uuid::from_u128(0xCCC3);

        // 1. Two host-eligible xAI upstreams + one ineligible cli-chat-proxy xai_oauth:
        //    even if xai_b is temporarily unroutable (last_apply_error), pre-availability
        //    potential owners == 2 -> must reject with 409 Conflict, NOT guess xai_a.
        let mut xai_b_unroutable = UpstreamRecord {
            id: xai_b,
            name: "xai-b".to_owned(),
            kind: StorageRecordKind::XaiApiKey,
            enabled: true,
            last_apply_error: Some("status_401".to_owned()),
            ..Default::default()
        };
        let current = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&current)
                .upstream_records(vec![
                    UpstreamRecord {
                        id: xai_a,
                        name: "xai-a".to_owned(),
                        kind: StorageRecordKind::XaiApiKey,
                        enabled: true,
                        ..Default::default()
                    },
                    xai_b_unroutable.clone(),
                    UpstreamRecord {
                        id: xai_oauth_cli,
                        name: "xai-oauth-cli".to_owned(),
                        kind: StorageRecordKind::XaiOauth,
                        enabled: true,
                        ..Default::default()
                    },
                ])
                .build(),
        );

        let xai_gateway = || {
            ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                1_024 * 1_024,
                16,
            )
            .with_provider(Some(cc_lb_domain::Provider::Xai))
        };

        let collections_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "tools": [{"type": "collections_search", "collection_ids": ["col_1"]}],
                "input": [{"role": "user", "content": "search my collection"}]
            }))
            .unwrap(),
        );
        let mut gw_ambiguous = xai_gateway();
        let err = gw_ambiguous
            .client_message(fixture.auth.clone(), collections_frame.clone())
            .await
            .expect_err("2 potential owners must reject with 409");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "upstream_affinity_unavailable");
        assert!(err.message.contains("xAI"));
        assert!(!err.message.contains("OpenAI"));

        // 2. Restrict to 1 host-eligible upstream (xai_a) + 1 ineligible xai_oauth:
        //    must pin to xai_a with no fallback candidates; stateless tools keep fallback.
        let cur2 = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&cur2)
                .upstream_records(vec![
                    UpstreamRecord {
                        id: xai_a,
                        name: "xai-a".to_owned(),
                        kind: StorageRecordKind::XaiApiKey,
                        enabled: true,
                        ..Default::default()
                    },
                    UpstreamRecord {
                        id: xai_oauth_cli,
                        name: "xai-oauth-cli".to_owned(),
                        kind: StorageRecordKind::XaiOauth,
                        enabled: true,
                        ..Default::default()
                    },
                ])
                .build(),
        );

        let mut gw_single = xai_gateway();
        let dispatch_single = gw_single
            .client_message(fixture.auth.clone(), collections_frame.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dispatch_single.candidates.len(), 1);
        assert_eq!(dispatch_single.candidates[0].upstream_id, xai_a);
        assert!(dispatch_single.has_explicit_affinity);

        // Connect turn 1 on xai_a, then send an incompatible turn 2 while dynamic view
        // now has a second potential owner (or sole owner changed to xai_b): must fail locally!
        complete_gateway_turn(
            &mut gw_single,
            &dispatch_single,
            1,
            xai_a,
            "xai-a",
            "resp_xai_a_1",
        )
        .await;
        xai_b_unroutable.last_apply_error = None;
        let cur3 = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&cur3)
                .upstream_records(vec![xai_b_unroutable])
                .build(),
        );
        let turn2_err = gw_single
            .client_message(fixture.auth.clone(), collections_frame)
            .await
            .expect_err("incompatible later WS turn must fail locally without reconnecting");
        assert_eq!(turn2_err.status, 409);
        assert_eq!(turn2_err.code, "upstream_affinity_unavailable");
        assert!(gw_single.xai_connection.is_some());

        // 3. Stateless tools (web_search + agent_count + store:false) across 2 host-eligible
        //    upstreams must NOT trigger single_owner 409.
        let cur4 = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&cur4)
                .upstream_records(vec![
                    UpstreamRecord {
                        id: xai_a,
                        name: "xai-a".to_owned(),
                        kind: StorageRecordKind::XaiApiKey,
                        enabled: true,
                        ..Default::default()
                    },
                    UpstreamRecord {
                        id: xai_b,
                        name: "xai-b".to_owned(),
                        kind: StorageRecordKind::XaiApiKey,
                        enabled: true,
                        ..Default::default()
                    },
                ])
                .build(),
        );
        let stateless_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "store": false,
                "agent_count": 2,
                "tools": [{"type": "web_search"}, {"type": "x_search"}],
                "input": [{"role": "user", "content": "latest news"}]
            }))
            .unwrap(),
        );
        let mut gw_stateless = xai_gateway();
        let stateless_dispatch = gw_stateless
            .client_message(fixture.auth.clone(), stateless_frame)
            .await
            .unwrap()
            .unwrap();
        assert!(!stateless_dispatch.has_explicit_affinity);
    }

    #[tokio::test]
    async fn xai_ws_default_oauth_connects_to_api_host_and_keeps_subscription_pref_fallbacks() {
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};

        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let xai_oauth_a = Uuid::from_u128(0xDD01);
        let xai_oauth_b = Uuid::from_u128(0xDD02);
        let current = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&current)
                .upstream_records(vec![
                    UpstreamRecord {
                        id: xai_oauth_a,
                        name: "xai-oauth-a".to_owned(),
                        kind: StorageRecordKind::XaiOauth,
                        enabled: true,
                        ..Default::default()
                    },
                    UpstreamRecord {
                        id: xai_oauth_b,
                        name: "xai-oauth-b".to_owned(),
                        kind: StorageRecordKind::XaiOauth,
                        enabled: true,
                        ..Default::default()
                    },
                ])
                .build(),
        );

        assert!(
            fixture
                .lifecycle
                .xai_responses_websocket_upgrade_rejection(&fixture.auth)
                .is_none(),
            "default XaiOauth upstreams must be eligible for xAI WS upgrade"
        );
        assert!(fixture.lifecycle.is_xai_host_eligible_upstream(xai_oauth_a));

        let mut gateway = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            fixture.headers.clone(),
            1_024 * 1_024,
            16,
        )
        .with_provider(Some(cc_lb_domain::Provider::Xai));

        let frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "input": [{"role": "user", "content": "hi"}]
            }))
            .unwrap(),
        );
        let dispatch = gateway
            .client_message(fixture.auth.clone(), frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            dispatch.candidates.len(),
            2,
            "xAI WS with subscription-preference filter must preserve fallback candidates"
        );
        let (ws_url, _headers) = gateway
            .prepare_connection(&dispatch, &dispatch.candidates[0])
            .await
            .expect("prepare connection for default XaiOauth");
        assert_eq!(ws_url.as_str(), "wss://api.x.ai/v1/responses");

        // Binding `previous_response_id` affinity onto default XaiOauth must still reject a
        // later WS turn referencing account-owned external resources (`collections_search`).
        {
            use cc_lb_storage_api::UpstreamAffinityStore as _;
            use cc_lb_storage_api::upstream_affinity::{
                UpstreamAffinityBinding, UpstreamAffinityKey, UpstreamAffinityKind,
            };
            use sha2::{Digest as _, Sha256};

            fixture
                .affinity_store
                .bind_upstream_affinities(
                    &[UpstreamAffinityBinding {
                        key: UpstreamAffinityKey {
                            principal_id: fixture.auth.principal_id().to_owned(),
                            provider: "xai".to_owned(),
                            kind: UpstreamAffinityKind::OpenaiResponseId,
                            value_sha256: Sha256::digest(b"resp_oauth_bound_1").into(),
                        },
                        upstream_id: xai_oauth_a,
                        owner_epoch: 0,
                        observed_at_unix_secs: 1_765_000_000,
                        expires_at_unix_secs: None,
                    }],
                    1_765_000_000,
                    3600,
                )
                .await
                .unwrap();
        }
        let affinity_plus_resource = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "previous_response_id": "resp_oauth_bound_1",
                "tools": [{"type": "collections_search", "collection_ids": ["col_1"]}],
                "input": [{"role": "user", "content": "search bound collection"}]
            }))
            .unwrap(),
        );
        let affinity_resource_err = gateway
            .client_message(fixture.auth.clone(), affinity_plus_resource)
            .await
            .expect_err("external resource ref with affinity on default XaiOauth must fail closed");
        assert_eq!(affinity_resource_err.status, 409);
        assert_eq!(affinity_resource_err.code, "upstream_affinity_unavailable");

        // XaiApiKey explicitly set to cli-chat-proxy.grok.com stays rejected at WS upgrade.
        let cli_key_id = Uuid::from_u128(0xDD03);
        let cur2 = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&cur2)
                .upstream_records(vec![UpstreamRecord {
                    id: cli_key_id,
                    name: "xai-key-cli".to_owned(),
                    kind: StorageRecordKind::XaiApiKey,
                    base_url: Some(url::Url::parse("https://cli-chat-proxy.grok.com/").unwrap()),
                    enabled: true,
                    ..Default::default()
                }])
                .build(),
        );
        assert!(
            fixture
                .lifecycle
                .xai_responses_websocket_upgrade_rejection(&fixture.auth)
                .is_some(),
            "XaiApiKey explicitly set to cli-chat-proxy.grok.com must remain rejected for WS"
        );
    }

    #[tokio::test]
    async fn prewarm_ignores_session_hint_when_hinted_upstream_is_hard_blocked() {
        let fixture = PrewarmMultiUpstreamFixture::new().await;

        let mut headers = HeaderMap::new();
        headers.insert("session_id", "blocked-session-S".parse().unwrap());
        fixture.lifecycle.record_openai_session_hint(
            fixture.auth.principal_id(),
            &headers,
            &serde_json::json!({
                "model": "gpt-5",
                "prompt_cache_key": "blocked-hint-key"
            }),
            fixture.upstream_a,
        );

        // Mark upstream A hard-blocked (5h=100% + 7d=100% rejected, credits depleted).
        {
            let mut overage = prewarm_quota_snapshot("overage", 1.0, "rejected", 1_700_600_000);
            overage.utilization = None;
            overage.status = None;
            overage.fallback_available = Some(false);
            overage.credits = Some(cc_lb_domain::SubscriptionQuotaCredits {
                has_credits: Some(false),
                unlimited: Some(false),
                limit_reached: Some(true),
                ..Default::default()
            });
            let mut guard = fixture
                .quota_cache
                .snapshots
                .lock()
                .expect("quota cache lock");
            guard.insert(
                fixture.upstream_a,
                vec![
                    prewarm_quota_snapshot("5h", 1.0, "rejected", 1_700_018_000),
                    prewarm_quota_snapshot("7d", 1.0, "rejected", 1_700_600_000),
                    overage,
                ],
            );
        }

        let mut gateway = fixture.gateway(headers);
        let prewarm_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "generate": false,
                "prompt_cache_key": "blocked-hint-key",
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        let dispatch = gateway
            .client_message(fixture.auth.clone(), prewarm_frame)
            .await
            .expect("prewarm must fall back cleanly instead of failing on blocked hint")
            .unwrap();
        assert_eq!(dispatch.candidates[0].upstream_id, fixture.upstream_b);
    }

    #[tokio::test]
    async fn failed_or_interrupted_ws_turn_does_not_record_session_hint() {
        let fixture = PrewarmMultiUpstreamFixture::new().await;

        // 1. A turn that receives response.created on upstream A but terminates with response.failed
        // must NOT persist a session hint pointing future prewarms to failed upstream A.
        let mut gateway_failed = fixture.gateway(HeaderMap::new());
        let failed_turn_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "prompt_cache_key": "failed-session-S",
                "store": false,
                "input": [{"role": "user", "content": "hi"}]
            }))
            .unwrap(),
        );
        let d_failed = gateway_failed
            .client_message(fixture.auth.clone(), failed_turn_frame)
            .await
            .unwrap()
            .unwrap();
        gateway_failed.assign_connection(d_failed.turn_id, 1, fixture.upstream_a, "oauth-a");
        gateway_failed.commit_send_attempt(d_failed.turn_id);
        let _ = gateway_failed.sent_with_timings(
            d_failed.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        gateway_failed
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_fail_a","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gateway_failed
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.failed","response":{"id":"resp_fail_a","status":"failed","error":{"code":"server_error","message":"boom"}}}"#,
                ),
            )
            .await
            .unwrap();

        let mut gateway_prewarm_after_fail = fixture.gateway(HeaderMap::new());
        let prewarm_after_fail = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "generate": false,
                "prompt_cache_key": "failed-session-S",
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        let d_prewarm_fail = gateway_prewarm_after_fail
            .client_message(fixture.auth.clone(), prewarm_after_fail)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_prewarm_fail.candidates[0].upstream_id, fixture.upstream_b);

        // 2. A turn that receives response.created on upstream A and disconnects before a clean
        // terminal must also leave the session unhinted.
        let mut gateway_closed = fixture.gateway(HeaderMap::new());
        let closed_turn_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "prompt_cache_key": "closed-session-S",
                "store": false,
                "input": [{"role": "user", "content": "hi"}]
            }))
            .unwrap(),
        );
        let d_closed = gateway_closed
            .client_message(fixture.auth.clone(), closed_turn_frame)
            .await
            .unwrap()
            .unwrap();
        gateway_closed.assign_connection(d_closed.turn_id, 2, fixture.upstream_a, "oauth-a");
        gateway_closed.commit_send_attempt(d_closed.turn_id);
        let _ = gateway_closed.sent_with_timings(
            d_closed.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        gateway_closed
            .provider_message(
                2,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_close_a","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gateway_closed.connection_closed(2, "upstream reset mid-stream");

        let mut gateway_prewarm_after_close = fixture.gateway(HeaderMap::new());
        let prewarm_after_close = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "generate": false,
                "prompt_cache_key": "closed-session-S",
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        let d_prewarm_close = gateway_prewarm_after_close
            .client_message(fixture.auth.clone(), prewarm_after_close)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            d_prewarm_close.candidates[0].upstream_id,
            fixture.upstream_b
        );
    }

    #[tokio::test]
    async fn queued_prewarm_reapplies_session_upstream_when_first_turn_establishes_owner_and_blocks_non_owner_while_healthy()
     {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let mut gateway = fixture.gateway(fixture.headers.clone());

        // Turn 1 admits before `session_upstream` is established -> initial route picks B.
        let turn1 = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "store": false,
                "input": [{"role": "user", "content": "first"}]
            }))
            .unwrap(),
        );
        let d1 = gateway
            .client_message(fixture.auth.clone(), turn1)
            .await
            .unwrap()
            .expect("turn 1 dispatches immediately");

        // Turn 2 (`generate: false`) arrives on the same lane while Turn 1 is still active,
        // so it queues with pre-pin candidates [B, A].
        let turn2_prewarm = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "generate": false,
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        assert!(
            gateway
                .client_message(fixture.auth.clone(), turn2_prewarm)
                .await
                .unwrap()
                .is_none(),
            "second create on busy lane must queue"
        );

        // Turn 1 completes on OAuth upstream A, setting `session_upstream = Some(A)` and popping Turn 2.
        gateway.assign_connection(d1.turn_id, 1, fixture.upstream_a, "oauth-a");
        gateway.commit_send_attempt(d1.turn_id);
        let _ = gateway.sent_with_timings(
            d1.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        let created = serde_json::to_vec(&serde_json::json!({
            "type": "response.created",
            "stream_id": "lane-1",
            "response": {"id": "resp_owner_a", "status": "in_progress", "store": false}
        }))
        .unwrap();
        let _ = gateway
            .provider_message(1, &Bytes::from(created))
            .await
            .unwrap();
        let completed = serde_json::to_vec(&serde_json::json!({
            "type": "response.completed",
            "stream_id": "lane-1",
            "response": {
                "id": "resp_owner_a",
                "status": "completed",
                "store": false,
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }
        }))
        .unwrap();
        let popped = gateway
            .provider_message(1, &Bytes::from(completed))
            .await
            .unwrap();
        let d2 = popped
            .dispatches
            .into_iter()
            .find(|dispatch| dispatch.turn_id != d1.turn_id && !dispatch.control)
            .expect("completing turn 1 pops queued turn 2");
        assert_eq!(
            d2.candidates[0].upstream_id, fixture.upstream_a,
            "queued generate:false turn must reapply session owner A at index 0"
        );
        let non_owner_err = gateway
            .validate_candidate_for_send(d2.turn_id, fixture.upstream_b, None, false)
            .await
            .expect_err("healthy owner A must prevent queued generate:false from dialing B");
        assert_eq!(non_owner_err.code, "upstream_affinity_unavailable");
        gateway
            .validate_candidate_for_send(d2.turn_id, fixture.upstream_a, None, true)
            .await
            .expect("pinned owner A validates cleanly");
    }

    #[tokio::test]
    async fn queued_prewarm_falls_back_to_alternate_oauth_account_when_session_owner_becomes_disabled()
     {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let mut gateway = fixture.gateway(fixture.headers.clone());

        let turn1 = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "store": false,
                "input": [{"role": "user", "content": "first"}]
            }))
            .unwrap(),
        );
        let d1 = gateway
            .client_message(fixture.auth.clone(), turn1)
            .await
            .unwrap()
            .unwrap();
        let turn2_prewarm = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "generate": false,
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        assert!(
            gateway
                .client_message(fixture.auth.clone(), turn2_prewarm)
                .await
                .unwrap()
                .is_none()
        );

        gateway.assign_connection(d1.turn_id, 1, fixture.upstream_a, "oauth-a");
        gateway.commit_send_attempt(d1.turn_id);
        let _ = gateway.sent_with_timings(
            d1.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        let created = serde_json::to_vec(&serde_json::json!({
            "type": "response.created",
            "stream_id": "lane-1",
            "response": {"id": "resp_disable_a", "status": "in_progress", "store": false}
        }))
        .unwrap();
        let _ = gateway
            .provider_message(1, &Bytes::from(created))
            .await
            .unwrap();
        let completed = serde_json::to_vec(&serde_json::json!({
            "type": "response.completed",
            "stream_id": "lane-1",
            "response": {
                "id": "resp_disable_a",
                "status": "completed",
                "store": false,
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }
        }))
        .unwrap();
        let popped = gateway
            .provider_message(1, &Bytes::from(completed))
            .await
            .unwrap();
        let d2 = popped
            .dispatches
            .into_iter()
            .find(|dispatch| dispatch.turn_id != d1.turn_id && !dispatch.control)
            .expect("queued turn 2 pops");

        // Now disable session owner A; existing availability fallback lets generate:false use B.
        fixture.disable_upstream(fixture.upstream_a);
        assert!(
            d2.candidates
                .iter()
                .any(|cand| cand.upstream_id == fixture.upstream_b),
            "prewarm dispatch must retain fallback candidate B"
        );
        gateway
            .validate_candidate_for_send(d2.turn_id, fixture.upstream_b, None, false)
            .await
            .expect("disabled owner A must allow prewarm fallback to B");
    }

    #[tokio::test]
    async fn queued_turn_with_explicit_response_affinity_preserves_target_after_session_pin() {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let owned_cipher = "gAAAAAB_explicit_b_owner";
        fixture.seed_encrypted_content_owner(owned_cipher, fixture.upstream_b);

        let mut gateway = fixture.gateway(fixture.headers.clone());
        let turn1 = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "store": false,
                "input": [{"role": "user", "content": "first"}]
            }))
            .unwrap(),
        );
        let d1 = gateway
            .client_message(fixture.auth.clone(), turn1)
            .await
            .unwrap()
            .unwrap();

        // Turn 2 has explicit encrypted-content affinity to B while Turn 1 establishes owner A.
        let turn2_affinity = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "store": false,
                "input": [{
                    "type": "reasoning",
                    "id": "rs_queued_b",
                    "summary": [],
                    "content": [],
                    "encrypted_content": owned_cipher
                }]
            }))
            .unwrap(),
        );
        assert!(
            gateway
                .client_message(fixture.auth.clone(), turn2_affinity)
                .await
                .unwrap()
                .is_none()
        );

        gateway.assign_connection(d1.turn_id, 1, fixture.upstream_a, "oauth-a");
        gateway.commit_send_attempt(d1.turn_id);
        let _ = gateway.sent_with_timings(
            d1.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        let created = serde_json::to_vec(&serde_json::json!({
            "type": "response.created",
            "stream_id": "lane-1",
            "response": {"id": "resp_explicit_a", "status": "in_progress", "store": false}
        }))
        .unwrap();
        let _ = gateway
            .provider_message(1, &Bytes::from(created))
            .await
            .unwrap();
        let completed = serde_json::to_vec(&serde_json::json!({
            "type": "response.completed",
            "stream_id": "lane-1",
            "response": {
                "id": "resp_explicit_a",
                "status": "completed",
                "store": false,
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }
        }))
        .unwrap();
        let popped = gateway
            .provider_message(1, &Bytes::from(completed))
            .await
            .unwrap();
        let d2 = popped
            .dispatches
            .into_iter()
            .find(|dispatch| dispatch.turn_id != d1.turn_id && !dispatch.control)
            .expect("queued explicit-affinity turn pops");
        assert_eq!(
            d2.candidates.len(),
            1,
            "explicit response affinity must keep its target candidate list intact"
        );
        assert_eq!(d2.candidates[0].upstream_id, fixture.upstream_b);
        gateway
            .validate_candidate_for_send(d2.turn_id, fixture.upstream_b, None, false)
            .await
            .expect("explicit affinity to B must not be overridden by session_upstream A");
    }

    #[tokio::test]
    async fn queued_turn_with_unestablished_reasoning_preserves_ciphertext_after_session_pin() {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let unknown_cipher = "gAAAAAB_unestablished_queued_cipher";
        let turn_with_reasoning = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "store": false,
                "input": [
                    {
                        "type": "reasoning",
                        "id": "rs_unest",
                        "summary": [],
                        "content": [],
                        "encrypted_content": unknown_cipher
                    },
                    {"role": "user", "content": "hi"}
                ]
            }))
            .unwrap(),
        );

        // Part 1: The OAuth-only pool preserves the frame without a session pin.
        let mut unpinned_gw = fixture.gateway(fixture.headers.clone());
        let d_unpinned = unpinned_gw
            .client_message(fixture.auth.clone(), turn_with_reasoning.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_unpinned.candidates.len(), 2);
        assert_eq!(d_unpinned.frame, turn_with_reasoning);

        // Part 2: Turn 2 queued before Turn 1 establishes session_upstream must preserve the
        // original ciphertext verbatim and arm RetryStripAll once pinned to session_upstream A.
        let mut gateway = fixture.gateway(fixture.headers.clone());
        let turn1 = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "stream_id": "lane-1",
                "store": false,
                "input": [{"role": "user", "content": "first"}]
            }))
            .unwrap(),
        );
        let d1 = gateway
            .client_message(fixture.auth.clone(), turn1)
            .await
            .unwrap()
            .unwrap();
        assert!(
            gateway
                .client_message(fixture.auth.clone(), turn_with_reasoning)
                .await
                .unwrap()
                .is_none()
        );

        gateway.assign_connection(d1.turn_id, 1, fixture.upstream_a, "oauth-a");
        gateway.commit_send_attempt(d1.turn_id);
        let _ = gateway.sent_with_timings(
            d1.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        let created = serde_json::to_vec(&serde_json::json!({
            "type": "response.created",
            "stream_id": "lane-1",
            "response": {"id": "resp_pin_a", "status": "in_progress", "store": false}
        }))
        .unwrap();
        let _ = gateway
            .provider_message(1, &Bytes::from(created))
            .await
            .unwrap();
        let completed = serde_json::to_vec(&serde_json::json!({
            "type": "response.completed",
            "stream_id": "lane-1",
            "response": {
                "id": "resp_pin_a",
                "status": "completed",
                "store": false,
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }
        }))
        .unwrap();
        let popped = gateway
            .provider_message(1, &Bytes::from(completed))
            .await
            .unwrap();
        let d2 = popped
            .dispatches
            .into_iter()
            .find(|dispatch| dispatch.turn_id != d1.turn_id && !dispatch.control)
            .expect("queued turn 2 pops");
        assert_eq!(d2.candidates.len(), 1);
        assert_eq!(d2.candidates[0].upstream_id, fixture.upstream_a);
        let d2_text = std::str::from_utf8(&d2.frame).unwrap();
        assert!(
            d2_text.contains(unknown_cipher),
            "pinned single-owner queued turn must preserve ciphertext verbatim: {d2_text}"
        );

        // Sending a 400 invalid_encrypted_content triggers RetryStripAll once on the pinned turn.
        gateway.assign_connection(d2.turn_id, 1, fixture.upstream_a, "oauth-a");
        gateway.commit_send_attempt(d2.turn_id);
        let _ = gateway.sent_with_timings(
            d2.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        let invalid_err = serde_json::to_vec(&serde_json::json!({
            "type": "error",
            "status": 400,
            "error": {
                "type": "invalid_request_error",
                "code": "invalid_encrypted_content",
                "message": "The encrypted content could not be verified."
            }
        }))
        .unwrap();
        let retry = gateway
            .provider_message(1, &Bytes::from(invalid_err))
            .await
            .unwrap();
        assert!(!retry.forward);
        assert_eq!(retry.dispatches.len(), 1);
        let retry_text = std::str::from_utf8(&retry.dispatches[0].frame).unwrap();
        assert!(
            !retry_text.contains(unknown_cipher),
            "RetryStripAll must strip ciphertext on 400 invalid_encrypted_content: {retry_text}"
        );
    }

    #[tokio::test]
    async fn unestablished_reasoning_admission_counts_the_body_sent_to_the_upstream() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_routing::FilterPlugin;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in limit admission test")
            }
        }

        const NOW_SECS: u64 = 1_700_000_000;
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW_SECS));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory limit test db"),
        );
        storage.initialize().await.expect("migrate limit test db");
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "reasoning-limit-test".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue limit fixture key");
        let filter: Arc<dyn FilterPlugin> = Arc::new(
            crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
                clock.clone(),
            ),
        );
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        );
        let view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            vec![Limit {
                kind: LimitKind::TotalTokens,
                window_secs: 60,
                cap_micros: 4_500,
            }],
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("fixture key header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &view)
            .await
            .expect("authenticate limit fixture");

        let upstream_a = Uuid::from_u128(0xAA01);
        let upstream_b = Uuid::from_u128(0xBB02);
        let upstreams = [upstream_a, upstream_b]
            .into_iter()
            .map(|id| UpstreamRecord {
                id,
                name: format!("api-{id}"),
                kind: StorageRecordKind::OpenaiApiKey,
                enabled: true,
                ..Default::default()
            })
            .collect();
        let quota_cache = Arc::new(PrewarmQuotaCache::default());
        {
            let mut guard = quota_cache.snapshots.lock().expect("quota cache lock");
            guard.insert(
                upstream_a,
                vec![
                    prewarm_quota_snapshot("5h", 0.2, "allowed", NOW_SECS + 10_000),
                    prewarm_quota_snapshot("7d", 0.2, "allowed", NOW_SECS + 100_000),
                ],
            );
            guard.insert(
                upstream_b,
                vec![
                    prewarm_quota_snapshot("5h", 0.1, "allowed", NOW_SECS + 10_000),
                    prewarm_quota_snapshot("7d", 0.1, "allowed", NOW_SECS + 100_000),
                ],
            );
        }
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(view.clone())
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(upstreams)
            .build();
        let dynamic_view = Arc::new(DynamicViewHolder::new(dynamic));
        let concurrency = Arc::new(KeyConcurrencyManager::new());
        let engine = LimitEngine::new(concurrency, clock.clone());
        let affinity_store = Arc::new(PrewarmAffinityStore::default());
        let config = crate::LifecycleConfig {
            unknown_openai_reasoning: cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid,
            ..Default::default()
        };
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn.clone(),
                Arc::clone(&dynamic_view),
                Arc::new(UnusedDispatcher),
                config,
                clock,
            )
            .with_upstream_affinity_store(affinity_store)
            .with_limit_engine(engine, authn),
        );

        let bloated_cipher = format!("gAAAAAB_bloated_{}", "X".repeat(20_000));
        let frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "store": false,
                "max_output_tokens": 16,
                "input": [
                    {
                        "type": "reasoning",
                        "id": "rs_bloated",
                        "summary": [],
                        "content": [],
                        "encrypted_content": bloated_cipher
                    },
                    {"role": "user", "content": "hi"}
                ]
            }))
            .unwrap(),
        );

        // Ambiguous API-key owners strip unknown reasoning before admission.
        let mut multi_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1_024 * 1_024,
            16,
        );
        let dispatch = multi_gw
            .client_message(auth.clone(), frame.clone())
            .await
            .expect("stripped multi-upstream turn must pass tight token limit")
            .expect("dispatch returned");
        assert!(dispatch.candidates.len() > 1);
        let sent_text = std::str::from_utf8(&dispatch.frame).unwrap();
        assert!(!sent_text.contains(&bloated_cipher));

        // An OAuth-only pool keeps the ciphertext, which exceeds the cap
        // whether the pool contains one or two upstreams.
        for ids in [vec![upstream_a], vec![upstream_a, upstream_b]] {
            let oauth_upstreams = ids
                .into_iter()
                .map(|id| UpstreamRecord {
                    id,
                    name: format!("oauth-{id}"),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: true,
                    ..Default::default()
                })
                .collect();
            let current = dynamic_view.load();
            dynamic_view.store(
                DynamicViewBuilder::from_view(&current)
                    .upstream_records(oauth_upstreams)
                    .build(),
            );
            let mut oauth_gw = ResponsesWebSocketGateway::new(
                lifecycle.clone(),
                &auth,
                headers.clone(),
                1_024 * 1_024,
                16,
            )
            .with_codex_backend(true);
            let err = oauth_gw
                .client_message(auth.clone(), frame.clone())
                .await
                .expect_err("verbatim OAuth body exceeds the 200-token limit");
            assert_eq!(err.status, 429);
            assert_eq!(err.code, error_codes::LIMIT_UNSATISFIABLE);
        }
    }

    struct DeferredWsFixture {
        lifecycle: Lifecycle,
        auth: crate::Authenticated,
        headers: HeaderMap,
        api_key_id: Uuid,
        oauth_a_id: Uuid,
        build_calls: Arc<std::sync::atomic::AtomicUsize>,
        request_events: Arc<dyn cc_lb_storage_api::RequestEventStore>,
    }

    async fn setup_deferred_ws_fixture(
        limits: Vec<Limit>,
        limit_cost_estimator: Option<Arc<dyn crate::LimitCostEstimator>>,
    ) -> DeferredWsFixture {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct DummySignerFactory {
            build_calls: Arc<AtomicUsize>,
        }
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self {
                    build_calls: Arc::clone(&self.build_calls),
                })
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                self.build_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in deferred ws test")
            }
        }

        const NOW_SECS: u64 = 1_700_000_000;
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW_SECS));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory deferred ws test db"),
        );
        storage
            .initialize()
            .await
            .expect("migrate deferred ws test db");
        let keys = Arc::new(KeyStore::new(storage.clone()));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "deferred-ws-test".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue deferred ws test key");
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: Vec::new(),
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        );
        let view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            limits,
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("fixture key header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &view)
            .await
            .expect("authenticate deferred ws caller");

        let api_key_id = Uuid::from_u128(0x1111);
        let oauth_a_id = Uuid::from_u128(0x2222);
        let oauth_b_id = Uuid::from_u128(0x3333);
        let upstreams = vec![
            UpstreamRecord {
                id: api_key_id,
                name: "api-key-primary".to_owned(),
                kind: StorageRecordKind::OpenaiApiKey,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: oauth_a_id,
                name: "oauth-a".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: oauth_b_id,
                name: "oauth-b".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                ..Default::default()
            },
        ];
        let build_calls = Arc::new(AtomicUsize::new(0));
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory {
                build_calls: Arc::clone(&build_calls),
            }))
            .principal_view(view)
            .upstream_records(upstreams)
            .build();
        let dynamic_view = Arc::new(DynamicViewHolder::new(dynamic));
        let concurrency = Arc::new(KeyConcurrencyManager::new());
        let engine = LimitEngine::new(concurrency, clock.clone());
        let affinity_store = Arc::new(PrewarmAffinityStore::default());
        let config = crate::LifecycleConfig {
            unknown_openai_reasoning: cc_lb_domain::UnknownOpenaiReasoningPolicy::Hybrid,
            ..Default::default()
        };
        let mut builder = Lifecycle::new_with_dynamic_view(
            authn.clone(),
            Arc::clone(&dynamic_view),
            Arc::new(UnusedDispatcher),
            config,
            clock,
        )
        .with_upstream_affinity_store(affinity_store)
        .with_limit_engine(engine, authn);
        if let Some(estimator) = limit_cost_estimator {
            builder = builder.with_limit_cost_estimator(estimator);
        }
        DeferredWsFixture {
            lifecycle: builder,
            auth,
            headers,
            api_key_id,
            oauth_a_id,
            build_calls,
            request_events: storage,
        }
    }

    #[tokio::test]
    async fn mixed_api_key_then_oauth_fallback_restores_verbatim_reasoning_when_pinned_to_session_owner()
     {
        use std::sync::atomic::Ordering;

        let DeferredWsFixture {
            lifecycle,
            auth,
            headers,
            api_key_id,
            oauth_a_id,
            build_calls,
            ..
        } = setup_deferred_ws_fixture(
            vec![Limit {
                kind: LimitKind::TotalTokens,
                window_secs: 60,
                cap_micros: 4_500,
            }],
            None,
        )
        .await;
        let lifecycle = Arc::new(lifecycle);

        let bloated_cipher = format!("gAAAAAB_mixed_owner_{}", "Z".repeat(20_000));
        let reasoning_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "store": false,
                "max_output_tokens": 16,
                "input": [
                    {
                        "type": "reasoning",
                        "id": "rs_mixed",
                        "summary": [],
                        "content": [],
                        "encrypted_content": bloated_cipher
                    },
                    {"role": "user", "content": "hi"}
                ]
            }))
            .unwrap(),
        );

        // Case 1: Mixed [api_key, oauth_a, oauth_b] holds a stripped baseline reservation at
        // admission; targeting api_key first strips encrypted_content and resizes within cap.
        let mut gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1_024 * 1_024,
            16,
        );
        let mut dispatch = gw
            .client_message(auth.clone(), reasoning_frame.clone())
            .await
            .expect("mixed turn admits with stripped baseline reservation")
            .expect("mixed dispatch returns");
        assert!(dispatch.candidates[0].is_api_key);
        assert!(
            gw.turns
                .get(&dispatch.turn_id)
                .unwrap()
                .prepared
                .reservation
                .is_some(),
            "deferred unestablished turn must still hold an active admission reservation"
        );
        assert!(
            gw.turns
                .get(&dispatch.turn_id)
                .unwrap()
                .prepared
                .deferred_limit_context
                .is_some(),
            "deferred limit context remains active until send commit"
        );
        gw.finalize_dispatch_reasoning(&mut dispatch, false)
            .expect("budget permits stripped copy");
        assert!(
            !std::str::from_utf8(&dispatch.frame)
                .unwrap()
                .contains(&bloated_cipher),
            "API-key attempt with multi-upstream fallback must strip unestablished reasoning"
        );
        gw.validate_candidate_for_send(dispatch.turn_id, api_key_id, None, true)
            .await
            .expect("stripped API-key payload must pass resized limit");
        gw.fail_dispatch(
            dispatch.turn_id,
            &WebSocketError::new(502, "test_cleanup", "cleanup"),
        )
        .await;

        // Case 2: If API-key attempt failed before commit and session pins to OAuth A,
        // finalizing as single-owner restores the original ciphertext verbatim, arms
        // RetryStripAll, and rejects in PreparedWsConnectJob::run() BEFORE signing/dialing.
        let mut fallback_gw =
            ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1_024 * 1_024, 16);
        let mut d_fallback = fallback_gw
            .client_message(auth, reasoning_frame)
            .await
            .unwrap()
            .unwrap();
        fallback_gw
            .finalize_dispatch_reasoning(&mut d_fallback, false)
            .unwrap();
        assert!(
            !std::str::from_utf8(&d_fallback.frame)
                .unwrap()
                .contains(&bloated_cipher)
        );
        fallback_gw
            .finalize_dispatch_reasoning(&mut d_fallback, true)
            .unwrap();
        assert!(
            std::str::from_utf8(&d_fallback.frame)
                .unwrap()
                .contains(&bloated_cipher),
            "switching to pinned single OAuth owner before commit must restore verbatim ciphertext"
        );
        assert!(matches!(
            fallback_gw
                .turns
                .get(&d_fallback.turn_id)
                .unwrap()
                .unknown_reasoning_retry,
            Some(WsUnknownReasoningRetry::All)
        ));
        let oauth_candidate = d_fallback
            .candidates
            .iter()
            .find(|c| c.upstream_id == oauth_a_id)
            .expect("oauth candidate present")
            .clone();
        let prep_job = fallback_gw
            .begin_connection_prepare(&d_fallback, &oauth_candidate)
            .expect("begin_connection_prepare succeeds");
        let prep_err =
            prep_job.run().await.err().expect(
                "PreparedWsConnectJob::run must reject oversized restored body before signing",
            );
        assert_eq!(prep_err.status, 429);
        assert_eq!(prep_err.code, error_codes::LIMIT_UNSATISFIABLE);
        assert_eq!(
            build_calls.load(Ordering::SeqCst),
            0,
            "limit resize rejection must prevent signer build and provider connect"
        );
        let err = fallback_gw
            .validate_candidate_for_send(d_fallback.turn_id, oauth_a_id, None, false)
            .await
            .expect_err("deferred limit resize on restored verbatim body must also hit tight cap");
        assert_eq!(err.status, 429);
        assert_eq!(err.code, error_codes::LIMIT_UNSATISFIABLE);
    }

    #[tokio::test]
    async fn deferred_unestablished_enforces_concurrency_limit_at_admission_before_connect() {
        use std::sync::atomic::Ordering;

        let DeferredWsFixture {
            lifecycle,
            auth,
            headers,
            build_calls,
            ..
        } = setup_deferred_ws_fixture(
            vec![Limit {
                kind: LimitKind::Concurrent,
                window_secs: 0,
                cap_micros: 1,
            }],
            None,
        )
        .await;
        let lifecycle = Arc::new(lifecycle);

        let frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5",
                "store": false,
                "max_output_tokens": 16,
                "input": [
                    {
                        "type": "reasoning",
                        "id": "rs_conc",
                        "summary": [],
                        "content": [],
                        "encrypted_content": "gAAAAAB_conc_1"
                    },
                    {"role": "user", "content": "hi"}
                ]
            }))
            .unwrap(),
        );

        let mut gw1 = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1_024 * 1_024,
            16,
        );
        let mut gw2 = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1_024 * 1_024, 16);

        let d1 = gw1
            .client_message(auth.clone(), frame.clone())
            .await
            .expect("first deferred turn acquires concurrency slot at admission")
            .expect("dispatch returned");
        assert!(
            gw1.turns
                .get(&d1.turn_id)
                .unwrap()
                .prepared
                .reservation
                .is_some()
        );

        let err = gw2
            .client_message(auth.clone(), frame.clone())
            .await
            .expect_err("second turn must reject at admission while first holds concurrency slot");
        assert_eq!(err.status, 429);
        assert_eq!(err.code, error_codes::LIMIT_REJECTED);
        assert!(err.is_local_admission_rejection());
        assert_eq!(
            build_calls.load(Ordering::SeqCst),
            0,
            "admission rejection must happen before any signing or socket connect"
        );

        gw1.fail_dispatch(
            d1.turn_id,
            &WebSocketError::new(502, "test_done", "release slot"),
        )
        .await;

        let d2 = gw2
            .client_message(auth, frame)
            .await
            .expect("second turn admits once first releases concurrency slot")
            .expect("dispatch returned");
        gw2.fail_dispatch(
            d2.turn_id,
            &WebSocketError::new(502, "test_done", "cleanup"),
        )
        .await;
    }

    #[tokio::test]
    async fn deferred_unestablished_charges_both_copies_against_byte_cap_and_releases_on_restore_commit_or_cancel()
     {
        let DeferredWsFixture {
            lifecycle,
            auth,
            headers,
            api_key_id,
            ..
        } = setup_deferred_ws_fixture(Vec::new(), None).await;
        let lifecycle = Arc::new(lifecycle);

        let bloated_cipher = format!("gAAAAAB_byte_cap_{}", "X".repeat(20_000));
        let make_frame = |stream_id: &str| {
            Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "type": "response.create",
                    "stream_id": stream_id,
                    "model": "gpt-5",
                    "store": false,
                    "max_output_tokens": 16,
                    "input": [
                        {
                            "type": "reasoning",
                            "id": "rs_cap",
                            "summary": [],
                            "content": [],
                            "encrypted_content": bloated_cipher
                        },
                        {"role": "user", "content": "hi"}
                    ]
                }))
                .unwrap(),
            )
        };

        // Measure exact single-copy, stripped-extra, and dual-copy ledger usage.
        let mut measure_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1_024 * 1_024,
            16,
        );
        let peer_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "stream_id": "lane-peer",
                "model": "gpt-5",
                "store": false,
                "max_output_tokens": 16,
                "input": [{"role": "user", "content": "hello"}]
            }))
            .unwrap(),
        );
        let _peer = measure_gw
            .client_message(auth.clone(), peer_frame.clone())
            .await
            .unwrap()
            .unwrap();
        let peer_bytes = measure_gw.used_bytes;
        let mut d_measure = measure_gw
            .client_message(auth.clone(), make_frame("lane-target"))
            .await
            .unwrap()
            .unwrap();
        // While peer OAuth turn is active, target stays deferred and unstripped at admission.
        let orig_plus_peer = measure_gw.used_bytes;
        let orig_only_used = orig_plus_peer - peer_bytes;
        measure_gw
            .finalize_dispatch_reasoning(&mut d_measure, false)
            .unwrap();
        let both_plus_peer = measure_gw.used_bytes;
        let stripped_delta = both_plus_peer - orig_plus_peer;
        assert!(stripped_delta > 0);
        // Restoring verbatim releases stripped copy, returning to original baseline bytes.
        measure_gw
            .finalize_dispatch_reasoning(&mut d_measure, true)
            .unwrap();
        assert_eq!(measure_gw.used_bytes, orig_plus_peer);

        // Committing stripped attempt releases original copy while keeping stripped copy charged.
        measure_gw
            .finalize_dispatch_reasoning(&mut d_measure, false)
            .unwrap();
        assert_eq!(measure_gw.used_bytes, both_plus_peer);
        let original_copy_bytes = measure_gw
            .turns
            .get(&d_measure.turn_id)
            .unwrap()
            .deferred_unestablished
            .as_ref()
            .unwrap()
            .original_bytes;
        measure_gw.assign_connection(d_measure.turn_id, 1, api_key_id, "api-key-primary");
        measure_gw.commit_send_attempt(d_measure.turn_id);
        assert_eq!(measure_gw.used_bytes, both_plus_peer - original_copy_bytes);

        // Failing/cancelling turn releases all remaining payload bytes.
        measure_gw
            .fail_dispatch(
                d_measure.turn_id,
                &WebSocketError::new(502, "test_cancel", "done"),
            )
            .await;
        assert_eq!(measure_gw.used_bytes, peer_bytes);

        // Tight byte_cap allows original copy at admission (while peer holds OAuth deferral)
        // but rejects finalize_dispatch_reasoning(..., false) with 503 when stripped copy
        // would push dual-copy memory past byte_cap.
        let tight_cap = orig_plus_peer + stripped_delta - 1;
        let mut tight_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            tight_cap,
            16,
        );
        let _peer2 = tight_gw
            .client_message(auth.clone(), peer_frame)
            .await
            .unwrap()
            .unwrap();
        let mut d_tight = tight_gw
            .client_message(auth.clone(), make_frame("lane-target"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(tight_gw.used_bytes, orig_plus_peer);
        let err = tight_gw
            .finalize_dispatch_reasoning(&mut d_tight, false)
            .expect_err("dual-copy retention exceeding byte_cap must fail closed");
        assert_eq!(err.status, 503);
        assert_eq!(err.code, "overloaded_error");
        assert_eq!(
            tight_gw.used_bytes, orig_plus_peer,
            "failed strip leaves ledger unchanged"
        );
        assert!(
            !tight_gw
                .turns
                .get(&d_tight.turn_id)
                .unwrap()
                .deferred_unestablished
                .as_ref()
                .unwrap()
                .currently_stripped
        );
        tight_gw.fail_dispatch(d_tight.turn_id, &err).await;
        assert_eq!(tight_gw.used_bytes, peer_bytes);

        // Immediate try_dispatch inside client_message also fails closed if single turn
        // + dual stripped copy would exceed byte_cap.
        let single_turn_tight_cap = orig_only_used + stripped_delta - 1;
        let mut single_tight_gw =
            ResponsesWebSocketGateway::new(lifecycle, &auth, headers, single_turn_tight_cap, 16);
        let err = single_tight_gw
            .client_message(auth, make_frame("lane-target"))
            .await
            .expect_err("client_message rejects when immediate dual-copy exceeds byte_cap");
        assert_eq!(err.status, 503);
        assert_eq!(err.code, "overloaded_error");
        assert_eq!(single_tight_gw.used_bytes, 0);
    }

    #[test]
    fn native_terminal_error_maps_usage_limit_codes_to_429() {
        for payload in [
            serde_json::json!({
                "type": "error",
                "error": {
                    "type": "usage_limit_reached",
                    "code": "usage_limit_reached",
                    "message": "limit reached"
                }
            }),
            serde_json::json!({
                "type": "error",
                "error": {
                    "type": "rate_limit_error",
                    "code": "usage_limit_exceeded",
                    "message": "exceeded"
                }
            }),
            serde_json::json!({
                "type": "response.failed",
                "response": {
                    "id": "resp_1",
                    "error": {
                        "code": "usage_limit_reached",
                        "message": "limit reached"
                    }
                }
            }),
        ] {
            let err = native_terminal_error(&payload, &None);
            assert_eq!(err.status, 429, "{payload}");
            assert!(is_openai_rate_or_usage_limit_ws_error(
                &payload, &None, None
            ));
        }

        let unrelated = serde_json::json!({
            "type": "error",
            "error": {"code": "something_else", "message": "boom"}
        });
        assert_eq!(native_terminal_error(&unrelated, &None).status, 502);
        assert!(!is_openai_rate_or_usage_limit_ws_error(
            &unrelated, &None, None
        ));
    }

    #[test]
    fn codex_ws_previous_response_failover_eligibility_contract() {
        let cap = crate::provider_capability::ProviderCapability::OpenaiResponses;
        assert!(
            crate::upstream_affinity::is_openai_codex_ws_previous_response_failover_eligible(
                cap,
                &serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "previous_response_id": "resp_1",
                    "store": false,
                    "input": [{"type": "function_call_output", "call_id": "c1", "output": "ok"}]
                })
            )
        );
        for ineligible in [
            serde_json::json!({"type": "response.create", "model": "gpt-5.4", "store": false, "input": []}),
            serde_json::json!({"type": "response.create", "model": "gpt-5.4", "previous_response_id": "resp_1", "store": true, "input": []}),
            serde_json::json!({"type": "response.create", "model": "gpt-5.4", "previous_response_id": "resp_1", "conversation": "conv_1", "store": false, "input": []}),
            serde_json::json!({"type": "response.create", "model": "gpt-5.4", "previous_response_id": "resp_1", "store": false, "input": [{"type": "compaction", "encrypted_content": "c"}]}),
            serde_json::json!({"type": "response.create", "model": "gpt-5.4", "previous_response_id": "resp_1", "store": false, "input": [{"role": "user", "content": [{"type": "input_file", "file_id": "file-1"}]}]}),
            serde_json::json!({"type": "response.create", "model": "gpt-5.4", "previous_response_id": "resp_1", "store": false, "input": [{"type": "item_reference", "id": "item_1"}]}),
        ] {
            assert!(
                !crate::upstream_affinity::is_openai_codex_ws_previous_response_failover_eligible(
                    cap,
                    &ineligible,
                ),
                "{ineligible}"
            );
        }
    }

    #[derive(Default)]
    struct WsQuotaTestCache {
        snapshots: Mutex<HashMap<Uuid, Vec<cc_lb_domain::SubscriptionQuotaCandidateSnapshot>>>,
    }

    impl WsQuotaTestCache {
        fn set_state(&self, upstream_id: Uuid, utilization: f64, status: &str) {
            let make =
                |window: &str, reset_delta: u64| cc_lb_domain::SubscriptionQuotaCandidateSnapshot {
                    window: window.to_owned(),
                    state: cc_lb_domain::SubscriptionQuotaDataState::Fresh,
                    source: Some("test".to_owned()),
                    utilization: Some(utilization),
                    status: Some(status.to_owned()),
                    resets_at_unix_secs: Some(4_100_000_000 + reset_delta),
                    surpassed_threshold: None,
                    representative_claim: None,
                    disabled_reason: None,
                    extra_usage_enabled: None,
                    extra_usage_monthly_limit: None,
                    extra_usage_used_credits: None,
                    credits: None,
                    observed_at_unix_millis: Some(4_100_000_000 * 1000),
                    max_staleness_secs: 60,
                    fallback_available: None,
                    overage_in_use: None,
                    overage_period_monthly_utilization: None,
                    upgrade_paths: None,
                };
            self.snapshots
                .lock()
                .unwrap()
                .insert(upstream_id, vec![make("5h", 1800), make("7d", 86400)]);
        }
    }

    impl cc_lb_control::SubscriptionQuotaCacheLike for WsQuotaTestCache {
        fn upsert_observation(&self, _record: &cc_lb_storage_api::SubscriptionQuotaSample) {}

        fn snapshot_for_upstream(
            &self,
            upstream_id: Uuid,
            _now_unix_millis: u64,
            _max_staleness_secs: u64,
        ) -> Vec<cc_lb_domain::SubscriptionQuotaCandidateSnapshot> {
            self.snapshots
                .lock()
                .unwrap()
                .get(&upstream_id)
                .cloned()
                .unwrap_or_default()
        }
    }

    async fn setup_codex_ws_quota_fixture(
        policy: cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy,
    ) -> (
        Arc<Lifecycle>,
        Authenticated,
        HeaderMap,
        Uuid,
        Uuid,
        Arc<WsQuotaTestCache>,
        Arc<PrewarmAffinityStore>,
    ) {
        use crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::DynamicViewHolder;
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_routing::FilterPlugin;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in codex ws quota test")
            }
        }

        let quota_cache = Arc::new(WsQuotaTestCache::default());
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(4_100_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory codex ws quota db"),
        );
        storage
            .initialize()
            .await
            .expect("migrate codex ws quota db");
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "codex-ws-quota-test".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue codex ws quota key");
        let filter: Arc<dyn FilterPlugin> =
            Arc::new(SubscriptionPreferenceFilter::with_clock(clock.clone()));
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let chains = HashMap::from([(
            DIRECT_PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        )]);
        let principal_view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("fixture key header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &principal_view)
            .await
            .expect("authenticate codex ws quota caller");

        let upstream_a = Uuid::from_u128(0xA001);
        let upstream_b = Uuid::from_u128(0xB002);
        let records = vec![
            UpstreamRecord {
                id: upstream_a,
                name: "oauth-a".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                base_url: Some(url::Url::parse("https://oauth-a.local/").unwrap()),
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: upstream_b,
                name: "oauth-b".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                base_url: Some(url::Url::parse("https://oauth-b.local/").unwrap()),
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
        ];
        let view = cc_lb_control::DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(records)
            .build();
        let store = Arc::new(PrewarmAffinityStore::default());
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn.clone(),
                Arc::new(DynamicViewHolder::new(view)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig {
                    unavailable_openai_reasoning_owner: policy,
                    ..Default::default()
                },
                clock,
            )
            .with_upstream_affinity_store(store.clone()),
        );
        (
            lifecycle,
            auth,
            headers,
            upstream_a,
            upstream_b,
            quota_cache,
            store,
        )
    }

    #[tokio::test]
    async fn ws_quota_exhaustion_yields_session_hint_evicts_chained_owner_and_live_429_recovers() {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, _store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;

        // 1. Pre-dispatch `SessionHint(A)` yields cleanly to healthy B when A is quota-exhausted.
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let mut hint_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        hint_gw.session_upstream = Some(upstream_a);
        hint_gw.session_oauth = true;
        let d_hint = hint_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [{"role": "user", "content": "unchained"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .expect("SessionHint(A) must yield to healthy B when A is exhausted")
            .expect("dispatches");
        assert_eq!(d_hint.candidates[0].upstream_id, upstream_b);
        assert!(hint_gw.session_upstream.is_none());
        hint_gw.close();

        // 2. Codex WS chained `previous_response_id` live pre-response.created 429 `usage_limit_reached`:
        // evicts A's owners + session_upstream, emits 400 `previous_response_not_found`, and replay completes on B.
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.2, "allowed");
        let mut ws_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let turn1 = ws_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "include": ["reasoning.encrypted_content"],
                        "input": [{"role": "user", "content": "turn1"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let chosen_first = turn1.candidates[0].upstream_id;
        let replacement = if chosen_first == upstream_a {
            upstream_b
        } else {
            upstream_a
        };
        ws_gw.assign_connection(turn1.turn_id, 1, chosen_first, "oauth-first");
        ws_gw.commit_send_attempt(turn1.turn_id);
        ws_gw.sent(turn1.turn_id);
        ws_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.created",
                        "response": {"id": "resp_t1", "object": "response", "status": "in_progress", "output": []}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        ws_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.completed",
                        "response": {
                            "id": "resp_t1",
                            "object": "response",
                            "status": "completed",
                            "usage": {"input_tokens": 10, "output_tokens": 5},
                            "output": [{
                                "type": "reasoning",
                                "id": "rs_1",
                                "summary": [],
                                "encrypted_content": "gAAAAAB_turn1_cipher"
                            }]
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();

        let turn2 = ws_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "previous_response_id": "resp_t1",
                        "store": false,
                        "input": [{"type": "function_call_output", "call_id": "c1", "output": "ok"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        ws_gw.assign_connection(turn2.turn_id, 1, chosen_first, "oauth-first");
        ws_gw.commit_send_attempt(turn2.turn_id);
        ws_gw.sent(turn2.turn_id);

        // Live pre-response.created `429 usage_limit_reached`: must NOT forward raw 429,
        // must evict owner + session_upstream, and must emit `previous_response_not_found`.
        let recovery_res = ws_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "error",
                        "error": {
                            "type": "usage_limit_reached",
                            "code": "usage_limit_reached",
                            "message": "The usage limit has been reached"
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(!recovery_res.forward);
        assert_eq!(recovery_res.errors.len(), 1);
        assert_eq!(recovery_res.errors[0].status, 400);
        assert_eq!(recovery_res.errors[0].code, "previous_response_not_found");
        assert!(ws_gw.session_upstream.is_none());
        assert!(ws_gw.session_rate_limited_upstreams.contains(&chosen_first));

        // Simulate Codex closing and opening a fresh WS (`session_rate_limited_upstreams` empty):
        // process-wide `WsRateLimitCooldownCache` still excludes `chosen_first`.
        // Its OAuth peer receives the replay with the reasoning intact.
        let mut reconnect_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let reconnect_replay = reconnect_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "include": ["reasoning.encrypted_content"],
                        "input": [
                            {
                                "type": "reasoning",
                                "id": "rs_reconnect",
                                "summary": [],
                                "encrypted_content": "gAAAAAB_turn1_cipher"
                            },
                            {"type": "function_call_output", "call_id": "c1", "output": "ok"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reconnect_replay.candidates[0].upstream_id, replacement);
        let parsed_reconnect: Value = serde_json::from_slice(&reconnect_replay.frame).unwrap();
        assert_eq!(parsed_reconnect["input"].as_array().unwrap().len(), 2);
        assert_eq!(
            parsed_reconnect["input"][0]["encrypted_content"],
            "gAAAAAB_turn1_cipher"
        );
        assert_eq!(parsed_reconnect["input"][1]["type"], "function_call_output");
        reconnect_gw.close();

        // Replaying on the original client socket also keeps reasoning intact.
        let replay = ws_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "include": ["reasoning.encrypted_content"],
                        "input": [
                            {
                                "type": "reasoning",
                                "id": "rs_1",
                                "summary": [],
                                "encrypted_content": "gAAAAAB_turn1_cipher"
                            },
                            {"type": "function_call_output", "call_id": "c1", "output": "ok"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(replay.candidates[0].upstream_id, replacement);
        let parsed_replay: Value = serde_json::from_slice(&replay.frame).unwrap();
        assert_eq!(parsed_replay["input"].as_array().unwrap().len(), 2);
        assert_eq!(
            parsed_replay["input"][0]["encrypted_content"],
            "gAAAAAB_turn1_cipher"
        );
        assert_eq!(parsed_replay["input"][1]["type"], "function_call_output");

        // 3. Post-`response.created` 429 NEVER retries or synthesizes `previous_response_not_found`.
        ws_gw.assign_connection(replay.turn_id, 2, replacement, "oauth-replacement");
        ws_gw.commit_send_attempt(replay.turn_id);
        ws_gw.sent(replay.turn_id);
        ws_gw
            .provider_message(
                2,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.created",
                        "response": {"id": "resp_r2", "object": "response", "status": "in_progress", "output": []}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        let post_created_err = ws_gw
            .provider_message(
                2,
                &Bytes::from(
                    serde_json::json!({
                        "type": "error",
                        "error": {"code": "usage_limit_reached", "message": "mid-stream"}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(post_created_err.dispatches.is_empty());
        assert!(post_created_err.errors.is_empty());
        assert!(post_created_err.forward);
        ws_gw.close();

        // 4. Negative controls:
        // (a) Public `/v1/responses` (`codex_backend == false`) never synthesizes `previous_response_not_found` on 429.
        let (pub_lifecycle, pub_auth, pub_headers, pub_a, pub_b, pub_quota, _) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        pub_quota.set_state(pub_a, 0.05, "allowed");
        pub_quota.set_state(pub_b, 0.2, "allowed");
        let mut pub_gw =
            ResponsesWebSocketGateway::new(pub_lifecycle, &pub_auth, pub_headers, 1024 * 1024, 16);
        let pub_t1 = pub_gw
            .client_message(
                pub_auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": true,
                        "input": [{"role": "user", "content": "pub1"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let pub_owner = pub_t1.candidates[0].upstream_id;
        pub_gw.assign_connection(pub_t1.turn_id, 1, pub_owner, "oauth-a");
        pub_gw.commit_send_attempt(pub_t1.turn_id);
        pub_gw.sent(pub_t1.turn_id);
        pub_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.created",
                        "response": {"id": "resp_pub_1", "object": "response", "status": "in_progress", "output": []}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        pub_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.completed",
                        "response": {"id": "resp_pub_1", "object": "response", "status": "completed", "usage": {"input_tokens": 1, "output_tokens": 1}}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        let pub_t2 = pub_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "previous_response_id": "resp_pub_1",
                        "store": false,
                        "input": [{"role": "user", "content": "pub2"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        pub_gw.assign_connection(pub_t2.turn_id, 1, pub_owner, "oauth-a");
        pub_gw.commit_send_attempt(pub_t2.turn_id);
        pub_gw.sent(pub_t2.turn_id);
        let pub_429 = pub_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "error",
                        "status": 429,
                        "error": {"code": "rate_limit_exceeded", "message": "real 429"}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(pub_429.forward);
        assert!(pub_429.dispatches.is_empty());
        assert!(pub_429.errors.is_empty());
        pub_gw.close();

        // (b1) `FailClosed` bound encrypted reasoning owner never fails over on live 429.
        let (fc_lifecycle, fc_auth, fc_headers, fc_a, fc_b, fc_quota, fc_store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::FailClosed,
            )
            .await;
        fc_quota.set_state(fc_a, 0.05, "allowed");
        fc_quota.set_state(fc_b, 0.2, "allowed");
        let fc_bound_cipher = "gAAAAAB_bound_fc_a";
        fc_store.bindings.lock().unwrap().insert(
            UpstreamAffinityKey {
                principal_id: fc_auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(fc_bound_cipher.as_bytes())
                    .into(),
            },
            cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: fc_auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(
                        fc_bound_cipher.as_bytes(),
                    )
                    .into(),
                },
                upstream_id: fc_a,
                owner_epoch: 0,
                observed_at_unix_secs: 4_100_000_000,
                expires_at_unix_secs: None,
            },
        );
        let mut fc_gw = ResponsesWebSocketGateway::new(
            fc_lifecycle.clone(),
            &fc_auth,
            fc_headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let fc_turn = fc_gw
            .client_message(
                fc_auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [
                            {"type": "reasoning", "id": "rs_fc", "summary": [], "encrypted_content": fc_bound_cipher},
                            {"role": "user", "content": "u"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fc_turn.candidates[0].upstream_id, fc_a);
        fc_gw.assign_connection(fc_turn.turn_id, 1, fc_a, "oauth-a");
        fc_gw.commit_send_attempt(fc_turn.turn_id);
        fc_gw.sent(fc_turn.turn_id);
        let fc_res = fc_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "error",
                        "status": 429,
                        "error": {"code": "rate_limit_exceeded", "message": "429"}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(fc_res.forward);
        assert!(fc_res.dispatches.is_empty());
        fc_gw.close();

        // (b2) Unestablished turn with unstripped pending unknown reasoning (`SessionHint(fc_a)`)
        // never uses `try_unpinned_live_failover_dispatch` on live 429.
        let mut fc_gw2 =
            ResponsesWebSocketGateway::new(fc_lifecycle, &fc_auth, fc_headers, 1024 * 1024, 16)
                .with_codex_backend(true);
        fc_gw2.session_upstream = Some(fc_a);
        fc_gw2.session_oauth = true;
        let fc_turn2 = fc_gw2
            .client_message(
                fc_auth,
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [
                            {"type": "reasoning", "id": "rs_u", "summary": [], "encrypted_content": "gAAAAAB_unknown"},
                            {"role": "user", "content": "u"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let fc_up2 = fc_turn2.candidates[0].upstream_id;
        assert!(
            String::from_utf8_lossy(&fc_turn2.frame).contains("gAAAAAB_unknown"),
            "session-hinted unestablished turn must keep unknown reasoning verbatim"
        );
        fc_gw2.assign_connection(fc_turn2.turn_id, 1, fc_up2, "oauth-a");
        fc_gw2.commit_send_attempt(fc_turn2.turn_id);
        fc_gw2.sent(fc_turn2.turn_id);
        let fc_res2 = fc_gw2
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "error",
                        "status": 429,
                        "error": {"code": "rate_limit_exceeded", "message": "429"}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(fc_res2.forward);
        assert!(fc_res2.dispatches.is_empty());
        fc_gw2.close();
    }

    #[tokio::test]
    async fn ws_pre_dispatch_chained_exhaustion_and_live_encrypted_reasoning_429_fail_over() {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;

        // 1. Pre-dispatch exhausted Codex WS chained `previous_response_id` returns 400
        // `previous_response_not_found` at admission and evicts A when B is healthy;
        // when B is also exhausted, keeps A verbatim (no false 400 eviction).
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.2, "allowed");
        let mut chain_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let t1 = chain_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [{"role": "user", "content": "pre-chain-1"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let owner_up = t1.candidates[0].upstream_id;
        let other_up = if owner_up == upstream_a {
            upstream_b
        } else {
            upstream_a
        };
        chain_gw.assign_connection(t1.turn_id, 1, owner_up, "oauth-owner");
        chain_gw.commit_send_attempt(t1.turn_id);
        chain_gw.sent(t1.turn_id);
        chain_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.created",
                        "response": {
                            "id": "resp_pre_chain_1",
                            "object": "response",
                            "status": "in_progress",
                            "output": []
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        chain_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.completed",
                        "response": {
                            "id": "resp_pre_chain_1",
                            "object": "response",
                            "status": "completed",
                            "usage": {"input_tokens": 5, "output_tokens": 5}
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();

        // Exhaust both -> must NOT evict or emit `previous_response_not_found`, admits on owner_up.
        quota_cache.set_state(owner_up, 1.0, "rejected");
        quota_cache.set_state(other_up, 1.0, "rejected");
        let kept_both_exhausted = chain_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "previous_response_id": "resp_pre_chain_1",
                        "store": false,
                        "input": [{"type": "function_call_output", "call_id": "c_both", "output": "ok"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .expect("must admit verbatim on owner when replacement is also exhausted")
            .expect("dispatches");
        assert_eq!(kept_both_exhausted.candidates[0].upstream_id, owner_up);
        chain_gw
            .fail_dispatch(
                kept_both_exhausted.turn_id,
                &WebSocketError::new(429, "rate_limit_exceeded", "both exhausted"),
            )
            .await;
        // Note: `fail_dispatch` does not record session_rate_limited_upstreams; clear other_up back to healthy.
        quota_cache.set_state(other_up, 0.1, "allowed");
        let evict_err = chain_gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "previous_response_id": "resp_pre_chain_1",
                        "store": false,
                        "input": [{"type": "function_call_output", "call_id": "c_evict", "output": "ok"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .expect_err("exhausted chained owner with healthy B must emit 400 previous_response_not_found");
        assert_eq!(evict_err.status, 400);
        assert_eq!(evict_err.code, "previous_response_not_found");
        assert!(chain_gw.session_upstream.is_none());
        chain_gw.close();

        // 2. Live pre-response.created `429 usage_limit_reached` on an encrypted-state turn:
        // reconnect to B with exactly the turn sent to A.
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.2, "allowed");
        let owned_cipher = "gAAAAAB_ws_live_compaction_429";
        let key = UpstreamAffinityKey {
            principal_id: auth.principal_id().to_owned(),
            provider: "openai".to_owned(),
            kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
            value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes()).into(),
        };
        store.bindings.lock().unwrap().insert(
            key,
            cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                        .into(),
                },
                upstream_id: upstream_a,
                owner_epoch: 0,
                observed_at_unix_secs: 4_100_000_000,
                expires_at_unix_secs: None,
            },
        );
        let mut live_gw =
            ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1024 * 1024, 16)
                .with_codex_backend(true);
        let pinned_turn = live_gw
            .client_message(
                auth,
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "include": ["reasoning.encrypted_content"],
                        "input": [
                            {
                                "type": "compaction",
                                "id": "cmp_live_429",
                                "encrypted_content": owned_cipher
                            },
                            {"role": "user", "content": "follow up"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pinned_turn.candidates[0].upstream_id, upstream_a);
        live_gw.assign_connection(pinned_turn.turn_id, 1, upstream_a, "oauth-a");
        live_gw.commit_send_attempt(pinned_turn.turn_id);
        live_gw.sent(pinned_turn.turn_id);

        let retry_res = live_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "error",
                        "error": {
                            "type": "usage_limit_reached",
                            "code": "usage_limit_reached",
                            "message": "The usage limit has been reached"
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(!retry_res.forward);
        assert!(retry_res.errors.is_empty());
        assert_eq!(retry_res.dispatches.len(), 1);
        let failover_dispatch = &retry_res.dispatches[0];
        assert_eq!(failover_dispatch.candidates[0].upstream_id, upstream_b);
        assert_eq!(failover_dispatch.frame, pinned_turn.frame);
        live_gw.assign_connection(pinned_turn.turn_id, 2, upstream_b, "oauth-b");
        live_gw.validate_send(pinned_turn.turn_id).await.unwrap();
        assert_eq!(
            live_gw.frame_for_send(failover_dispatch).unwrap(),
            pinned_turn.frame
        );
        live_gw.close();
    }

    #[tokio::test]
    async fn multi_owner_openai_reasoning_reconciliation_ws() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_routing::FilterPlugin;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in multi-owner ws test")
            }
        }

        let quota_cache = Arc::new(WsQuotaTestCache::default());
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(4_100_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .unwrap(),
        );
        storage.initialize().await.unwrap();
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-multi-owner".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .unwrap();
        let filter: Arc<dyn FilterPlugin> = Arc::new(
            crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
                clock.clone(),
            ),
        );
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let chains = HashMap::from([(
            DIRECT_PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        )]);
        let principal_view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", secret.expose().parse().unwrap());
        let auth = crate::authenticate_first(&authn, &headers, &principal_view)
            .await
            .unwrap();

        let upstream_a = Uuid::parse_str("30000000-0000-0000-0000-000000000701").unwrap();
        let upstream_b = Uuid::parse_str("30000000-0000-0000-0000-000000000702").unwrap();
        let upstream_c = Uuid::parse_str("30000000-0000-0000-0000-000000000703").unwrap();
        let records = vec![
            UpstreamRecord {
                id: upstream_a,
                name: "oauth-a".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                base_url: Some(url::Url::parse("https://oauth-a.local/").unwrap()),
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: upstream_b,
                name: "oauth-b".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                base_url: Some(url::Url::parse("https://oauth-b.local/").unwrap()),
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: upstream_c,
                name: "oauth-c".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                base_url: Some(url::Url::parse("https://oauth-c.local/").unwrap()),
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
        ];
        let view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(records)
            .build();
        let store = Arc::new(PrewarmAffinityStore::default());
        let cipher_a = "gAAAAAB_multi_ws_a";
        let cipher_b = "gAAAAAB_multi_ws_b";
        for (cipher, owner) in [(cipher_a, upstream_a), (cipher_b, upstream_b)] {
            store.bindings.lock().unwrap().insert(
                UpstreamAffinityKey {
                    principal_id: auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(cipher.as_bytes()).into(),
                },
                cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                    key: UpstreamAffinityKey {
                        principal_id: auth.principal_id().to_owned(),
                        provider: "openai".to_owned(),
                        kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                        value_sha256: <sha2::Sha256 as sha2::Digest>::digest(cipher.as_bytes())
                            .into(),
                    },
                    upstream_id: owner,
                    owner_epoch: 0,
                    observed_at_unix_secs: 4_100_000_000,
                    expires_at_unix_secs: None,
                },
            );
        }
        let view_holder = Arc::new(DynamicViewHolder::new(view));
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn.clone(),
                view_holder.clone(),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock.clone(),
            )
            .with_upstream_affinity_store(store.clone()),
        );
        let multi_frame = || {
            Bytes::from(
                serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "store": false,
                    "include": ["reasoning.encrypted_content"],
                    "input": [
                        {"type": "reasoning", "id": "rs_a", "summary": [], "encrypted_content": cipher_a},
                        {"role": "user", "content": "turn 1"},
                        {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                        {"role": "user", "content": "turn 2"}
                    ]
                })
                .to_string(),
            )
        };

        // 1. B serves the mixed history verbatim even with a stale session hint for A.
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        quota_cache.set_state(upstream_c, 0.5, "allowed");
        let mut gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        gw.session_upstream = Some(upstream_a);
        gw.session_oauth = true;
        let d1 = gw
            .client_message(auth.clone(), multi_frame())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d1.candidates[0].upstream_id, upstream_b);
        assert!(gw.session_upstream.is_none());
        assert_eq!(d1.frame, multi_frame());
        gw.assign_connection(d1.turn_id, 1, upstream_b, "oauth-b");
        gw.validate_send(d1.turn_id).await.unwrap();
        assert_eq!(gw.frame_for_send(&d1).unwrap(), multi_frame());
        gw.close();

        // 2. If both owners are healthy, pick the latest owner B.
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        let mut gw2 = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d2 = gw2
            .client_message(auth.clone(), multi_frame())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d2.candidates[0].upstream_id, upstream_b);
        assert_eq!(d2.frame, multi_frame());
        gw2.close();

        // 3. Both owners are exhausted; healthy C receives the same frame.
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        quota_cache.set_state(upstream_b, 1.0, "rejected");
        quota_cache.set_state(upstream_c, 0.1, "allowed");
        let mut gw3 = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d3 = gw3
            .client_message(auth.clone(), multi_frame())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d3.candidates[0].upstream_id, upstream_c);
        assert_eq!(d3.frame, multi_frame());
        gw3.close();

        // 4. Without a healthy replacement, keep the latest owner B and its history.
        quota_cache.set_state(upstream_c, 1.0, "rejected");
        let mut gw4 = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d4 = gw4
            .client_message(auth.clone(), multi_frame())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d4.candidates[0].upstream_id, upstream_b);
        assert_eq!(d4.frame, multi_frame());
        gw4.close();

        // 5. `PrewarmResponse(B)` (`generate: false` -> `resp_prewarm_b`) + multi-owner `[rs_A (exhausted), rs_B (healthy)]`:
        // reconciles onto B, keeps `previous_response_id` and `rs_B` verbatim, strips ONLY `rs_A`.
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        quota_cache.set_state(upstream_c, 0.5, "allowed");
        let mut gw_prewarm_match = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let prewarm_b_req = Bytes::from(
            serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "generate": false,
                "store": false,
                "input": []
            })
            .to_string(),
        );
        let prewarm_b_dispatch = gw_prewarm_match
            .client_message(auth.clone(), prewarm_b_req)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(prewarm_b_dispatch.candidates[0].upstream_id, upstream_b);
        gw_prewarm_match.assign_connection(prewarm_b_dispatch.turn_id, 1, upstream_b, "oauth-b");
        gw_prewarm_match.commit_send_attempt(prewarm_b_dispatch.turn_id);
        let _ = gw_prewarm_match.sent_with_timings(
            prewarm_b_dispatch.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        gw_prewarm_match
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_prewarm_b","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gw_prewarm_match
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.completed","response":{"id":"resp_prewarm_b","status":"completed","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        let prewarm_multi_req = |prev_id: &str| {
            Bytes::from(
                serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "previous_response_id": prev_id,
                    "store": false,
                    "include": ["reasoning.encrypted_content"],
                    "input": [
                        {"type": "reasoning", "id": "rs_a", "summary": [], "encrypted_content": cipher_a},
                        {"role": "user", "content": "turn 1"},
                        {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                        {"role": "user", "content": "turn 3 resume"}
                    ]
                })
                .to_string(),
            )
        };
        let d5 = gw_prewarm_match
            .client_message(auth.clone(), prewarm_multi_req("resp_prewarm_b"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d5.candidates[0].upstream_id, upstream_b);
        let f5: Value = serde_json::from_slice(&d5.frame).unwrap();
        assert_eq!(f5["previous_response_id"], "resp_prewarm_b");
        assert_eq!(f5["input"].as_array().unwrap().len(), 3);
        assert_eq!(f5["input"][1]["encrypted_content"], cipher_b);
        gw_prewarm_match.close();

        // 6. `PrewarmResponse(A)` (`resp_prewarm_a`) + `[rs_A, rs_B (later & healthy)]`:
        // reconciles to B != prewarm_owner A -> returns 400 `previous_response_not_found` so Codex replays without `previous_response_id`.
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let mut gw_prewarm_mismatch = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let prewarm_a_req = Bytes::from(
            serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "generate": false,
                "store": false,
                "input": []
            })
            .to_string(),
        );
        let prewarm_a_dispatch = gw_prewarm_mismatch
            .client_message(auth.clone(), prewarm_a_req)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(prewarm_a_dispatch.candidates[0].upstream_id, upstream_a);
        gw_prewarm_mismatch.assign_connection(prewarm_a_dispatch.turn_id, 2, upstream_a, "oauth-a");
        gw_prewarm_mismatch.commit_send_attempt(prewarm_a_dispatch.turn_id);
        let _ = gw_prewarm_mismatch.sent_with_timings(
            prewarm_a_dispatch.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        gw_prewarm_mismatch
            .provider_message(
                2,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_prewarm_a","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gw_prewarm_mismatch
            .provider_message(
                2,
                &Bytes::from_static(
                    br#"{"type":"response.completed","response":{"id":"resp_prewarm_a","status":"completed","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        let mismatch_err = gw_prewarm_mismatch
            .client_message(auth.clone(), prewarm_multi_req("resp_prewarm_a"))
            .await
            .expect_err("mismatched prewarm owner must return 400 previous_response_not_found");
        assert_eq!(mismatch_err.status, 400);
        assert_eq!(mismatch_err.code, "previous_response_not_found");
        gw_prewarm_mismatch.close();

        // 7. Non-prewarm `WebSocketTurnOwner::Response(B)` negative control -> still rejects 400 "multiple upstreams".
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let mut gw_resp_owner = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let resp_b_req = Bytes::from(
            serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "store": false,
                "input": [{"role": "user", "content": "turn 1"}]
            })
            .to_string(),
        );
        let resp_b_dispatch = gw_resp_owner
            .client_message(auth.clone(), resp_b_req)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resp_b_dispatch.candidates[0].upstream_id, upstream_b);
        gw_resp_owner.assign_connection(resp_b_dispatch.turn_id, 3, upstream_b, "oauth-b");
        gw_resp_owner.commit_send_attempt(resp_b_dispatch.turn_id);
        let _ = gw_resp_owner.sent_with_timings(
            resp_b_dispatch.turn_id,
            ResponsesDispatchTimings::reused(),
            std::time::Instant::now(),
        );
        gw_resp_owner
            .provider_message(
                3,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_non_prewarm_b","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gw_resp_owner
            .provider_message(
                3,
                &Bytes::from_static(
                    br#"{"type":"response.completed","response":{"id":"resp_non_prewarm_b","status":"completed","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        let resp_owner_err = gw_resp_owner
            .client_message(auth.clone(), prewarm_multi_req("resp_non_prewarm_b"))
            .await
            .expect_err("non-prewarm Response owner must reject multi-owner 400");
        assert_eq!(resp_owner_err.status, 400);
        assert_eq!(
            resp_owner_err.code,
            error_codes::UPSTREAM_AFFINITY_UNAVAILABLE
        );
        assert!(
            resp_owner_err.message.contains("multiple upstreams"),
            "{resp_owner_err:?}"
        );
        gw_resp_owner.close();

        // 8. FailClosed, conversation, and previous_response_id still reject multiple owners.
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        for bad in [
            Bytes::from(
                serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "previous_response_id": "resp_prev",
                    "store": false,
                    "input": [
                        {"type": "reasoning", "id": "rs_a", "summary": [], "encrypted_content": cipher_a},
                        {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b}
                    ]
                })
                .to_string(),
            ),
            Bytes::from(
                serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "store": false,
                    "input": [
                        {"type": "reasoning", "id": "rs_a", "summary": [], "encrypted_content": cipher_a},
                        {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b}
                    ],
                    "conversation": "conv_pinned"
                })
                .to_string(),
            ),
        ] {
            let mut bad_gw = ResponsesWebSocketGateway::new(
                lifecycle.clone(),
                &auth,
                headers.clone(),
                1024 * 1024,
                16,
            )
            .with_codex_backend(true);
            let err = bad_gw
                .client_message(auth.clone(), bad)
                .await
                .expect_err("must reject 400");
            assert_eq!(err.status, 400);
            assert!(err.message.contains("multiple upstreams"), "{err:?}");
            bad_gw.close();
        }
        let fc_lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                view_holder,
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig {
                    unavailable_openai_reasoning_owner:
                        cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::FailClosed,
                    ..Default::default()
                },
                clock,
            )
            .with_upstream_affinity_store(store),
        );
        let mut fc_gw =
            ResponsesWebSocketGateway::new(fc_lifecycle, &auth, headers, 1024 * 1024, 16)
                .with_codex_backend(true);
        let fc_err = fc_gw
            .client_message(auth, multi_frame())
            .await
            .expect_err("FailClosed must reject multi-owner 400");
        assert_eq!(fc_err.status, 400);
        assert!(fc_err.message.contains("multiple upstreams"), "{fc_err:?}");
        fc_gw.close();
    }

    #[test]
    fn ws_rate_limit_cooldown_respects_reset_fields_expiry_and_clear() {
        use crate::lifecycle::{
            DEFAULT_WS_RATE_LIMIT_COOLDOWN_SECS, WsRateLimitCooldownCache,
            ws_rate_limit_cooldown_secs,
        };

        let now = 4_100_000_000_u64;
        assert_eq!(
            ws_rate_limit_cooldown_secs(None, None, now),
            DEFAULT_WS_RATE_LIMIT_COOLDOWN_SECS
        );
        assert_eq!(
            ws_rate_limit_cooldown_secs(
                Some(&serde_json::json!({
                    "type": "error",
                    "error": {"code": "usage_limit_reached", "resets_at": now + 180, "resets_in_seconds": 30}
                })),
                Some(12),
                now,
            ),
            180
        );
        assert_eq!(
            ws_rate_limit_cooldown_secs(
                Some(&serde_json::json!({
                    "type": "response.failed",
                    "response": {"error": {"code": "usage_limit_reached", "resets_in_seconds": 45}}
                })),
                Some(12),
                now,
            ),
            45
        );
        assert_eq!(ws_rate_limit_cooldown_secs(None, Some(90), now), 90);

        let cache = WsRateLimitCooldownCache::default();
        let a = Uuid::from_u128(0xAA01);
        assert!(!cache.has_any());
        cache.record(a, now + 60, now);
        assert!(cache.has_any());
        assert!(cache.is_blocked(a, now + 59));
        assert!(!cache.is_blocked(a, now + 60));

        cache.record(a, now + 120, now);
        assert!(cache.is_blocked(a, now + 100));
        cache.clear(a);
        assert!(!cache.has_any());
        assert!(!cache.is_blocked(a, now + 100));
    }

    #[tokio::test]
    async fn ws_fail_dispatch_recovery_keeps_local_limit_rejected_terminal_and_preserves_retry_after()
     {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let owned_cipher = "gAAAAAB_ws_local_limit_rej";
        store.bindings.lock().unwrap().insert(
            UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                    .into(),
            },
            cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                        .into(),
                },
                upstream_id: upstream_a,
                owner_epoch: 0,
                observed_at_unix_secs: 4_100_000_000,
                expires_at_unix_secs: None,
            },
        );

        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle.clone(), &auth, headers, 1024 * 1024, 16)
                .with_codex_backend(true);
        let turn = gw
            .client_message(
                auth,
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "include": ["reasoning.encrypted_content"],
                        "input": [
                            {
                                "type": "reasoning",
                                "id": "rs_lim",
                                "summary": [],
                                "encrypted_content": owned_cipher
                            },
                            {"role": "user", "content": "hi"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let (ready, emitted) = gw
            .fail_dispatch_with_recovery(
                turn.turn_id,
                Some(upstream_a),
                &WebSocketError::new(429, error_codes::LIMIT_REJECTED, "key rate limit exceeded"),
            )
            .await;
        assert!(ready.is_empty());
        assert_eq!(
            emitted.as_ref().map(|e| e.code),
            Some(error_codes::LIMIT_REJECTED)
        );
        assert!(!gw.session_rate_limited_upstreams.contains(&upstream_a));
        assert!(!lifecycle.is_ws_rate_limited(upstream_a, 4_100_000_000));

        // Handshake 429 with `Retry-After: 5` preserves 5s cooldown (not extended to 60s).
        gw.record_session_rate_limited_with_retry_after(upstream_a, Some(5));
        assert!(gw.session_rate_limited_upstreams.contains(&upstream_a));
        assert!(lifecycle.is_ws_rate_limited(upstream_a, 4_100_000_004));
        assert!(!lifecycle.is_ws_rate_limited(upstream_a, 4_100_000_005));
        gw.close();
    }

    #[tokio::test]
    async fn response_owner_transfers_the_body_charge_at_the_replay_boundary() {
        let (lifecycle, auth, headers, a, b, quota_cache, _) = setup_codex_ws_quota_fixture(
            cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
        )
        .await;
        quota_cache.set_state(a, 0.05, "allowed");
        quota_cache.set_state(b, 0.1, "allowed");
        let frame = Bytes::from(
            serde_json::json!({
                "type":"response.create", "model":"gpt-5.4", "store":false,
                "input":[{"role":"user", "content":"x".repeat(8192)}]
            })
            .to_string(),
        );
        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1 << 20, 8);
        let dispatch = gw
            .client_message(auth.clone(), frame.clone())
            .await
            .unwrap()
            .unwrap();
        let id = dispatch.turn_id;
        let upstream = dispatch.candidates[0].upstream_id;
        gw.assign_connection(id, 1, upstream, "oauth");
        gw.commit_send_attempt(id);
        let before = gw.used_bytes;
        let wire = gw.frame_for_send(&dispatch).unwrap();
        assert_eq!(wire, frame);
        assert_eq!(wire.as_ptr(), frame.as_ptr());
        assert_eq!(gw.used_bytes, before);
        assert_eq!(
            distinct_frame_bytes(&frame, &Bytes::copy_from_slice(&frame)),
            frame.len()
        );
        gw.sent(id);
        assert_eq!(gw.turns[&id].frame, frame);
        assert_eq!(gw.used_bytes, before);
        assert!(
            gw.turns[&id]
                .plugin_request
                .as_ref()
                .unwrap()
                .1
                .frame
                .is_empty()
        );
        let body_charged = gw.turns[&id].body_charged_bytes;
        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_charge","status":"in_progress","store":false}}"#,
        );
        gw.byte_cap = before;
        gw.provider_message(1, &created).await.unwrap();
        let owner = &gw.owners["resp_charge"];
        let turn = &gw.turns[&id];
        assert!(turn.frame.is_empty());
        assert_eq!(turn.body_charged_bytes, 0);
        assert!(Arc::ptr_eq(&owner.body, &turn.body));
        assert_eq!(
            gw.used_bytes,
            before - frame.len() - body_charged + owner_metadata_bytes("resp_charge", owner)
        );
        let retained = lane_bytes(&None) + owner_bytes("resp_charge", owner);
        let complete = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_charge","status":"completed","usage":{"input_tokens":1,"output_tokens":1}}}"#,
        );
        gw.provider_message(1, &complete).await.unwrap();
        assert_eq!(gw.used_bytes, retained);
        gw.byte_cap = retained + before - lane_bytes(&None) - 1;
        let err = gw
            .client_message(auth.clone(), frame.clone())
            .await
            .unwrap_err();
        assert_eq!(err.status, 503);
        assert_eq!(gw.used_bytes, retained);
        gw.byte_cap += 1;
        gw.client_message(auth, frame)
            .await
            .unwrap()
            .expect("exact fit");
        assert_eq!(gw.used_bytes, gw.byte_cap);
        gw.connection_closed(1, "done");
        gw.close();
        assert_eq!(gw.used_bytes, 0);
    }

    #[tokio::test]
    async fn ws_evict_upstream_releases_owner_bytes_and_preserves_pending_error_attribution() {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, _store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");

        let mk_req = |lane: &str, prev: Option<&str>, content: &str| {
            let mut obj = serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "stream_id": lane,
                "store": false,
                "input": [{"role": "user", "content": content}]
            });
            if let Some(prev_id) = prev {
                obj.as_object_mut().unwrap().insert(
                    "previous_response_id".to_owned(),
                    serde_json::json!(prev_id),
                );
            }
            Bytes::from(obj.to_string())
        };

        // Part A: Evicting unreferenced owner releases `owner_bytes` so a tight `byte_cap` allows replay
        // that would otherwise be rejected with 503 if `owner_bytes` stayed leaked.
        let sample_frame = mk_req("l1", None, "hello budget");
        let mut gw_budget = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            8,
        )
        .with_codex_backend(true);
        let d1 = gw_budget
            .client_message(auth.clone(), sample_frame)
            .await
            .unwrap()
            .unwrap();
        let active_turn_bytes = gw_budget.used_bytes;
        let owner_up = d1.candidates[0].upstream_id;
        gw_budget.assign_connection(d1.turn_id, 1, owner_up, "oauth-a");
        gw_budget.commit_send_attempt(d1.turn_id);
        gw_budget.sent(d1.turn_id);
        gw_budget
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.created","stream_id":"l1","response":{"id":"resp_evict_budget_1","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gw_budget
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.completed","stream_id":"l1","response":{"id":"resp_evict_budget_1","status":"completed","store":false,"usage":{"input_tokens":5,"output_tokens":2}}}"#,
                ),
            )
            .await
            .unwrap();
        assert!(gw_budget.owners.contains_key("resp_evict_budget_1"));
        assert!(gw_budget.used_bytes > 0);
        let replay_frame = mk_req("l1", None, "replayed within tight cap");
        gw_budget.byte_cap = active_turn_bytes + 64;
        // Before eviction, retained `owner_bytes` causes 503 on tight cap.
        let err_before = gw_budget
            .client_message(auth.clone(), replay_frame.clone())
            .await
            .expect_err("tight byte_cap rejects while owner_bytes is still retained");
        assert_eq!(err_before.status, 503);
        gw_budget.evict_upstream_for_failover(owner_up);
        assert!(!gw_budget.owners.contains_key("resp_evict_budget_1"));
        assert_eq!(gw_budget.used_bytes, 0);
        // After eviction, `owner_bytes` + empty lane are freed so replay fits comfortably.
        assert!(
            gw_budget
                .client_message(auth.clone(), replay_frame)
                .await
                .is_ok()
        );
        gw_budget.close();

        // Part B: Parked `pending_error_terminals` owner survives eviction for delayed `response.failed`
        // attribution while continuation on it fails `400 previous_response_not_found`, and `owner_bytes`
        // frees when `response.failed` settles.
        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1024 * 1024, 8)
            .with_codex_backend(true);
        let t_a1 = gw
            .client_message(auth.clone(), mk_req("l1", None, "turn l1"))
            .await
            .unwrap()
            .unwrap();
        gw.assign_connection(t_a1.turn_id, 1, upstream_a, "oauth-a");
        gw.commit_send_attempt(t_a1.turn_id);
        gw.sent(t_a1.turn_id);
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"response.created","stream_id":"l1","response":{"id":"resp_parked_a","status":"in_progress","store":false}}"#,
            ),
        )
        .await
        .unwrap();
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"error","stream_id":"l1","response_id":"resp_parked_a","status":503,"error":{"code":"server_is_overloaded","message":"overloaded"}}"#,
            ),
        )
        .await
        .unwrap();
        assert!(gw.pending_error_terminals.contains_key("resp_parked_a"));

        // Evict upstream_a across the session: owner stays retained for delayed attribution, but
        // marked `evicted_for_continuation` so continuation lookups return `400 previous_response_not_found`.
        gw.evict_upstream_for_failover(upstream_a);
        assert!(gw.owners.contains_key("resp_parked_a"));
        assert!(gw.owners["resp_parked_a"].evicted_for_continuation);

        let cont_err = gw
            .client_message(
                auth,
                mk_req("l2", Some("resp_parked_a"), "stale continuation"),
            )
            .await
            .expect_err("evicted owner must reject continuation lookup");
        assert_eq!(cont_err.status, 400);
        assert_eq!(cont_err.code, "previous_response_not_found");

        let delayed_res = gw
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.failed","stream_id":"l1","response":{"id":"resp_parked_a","status":"failed","error":{"code":"server_is_overloaded","message":"overloaded"},"usage":{"input_tokens":12,"output_tokens":3}}}"#,
                ),
            )
            .await
            .expect("delayed response.failed attributes through retained owner");
        assert!(delayed_res.forward);
        assert!(gw.pending_error_terminals.is_empty());
        assert!(!gw.owners.contains_key("resp_parked_a"));
        assert_eq!(gw.used_bytes, 0);
        gw.close();
    }

    #[tokio::test]
    async fn ws_codex_disallowed_model_rejects_403_without_evicting_owners() {
        use crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::DynamicViewHolder;
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_routing::FilterPlugin;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused")
            }
        }

        let quota_cache = Arc::new(WsQuotaTestCache::default());
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(4_100_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .unwrap(),
        );
        storage.initialize().await.unwrap();
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "model-authz-ws".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .unwrap();
        let filter: Arc<dyn FilterPlugin> =
            Arc::new(SubscriptionPreferenceFilter::with_clock(clock.clone()));
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let principal_view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["gpt-5.4".to_owned()],
            Vec::new(),
            HashMap::from([(
                DIRECT_PRINCIPAL.to_owned(),
                (Some(pipeline), DialectCache::Inherit),
            )]),
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", secret.expose().parse().unwrap());
        let auth = crate::authenticate_first(&authn, &headers, &principal_view)
            .await
            .unwrap();
        let upstream_a = Uuid::from_u128(0xD001);
        let upstream_b = Uuid::from_u128(0xD002);
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.2, "allowed");
        let view = cc_lb_control::DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(vec![
                UpstreamRecord {
                    id: upstream_a,
                    name: "oauth-a".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: true,
                    oauth_never_refresh: true,
                    ..Default::default()
                },
                UpstreamRecord {
                    id: upstream_b,
                    name: "oauth-b".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: true,
                    oauth_never_refresh: true,
                    ..Default::default()
                },
            ])
            .build();
        let lifecycle = Arc::new(Lifecycle::new_with_dynamic_view(
            authn,
            Arc::new(DynamicViewHolder::new(view)),
            Arc::new(UnusedDispatcher),
            crate::LifecycleConfig::default(),
            clock,
        ));
        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1024 * 1024, 8)
            .with_codex_backend(true);
        let d1 = gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [{"role": "user", "content": "ok"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        gw.assign_connection(d1.turn_id, 1, upstream_a, "oauth-a");
        gw.commit_send_attempt(d1.turn_id);
        gw.sent(d1.turn_id);
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_authz_ok","status":"in_progress","store":false}}"#,
            ),
        )
        .await
        .unwrap();
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"response.completed","response":{"id":"resp_authz_ok","status":"completed","store":false,"usage":{"input_tokens":5,"output_tokens":2}}}"#,
            ),
        )
        .await
        .unwrap();

        quota_cache.set_state(upstream_a, 1.0, "rejected");
        let err = gw
            .client_message(
                auth,
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "forbidden-model",
                        "previous_response_id": "resp_authz_ok",
                        "store": false,
                        "input": [{"role": "user", "content": "forbidden"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .expect_err("disallowed model must return 403 without evicting owners");
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "model_not_allowed");
        assert!(gw.owners.contains_key("resp_authz_ok"));
        assert!(!gw.owners["resp_authz_ok"].evicted_for_continuation);
        gw.close();
    }

    #[tokio::test]
    async fn ws_owner_failover_fallback_retains_no_extra_bytes_and_enforces_byte_cap_lazily() {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let owned_cipher = "gAAAAAB_ws_lazy_fallback";
        store.bindings.lock().unwrap().insert(
            UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                    .into(),
            },
            cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                        .into(),
                },
                upstream_id: upstream_a,
                owner_epoch: 0,
                observed_at_unix_secs: 4_100_000_000,
                expires_at_unix_secs: None,
            },
        );
        let req = Bytes::from(
            serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "store": false,
                "include": ["reasoning.encrypted_content"],
                "input": [
                    {
                        "type": "reasoning",
                        "id": "rs_lazy",
                        "summary": [],
                        "encrypted_content": owned_cipher
                    },
                    {"role": "user", "content": "lazy check"}
                ]
            })
            .to_string(),
        );
        let mut gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d = gw
            .client_message(auth.clone(), req.clone())
            .await
            .unwrap()
            .unwrap();
        let turn = &gw.turns[&d.turn_id];
        assert!(turn.owner_failover_fallback.is_some());
        let expected_turn_charge = turn.frame.len()
            + json_owned_bytes(&turn.body)
            + std::mem::size_of::<Turn>()
            + turn.auth.principal_id().len()
            + turn.auth.key_id().len()
            + "gpt-5.4".len();
        assert_eq!(turn.charged_bytes, expected_turn_charge);
        let used_before = gw.used_bytes;

        gw.assign_connection(d.turn_id, 1, upstream_a, "oauth-a");
        gw.commit_send_attempt(d.turn_id);
        gw.sent(d.turn_id);
        let recovered = gw
            .try_owner_reasoning_failover_dispatch(
                d.turn_id,
                upstream_a,
                Some(1),
                &WsRelayPoolSnapshot::default(),
                0,
            )
            .await
            .expect("within budget failover preserves the existing frame");
        assert_eq!(recovered.candidates[0].upstream_id, upstream_b);
        assert_eq!(recovered.frame, req);
        assert_eq!(gw.used_bytes, used_before);
        gw.finish_turn(d.turn_id, None);
        gw.prune_empty_lanes();
        assert_eq!(gw.used_bytes, 0);
        gw.close();
    }

    /// An API-key stop on the owner of account-bound encrypted reasoning must
    /// never strip that state to reach a peer. With no peer that can replay it
    /// verbatim, the turn fails instead: on a live pre-output stop, on a
    /// handshake stop, and on the next turn that still references the state.
    #[tokio::test]
    async fn ws_key_stopped_reasoning_owner_never_strips_without_preserving_peer() {
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};

        const CIPHER: &str = "gAAAAAB_ws_key_stopped_owner";
        const BILLING_FRAME: &[u8] = br#"{"type":"error","status":429,"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"You exceeded your current quota"}}"#;
        const INVALID_BODY: &[u8] = br#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error","code":"invalid_api_key"}}"#;

        async fn api_key_owner_fixture() -> (
            Arc<Lifecycle>,
            Authenticated,
            HeaderMap,
            Uuid,
            Uuid,
            UpstreamRecord,
        ) {
            let (lifecycle, auth, headers, owner, peer, _quota, store) =
                setup_codex_ws_quota_fixture(
                    cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
                )
                .await;
            let api_key = |id: Uuid, name: &str| UpstreamRecord {
                id,
                name: name.to_owned(),
                kind: StorageRecordKind::OpenaiApiKey,
                base_url: Some(url::Url::parse(&format!("https://{name}.local/")).unwrap()),
                enabled: true,
                revision: 1,
                ..Default::default()
            };
            let owner_record = api_key(owner, "api-owner");
            install_api_key_stop_upstreams(
                &lifecycle,
                vec![owner_record.clone(), api_key(peer, "api-peer")],
            );
            let key = UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(CIPHER.as_bytes()).into(),
            };
            store.bindings.lock().unwrap().insert(
                key.clone(),
                cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                    key,
                    upstream_id: owner,
                    owner_epoch: 0,
                    observed_at_unix_secs: 4_100_000_000,
                    expires_at_unix_secs: None,
                },
            );
            (lifecycle, auth, headers, owner, peer, owner_record)
        }

        fn owner_bound_turn() -> Bytes {
            Bytes::from(
                serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "store": false,
                    "include": ["reasoning.encrypted_content"],
                    "input": [
                        {
                            "type": "reasoning",
                            "id": "rs_key_stopped",
                            "summary": [],
                            "encrypted_content": CIPHER
                        },
                        {"role": "user", "content": "continue"}
                    ]
                })
                .to_string(),
            )
        }

        fn assert_never_stripped(case: &str, dispatches: &[WebSocketDispatch]) {
            let cipher = CIPHER.as_bytes();
            for dispatch in dispatches {
                assert!(
                    dispatch
                        .frame
                        .windows(cipher.len())
                        .any(|window| window == cipher),
                    "{case}: owner-bound reasoning was stripped for {:?}",
                    dispatch.candidates
                );
            }
        }

        // 1. Live: the owner key reports a billing stop before any output.
        let (lifecycle, auth, headers, owner, peer, owner_record) = api_key_owner_fixture().await;
        let mut gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        );
        let dispatch = gw
            .client_message(auth.clone(), owner_bound_turn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dispatch.candidates[0].upstream_id, owner);
        gw.connections.insert(1, owner);
        gw.assign_connection(dispatch.turn_id, 1, owner, "api-owner");
        gw.connection_credential_revisions.insert(1, 1);
        gw.commit_send_attempt(dispatch.turn_id);
        gw.sent(dispatch.turn_id);
        let live = gw
            .provider_message(1, &Bytes::from_static(BILLING_FRAME))
            .await
            .unwrap();
        assert!(
            lifecycle
                .dynamic_view()
                .load()
                .api_key_stops
                .is_blocked(&owner_record),
            "live billing frame stops the owner key"
        );
        assert_never_stripped("live stop", &live.dispatches);
        assert!(
            live.dispatches
                .iter()
                .all(|next| next.candidates.iter().all(|c| c.upstream_id != peer)),
            "live stop must not fail over to a peer that cannot replay the reasoning"
        );
        gw.close();

        // 2. Handshake: the owner key is declared invalid before the turn is sent.
        let (lifecycle, auth, headers, owner, _, owner_record) = api_key_owner_fixture().await;
        let mut gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        );
        let dispatch = gw
            .client_message(auth.clone(), owner_bound_turn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dispatch.candidates[0].upstream_id, owner);
        assert!(lifecycle.record_websocket_api_key_stop(owner, 1, "gpt-5.4", 401, INVALID_BODY));
        let (ready, emitted) = gw
            .fail_dispatch_with_recovery(
                dispatch.turn_id,
                Some(owner),
                &WebSocketError::new(
                    401,
                    "upstream_unavailable",
                    "provider WebSocket handshake rejected",
                ),
            )
            .await;
        assert_never_stripped("handshake stop", &ready);
        assert!(
            ready.iter().all(|next| next.turn_id != dispatch.turn_id),
            "handshake stop must not redispatch the owner-bound turn"
        );
        assert!(
            emitted.is_some(),
            "handshake stop surfaces the provider rejection"
        );

        // 3. Next turn: the stopped owner stays excluded, and the generic
        // fallback must not strip the state the client still references.
        assert!(
            lifecycle
                .dynamic_view()
                .load()
                .api_key_stops
                .is_blocked(&owner_record)
        );
        let error = gw
            .client_message(auth, owner_bound_turn())
            .await
            .unwrap_err();
        assert_eq!(error.status, 409);
        assert_eq!(error.code, "upstream_affinity_unavailable");
        gw.close();
    }

    #[tokio::test]
    async fn ws_signing_failure_triggers_owner_reasoning_failover() {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let owned_cipher = "gAAAAAB_ws_sign_fail_a";
        store.bindings.lock().unwrap().insert(
            UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                    .into(),
            },
            cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                        .into(),
                },
                upstream_id: upstream_a,
                owner_epoch: 0,
                observed_at_unix_secs: 4_100_000_000,
                expires_at_unix_secs: None,
            },
        );
        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1024 * 1024, 16)
            .with_codex_backend(true);
        let turn = gw
            .client_message(
                auth,
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "include": ["reasoning.encrypted_content"],
                        "input": [
                            {
                                "type": "reasoning",
                                "id": "rs_sign",
                                "summary": [],
                                "encrypted_content": owned_cipher
                            },
                            {"role": "user", "content": "sign retry"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(turn.candidates[0].upstream_id, upstream_a);
        let (ready, emitted) = gw
            .fail_dispatch_with_recovery(
                turn.turn_id,
                Some(upstream_a),
                &WebSocketError::new(502, "upstream_signing_failed", "signer failed"),
            )
            .await;
        assert!(emitted.is_none());
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].candidates[0].upstream_id, upstream_b);
        assert_eq!(ready[0].frame, turn.frame);
        gw.close();
    }

    #[tokio::test]
    async fn ws_slot_cap_one_retires_idle_socket_on_429_and_relays_when_busy() {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let owned_cipher = "gAAAAAB_ws_slot1_a";
        store.bindings.lock().unwrap().insert(
            UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                    .into(),
            },
            cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                        .into(),
                },
                upstream_id: upstream_a,
                owner_epoch: 0,
                observed_at_unix_secs: 4_100_000_000,
                expires_at_unix_secs: None,
            },
        );
        let mk_turn = |lane: &str| {
            Bytes::from(
                serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "stream_id": lane,
                    "store": false,
                    "include": ["reasoning.encrypted_content"],
                    "input": [
                        {
                            "type": "reasoning",
                            "id": "rs_s1",
                            "summary": [],
                            "encrypted_content": owned_cipher
                        },
                        {"role": "user", "content": "slot1"}
                    ]
                })
                .to_string(),
            )
        };

        // 1. Idle conn_a with slot_cap = 1 retires conn_a and dispatches onto upstream_b.
        let mut gw_idle = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            1,
        )
        .with_codex_backend(true);
        let d1 = gw_idle
            .client_message(auth.clone(), mk_turn("l1"))
            .await
            .unwrap()
            .unwrap();
        gw_idle.connections.insert(1, upstream_a);
        gw_idle.assign_connection(d1.turn_id, 1, upstream_a, "oauth-a");
        gw_idle.commit_send_attempt(d1.turn_id);
        gw_idle.sent(d1.turn_id);
        let res1 = gw_idle
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","stream_id":"l1","error":{"code":"usage_limit_reached","message":"429"}}"#,
                ),
            )
            .await
            .unwrap();
        assert!(!res1.forward);
        assert_eq!(res1.retire_connections, vec![1]);
        assert!(!gw_idle.connections.contains_key(&1));
        assert_eq!(res1.dispatches.len(), 1);
        assert_eq!(res1.dispatches[0].candidates[0].upstream_id, upstream_b);
        assert_eq!(res1.dispatches[0].frame, d1.frame);
        gw_idle.close();

        // 2. Busy conn_a (holds a live completed response owner `resp_prior_a`) with slot_cap = 1
        // cannot retire conn_a and has no reusable B socket, so original 429 forwards verbatim
        // instead of failing later with 503. (Fresh fixture so upstream_a is not in Part 1 cooldown.)
        let (busy_lifecycle, busy_auth, busy_headers, busy_a, busy_b, busy_quota, busy_store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        busy_quota.set_state(busy_a, 0.05, "allowed");
        busy_quota.set_state(busy_b, 0.1, "allowed");
        let mut gw_busy = ResponsesWebSocketGateway::new(
            busy_lifecycle,
            &busy_auth,
            busy_headers,
            1024 * 1024,
            1,
        )
        .with_codex_backend(true);
        let da = gw_busy
            .client_message(
                busy_auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "stream_id": "l1",
                        "store": false,
                        "input": [{"role": "user", "content": "prior owner turn"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let prior_up = da.candidates[0].upstream_id;
        let other_up = if prior_up == busy_a { busy_b } else { busy_a };
        gw_busy.connections.insert(1, prior_up);
        gw_busy.assign_connection(da.turn_id, 1, prior_up, "oauth-prior");
        gw_busy.commit_send_attempt(da.turn_id);
        gw_busy.sent(da.turn_id);
        gw_busy
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.created","stream_id":"l1","response":{"id":"resp_prior_a","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gw_busy
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.completed","stream_id":"l1","response":{"id":"resp_prior_a","status":"completed","store":false,"usage":{"input_tokens":5,"output_tokens":2}}}"#,
                ),
            )
            .await
            .unwrap();

        // Bind a reasoning ciphertext owned by `prior_up` so the second turn carries `owner_failover_fallback`
        // to `other_up` while running on busy `conn_a = 1`.
        busy_store.bindings.lock().unwrap().insert(
            UpstreamAffinityKey {
                principal_id: busy_auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                    .into(),
            },
            cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: busy_auth.principal_id().to_owned(),
                    provider: "openai".to_owned(),
                    kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: <sha2::Sha256 as sha2::Digest>::digest(owned_cipher.as_bytes())
                        .into(),
                },
                upstream_id: prior_up,
                owner_epoch: 0,
                observed_at_unix_secs: 4_100_000_000,
                expires_at_unix_secs: None,
            },
        );
        let db = gw_busy
            .client_message(busy_auth, mk_turn("l1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(db.candidates[0].upstream_id, prior_up);
        assert!(
            gw_busy.turns[&db.turn_id]
                .owner_failover_fallback
                .as_ref()
                .is_some_and(|fb| { fb.candidates.iter().any(|c| c.upstream_id == other_up) })
        );
        gw_busy.assign_connection(db.turn_id, 1, prior_up, "oauth-prior");
        gw_busy.commit_send_attempt(db.turn_id);
        gw_busy.sent(db.turn_id);

        let res_busy = gw_busy
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","stream_id":"l1","error":{"code":"usage_limit_reached","message":"429"}}"#,
                ),
            )
            .await
            .unwrap();
        assert!(res_busy.forward);
        assert!(res_busy.retire_connections.is_empty());
        assert!(res_busy.dispatches.is_empty());
        gw_busy.close();
    }

    #[tokio::test]
    async fn multi_owner_openai_reasoning_reconciliation_ws_review_cases() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::{Principal, TerminalStrategy, UpstreamCandidate};
        use cc_lb_routing::{FilterError, FilterOutput, FilterPlugin, RoutingContext};
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused")
            }
        }
        struct ExcludeBFilter {
            exclude_enabled: std::sync::atomic::AtomicBool,
            excluded: Uuid,
        }
        impl FilterPlugin for ExcludeBFilter {
            fn filter(
                &self,
                _ctx: &RoutingContext,
                _principal: &Principal,
                candidates: &[UpstreamCandidate],
            ) -> Result<FilterOutput, FilterError> {
                let exclude = self
                    .exclude_enabled
                    .load(std::sync::atomic::Ordering::SeqCst);
                Ok(FilterOutput {
                    kept_upstream_ids: candidates
                        .iter()
                        .filter(|c| !exclude || c.upstream_id != self.excluded)
                        .map(|c| c.upstream_id)
                        .collect(),
                    reason: "exclude-b".to_owned(),
                    per_candidate_reasons: Vec::new(),
                    subscription_preference: None,
                })
            }
            fn plugin_id(&self) -> Uuid {
                Uuid::from_u128(0xE1C10E)
            }
            fn plugin_name(&self) -> &str {
                "exclude-b-ws"
            }
        }

        let quota_cache = Arc::new(WsQuotaTestCache::default());
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(4_100_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .unwrap(),
        );
        storage.initialize().await.unwrap();
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-multi-review".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .unwrap();
        let upstream_a = Uuid::parse_str("30000000-0000-0000-0000-000000000801").unwrap();
        let upstream_b = Uuid::parse_str("30000000-0000-0000-0000-000000000802").unwrap();
        let upstream_c = Uuid::parse_str("30000000-0000-0000-0000-000000000803").unwrap();
        let api_key_d = Uuid::parse_str("30000000-0000-0000-0000-000000000804").unwrap();
        let exclude_filter = Arc::new(ExcludeBFilter {
            exclude_enabled: std::sync::atomic::AtomicBool::new(false),
            excluded: upstream_b,
        });
        let sub_filter: Arc<dyn FilterPlugin> = Arc::new(
            crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
                clock.clone(),
            ),
        );
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![exclude_filter.clone(), sub_filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let principal_view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                DIRECT_PRINCIPAL.to_owned(),
                (Some(pipeline), DialectCache::Inherit),
            )]),
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", secret.expose().parse().unwrap());
        let auth = crate::authenticate_first(&authn, &headers, &principal_view)
            .await
            .unwrap();
        let store = Arc::new(PrewarmAffinityStore::default());
        let cipher_a1 = "gAAAAAB_ws_rev_a1";
        let cipher_b = "gAAAAAB_ws_rev_b";
        let cipher_a2 = "gAAAAAB_ws_rev_a2";
        let cipher_api = "gAAAAAB_ws_rev_api";
        for (cipher, owner) in [
            (cipher_a1, upstream_a),
            (cipher_b, upstream_b),
            (cipher_a2, upstream_a),
            (cipher_api, api_key_d),
        ] {
            let key = UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(cipher.as_bytes()).into(),
            };
            store.bindings.lock().unwrap().insert(
                key.clone(),
                cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                    key,
                    upstream_id: owner,
                    owner_epoch: 0,
                    observed_at_unix_secs: 4_100_000_000,
                    expires_at_unix_secs: None,
                },
            );
        }
        let oauth_recs = vec![
            UpstreamRecord {
                id: upstream_a,
                name: "oauth-a".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: upstream_b,
                name: "oauth-b".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: upstream_c,
                name: "oauth-c".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                oauth_never_refresh: true,
                ..Default::default()
            },
        ];
        let view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view.clone())
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(oauth_recs)
            .build();
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn.clone(),
                Arc::new(DynamicViewHolder::new(view)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock.clone(),
            )
            .with_upstream_affinity_store(store.clone()),
        );

        // Finding 8 (WS): `[rs_A, rs_B, rs_A]` with repeated identical ciphertext on A
        // selects A by last occurrence.
        quota_cache.set_state(upstream_a, 0.1, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        quota_cache.set_state(upstream_c, 0.5, "allowed");
        let mut gw8 = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d8 = gw8
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [
                            {"type": "reasoning", "id": "rs_a1", "summary": [], "encrypted_content": cipher_a1},
                            {"role": "user", "content": "t1"},
                            {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                            {"role": "user", "content": "t2"},
                            {"type": "reasoning", "id": "rs_a_repeat", "summary": [], "encrypted_content": cipher_a1},
                            {"role": "user", "content": "t3"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d8.candidates[0].upstream_id, upstream_a);
        let f8: Value = serde_json::from_slice(&d8.frame).unwrap();
        assert_eq!(f8["input"].as_array().unwrap().len(), 6);
        assert_eq!(f8["input"][0]["encrypted_content"], cipher_a1);
        assert_eq!(f8["input"][2]["encrypted_content"], cipher_b);
        assert_eq!(f8["input"][4]["encrypted_content"], cipher_a1);
        gw8.close();

        // Finding 9 (WS): `[rs_A, rs_B]` where the filter excludes B picks A and retains both items.
        exclude_filter
            .exclude_enabled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut gw9 = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d9 = gw9
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [
                            {"type": "reasoning", "id": "rs_a1", "summary": [], "encrypted_content": cipher_a1},
                            {"role": "user", "content": "t1"},
                            {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                            {"role": "user", "content": "t2"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d9.candidates[0].upstream_id, upstream_a);
        let f9: Value = serde_json::from_slice(&d9.frame).unwrap();
        assert_eq!(f9["input"].as_array().unwrap().len(), 4);
        assert_eq!(f9["input"][0]["encrypted_content"], cipher_a1);
        assert_eq!(f9["input"][2]["encrypted_content"], cipher_b);
        gw9.close();
        exclude_filter
            .exclude_enabled
            .store(false, std::sync::atomic::Ordering::SeqCst);

        // Finding 10 (WS): `PrewarmResponse(A)` + `[rs_A, rs_B]` when ALL A, B, C are exhausted
        // stays on `prewarm_owner` A with `previous_response_id` and `rs_A` verbatim (no false 400).
        let mut gw10 =
            ResponsesWebSocketGateway::new(lifecycle, &auth, headers.clone(), 1024 * 1024, 16)
                .with_codex_backend(true);
        let pw_a = gw10
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "generate": false,
                        "store": false,
                        "input": []
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        gw10.assign_connection(pw_a.turn_id, 1, upstream_a, "oauth-a");
        gw10.commit_send_attempt(pw_a.turn_id);
        gw10.sent(pw_a.turn_id);
        gw10
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.created","response":{"id":"resp_pw_all_exh","status":"in_progress","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        gw10
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"response.completed","response":{"id":"resp_pw_all_exh","status":"completed","store":false}}"#,
                ),
            )
            .await
            .unwrap();
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        quota_cache.set_state(upstream_b, 1.0, "rejected");
        quota_cache.set_state(upstream_c, 1.0, "rejected");
        let d10 = gw10
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "previous_response_id": "resp_pw_all_exh",
                        "store": false,
                        "input": [
                            {"type": "reasoning", "id": "rs_a1", "summary": [], "encrypted_content": cipher_a1},
                            {"role": "user", "content": "t1"},
                            {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                            {"role": "user", "content": "t2"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .expect("PrewarmResponse(A) when all exhausted must reconcile to A instead of false 400")
            .unwrap();
        assert_eq!(d10.candidates[0].upstream_id, upstream_a);
        let f10: Value = serde_json::from_slice(&d10.frame).unwrap();
        assert_eq!(f10["previous_response_id"], "resp_pw_all_exh");
        assert_eq!(f10["input"].as_array().unwrap().len(), 3);
        assert_eq!(f10["input"][0]["encrypted_content"], cipher_a1);
        gw10.close();

        // Finding 11 (WS): Non-Codex WS owned by `OpenaiApiKey` with explicit `store: true`
        // must never fail over onto `OpenaiOauth`.
        quota_cache.set_state(upstream_b, 0.1, "allowed");
        let pub_view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache)
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(vec![
                UpstreamRecord {
                    id: api_key_d,
                    name: "api-d".to_owned(),
                    kind: StorageRecordKind::OpenaiApiKey,
                    enabled: false,
                    ..Default::default()
                },
                UpstreamRecord {
                    id: upstream_b,
                    name: "oauth-b".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: true,
                    oauth_never_refresh: true,
                    ..Default::default()
                },
            ])
            .build();
        let pub_lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                Arc::new(DynamicViewHolder::new(pub_view)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock,
            )
            .with_upstream_affinity_store(store),
        );
        let mut gw11 =
            ResponsesWebSocketGateway::new(pub_lifecycle, &auth, headers, 1024 * 1024, 16);
        let err11 = gw11
            .client_message(
                auth,
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": true,
                        "input": [
                            {"type": "reasoning", "id": "rs_api", "summary": [], "encrypted_content": cipher_api},
                            {"role": "user", "content": "store true"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .expect_err("explicit store:true API-key owner must never downgrade to OAuth on WS");
        assert_eq!(err11.status, 409);
        assert_eq!(err11.code, error_codes::UPSTREAM_AFFINITY_UNAVAILABLE);
        gw11.close();
    }

    #[tokio::test]
    async fn ws_prewarm_owner_with_foreign_multi_owner_ciphertexts_and_fail_closed() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::{TerminalStrategy, UnknownOpenaiReasoningPolicy};
        use cc_lb_routing::FilterPlugin;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused")
            }
        }

        let quota_cache = Arc::new(WsQuotaTestCache::default());
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(4_100_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .unwrap(),
        );
        storage.initialize().await.unwrap();
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-foreign-prewarm-fc".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .unwrap();
        let upstream_a = Uuid::parse_str("30000000-0000-0000-0000-000000000811").unwrap();
        let upstream_b = Uuid::parse_str("30000000-0000-0000-0000-000000000812").unwrap();
        let upstream_c = Uuid::parse_str("30000000-0000-0000-0000-000000000813").unwrap();
        let sub_filter: Arc<dyn FilterPlugin> = Arc::new(
            crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
                clock.clone(),
            ),
        );
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![sub_filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let principal_view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                DIRECT_PRINCIPAL.to_owned(),
                (Some(pipeline), DialectCache::Inherit),
            )]),
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", secret.expose().parse().unwrap());
        let auth = crate::authenticate_first(&authn, &headers, &principal_view)
            .await
            .unwrap();
        let store = Arc::new(PrewarmAffinityStore::default());
        let cipher_a = "gAAAAAB_fp_a";
        let cipher_b = "gAAAAAB_fp_b";
        let cipher_c = "gAAAAAB_fp_c";
        let cipher_unbound = "gAAAAAB_fp_unbound";
        for (cipher, owner) in [
            (cipher_a, upstream_a),
            (cipher_b, upstream_b),
            (cipher_c, upstream_c),
        ] {
            let key = UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(cipher.as_bytes()).into(),
            };
            store.bindings.lock().unwrap().insert(
                key.clone(),
                cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                    key,
                    upstream_id: owner,
                    owner_epoch: 0,
                    observed_at_unix_secs: 4_100_000_000,
                    expires_at_unix_secs: None,
                },
            );
        }
        let mk_recs = |a_enabled: bool, b_enabled: bool, c_enabled: bool| {
            vec![
                UpstreamRecord {
                    id: upstream_a,
                    name: "oauth-a".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: a_enabled,
                    oauth_never_refresh: true,
                    ..Default::default()
                },
                UpstreamRecord {
                    id: upstream_b,
                    name: "oauth-b".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: b_enabled,
                    oauth_never_refresh: true,
                    ..Default::default()
                },
                UpstreamRecord {
                    id: upstream_c,
                    name: "oauth-c".to_owned(),
                    kind: StorageRecordKind::OpenaiOauth,
                    enabled: c_enabled,
                    oauth_never_refresh: true,
                    ..Default::default()
                },
            ]
        };

        // Part 1: Prewarm on A while input has only foreign ciphertexts [B, C].
        quota_cache.set_state(upstream_a, 0.1, "allowed");
        quota_cache.set_state(upstream_b, 1.0, "rejected");
        quota_cache.set_state(upstream_c, 1.0, "rejected");
        let view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view.clone())
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(mk_recs(true, true, true))
            .build();
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn.clone(),
                Arc::new(DynamicViewHolder::new(view)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock.clone(),
            )
            .with_upstream_affinity_store(store.clone()),
        );
        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle, &auth, headers.clone(), 1024 * 1024, 16)
                .with_codex_backend(true);
        let pw = gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "generate": false,
                        "store": false,
                        "input": []
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pw.candidates[0].upstream_id, upstream_a);
        gw.assign_connection(pw.turn_id, 1, upstream_a, "oauth-a");
        gw.commit_send_attempt(pw.turn_id);
        gw.sent(pw.turn_id);
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_pw_foreign","status":"in_progress","store":false}}"#,
            ),
        )
        .await
        .unwrap();
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"response.completed","response":{"id":"resp_pw_foreign","status":"completed","store":false}}"#,
            ),
        )
        .await
        .unwrap();

        let mk_foreign_turn = || {
            Bytes::from(
                serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-5.4",
                    "previous_response_id": "resp_pw_foreign",
                    "store": false,
                    "input": [
                        {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                        {"role": "user", "content": "tb"},
                        {"type": "reasoning", "id": "rs_c", "summary": [], "encrypted_content": cipher_c},
                        {"role": "user", "content": "tc"}
                    ]
                })
                .to_string(),
            )
        };

        // Case 1a: A healthy, B & C exhausted -> probes A even though A owns neither B nor C,
        // keeps previous_response_id, strips foreign items (no false 400).
        let d_healthy_a = gw
            .client_message(auth.clone(), mk_foreign_turn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_healthy_a.candidates[0].upstream_id, upstream_a);
        let f_healthy_a: Value = serde_json::from_slice(&d_healthy_a.frame).unwrap();
        assert_eq!(f_healthy_a["previous_response_id"], "resp_pw_foreign");
        assert_eq!(f_healthy_a["input"].as_array().unwrap().len(), 2);
        gw.finish_turn(d_healthy_a.turn_id, None);

        // Case 1b: ALL of A, B, C exhausted -> stays on prewarm_owner A, no false 400.
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        let d_all_exh = gw
            .client_message(auth.clone(), mk_foreign_turn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_all_exh.candidates[0].upstream_id, upstream_a);
        let f_all_exh: Value = serde_json::from_slice(&d_all_exh.frame).unwrap();
        assert_eq!(f_all_exh["previous_response_id"], "resp_pw_foreign");
        assert_eq!(f_all_exh["input"].as_array().unwrap().len(), 2);
        gw.finish_turn(d_all_exh.turn_id, None);

        // Case 1c: A & B exhausted, C healthy -> healthy distinct replacement C triggers 400 previous_response_not_found.
        quota_cache.set_state(upstream_c, 0.1, "allowed");
        let err_c = gw
            .client_message(auth.clone(), mk_foreign_turn())
            .await
            .expect_err("healthy distinct replacement C must trigger previous_response_not_found");
        assert_eq!(err_c.status, 400);
        assert_eq!(err_c.code, "previous_response_not_found");
        gw.close();

        // Part 2: WS FailClosed + unbound ciphertext with A & B exhausted, C healthy stays on B
        // and preserves unbound item instead of stripping everything onto C.
        quota_cache.set_state(upstream_a, 1.0, "rejected");
        quota_cache.set_state(upstream_b, 1.0, "rejected");
        quota_cache.set_state(upstream_c, 0.1, "allowed");
        let fc_view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view.clone())
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(mk_recs(true, true, true))
            .build();
        let fc_lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn.clone(),
                Arc::new(DynamicViewHolder::new(fc_view)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig {
                    unknown_openai_reasoning: UnknownOpenaiReasoningPolicy::FailClosed,
                    ..Default::default()
                },
                clock.clone(),
            )
            .with_upstream_affinity_store(store.clone()),
        );
        let mut gw_fc =
            ResponsesWebSocketGateway::new(fc_lifecycle, &auth, headers.clone(), 1024 * 1024, 16)
                .with_codex_backend(true);
        let d_fc = gw_fc
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [
                            {"type": "reasoning", "id": "rs_a", "summary": [], "encrypted_content": cipher_a},
                            {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                            {"type": "reasoning", "id": "rs_unbound", "summary": [], "encrypted_content": cipher_unbound},
                            {"role": "user", "content": "fc"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_fc.candidates[0].upstream_id, upstream_b);
        let f_fc: Value = serde_json::from_slice(&d_fc.frame).unwrap();
        assert_eq!(f_fc["input"].as_array().unwrap().len(), 4);
        assert_eq!(f_fc["input"][0]["encrypted_content"], cipher_a);
        assert_eq!(f_fc["input"][1]["encrypted_content"], cipher_b);
        assert_eq!(f_fc["input"][2]["encrypted_content"], cipher_unbound);
        gw_fc.close();
    }

    #[tokio::test]
    async fn ws_unpinned_live_429_respects_account_refs_explicit_store_and_pool_capacity() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_routing::FilterPlugin;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused")
            }
        }

        let quota_cache = Arc::new(WsQuotaTestCache::default());
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(4_100_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .unwrap(),
        );
        storage.initialize().await.unwrap();
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-live-failover-guards".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .unwrap();
        let sub_filter: Arc<dyn FilterPlugin> = Arc::new(
            crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
                clock.clone(),
            ),
        );
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![sub_filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let principal_view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                DIRECT_PRINCIPAL.to_owned(),
                (Some(pipeline), DialectCache::Inherit),
            )]),
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", secret.expose().parse().unwrap());
        let auth = crate::authenticate_first(&authn, &headers, &principal_view)
            .await
            .unwrap();

        let api_a = Uuid::parse_str("30000000-0000-0000-0000-000000000821").unwrap();
        let api_b = Uuid::parse_str("30000000-0000-0000-0000-000000000822").unwrap();
        let oauth_b = Uuid::parse_str("30000000-0000-0000-0000-000000000823").unwrap();
        let api_c = Uuid::parse_str("30000000-0000-0000-0000-000000000824").unwrap();
        quota_cache.set_state(oauth_b, 0.1, "allowed");

        let api_rec = |id: Uuid, name: &str| UpstreamRecord {
            id,
            name: name.to_owned(),
            kind: StorageRecordKind::OpenaiApiKey,
            enabled: true,
            ..Default::default()
        };
        let oauth_rec = |id: Uuid, name: &str| UpstreamRecord {
            id,
            name: name.to_owned(),
            kind: StorageRecordKind::OpenaiOauth,
            enabled: true,
            oauth_never_refresh: true,
            ..Default::default()
        };

        // 1. PRRT_kwDOSkbPEM68webY: account-owned `input_file` file_id never fails over across accounts on live 429.
        let file_view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view.clone())
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(vec![api_rec(api_a, "api-a"), api_rec(api_b, "api-b")])
            .build();
        let file_lc = Arc::new(Lifecycle::new_with_dynamic_view(
            authn.clone(),
            Arc::new(DynamicViewHolder::new(file_view)),
            Arc::new(UnusedDispatcher),
            crate::LifecycleConfig::default(),
            clock.clone(),
        ));
        let mut gw_file =
            ResponsesWebSocketGateway::new(file_lc, &auth, headers.clone(), 1024 * 1024, 16);
        let d_file = gw_file
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": false,
                        "input": [{
                            "role": "user",
                            "content": [{"type": "input_file", "file_id": "file-abc123"}]
                        }]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let chosen_file_up = d_file.candidates[0].upstream_id;
        gw_file.connections.insert(1, chosen_file_up);
        gw_file.assign_connection(d_file.turn_id, 1, chosen_file_up, "api");
        gw_file.commit_send_attempt(d_file.turn_id);
        gw_file.sent(d_file.turn_id);
        let res_file = gw_file
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"429"}}"#,
                ),
            )
            .await
            .unwrap();
        assert!(res_file.forward);
        assert!(res_file.dispatches.is_empty());
        gw_file.close();

        // 2a. PRRT_kwDOSkbPEM68wedN: ordinary `store: true` on API-key A with only OAuth B available must NOT downgrade to OAuth B.
        // Without SubscriptionPreferenceFilter, FirstPick keeps `[api_a, oauth_b]` in order.
        let no_sub_pipeline = Arc::new(RouterPipelineCache {
            user_filters: Vec::new(),
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let first_pick_pv = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                DIRECT_PRINCIPAL.to_owned(),
                (Some(no_sub_pipeline), DialectCache::Inherit),
            )]),
        ));
        let store_no_api_view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(first_pick_pv.clone())
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(vec![api_rec(api_a, "api-a"), oauth_rec(oauth_b, "oauth-b")])
            .build();
        let store_no_api_lc = Arc::new(Lifecycle::new_with_dynamic_view(
            authn.clone(),
            Arc::new(DynamicViewHolder::new(store_no_api_view)),
            Arc::new(UnusedDispatcher),
            crate::LifecycleConfig::default(),
            clock.clone(),
        ));
        let mut gw_store_no_api = ResponsesWebSocketGateway::new(
            store_no_api_lc,
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        );
        let d_store_a = gw_store_no_api
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": true,
                        "input": [{"role": "user", "content": "store true ordinary"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_store_a.candidates[0].upstream_id, api_a);
        gw_store_no_api.connections.insert(1, api_a);
        gw_store_no_api.assign_connection(d_store_a.turn_id, 1, api_a, "api-a");
        gw_store_no_api.commit_send_attempt(d_store_a.turn_id);
        gw_store_no_api.sent(d_store_a.turn_id);
        let res_store_no_api = gw_store_no_api
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"429"}}"#,
                ),
            )
            .await
            .unwrap();
        assert!(res_store_no_api.forward);
        assert!(res_store_no_api.dispatches.is_empty());
        gw_store_no_api.close();

        // 2b. With API-key A, OAuth B, API-key C: live 429 on `store: true` from A skips OAuth B and retries ONLY on API-key C.
        let store_with_c_view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(first_pick_pv.clone())
            .subscription_quota_cache(quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(vec![
                api_rec(api_a, "api-a"),
                oauth_rec(oauth_b, "oauth-b"),
                api_rec(api_c, "api-c"),
            ])
            .build();
        let store_with_c_lc = Arc::new(Lifecycle::new_with_dynamic_view(
            authn.clone(),
            Arc::new(DynamicViewHolder::new(store_with_c_view)),
            Arc::new(UnusedDispatcher),
            crate::LifecycleConfig::default(),
            clock.clone(),
        ));
        let mut gw_store_c = ResponsesWebSocketGateway::new(
            store_with_c_lc,
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        );
        let d_store_c = gw_store_c
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "store": true,
                        "input": [{"role": "user", "content": "store true to api-c"}]
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_store_c.candidates[0].upstream_id, api_a);
        gw_store_c.connections.insert(1, api_a);
        gw_store_c.assign_connection(d_store_c.turn_id, 1, api_a, "api-a");
        gw_store_c.commit_send_attempt(d_store_c.turn_id);
        gw_store_c.sent(d_store_c.turn_id);
        let res_store_c = gw_store_c
            .provider_message(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"429"}}"#,
                ),
            )
            .await
            .unwrap();
        assert!(!res_store_c.forward);
        assert_eq!(res_store_c.dispatches.len(), 1);
        assert_eq!(res_store_c.dispatches[0].candidates.len(), 1);
        assert_eq!(res_store_c.dispatches[0].candidates[0].upstream_id, api_c);
        assert!(
            res_store_c.dispatches[0]
                .candidates
                .iter()
                .all(|c| c.is_api_key)
        );
        gw_store_c.close();

        // 3. PRRT_kwDOSkbPEM68vXrv: pending_connects counts toward slot capacity, while coalescable_upstreams permits failover.
        let mk_pool_gw = || async {
            let pool_view = DynamicViewBuilder::new(0)
                .signer_factory(Arc::new(DummySignerFactory))
                .principal_view(first_pick_pv.clone())
                .subscription_quota_cache(quota_cache.clone())
                .subscription_quota_routing_max_staleness_secs(60)
                .upstream_records(vec![api_rec(api_a, "api-a"), api_rec(api_b, "api-b")])
                .build();
            let pool_lc = Arc::new(Lifecycle::new_with_dynamic_view(
                authn.clone(),
                Arc::new(DynamicViewHolder::new(pool_view)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock.clone(),
            ));
            let mut gw =
                ResponsesWebSocketGateway::new(pool_lc, &auth, headers.clone(), 1024 * 1024, 2);
            // Seed a completed owner on conn 1 (`api_a`) so conn 1 is NOT idle.
            let seed = gw
                .client_message(
                    auth.clone(),
                    Bytes::from(
                        serde_json::json!({
                            "type": "response.create",
                            "model": "gpt-5.4",
                            "store": false,
                            "input": [{"role": "user", "content": "busy conn 1"}]
                        })
                        .to_string(),
                    ),
                )
                .await
                .unwrap()
                .unwrap();
            gw.connections.insert(1, api_a);
            gw.assign_connection(seed.turn_id, 1, api_a, "api-a");
            gw.commit_send_attempt(seed.turn_id);
            gw.sent(seed.turn_id);
            gw.provider_message(
                1,
                &Bytes::from_static(br#"{"type":"response.created","response":{"id":"resp_busy_pool","status":"in_progress","store":false}}"#),
            )
            .await
            .unwrap();
            gw.provider_message(
                1,
                &Bytes::from_static(br#"{"type":"response.completed","response":{"id":"resp_busy_pool","status":"completed","store":false}}"#),
            )
            .await
            .unwrap();
            let t2 = gw
                .client_message(
                    auth.clone(),
                    Bytes::from(
                        serde_json::json!({
                            "type": "response.create",
                            "model": "gpt-5.4",
                            "store": false,
                            "input": [{"role": "user", "content": "failover pool check"}]
                        })
                        .to_string(),
                    ),
                )
                .await
                .unwrap()
                .unwrap();
            gw.assign_connection(t2.turn_id, 1, api_a, "api-a");
            gw.commit_send_attempt(t2.turn_id);
            gw.sent(t2.turn_id);
            gw
        };

        // 3a: 1 busy conn + 1 pending_connect (no coalescable api_b) at slot_cap = 2 -> forwards 429.
        let mut gw_pending = mk_pool_gw().await;
        let res_pending = gw_pending
            .provider_message_with_pool(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"429"}}"#,
                ),
                &WsRelayPoolSnapshot {
                    pending_connects: 1,
                    coalescable_upstreams: HashSet::new(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(res_pending.forward);
        assert!(res_pending.dispatches.is_empty());
        gw_pending.close();

        // 3b: 1 busy conn + 1 pending_connect that IS coalescing onto api_b -> suppresses 429 and dispatches to api_b.
        let mut gw_coalesce = mk_pool_gw().await;
        let res_coalesce = gw_coalesce
            .provider_message_with_pool(
                1,
                &Bytes::from_static(
                    br#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"429"}}"#,
                ),
                &WsRelayPoolSnapshot {
                    pending_connects: 1,
                    coalescable_upstreams: HashSet::from([api_b]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!res_coalesce.forward);
        assert_eq!(res_coalesce.dispatches.len(), 1);
        assert_eq!(res_coalesce.dispatches[0].candidates[0].upstream_id, api_b);
        gw_coalesce.close();
    }

    #[tokio::test]
    async fn ws_public_prewarm_multi_owner_keeps_conflict_error() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_routing::FilterPlugin;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused")
            }
        }

        let quota_cache = Arc::new(WsQuotaTestCache::default());
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(4_100_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .unwrap(),
        );
        storage.initialize().await.unwrap();
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-public-prewarm-multi-owner".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .unwrap();
        let api_a = Uuid::parse_str("30000000-0000-0000-0000-000000000901").unwrap();
        let api_b = Uuid::parse_str("30000000-0000-0000-0000-000000000902").unwrap();
        let sub_filter: Arc<dyn FilterPlugin> = Arc::new(
            crate::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
                clock.clone(),
            ),
        );
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![sub_filter],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let principal_view = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                DIRECT_PRINCIPAL.to_owned(),
                (Some(pipeline), DialectCache::Inherit),
            )]),
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", secret.expose().parse().unwrap());
        let auth = crate::authenticate_first(&authn, &headers, &principal_view)
            .await
            .unwrap();

        let store = Arc::new(PrewarmAffinityStore::default());
        let cipher_a = "gAAAAAB_pub_pw_a";
        let cipher_b = "gAAAAAB_pub_pw_b";
        for (cipher, owner) in [(cipher_a, api_a), (cipher_b, api_b)] {
            let key = UpstreamAffinityKey {
                principal_id: auth.principal_id().to_owned(),
                provider: "openai".to_owned(),
                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: <sha2::Sha256 as sha2::Digest>::digest(cipher.as_bytes()).into(),
            };
            store.bindings.lock().unwrap().insert(
                key.clone(),
                cc_lb_storage_api::upstream_affinity::UpstreamAffinityBinding {
                    key,
                    upstream_id: owner,
                    owner_epoch: 0,
                    observed_at_unix_secs: 4_100_000_000,
                    expires_at_unix_secs: None,
                },
            );
        }
        quota_cache.set_state(api_a, 0.1, "allowed");
        quota_cache.set_state(api_b, 0.1, "allowed");
        let view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache)
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(vec![
                UpstreamRecord {
                    id: api_a,
                    name: "api-a".to_owned(),
                    kind: StorageRecordKind::OpenaiApiKey,
                    enabled: true,
                    ..Default::default()
                },
                UpstreamRecord {
                    id: api_b,
                    name: "api-b".to_owned(),
                    kind: StorageRecordKind::OpenaiApiKey,
                    enabled: true,
                    ..Default::default()
                },
            ])
            .build();
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                Arc::new(DynamicViewHolder::new(view)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock,
            )
            .with_upstream_affinity_store(store),
        );

        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1024 * 1024, 16);
        let prewarm = gw
            .client_message(
                auth.clone(),
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "generate": false,
                        "store": false,
                        "input": []
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(prewarm.candidates[0].upstream_id, api_a);
        gw.assign_connection(prewarm.turn_id, 1, api_a, "api-a");
        gw.commit_send_attempt(prewarm.turn_id);
        gw.sent(prewarm.turn_id);
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_pub_pw","status":"in_progress","store":false}}"#,
            ),
        )
        .await
        .unwrap();
        gw.provider_message(
            1,
            &Bytes::from_static(
                br#"{"type":"response.completed","response":{"id":"resp_pub_pw","status":"completed","store":false}}"#,
            ),
        )
        .await
        .unwrap();

        let err = gw
            .client_message(
                auth,
                Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "previous_response_id": "resp_pub_pw",
                        "store": false,
                        "input": [
                            {"type": "reasoning", "id": "rs_a", "summary": [], "encrypted_content": cipher_a},
                            {"role": "user", "content": "t1"},
                            {"type": "reasoning", "id": "rs_b", "summary": [], "encrypted_content": cipher_b},
                            {"role": "user", "content": "t2"}
                        ]
                    })
                    .to_string(),
                ),
            )
            .await
            .expect_err("public WS PrewarmResponse multi-owner conflict must keep upstream_affinity_unavailable");
        assert_eq!(err.status, 400);
        assert_eq!(err.code, error_codes::UPSTREAM_AFFINITY_UNAVAILABLE);
        gw.close();
    }

    #[tokio::test]
    async fn ws_suppressed_failover_error_budget_drop_and_opcode() {
        struct DropTransformDialect;

        impl cc_lb_upstream::UpstreamDialect for DropTransformDialect {
            fn shape(
                &self,
                _context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                _builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                unreachable!("not shaping request")
            }

            fn sse_event_transform_hook(
                &self,
            ) -> Option<&dyn cc_lb_upstream::SseEventTransformHook> {
                Some(self)
            }
        }

        impl cc_lb_upstream::SseEventTransformHook for DropTransformDialect {
            fn transform_sse_event(
                &self,
                _request: cc_lb_upstream::TransformSseEventRequest,
            ) -> Result<TransformSseEventResult, cc_lb_upstream::ResponseTransformError>
            {
                Ok(TransformSseEventResult::Drop)
            }
        }

        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, _store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");

        let req = Bytes::from_static(
            br#"{"type":"response.create","model":"gpt-5.4","store":false,"input":[{"role":"user","content":"budget check"}]}"#,
        );
        let error_frame = Bytes::from(
            serde_json::json!({
                "type": "error",
                "error": {
                    "type": "rate_limit_error",
                    "code": "rate_limit_exceeded",
                    "message": format!("quota exhausted {}", "X".repeat(256)),
                }
            })
            .to_string(),
        );
        let pool = WsRelayPoolSnapshot::default();

        // Part A: Suppressed failover error charges `used_bytes` + `turn.charged_bytes`
        // and releases on both `mark_failover_replacement_dialed` and `commit_send_attempt`,
        // while tightening `byte_cap` below `used_bytes + suppressed_bytes` declines failover
        // and forwards the original error frame.
        let mut gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d1 = gw
            .client_message(auth.clone(), req.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d1.candidates[0].upstream_id, upstream_a);
        let used_before = gw.used_bytes;
        let charge_before = gw.turns[&d1.turn_id].charged_bytes;
        gw.assign_connection(d1.turn_id, 1, upstream_a, "oauth-a");
        gw.commit_send_attempt(d1.turn_id);
        gw.sent(d1.turn_id);

        let res1 = gw
            .provider_message_with_pool_and_opcode(1, &error_frame, false, &pool)
            .await
            .unwrap();
        assert!(!res1.forward);
        assert_eq!(res1.dispatches.len(), 1);
        let suppressed_charge = gw.used_bytes.checked_sub(used_before).expect("charged");
        assert!(suppressed_charge > error_frame.len());
        assert_eq!(
            gw.turns[&d1.turn_id].charged_bytes,
            charge_before + suppressed_charge
        );
        assert_eq!(
            gw.turns[&d1.turn_id]
                .suppressed_failover_error
                .as_ref()
                .and_then(|s| s.error.raw_provider_frames()),
            Some(
                [WebSocketWireFrame {
                    bytes: error_frame.clone(),
                    text: false,
                }]
                .as_slice()
            )
        );

        gw.mark_failover_replacement_dialed(d1.turn_id);
        assert!(gw.turns[&d1.turn_id].suppressed_failover_error.is_none());
        assert_eq!(gw.used_bytes, used_before);
        assert_eq!(gw.turns[&d1.turn_id].charged_bytes, charge_before);
        gw.finish_turn(d1.turn_id, None);
        gw.prune_empty_lanes();
        assert_eq!(gw.used_bytes, 0);

        // Verify `commit_send_attempt` releases suppressed bytes immediately when reusing a socket
        // without calling `mark_failover_replacement_dialed`.
        let (
            lifecycle_commit,
            auth_commit,
            headers_commit,
            commit_a,
            commit_b,
            commit_quota,
            _commit_store,
        ) = setup_codex_ws_quota_fixture(
            cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
        )
        .await;
        commit_quota.set_state(commit_a, 0.05, "allowed");
        commit_quota.set_state(commit_b, 0.1, "allowed");
        let mut gw_commit = ResponsesWebSocketGateway::new(
            lifecycle_commit,
            &auth_commit,
            headers_commit,
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d_commit = gw_commit
            .client_message(auth_commit.clone(), req.clone())
            .await
            .unwrap()
            .unwrap();
        let commit_used_before = gw_commit.used_bytes;
        let commit_charge_before = gw_commit.turns[&d_commit.turn_id].charged_bytes;
        gw_commit.assign_connection(d_commit.turn_id, 1, commit_a, "oauth-a");
        gw_commit.commit_send_attempt(d_commit.turn_id);
        gw_commit.sent(d_commit.turn_id);

        let commit_res = gw_commit
            .provider_message_with_pool_and_opcode(1, &error_frame, true, &pool)
            .await
            .unwrap();
        assert!(!commit_res.forward);
        assert_eq!(commit_res.dispatches.len(), 1);
        assert_eq!(gw_commit.used_bytes, commit_used_before + suppressed_charge);
        assert_eq!(
            gw_commit.turns[&d_commit.turn_id].charged_bytes,
            commit_charge_before + suppressed_charge
        );
        assert!(
            gw_commit.turns[&d_commit.turn_id]
                .suppressed_failover_error
                .is_some()
        );

        gw_commit.assign_connection(d_commit.turn_id, 2, commit_b, "oauth-b");
        gw_commit.commit_send_attempt(d_commit.turn_id);
        assert_eq!(gw_commit.used_bytes, commit_used_before);
        assert_eq!(
            gw_commit.turns[&d_commit.turn_id].charged_bytes,
            commit_charge_before
        );
        assert!(
            gw_commit.turns[&d_commit.turn_id]
                .suppressed_failover_error
                .is_none()
        );
        gw_commit.finish_turn(d_commit.turn_id, None);
        gw_commit.prune_empty_lanes();
        assert_eq!(gw_commit.used_bytes, 0);
        gw_commit.close();

        // With `byte_cap` 1 byte below `used_before + suppressed_charge`, failover is rejected
        // and the original 429 error frame is forwarded directly instead of suppressed.
        let (lifecycle_cap, auth_cap, headers_cap, cap_a, cap_b, cap_quota, _cap_store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        cap_quota.set_state(cap_a, 0.05, "allowed");
        cap_quota.set_state(cap_b, 0.1, "allowed");
        let mut gw_cap =
            ResponsesWebSocketGateway::new(lifecycle_cap, &auth_cap, headers_cap, 1024 * 1024, 16)
                .with_codex_backend(true);
        let d_cap = gw_cap
            .client_message(auth_cap.clone(), req.clone())
            .await
            .unwrap()
            .unwrap();
        gw_cap.assign_connection(d_cap.turn_id, 1, cap_a, "oauth-a");
        gw_cap.commit_send_attempt(d_cap.turn_id);
        gw_cap.sent(d_cap.turn_id);
        gw_cap.byte_cap = gw_cap.used_bytes + suppressed_charge - 1;
        let cap_res = gw_cap
            .provider_message_with_pool_and_opcode(1, &error_frame, true, &pool)
            .await
            .unwrap();
        assert!(cap_res.forward);
        assert!(cap_res.dispatches.is_empty());
        assert!(gw_cap.turns.is_empty());
        assert_eq!(gw_cap.used_bytes, 0);
        gw_cap.close();

        // Part B: `TransformSseEventResult::Drop` preserves empty `raw_provider_frames`
        // across uncommitted failover restoration, releases `plugin_request` bytes on
        // failover, and settles `used_bytes` to zero when restoration fails.
        let (lifecycle_drop, auth_drop, headers_drop, drop_a, drop_b, drop_quota, _drop_store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        drop_quota.set_state(drop_a, 0.05, "allowed");
        drop_quota.set_state(drop_b, 0.1, "allowed");
        let mut gw_drop = ResponsesWebSocketGateway::new(
            lifecycle_drop,
            &auth_drop,
            headers_drop,
            1024 * 1024,
            16,
        )
        .with_codex_backend(true);
        let d_drop = gw_drop
            .client_message(auth_drop.clone(), req)
            .await
            .unwrap()
            .unwrap();
        gw_drop.assign_connection(d_drop.turn_id, 1, drop_a, "oauth-a");
        let plugin_req_bytes = Bytes::from_static(b"plugin-req");
        let extra_plugin_charge = plugin_req_bytes.len();
        if let Some(turn) = gw_drop.turns.get_mut(&d_drop.turn_id) {
            gw_drop.used_bytes = gw_drop.used_bytes.saturating_add(extra_plugin_charge);
            turn.charged_bytes = turn.charged_bytes.saturating_add(extra_plugin_charge);
            turn.plugin_request = Some((
                drop_a,
                WebSocketPluginRequest {
                    frame: plugin_req_bytes,
                    headers: HeaderMap::new(),
                    provenance_headers: HeaderMap::new(),
                    context: ResponseTransformContext {
                        principal: cc_lb_domain::Principal {
                            id: auth_drop.principal_id().to_owned(),
                            kind: cc_lb_domain::PrincipalKind::InternalKey,
                        },
                        upstream: cc_lb_domain::Upstream::OpenaiDirect { base_url: None },
                        request_method: http::Method::POST,
                        request_path: "/v1/responses".to_owned(),
                        dialect: Arc::new(DropTransformDialect),
                        gemini_oauth: false,
                        vertex: false,
                        codex_backend: true,
                        vertex_location: None,
                        bypass_plugin_response_transform: false,
                    },
                    oauth_compat: false,
                    echo_metadata: None,
                    sent_service_tier: None,
                },
            ));
        }
        gw_drop.commit_send_attempt(d_drop.turn_id);
        gw_drop.sent(d_drop.turn_id);

        let drop_res = gw_drop
            .provider_message_with_pool_and_opcode(1, &error_frame, false, &pool)
            .await
            .unwrap();
        assert!(!drop_res.forward);
        assert!(drop_res.frames.is_none());
        assert_eq!(drop_res.dispatches.len(), 1);
        assert_eq!(
            gw_drop.turns[&d_drop.turn_id]
                .suppressed_failover_error
                .as_ref()
                .and_then(|s| s.error.raw_provider_frames()),
            Some(&[][..])
        );
        assert!(gw_drop.turns[&d_drop.turn_id].plugin_request.is_none());

        let (ready, restored) = gw_drop
            .fail_dispatch_with_recovery_and_pool(
                d_drop.turn_id,
                Some(drop_b),
                &WebSocketError::new(502, "upstream_unavailable", "breaker open"),
                &pool,
            )
            .await;
        assert!(ready.is_empty());
        let restored = restored.expect("restored dropped 429 error");
        assert_eq!(restored.raw_provider_frames(), Some(&[][..]));
        assert!(gw_drop.turns.is_empty());
        assert_eq!(gw_drop.used_bytes, 0);
        gw_drop.close();
        gw.close();
    }

    #[tokio::test]
    async fn oauth_ws_resolves_sent_service_tier_while_api_key_keeps_upstream_tier() {
        use cc_lb_control::RequestEventBus;

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);

        for (label, is_oauth, req_tier, upstream_tier, expected_tier) in [
            (
                "oauth-priority",
                true,
                Some("priority"),
                "default",
                "priority",
            ),
            (
                "oauth-ultrafast",
                true,
                Some("ultrafast"),
                "default",
                "ultrafast",
            ),
            ("oauth-default", true, Some("default"), "default", "default"),
            (
                "oauth-coerced-flex",
                true,
                Some("flex"),
                "default",
                "default",
            ),
            (
                "apikey-upstream-wins",
                false,
                Some("priority"),
                "default",
                "default",
            ),
        ] {
            let obs = LifecycleContext::new(label.to_owned(), bus.clone(), &clock);
            obs.mark_authn_reached();
            let event_id = obs.event_id().to_owned();

            let mut gw = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            let upstream_id = Uuid::new_v4();
            gw.connection_oauth.insert(1, is_oauth);
            gw.connections.insert(1, upstream_id);
            gw.connection_lanes.insert(1, None);
            let mut turn =
                make_synthetic_turn(&fixture, Some(obs), None, true, is_oauth, Some(false), None);
            turn.upstream_id = Some(upstream_id);
            let sent_for_turn = if is_oauth && req_tier == Some("flex") {
                Some("default".to_owned())
            } else {
                req_tier.map(str::to_owned)
            };
            turn.body = Arc::new(match req_tier {
                Some(tier) => {
                    serde_json::json!({ "type": "response.create", "model": "gpt-test", "service_tier": tier })
                }
                None => serde_json::json!({ "type": "response.create", "model": "gpt-test" }),
            });
            turn.sent_service_tier = sent_for_turn;
            turn.candidate_oauth.insert(upstream_id, is_oauth);
            gw.turns.insert(1, turn);
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );

            let created = Bytes::from(
                serde_json::json!({
                    "type": "response.created",
                    "response": { "id": format!("resp_{label}"), "object": "response", "status": "in_progress", "store": false, "service_tier": "auto" }
                })
                .to_string(),
            );
            let completed = Bytes::from(
                serde_json::json!({
                    "type": "response.completed",
                    "response": {
                        "id": format!("resp_{label}"),
                        "object": "response",
                        "status": "completed",
                        "store": false,
                        "service_tier": upstream_tier,
                        "usage": { "input_tokens": 10, "output_tokens": 5, "total_tokens": 15 }
                    }
                })
                .to_string(),
            );
            let pool = WsRelayPoolSnapshot::default();
            let r1 = gw
                .provider_message_with_pool_and_opcode(1, &created, false, &pool)
                .await
                .unwrap();
            assert!(r1.forward);
            let r2 = gw
                .provider_message_with_pool_and_opcode(1, &completed, false, &pool)
                .await
                .unwrap();
            assert!(r2.forward);
            // Forwarded payload to the client remains untouched (`frames: None` retains raw frame).
            assert!(r2.frames.is_none(), "case={label}");
            gw.close();

            let mut observed_tier = None;
            while let Ok(ev) = events.try_recv() {
                if let LifecycleEvent::UsageObserved {
                    event_id: ev_id,
                    usage,
                    ..
                } = ev
                    && ev_id == event_id
                {
                    observed_tier = usage.service_tier;
                }
            }
            assert_eq!(
                observed_tier.as_deref(),
                Some(expected_tier),
                "case={label}"
            );
        }
    }

    #[tokio::test]
    async fn oauth_ws_retains_shaped_tier_omission_across_parked_pending_error_settlement() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, ShapePluginCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_control::event_bus::{InMemoryBus, RequestEventBus};

        struct StripServiceTierDialect;
        impl cc_lb_upstream::UpstreamDialect for StripServiceTierDialect {
            fn shape(
                &self,
                context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                let mut body: Value = serde_json::from_slice(&context.body_bytes).map_err(|e| {
                    cc_lb_upstream::DialectError::UnsupportedRequest {
                        reason: e.to_string(),
                    }
                })?;
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("service_tier");
                }
                let stripped = Bytes::from(serde_json::to_vec(&body).map_err(|e| {
                    cc_lb_upstream::DialectError::UnsupportedRequest {
                        reason: e.to_string(),
                    }
                })?);
                let url = url::Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("valid test URL");
                Ok(builder.shaped_request(
                    url,
                    context.method.clone(),
                    context.downstream_headers.clone(),
                    stripped,
                ))
            }
        }
        struct UnusedWsDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedWsDispatcher {
            async fn dispatch(
                &self,
                _request: cc_lb_upstream::SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("websocket test does not dispatch HTTP")
            }
        }

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage.clone()));
        let (_rec, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-shaped-omission".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("create test key");
        let upstream_id = Uuid::new_v4();
        let record = cc_lb_storage_api::upstream::UpstreamRecord {
            id: upstream_id,
            name: "oauth-shaped-ws".to_owned(),
            kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth,
            enabled: true,
            base_url: Some(
                url::Url::parse("https://chatgpt.com/backend-api/codex").expect("valid test URL"),
            ),
            ..Default::default()
        };

        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (
                None,
                DialectCache::Explicit(ShapePluginCache {
                    dialect: Arc::new(StripServiceTierDialect),
                }),
            ),
        );
        let pview = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("authenticate");
        let bus = Arc::new(InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(UnusedSignerFactory))
            .principal_view(pview)
            .upstream_records(vec![record])
            .build();
        let lifecycle_bus: Arc<dyn RequestEventBus> = bus.clone();
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                Arc::new(DynamicViewHolder::new(dynamic)),
                Arc::new(UnusedWsDispatcher),
                crate::LifecycleConfig::default(),
                clock.clone(),
            )
            .with_event_bus(lifecycle_bus.clone()),
        );

        let obs = LifecycleContext::new(
            "ws-shaped-omission-evt".to_owned(),
            lifecycle_bus,
            &(clock as cc_lb_clock::ClockHandle),
        );
        obs.mark_authn_reached();
        let event_id = obs.event_id().to_owned();

        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle.clone(), &auth, HeaderMap::new(), 65_536, 8);
        gw.connection_oauth.insert(1, true);
        gw.connections.insert(1, upstream_id);
        gw.connection_lanes.insert(1, None);
        let mut turn = Turn {
            body: Arc::new(serde_json::json!({
                "type": "response.create",
                "model": "gpt-test",
                "service_tier": "priority"
            })),
            frame: Bytes::from_static(
                br#"{"type":"response.create","model":"gpt-test","service_tier":"priority"}"#,
            ),
            upstream_id: Some(upstream_id),
            connection_id: Some(1),
            sent: true,
            attempted: true,
            attempt_num: 1,
            sent_service_tier: Some("priority".to_owned()),
            ..make_synthetic_turn(
                &DirectAccountingFixture::new().await,
                Some(obs),
                None,
                true,
                true,
                Some(false),
                None,
            )
        };
        turn.candidate_oauth.insert(upstream_id, true);
        gw.turns.insert(1, turn);
        gw.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );

        gw.prepare_plugin_request(1, upstream_id)
            .expect("shape strips service_tier");
        assert_eq!(gw.turns[&1].sent_service_tier(), None);

        let pool = WsRelayPoolSnapshot::default();
        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_parked_omit","object":"response","status":"in_progress","store":false,"service_tier":"auto"}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
            .await
            .unwrap();
        let err_frame = Bytes::from_static(
            br#"{"type":"error","error":{"type":"server_error","code":"upstream_error","message":"boom"}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &err_frame, false, &pool)
            .await
            .unwrap();
        assert!(gw.pending_error_terminals.contains_key("resp_parked_omit"));
        assert_eq!(
            gw.pending_error_terminals["resp_parked_omit"]
                .turn
                .sent_service_tier(),
            None,
            "park_pending_error_terminal clearing request.frame must keep shaped None omission"
        );

        let delayed_failed = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_parked_omit","object":"response","status":"failed","store":false,"service_tier":"default","error":{"code":"upstream_error","message":"boom"},"usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15}}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &delayed_failed, false, &pool)
            .await
            .unwrap();
        gw.close();

        let mut observed_tier = None;
        while let Ok(ev) = events.try_recv() {
            if let LifecycleEvent::UsageObserved {
                event_id: ev_id,
                usage,
                ..
            } = ev
                && ev_id == event_id
            {
                observed_tier = usage.service_tier;
            }
        }
        assert_eq!(
            observed_tier.as_deref(),
            Some("default"),
            "delayed settlement must keep backend default instead of reverting to stripped ingress priority"
        );
    }

    #[tokio::test]
    async fn oauth_ws_steer_successor_leaves_sent_tier_unset_unless_control_specifies_one() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, ShapePluginCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_control::event_bus::{InMemoryBus, RequestEventBus};
        use cc_lb_domain::{Principal, Upstream};
        use cc_lb_upstream::{
            DialectError, DialectShapeContext, ShapedRequest, ShapedRequestBuilder, UpstreamDialect,
        };

        struct SteerTierDialect {
            replacement: Option<&'static str>,
        }
        impl UpstreamDialect for SteerTierDialect {
            fn shape(
                &self,
                context: &DialectShapeContext,
                _upstream: &Upstream,
                _principal: &Principal,
                builder: &mut ShapedRequestBuilder,
            ) -> Result<ShapedRequest, DialectError> {
                let mut body: Value = serde_json::from_slice(&context.body_bytes).map_err(|e| {
                    DialectError::UnsupportedRequest {
                        reason: e.to_string(),
                    }
                })?;
                if let Some(obj) = body.as_object_mut() {
                    match self.replacement {
                        Some(tier) => {
                            obj.insert("service_tier".to_owned(), Value::String(tier.to_owned()));
                        }
                        None => {
                            obj.remove("service_tier");
                        }
                    }
                }
                let rewritten = Bytes::from(serde_json::to_vec(&body).map_err(|e| {
                    DialectError::UnsupportedRequest {
                        reason: e.to_string(),
                    }
                })?);
                let url = url::Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("valid test URL");
                Ok(builder.shaped_request(
                    url,
                    context.method.clone(),
                    context.downstream_headers.clone(),
                    rewritten,
                ))
            }
        }
        struct UnusedWsDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedWsDispatcher {
            async fn dispatch(
                &self,
                _request: cc_lb_upstream::SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("websocket test does not dispatch HTTP")
            }
        }

        for (case, parent_replacement, steer_tier, child_upstream_tier, expected_child_tier) in [
            (
                "no_steer_tier_child_default",
                Some("priority"),
                None,
                "default",
                "default",
            ),
            (
                "no_steer_tier_child_measured_priority",
                Some("priority"),
                None,
                "priority",
                "priority",
            ),
            (
                "explicit_steer_tier_priority_child_default",
                Some("default"),
                Some("priority"),
                "default",
                "priority",
            ),
        ] {
            let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
            let storage = Arc::new(
                cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                    .await
                    .expect("open in-memory db"),
            );
            storage.initialize().await.expect("migrate db");
            let keys = Arc::new(KeyStore::new(storage.clone()));
            let (_rec, secret) = keys
                .create(
                    DIRECT_PRINCIPAL,
                    CreateParams {
                        label: format!("ws-steer-{case}"),
                        description: None,
                        expires_at_unix_secs: None,
                        limit_overrides: Vec::new(),
                    },
                )
                .await
                .expect("create test key");
            let upstream_id = Uuid::new_v4();
            let record = cc_lb_storage_api::upstream::UpstreamRecord {
                id: upstream_id,
                name: format!("oauth-steer-{case}"),
                kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth,
                enabled: true,
                base_url: Some(
                    url::Url::parse("https://chatgpt.com/backend-api/codex")
                        .expect("valid test URL"),
                ),
                ..Default::default()
            };

            let mut chains = HashMap::new();
            chains.insert(
                DIRECT_PRINCIPAL.to_owned(),
                (
                    None,
                    DialectCache::Explicit(ShapePluginCache {
                        dialect: Arc::new(SteerTierDialect {
                            replacement: parent_replacement,
                        }),
                    }),
                ),
            );
            let pview = Arc::new(PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains,
            ));
            let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-api-key",
                secret.expose().parse().expect("valid auth header"),
            );
            let auth = crate::authenticate_first(&authn, &headers, &pview)
                .await
                .expect("authenticate");
            let bus = Arc::new(InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let dynamic = DynamicViewBuilder::new(0)
                .signer_factory(Arc::new(UnusedSignerFactory))
                .principal_view(pview)
                .upstream_records(vec![record])
                .build();
            let lifecycle_bus: Arc<dyn RequestEventBus> = bus.clone();
            let lifecycle = Arc::new(
                Lifecycle::new_with_dynamic_view(
                    authn,
                    Arc::new(DynamicViewHolder::new(dynamic)),
                    Arc::new(UnusedWsDispatcher),
                    crate::LifecycleConfig::default(),
                    clock.clone(),
                )
                .with_event_bus(lifecycle_bus.clone()),
            );

            let mut gw = ResponsesWebSocketGateway::new(
                lifecycle.clone(),
                &auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            gw.connection_oauth.insert(1, true);
            gw.connections.insert(1, upstream_id);
            gw.connection_lanes.insert(1, None);
            let parent_obs = LifecycleContext::new(
                format!("ws-steer-parent-{case}"),
                lifecycle_bus.clone(),
                &(clock.clone() as cc_lb_clock::ClockHandle),
            );
            parent_obs.mark_authn_reached();
            let mut parent_turn = Turn {
                body: Arc::new(serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-test",
                    "service_tier": parent_replacement.unwrap_or("default")
                })),
                frame: Bytes::from_static(
                    br#"{"type":"response.create","model":"gpt-test","service_tier":"priority"}"#,
                ),
                upstream_id: Some(upstream_id),
                connection_id: Some(1),
                sent: true,
                attempted: true,
                attempt_num: 1,
                sent_service_tier: parent_replacement.map(str::to_owned),
                ..make_synthetic_turn(
                    &DirectAccountingFixture::new().await,
                    Some(parent_obs),
                    None,
                    true,
                    true,
                    Some(false),
                    None,
                )
            };
            parent_turn.candidate_oauth.insert(upstream_id, true);
            gw.turns.insert(1, parent_turn);
            gw.next_turn_id = 1;
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );

            gw.prepare_plugin_request(1, upstream_id)
                .expect("shape parent turn");
            let pool = WsRelayPoolSnapshot::default();
            let parent_id = format!("resp_steer_parent_{case}");
            let parent_created = Bytes::from(
                serde_json::json!({
                    "type": "response.created",
                    "response": { "id": parent_id, "object": "response", "status": "in_progress", "store": false, "service_tier": "auto" }
                })
                .to_string(),
            );
            gw.provider_message_with_pool_and_opcode(1, &parent_created, false, &pool)
                .await
                .unwrap();

            let mut steer_json = serde_json::json!({
                "type": "response.steer",
                "previous_response_id": parent_id,
                "input": "steer update"
            });
            if let Some(tier) = steer_tier {
                steer_json
                    .as_object_mut()
                    .expect("steer json object")
                    .insert("service_tier".to_owned(), serde_json::json!(tier));
            }
            let steer_frame = Bytes::from(steer_json.to_string());
            let steer_dispatch = gw
                .client_message(auth.clone(), steer_frame)
                .await
                .expect("admit steer")
                .expect("steer dispatch");
            let steer_event_id = gw.turns[&steer_dispatch.turn_id]
                .prepared
                .observer
                .as_ref()
                .expect("steer turn has observer")
                .event_id()
                .to_owned();
            let _ = gw.frame_for_send(&steer_dispatch).expect("steer frame");
            gw.turns.get_mut(&steer_dispatch.turn_id).unwrap().sent = true;

            let parent_incomplete = Bytes::from(
                serde_json::json!({
                    "type": "response.incomplete",
                    "response": {
                        "id": parent_id,
                        "object": "response",
                        "status": "incomplete",
                        "store": false,
                        "service_tier": "default",
                        "incomplete_details": { "reason": "steered" },
                        "usage": { "input_tokens": 5, "output_tokens": 2, "total_tokens": 7 }
                    }
                })
                .to_string(),
            );
            gw.provider_message_with_pool_and_opcode(1, &parent_incomplete, false, &pool)
                .await
                .unwrap();

            let child_id = format!("resp_steer_child_{case}");
            let child_created = Bytes::from(
                serde_json::json!({
                    "type": "response.created",
                    "response": { "id": child_id, "previous_response_id": parent_id, "object": "response", "status": "in_progress", "store": false, "service_tier": "auto" }
                })
                .to_string(),
            );
            gw.provider_message_with_pool_and_opcode(1, &child_created, false, &pool)
                .await
                .unwrap();

            let child_completed = Bytes::from(
                serde_json::json!({
                    "type": "response.completed",
                    "response": {
                        "id": child_id,
                        "object": "response",
                        "status": "completed",
                        "store": false,
                        "service_tier": child_upstream_tier,
                        "usage": { "input_tokens": 10, "output_tokens": 5, "total_tokens": 15 }
                    }
                })
                .to_string(),
            );
            gw.provider_message_with_pool_and_opcode(1, &child_completed, false, &pool)
                .await
                .unwrap();
            gw.close();

            let mut observed_tier = None;
            while let Ok(ev) = events.try_recv() {
                if let LifecycleEvent::UsageObserved {
                    event_id: ev_id,
                    usage,
                    ..
                } = ev
                    && ev_id == steer_event_id
                {
                    observed_tier = usage.service_tier;
                }
            }
            assert_eq!(
                observed_tier.as_deref(),
                Some(expected_child_tier),
                "case={case}: steering successor must not fabricate parent tier when steer control omits service_tier"
            );
        }
    }

    #[tokio::test]
    async fn oauth_ws_preserves_measured_priority_across_later_default_completed_frame() {
        use cc_lb_control::RequestEventBus;

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let upstream_id = Uuid::new_v4();
        let mut gw = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            HeaderMap::new(),
            65_536,
            8,
        );
        gw.connection_oauth.insert(1, true);
        gw.connections.insert(1, upstream_id);
        gw.connection_lanes.insert(1, None);
        let obs = LifecycleContext::new("ws-measured-priority-evt".to_owned(), bus, &clock);
        obs.mark_authn_reached();
        let event_id = obs.event_id().to_owned();
        let mut turn = Turn {
            body: Arc::new(serde_json::json!({
                "type": "response.create",
                "model": "gpt-test",
                "service_tier": "default"
            })),
            frame: Bytes::from_static(
                br#"{"type":"response.create","model":"gpt-test","service_tier":"default"}"#,
            ),
            upstream_id: Some(upstream_id),
            connection_id: Some(1),
            sent: true,
            attempted: true,
            attempt_num: 1,
            sent_service_tier: Some("default".to_owned()),
            ..make_synthetic_turn(&fixture, Some(obs), None, true, true, Some(false), None)
        };
        turn.candidate_oauth.insert(upstream_id, true);
        gw.turns.insert(1, turn);
        gw.next_turn_id = 1;
        gw.lanes.insert(
            None,
            Lane {
                active: Some(1),
                ..Default::default()
            },
        );

        let pool = WsRelayPoolSnapshot::default();
        for payload in [
            serde_json::json!({
                "type": "response.created",
                "response": { "id": "resp_measured_prio", "object": "response", "status": "in_progress", "store": false, "service_tier": "auto" }
            }),
            serde_json::json!({
                "type": "response.in_progress",
                "response": {
                    "id": "resp_measured_prio",
                    "object": "response",
                    "status": "in_progress",
                    "store": false,
                    "service_tier": "priority",
                    "usage": { "input_tokens": 10, "output_tokens": 2, "total_tokens": 12 }
                }
            }),
            serde_json::json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_measured_prio",
                    "object": "response",
                    "status": "completed",
                    "store": false,
                    "service_tier": "default",
                    "usage": { "input_tokens": 10, "output_tokens": 8, "total_tokens": 18 }
                }
            }),
        ] {
            let frame = Bytes::from(payload.to_string());
            gw.provider_message_with_pool_and_opcode(1, &frame, false, &pool)
                .await
                .unwrap();
        }
        gw.close();

        let mut observed_tier = None;
        while let Ok(ev) = events.try_recv() {
            if let LifecycleEvent::UsageObserved {
                event_id: ev_id,
                usage,
                ..
            } = ev
                && ev_id == event_id
            {
                observed_tier = usage.service_tier;
            }
        }
        assert_eq!(
            observed_tier.as_deref(),
            Some("priority"),
            "earlier measured priority tier must survive later OAuth default placeholder frame"
        );
    }

    #[tokio::test]
    async fn oauth_ws_envelope_priority_overrides_nested_default_in_same_frame() {
        use cc_lb_control::RequestEventBus;

        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);

        for (label, is_oauth, expected_tier) in [
            ("oauth-same-frame", true, "priority"),
            ("apikey-same-frame", false, "priority"),
        ] {
            let upstream_id = Uuid::new_v4();
            let mut gw = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            gw.connection_oauth.insert(1, is_oauth);
            gw.connections.insert(1, upstream_id);
            gw.connection_lanes.insert(1, None);
            let obs = LifecycleContext::new(label.to_owned(), bus.clone(), &clock);
            obs.mark_authn_reached();
            let event_id = obs.event_id().to_owned();
            let mut turn = Turn {
                body: Arc::new(serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-test"
                })),
                frame: Bytes::from_static(br#"{"type":"response.create","model":"gpt-test"}"#),
                upstream_id: Some(upstream_id),
                connection_id: Some(1),
                sent: true,
                attempted: true,
                attempt_num: 1,
                sent_service_tier: None,
                ..make_synthetic_turn(&fixture, Some(obs), None, true, is_oauth, Some(false), None)
            };
            turn.candidate_oauth.insert(upstream_id, is_oauth);
            gw.turns.insert(1, turn);
            gw.next_turn_id = 1;
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );

            let pool = WsRelayPoolSnapshot::default();
            let resp_id = format!("resp_same_{label}");
            let created = Bytes::from(
                serde_json::json!({
                    "type": "response.created",
                    "response": { "id": resp_id, "object": "response", "status": "in_progress", "store": false }
                })
                .to_string(),
            );
            let completed = Bytes::from(
                serde_json::json!({
                    "type": "response.completed",
                    "response": {
                        "id": resp_id,
                        "object": "response",
                        "status": "completed",
                        "store": false,
                        "service_tier": "priority",
                        "usage": { "input_tokens": 10, "output_tokens": 5, "total_tokens": 15, "service_tier": "default" }
                    }
                })
                .to_string(),
            );
            gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
                .await
                .unwrap();
            gw.provider_message_with_pool_and_opcode(1, &completed, false, &pool)
                .await
                .unwrap();
            gw.close();

            let mut observed_tier = None;
            while let Ok(ev) = events.try_recv() {
                if let LifecycleEvent::UsageObserved {
                    event_id: ev_id,
                    usage,
                    ..
                } = ev
                    && ev_id == event_id
                {
                    observed_tier = usage.service_tier;
                }
            }
            assert_eq!(
                observed_tier.as_deref(),
                Some(expected_tier),
                "case={label}"
            );
        }
    }

    #[tokio::test]
    async fn oauth_ws_sent_service_tier_is_bounded_and_charged_through_parked_settlement() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, ShapePluginCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_control::event_bus::{InMemoryBus, RequestEventBus};
        use cc_lb_domain::{Principal, Upstream};
        use cc_lb_upstream::{
            DialectError, DialectShapeContext, ShapedRequest, ShapedRequestBuilder, UpstreamDialect,
        };

        struct OversizedTierDialect {
            tier: String,
        }
        impl UpstreamDialect for OversizedTierDialect {
            fn shape(
                &self,
                context: &DialectShapeContext,
                _upstream: &Upstream,
                _principal: &Principal,
                builder: &mut ShapedRequestBuilder,
            ) -> Result<ShapedRequest, DialectError> {
                let shaped = Bytes::from(
                    serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-test",
                        "service_tier": self.tier,
                    })
                    .to_string(),
                );
                let url = url::Url::parse("https://chatgpt.com/backend-api/codex/responses")
                    .expect("valid test URL");
                Ok(builder.shaped_request(
                    url,
                    context.method.clone(),
                    context.downstream_headers.clone(),
                    shaped,
                ))
            }
        }
        struct UnusedWsDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedWsDispatcher {
            async fn dispatch(
                &self,
                _request: cc_lb_upstream::SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("websocket test does not dispatch HTTP")
            }
        }

        let long_tier = "p".repeat(64);
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage.clone()));
        let (_rec, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-tier-budget".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("create test key");
        let upstream_id = Uuid::new_v4();
        let record = cc_lb_storage_api::upstream::UpstreamRecord {
            id: upstream_id,
            name: "oauth-tier-budget".to_owned(),
            kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth,
            enabled: true,
            base_url: Some(
                url::Url::parse("https://chatgpt.com/backend-api/codex").expect("valid test URL"),
            ),
            ..Default::default()
        };

        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (
                None,
                DialectCache::Explicit(ShapePluginCache {
                    dialect: Arc::new(OversizedTierDialect {
                        tier: long_tier.clone(),
                    }),
                }),
            ),
        );
        let pview = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("authenticate");
        let bus = Arc::new(InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(UnusedSignerFactory))
            .principal_view(pview)
            .upstream_records(vec![record])
            .build();
        let lifecycle_bus: Arc<dyn RequestEventBus> = bus.clone();
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                Arc::new(DynamicViewHolder::new(dynamic)),
                Arc::new(UnusedWsDispatcher),
                crate::LifecycleConfig::default(),
                clock.clone(),
            )
            .with_event_bus(lifecycle_bus.clone()),
        );

        let create_frame = Bytes::from_static(
            br#"{"type":"response.create","model":"gpt-test","input":"hi","store":false}"#,
        );

        // Full gateway first: measure actual shaped frame bytes + retained tier charge, then
        // verify a tight cap allowing the shaped frame alone rejects the extra tier string.
        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle.clone(), &auth, HeaderMap::new(), 65_536, 8);
        gw.connection_oauth.insert(1, true);
        gw.connections.insert(1, upstream_id);
        gw.connection_lanes.insert(1, None);
        let dispatch = gw
            .client_message(auth.clone(), create_frame.clone())
            .await
            .expect("admit")
            .expect("dispatch");
        let event_id = gw.turns[&dispatch.turn_id]
            .prepared
            .observer
            .as_ref()
            .expect("turn has observer")
            .event_id()
            .to_owned();
        let pre_shape_used = gw.used_bytes;
        gw.prepare_plugin_request(dispatch.turn_id, upstream_id)
            .expect("shape with generous cap");
        let shaped_req = &gw.turns[&dispatch.turn_id]
            .plugin_request
            .as_ref()
            .expect("plugin request recorded")
            .1;
        let shaped_frame_len = shaped_req.frame.len();
        assert!(
            shaped_req.sent_service_tier.is_none(),
            "plugin_request must not retain a second uncharged tier copy"
        );
        assert_eq!(
            gw.turns[&dispatch.turn_id].sent_service_tier(),
            Some(long_tier.as_str())
        );
        assert_eq!(
            gw.used_bytes,
            pre_shape_used + shaped_frame_len + long_tier.len(),
            "shaped frame and retained tier string must both be charged"
        );

        // Tight cap allows initial frame + shaped frame bytes, but NOT the extra 64-byte tier string.
        let mut tight_gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            HeaderMap::new(),
            pre_shape_used + shaped_frame_len + 10,
            8,
        );
        let tight_dispatch = tight_gw
            .client_message(auth.clone(), create_frame)
            .await
            .expect("admit tight")
            .expect("dispatch");
        assert_eq!(tight_gw.used_bytes, pre_shape_used);
        let err = tight_gw
            .prepare_plugin_request(tight_dispatch.turn_id, upstream_id)
            .expect_err("shaped tier string must enforce session byte budget");
        assert_eq!(err.status, 503);
        assert_eq!(err.code, "overloaded_error");
        assert_eq!(
            tight_gw.used_bytes, pre_shape_used,
            "budget rejection must not alter used_bytes"
        );
        tight_gw.close();

        {
            let turn = gw.turns.get_mut(&dispatch.turn_id).unwrap();
            turn.connection_id = Some(1);
            turn.upstream_id = Some(upstream_id);
        }
        let _ = gw.frame_for_send(&dispatch).expect("send frame");
        gw.sent(dispatch.turn_id);
        assert_eq!(gw.used_bytes, pre_shape_used + long_tier.len());
        assert_eq!(gw.turns[&dispatch.turn_id].frame, dispatch.frame);
        gw.lanes.insert(
            None,
            Lane {
                active: Some(dispatch.turn_id),
                ..Default::default()
            },
        );

        let pool = WsRelayPoolSnapshot::default();
        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_parked_budget","object":"response","status":"in_progress","store":false,"service_tier":"auto"}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
            .await
            .unwrap();
        let pre_park_turn_charged = gw.turns[&dispatch.turn_id].charged_bytes;
        let non_turn_used = gw.used_bytes - pre_park_turn_charged;
        let error_frame = Bytes::from_static(
            br#"{"type":"error","response":{"id":"resp_parked_budget","object":"response","status":"failed","store":false},"error":{"code":"upstream_error","message":"boom"}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &error_frame, false, &pool)
            .await
            .unwrap();
        assert!(
            gw.pending_error_terminals
                .contains_key("resp_parked_budget")
        );
        let parked_charged = gw.pending_error_terminals["resp_parked_budget"]
            .turn
            .charged_bytes;
        assert!(
            parked_charged == pre_park_turn_charged && parked_charged >= long_tier.len(),
            "parking must retain the tier without refunding the shared body twice"
        );
        assert_eq!(
            gw.used_bytes,
            parked_charged + non_turn_used,
            "gateway used_bytes must keep tracking parked turn + tier string plus bound session state"
        );

        let delayed_failed = Bytes::from_static(
            br#"{"type":"response.failed","response":{"id":"resp_parked_budget","object":"response","status":"failed","store":false,"service_tier":"default","error":{"code":"upstream_error","message":"boom"},"usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15}}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &delayed_failed, false, &pool)
            .await
            .unwrap();
        assert!(
            !gw.pending_error_terminals
                .contains_key("resp_parked_budget")
        );
        assert_eq!(
            gw.used_bytes, non_turn_used,
            "settling parked terminal must release parked turn and charged tier bytes completely"
        );
        gw.close();
        assert_eq!(gw.used_bytes, 0);

        let mut observed_tier = None;
        while let Ok(ev) = events.try_recv() {
            if let LifecycleEvent::UsageObserved {
                event_id: ev_id,
                usage,
                ..
            } = ev
                && ev_id == event_id
            {
                observed_tier = usage.service_tier;
            }
        }
        assert_eq!(observed_tier.as_deref(), Some(long_tier.as_str()));
    }

    #[test]
    fn api_key_ws_observed_response_usage_prefers_response_level_tier_over_nested_default() {
        let response_priority_nested_default = serde_json::json!({
            "service_tier": "priority",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 5,
                "service_tier": "default"
            }
        });
        let (std_usage, _) = observed_response_usage(
            &response_priority_nested_default,
            ServiceTierMergePolicy::Standard,
        )
        .unwrap();
        assert_eq!(std_usage.service_tier.as_deref(), Some("priority"));
        let (oauth_usage, _) = observed_response_usage(
            &response_priority_nested_default,
            ServiceTierMergePolicy::OpenaiOauth,
        )
        .unwrap();
        assert_eq!(oauth_usage.service_tier.as_deref(), Some("priority"));

        let response_default_nested_priority = serde_json::json!({
            "service_tier": "default",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 5,
                "service_tier": "priority"
            }
        });
        let (std_explicit_default, _) = observed_response_usage(
            &response_default_nested_priority,
            ServiceTierMergePolicy::Standard,
        )
        .unwrap();
        assert_eq!(
            std_explicit_default.service_tier.as_deref(),
            Some("default")
        );
        let (oauth_placeholder, _) = observed_response_usage(
            &response_default_nested_priority,
            ServiceTierMergePolicy::OpenaiOauth,
        )
        .unwrap();
        assert_eq!(oauth_placeholder.service_tier.as_deref(), Some("priority"));
    }

    #[tokio::test]
    async fn oauth_ws_second_steer_control_reusing_successor_clears_prior_sent_tier() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::PrincipalView;
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_control::event_bus::{InMemoryBus, RequestEventBus};

        struct UnusedWsDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedWsDispatcher {
            async fn dispatch(
                &self,
                _request: cc_lb_upstream::SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("websocket test does not dispatch HTTP")
            }
        }

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage.clone()));
        let (_rec, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-steer-reuse".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("create test key");
        let upstream_id = Uuid::new_v4();
        let record = cc_lb_storage_api::upstream::UpstreamRecord {
            id: upstream_id,
            name: "oauth-steer-reuse".to_owned(),
            kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth,
            enabled: true,
            base_url: Some(
                url::Url::parse("https://chatgpt.com/backend-api/codex").expect("valid test URL"),
            ),
            ..Default::default()
        };
        let pview = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::new(),
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("authenticate");
        let bus = Arc::new(InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(UnusedSignerFactory))
            .principal_view(pview)
            .upstream_records(vec![record])
            .build();
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                Arc::new(DynamicViewHolder::new(dynamic)),
                Arc::new(UnusedWsDispatcher),
                crate::LifecycleConfig::default(),
                clock,
            )
            .with_event_bus(bus as Arc<dyn RequestEventBus>),
        );
        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, HeaderMap::new(), 1 << 20, 8);
        let parent_id = "resp_parent_steer_reuse";
        gw.owners.insert(
            parent_id.to_owned(),
            ResponseOwner {
                connection_id: 1,
                upstream_id,
                turn_id: 99,
                principal_id: auth.principal_id().to_owned(),
                lane: None,
                body: Arc::new(serde_json::json!({
                    "type": "response.create",
                    "model": "gpt-6.2-sol",
                    "service_tier": "priority",
                })),
                oauth_transport: true,
                oauth_compat: false,
                echo_metadata: None,
                terminal_delivery: TerminalDelivery::ResponseTerminalDelivered,
                evicted_for_continuation: false,
            },
        );
        gw.connections.insert(1, upstream_id);
        gw.connection_oauth.insert(1, true);
        let owner_charge = owner_bytes(parent_id, gw.owners.get(parent_id).unwrap());
        gw.used_bytes = owner_charge;

        let first_steer = Bytes::from_static(
            br#"{"type":"response.steer","previous_response_id":"resp_parent_steer_reuse","service_tier":"priority","input":[]}"#,
        );
        let first_dispatch = gw
            .client_message(auth.clone(), first_steer)
            .await
            .expect("first steer admits")
            .expect("dispatches immediately");
        let successor_event_id = gw.turns[&first_dispatch.turn_id]
            .prepared
            .observer
            .as_ref()
            .expect("steer turn has observer")
            .event_id()
            .to_owned();
        assert_eq!(
            gw.turns[&first_dispatch.turn_id].sent_service_tier(),
            Some("priority")
        );

        let second_steer = Bytes::from_static(
            br#"{"type":"response.steer","previous_response_id":"resp_parent_steer_reuse","input":[]}"#,
        );
        let queued = gw
            .client_message(auth, second_steer)
            .await
            .expect("second steer queues on same successor");
        assert!(queued.is_none());
        assert_eq!(
            gw.turns[&first_dispatch.turn_id].sent_service_tier(),
            None,
            "sharing a successor across controls must clear any stale sent tier fallback"
        );

        {
            let turn = gw.turns.get_mut(&first_dispatch.turn_id).unwrap();
            turn.sent = true;
            turn.connection_id = Some(1);
            turn.upstream_id = Some(upstream_id);
        }
        gw.lanes.insert(
            None,
            Lane {
                active: Some(first_dispatch.turn_id),
                ..Default::default()
            },
        );
        let pool = WsRelayPoolSnapshot::default();
        let failed_first = Bytes::from_static(
            br#"{"type":"response.steer.failed","steer":{"id":"steer_1","previous_response_id":"resp_parent_steer_reuse"}}"#,
        );
        let res = gw
            .provider_message_with_pool_and_opcode(1, &failed_first, false, &pool)
            .await
            .expect("handles steer.failed");
        assert!(res.forward);
        assert!(
            gw.turns.contains_key(&first_dispatch.turn_id),
            "second steer remains active on successor"
        );

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_steer_child_2","object":"response","status":"in_progress","service_tier":"auto"}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
            .await
            .unwrap();
        let completed = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_steer_child_2","object":"response","status":"completed","service_tier":"default","usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15}}}"#,
        );
        gw.provider_message_with_pool_and_opcode(1, &completed, false, &pool)
            .await
            .unwrap();
        assert!(!gw.owners.contains_key(parent_id));
        let child_owner = gw
            .owners
            .get("resp_steer_child_2")
            .expect("child owner bound");
        assert_eq!(
            gw.used_bytes,
            owner_bytes("resp_steer_child_2", child_owner)
        );

        let mut recorded_tier = None;
        while let Ok(ev) = events.try_recv() {
            if let LifecycleEvent::UsageObserved {
                event_id: ev_id,
                usage,
                ..
            } = ev
                && ev_id == successor_event_id
            {
                recorded_tier = usage.service_tier;
            }
        }
        assert_eq!(
            recorded_tier.as_deref(),
            Some("default"),
            "second steer without service_tier must not inherit rejected first steer's priority"
        );
    }

    #[tokio::test]
    async fn ws_usage_tier_budget_and_combined_failover_headroom_are_enforced() {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::PrincipalView;
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_control::event_bus::{InMemoryBus, RequestEventBus};

        struct UnusedWsDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedWsDispatcher {
            async fn dispatch(
                &self,
                _request: cc_lb_upstream::SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("websocket test does not dispatch HTTP")
            }
        }

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage.clone()));
        let (_rec, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-usage-budget".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("create test key");
        let upstream_a_id = Uuid::new_v4();
        let upstream_b_id = Uuid::new_v4();
        let record_a = cc_lb_storage_api::upstream::UpstreamRecord {
            id: upstream_a_id,
            name: "oauth-usage-a".to_owned(),
            kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth,
            enabled: true,
            base_url: Some(
                url::Url::parse("https://chatgpt.com/backend-api/codex").expect("valid test URL"),
            ),
            ..Default::default()
        };
        let record_b = cc_lb_storage_api::upstream::UpstreamRecord {
            id: upstream_b_id,
            name: "oauth-usage-b".to_owned(),
            kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiOauth,
            enabled: true,
            base_url: Some(
                url::Url::parse("https://chatgpt.com/backend-api/codex").expect("valid test URL"),
            ),
            ..Default::default()
        };
        let pview = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::new(),
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("authenticate");
        let bus = Arc::new(InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(UnusedSignerFactory))
            .principal_view(pview)
            .upstream_records(vec![record_a, record_b])
            .build();
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                Arc::new(DynamicViewHolder::new(dynamic)),
                Arc::new(UnusedWsDispatcher),
                crate::LifecycleConfig::default(),
                clock,
            )
            .with_event_bus(bus as Arc<dyn RequestEventBus>),
        );

        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle.clone(), &auth, HeaderMap::new(), 1 << 20, 8);
        let create = Bytes::from_static(
            br#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"service_tier":"priority","input":[]}"#,
        );
        let dispatch = gw
            .client_message(auth.clone(), create)
            .await
            .unwrap()
            .unwrap();
        let upstream_usage_tier = format!("custom_{}", "t".repeat(120));
        let in_progress = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.in_progress",
                "response": {
                    "id": "resp_usage_budget",
                    "object": "response",
                    "status": "in_progress",
                    "store": false,
                    "service_tier": upstream_usage_tier,
                    "usage": {"input_tokens": 5, "output_tokens": 1}
                }
            }))
            .unwrap(),
        );
        gw.connections.insert(1, upstream_a_id);
        gw.connection_oauth.insert(1, true);
        {
            let turn = gw.turns.get_mut(&dispatch.turn_id).unwrap();
            turn.sent = true;
            turn.connection_id = Some(1);
            turn.upstream_id = Some(upstream_a_id);
        }
        gw.lanes.insert(
            None,
            Lane {
                active: Some(dispatch.turn_id),
                ..Default::default()
            },
        );
        let pool = WsRelayPoolSnapshot::default();
        let initial = &gw.turns[&dispatch.turn_id];
        let pre_usage_charged =
            initial.charged_bytes - initial.frame.len() - json_owned_bytes(&initial.body);
        gw.provider_message_with_pool_and_opcode(1, &in_progress, false, &pool)
            .await
            .unwrap();
        let with_usage_charged = gw.turns[&dispatch.turn_id].charged_bytes;
        assert_eq!(
            with_usage_charged,
            pre_usage_charged + upstream_usage_tier.len(),
            "upstream-reported usage service_tier must be accounted in turn.charged_bytes"
        );
        let non_turn_used = gw.used_bytes - with_usage_charged;

        // Tighten byte_cap below an even longer usage tier update -> 503 + clean settle_turn.
        let longer_tier = format!("longer_{}", "x".repeat(200));
        gw.byte_cap = gw.used_bytes + 8;
        let overflow_completed = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_usage_budget",
                    "object": "response",
                    "status": "completed",
                    "store": false,
                    "service_tier": longer_tier,
                    "usage": {"input_tokens": 5, "output_tokens": 2}
                }
            }))
            .unwrap(),
        );
        let Err(err) = gw
            .provider_message_with_pool_and_opcode(1, &overflow_completed, false, &pool)
            .await
        else {
            panic!("usage tier exceeding byte_cap must fail closed");
        };
        assert_eq!(err.code, "overloaded_error");
        assert_eq!(gw.used_bytes, non_turn_used);
        while events.try_recv().is_ok() {}

        // Combined failover headroom check in try_unpinned_live_failover_dispatch:
        // each of extra_retained_bytes and new_tier_bytes fits individually, but their sum exceeds headroom.
        let mut gw_failover =
            ResponsesWebSocketGateway::new(lifecycle, &auth, HeaderMap::new(), 1 << 20, 8);
        let failover_tier = format!("tier_{}", "p".repeat(60));
        let failover_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-6.2-sol",
                "store": false,
                "service_tier": failover_tier,
                "input": []
            }))
            .unwrap(),
        );
        let d2 = gw_failover
            .client_message(auth, failover_frame)
            .await
            .unwrap()
            .unwrap();
        let initial_charge = gw_failover.turns[&d2.turn_id].charged_bytes;
        let plugin_tier_released =
            sent_service_tier_bytes(gw_failover.turns[&d2.turn_id].sent_service_tier());
        {
            let turn = gw_failover.turns.get_mut(&d2.turn_id).unwrap();
            turn.live_failover_candidates = vec![WebSocketCandidate {
                upstream_id: upstream_b_id,
                upstream_name: "oauth-usage-b".to_owned(),
                is_api_key: false,
                socket_per_lane: true,
            }];
            turn.plugin_request = None;
        }
        gw_failover.byte_cap = gw_failover.used_bytes - plugin_tier_released + 70;
        let denied = gw_failover
            .try_unpinned_live_failover_dispatch(d2.turn_id, upstream_a_id, Some(1), &pool, 50)
            .await;
        assert!(
            denied.is_none(),
            "failover must decline when extra_retained_bytes + restored tier exceed headroom"
        );
        assert_eq!(
            gw_failover.turns[&d2.turn_id].charged_bytes, initial_charge,
            "declined failover must not mutate turn charge"
        );
        gw_failover.finish_turn(d2.turn_id, None);
        assert_eq!(gw_failover.used_bytes, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ws_first_usage_report_with_oversized_tier_settles_counters_and_reconciles_reservation()
    {
        let _guard = DIRECT_PRICING_LOCK.lock().await;
        install_direct_pricing();

        let oversized_tier = format!("oversized_{}", "z".repeat(200));
        let pool = WsRelayPoolSnapshot::default();

        // Case A: Live turn whose very first usage report arrives on `response.completed`
        // with an oversized `service_tier` still reconciles its reservation with the measured counters.
        {
            let fixture = DirectAccountingFixture::new().await;
            let reservation = fixture.reserve("ws-openai-known");
            let reservation_id = reservation.id().to_owned();
            let expected_cost =
                cc_lb_pricing::virtual_cost_micros_full_with_context_and_provider_writes(
                    "ws-openai-known",
                    1_000,
                    500,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
                .total_micros;
            let mut gw = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            let mut turn =
                make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
            let padded_body = serde_json::json!({
                "type": "response.create",
                "model": "ws-openai-known",
                "store": false,
                "input": "x".repeat(600),
            });
            turn.frame = Bytes::from(serde_json::to_vec(&padded_body).unwrap());
            turn.body = Arc::new(padded_body);
            turn.prepared.model = "ws-openai-known".to_owned();
            turn.prepared.reservation = Some(reservation);
            turn.prepared.limit_engine = Some(fixture.engine.clone());
            turn.upstream_id = Some(Uuid::nil());
            turn.connection_id = Some(1);
            let frame_charge = turn
                .frame
                .len()
                .saturating_add(json_owned_bytes(&turn.body));
            turn.charged_bytes = frame_charge;
            gw.turns.insert(1, turn);
            gw.next_turn_id = 1;
            gw.used_bytes = frame_charge;
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );
            gw.connections.insert(1, Uuid::nil());
            gw.connection_oauth.insert(1, false);
            let created = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_live_first_overflow","object":"response","status":"in_progress","store":false}}"#,
            );
            gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
                .await
                .unwrap();
            gw.byte_cap = gw.used_bytes + 8;

            let completed = Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_live_first_overflow",
                        "object": "response",
                        "status": "completed",
                        "store": false,
                        "service_tier": oversized_tier,
                        "usage": {"input_tokens": 1_000, "output_tokens": 500, "total_tokens": 1_500}
                    }
                }))
                .unwrap(),
            );
            let Err(err) = gw
                .provider_message_with_pool_and_opcode(1, &completed, false, &pool)
                .await
            else {
                panic!("oversized live usage tier must fail closed");
            };
            assert_eq!(err.code, "overloaded_error");
            let non_turn_used = owner_bytes(
                "resp_live_first_overflow",
                gw.owners
                    .get("resp_live_first_overflow")
                    .expect("owner retained for continuation"),
            );
            assert_eq!(gw.used_bytes, non_turn_used);
            gw.connection_closed(1, "cleanup");
            assert_eq!(gw.used_bytes, 0);
            fixture
                .assert_settled(
                    &reservation_id,
                    "ws-openai-known",
                    expected_cost,
                    1_000,
                    500,
                )
                .await;
        }

        // Case B: Parked PendingErrorTerminal whose first usage arrives in delayed `response.failed`
        // with an oversized `service_tier` still settles newly measured counters and labels the error.
        {
            let fixture = DirectAccountingFixture::new().await;
            let reservation = fixture.reserve("ws-openai-known");
            let reservation_id = reservation.id().to_owned();
            let expected_cost =
                cc_lb_pricing::virtual_cost_micros_full_with_context_and_provider_writes(
                    "ws-openai-known",
                    800,
                    400,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
                .total_micros;
            let mut gw = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            let mut turn =
                make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
            let padded_body = serde_json::json!({
                "type": "response.create",
                "model": "ws-openai-known",
                "store": false,
                "input": "x".repeat(600),
            });
            turn.frame = Bytes::from(serde_json::to_vec(&padded_body).unwrap());
            turn.body = Arc::new(padded_body);
            turn.prepared.model = "ws-openai-known".to_owned();
            turn.prepared.reservation = Some(reservation);
            turn.prepared.limit_engine = Some(fixture.engine.clone());
            turn.upstream_id = Some(Uuid::nil());
            turn.connection_id = Some(1);
            let frame_charge = turn
                .frame
                .len()
                .saturating_add(json_owned_bytes(&turn.body));
            turn.charged_bytes = frame_charge;
            gw.turns.insert(1, turn);
            gw.next_turn_id = 1;
            gw.used_bytes = frame_charge;
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );
            gw.connections.insert(1, Uuid::nil());
            gw.connection_oauth.insert(1, false);

            let created = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_parked_first_usage","object":"response","status":"in_progress","store":false}}"#,
            );
            gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
                .await
                .unwrap();
            let park_error = Bytes::from_static(
                br#"{"type":"error","response":{"id":"resp_parked_first_usage","object":"response","status":"failed","store":false},"error":{"code":"upstream_error","message":"boom"}}"#,
            );
            gw.provider_message_with_pool_and_opcode(1, &park_error, false, &pool)
                .await
                .unwrap();
            assert!(
                gw.pending_error_terminals
                    .contains_key("resp_parked_first_usage")
            );
            gw.byte_cap = gw.used_bytes + 8;

            let delayed_failed = Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "type": "response.failed",
                    "response": {
                        "id": "resp_parked_first_usage",
                        "object": "response",
                        "status": "failed",
                        "store": false,
                        "service_tier": oversized_tier,
                        "error": {"code": "upstream_error", "message": "boom"},
                        "usage": {"input_tokens": 800, "output_tokens": 400, "total_tokens": 1_200}
                    }
                }))
                .unwrap(),
            );
            let Err(err) = gw
                .provider_message_with_pool_and_opcode(1, &delayed_failed, false, &pool)
                .await
            else {
                panic!("oversized parked usage tier must fail closed");
            };
            assert_eq!(err.code, "overloaded_error");
            assert_eq!(err.response_id(), Some("resp_parked_first_usage"));
            assert!(
                !gw.pending_error_terminals
                    .contains_key("resp_parked_first_usage")
            );
            let non_turn_used = owner_bytes(
                "resp_parked_first_usage",
                gw.owners
                    .get("resp_parked_first_usage")
                    .expect("owner retained"),
            );
            assert_eq!(gw.used_bytes, non_turn_used);
            gw.connection_closed(1, "cleanup");
            assert_eq!(gw.used_bytes, 0);
            fixture
                .assert_settled(&reservation_id, "ws-openai-known", expected_cost, 800, 400)
                .await;
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ws_usage_budget_overflow_preserves_observed_priority_tier_for_immediate_settlement() {
        let _guard = DIRECT_PRICING_LOCK.lock().await;
        install_direct_pricing();

        let expected_base_cost =
            cc_lb_pricing::virtual_cost_micros_full_with_context_and_provider_writes(
                "ws-openai-priority-known",
                500,
                200,
                0,
                0,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .total_micros;
        let expected_priority_cost =
            cc_lb_pricing::virtual_cost_micros_full_with_context_and_provider_writes(
                "ws-openai-priority-known",
                500,
                200,
                0,
                0,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                Some("priority"),
            )
            .unwrap()
            .total_micros;
        assert!(expected_priority_cost > expected_base_cost);

        let pool = WsRelayPoolSnapshot::default();

        // Case A: Embedded live turn settles with observed `"priority"` multiplier when headroom is < 7 bytes.
        {
            let fixture = DirectAccountingFixture::new().await;
            let reservation = fixture.reserve("ws-openai-priority-known");
            let reservation_id = reservation.id().to_owned();
            let mut gw = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            let mut turn =
                make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
            let padded_body = serde_json::json!({
                "type": "response.create",
                "model": "ws-openai-priority-known",
                "store": false,
                "input": "x".repeat(600),
            });
            turn.frame = Bytes::from(serde_json::to_vec(&padded_body).unwrap());
            turn.body = Arc::new(padded_body);
            turn.prepared.model = "ws-openai-priority-known".to_owned();
            turn.prepared.reservation = Some(reservation);
            turn.prepared.limit_engine = Some(fixture.engine.clone());
            turn.upstream_id = Some(Uuid::nil());
            turn.connection_id = Some(1);
            let frame_charge = turn
                .frame
                .len()
                .saturating_add(json_owned_bytes(&turn.body));
            turn.charged_bytes = frame_charge;
            gw.turns.insert(1, turn);
            gw.next_turn_id = 1;
            gw.used_bytes = frame_charge;
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );
            gw.connections.insert(1, Uuid::nil());
            gw.connection_oauth.insert(1, false);

            let created = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_live_priority_overflow","object":"response","status":"in_progress","store":false}}"#,
            );
            gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
                .await
                .unwrap();
            gw.byte_cap = gw.used_bytes + 4;

            let completed = Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_live_priority_overflow",
                        "object": "response",
                        "status": "completed",
                        "store": false,
                        "service_tier": "priority",
                        "usage": {"input_tokens": 500, "output_tokens": 200, "total_tokens": 700}
                    }
                }))
                .unwrap(),
            );
            let Err(err) = gw
                .provider_message_with_pool_and_opcode(1, &completed, false, &pool)
                .await
            else {
                panic!("priority tier exceeding 4B remaining headroom must overflow");
            };
            assert_eq!(err.code, "overloaded_error");
            assert_eq!(err.turn_id(), Some(1));
            assert_eq!(err.response_id(), Some("resp_live_priority_overflow"));
            let non_turn_used = owner_bytes(
                "resp_live_priority_overflow",
                gw.owners
                    .get("resp_live_priority_overflow")
                    .expect("owner retained for continuation"),
            );
            assert_eq!(gw.used_bytes, non_turn_used);
            gw.connection_closed(1, "cleanup");
            assert_eq!(gw.used_bytes, 0);
            fixture
                .assert_settled(
                    &reservation_id,
                    "ws-openai-priority-known",
                    expected_priority_cost,
                    500,
                    200,
                )
                .await;
        }

        // Case B: Event-based OAuth turn preserves `sent_service_tier` fallback when placeholder `"default"` overflows 4B headroom.
        {
            use cc_lb_control::RequestEventBus as _;

            let fixture = DirectAccountingFixture::new().await;
            let bus = Arc::new(cc_lb_control::InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
            let observer =
                LifecycleContext::new("turn-oauth-priority-overflow".to_owned(), bus, &clock);
            observer.mark_authn_reached();
            let mut turn = make_synthetic_turn(
                &fixture,
                Some(observer),
                None,
                true,
                true,
                Some(false),
                None,
            );
            let padded_body = serde_json::json!({
                "type": "response.create",
                "model": "ws-openai-priority-known",
                "store": false,
                "service_tier": "priority",
                "input": "x".repeat(600),
            });
            turn.frame = Bytes::from(serde_json::to_vec(&padded_body).unwrap());
            turn.body = Arc::new(padded_body);
            turn.sent_service_tier = Some("priority".to_owned());
            turn.prepared.model = "ws-openai-priority-known".to_owned();
            turn.upstream_id = Some(Uuid::nil());
            turn.connection_id = Some(1);
            let frame_charge = turn
                .frame
                .len()
                .saturating_add(json_owned_bytes(&turn.body))
                .saturating_add(sent_service_tier_bytes(turn.sent_service_tier.as_deref()));
            turn.charged_bytes = frame_charge;
            let mut gw = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            gw.turns.insert(1, turn);
            gw.next_turn_id = 1;
            gw.used_bytes = frame_charge;
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );
            gw.connections.insert(1, Uuid::nil());
            gw.connection_oauth.insert(1, true);
            let created = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_obs_priority_overflow","object":"response","status":"in_progress","store":false,"service_tier":"auto"}}"#,
            );
            gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
                .await
                .unwrap();
            gw.byte_cap = gw.used_bytes + 4;

            let completed = Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_obs_priority_overflow",
                        "object": "response",
                        "status": "completed",
                        "store": false,
                        "service_tier": "default",
                        "usage": {"input_tokens": 500, "output_tokens": 200, "total_tokens": 700}
                    }
                }))
                .unwrap(),
            );
            let Err(err) = gw
                .provider_message_with_pool_and_opcode(1, &completed, false, &pool)
                .await
            else {
                panic!("placeholder default exceeding 4B headroom must overflow");
            };
            assert_eq!(err.code, "overloaded_error");
            assert_eq!(err.turn_id(), Some(1));
            gw.connection_closed(1, "cleanup");
            assert_eq!(gw.used_bytes, 0);

            let mut observed_tier = None;
            while let Ok(event) = events.try_recv() {
                if let LifecycleEvent::UsageObserved { usage, .. } = event {
                    observed_tier = usage.service_tier;
                }
            }
            assert_eq!(observed_tier.as_deref(), Some("priority"));
        }

        // Case C: Parked `PendingErrorTerminal` settles with observed `"priority"` multiplier when headroom is < 7 bytes.
        {
            let fixture = DirectAccountingFixture::new().await;
            let reservation = fixture.reserve("ws-openai-priority-known");
            let reservation_id = reservation.id().to_owned();
            let mut gw = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                65_536,
                8,
            );
            let mut turn =
                make_synthetic_turn(&fixture, None, None, true, false, Some(false), None);
            let padded_body = serde_json::json!({
                "type": "response.create",
                "model": "ws-openai-priority-known",
                "store": false,
                "input": "x".repeat(600),
            });
            turn.frame = Bytes::from(serde_json::to_vec(&padded_body).unwrap());
            turn.body = Arc::new(padded_body);
            turn.prepared.model = "ws-openai-priority-known".to_owned();
            turn.prepared.reservation = Some(reservation);
            turn.prepared.limit_engine = Some(fixture.engine.clone());
            turn.upstream_id = Some(Uuid::nil());
            turn.connection_id = Some(1);
            let frame_charge = turn
                .frame
                .len()
                .saturating_add(json_owned_bytes(&turn.body));
            turn.charged_bytes = frame_charge;
            gw.turns.insert(1, turn);
            gw.next_turn_id = 1;
            gw.used_bytes = frame_charge;
            gw.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );
            gw.connections.insert(1, Uuid::nil());
            gw.connection_oauth.insert(1, false);

            let created = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_parked_priority_overflow","object":"response","status":"in_progress","store":false}}"#,
            );
            gw.provider_message_with_pool_and_opcode(1, &created, false, &pool)
                .await
                .unwrap();
            let park_error = Bytes::from_static(
                br#"{"type":"error","response":{"id":"resp_parked_priority_overflow","object":"response","status":"failed","store":false},"error":{"code":"upstream_error","message":"boom"}}"#,
            );
            gw.provider_message_with_pool_and_opcode(1, &park_error, false, &pool)
                .await
                .unwrap();
            gw.byte_cap = gw.used_bytes + 4;

            let delayed_failed = Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "type": "response.failed",
                    "response": {
                        "id": "resp_parked_priority_overflow",
                        "object": "response",
                        "status": "failed",
                        "store": false,
                        "service_tier": "priority",
                        "error": {"code": "upstream_error", "message": "boom"},
                        "usage": {"input_tokens": 500, "output_tokens": 200, "total_tokens": 700}
                    }
                }))
                .unwrap(),
            );
            let Err(err) = gw
                .provider_message_with_pool_and_opcode(1, &delayed_failed, false, &pool)
                .await
            else {
                panic!("parked priority overflow must fail closed");
            };
            assert_eq!(err.code, "overloaded_error");
            assert_eq!(err.turn_id(), Some(1));
            assert_eq!(err.response_id(), Some("resp_parked_priority_overflow"));
            let non_turn_used = owner_bytes(
                "resp_parked_priority_overflow",
                gw.owners
                    .get("resp_parked_priority_overflow")
                    .expect("owner retained"),
            );
            assert_eq!(gw.used_bytes, non_turn_used);
            gw.connection_closed(1, "cleanup");
            assert_eq!(gw.used_bytes, 0);
            fixture
                .assert_settled(
                    &reservation_id,
                    "ws-openai-priority-known",
                    expected_priority_cost,
                    500,
                    200,
                )
                .await;
        }
    }

    #[tokio::test]
    async fn ws_failover_between_api_key_and_oauth_resizes_limit_reservation_for_pricing_context() {
        use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, TierRate, UsdPerMillion};
        use cc_lb_storage_api::RequestEventStreamFilters;
        use std::collections::BTreeMap;
        use std::sync::atomic::Ordering;

        struct LocalCatalogEstimator {
            catalog: Arc<cc_lb_pricing::PriceCatalog>,
        }
        impl crate::LimitCostEstimator for LocalCatalogEstimator {
            fn estimate_max(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.catalog
                    .estimate_max(model, max_input, max_output, service_tier)
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_local_cache(
                &self,
                model: &str,
                input: cc_lb_pricing::LocalCacheInputEstimate,
                max_output: u64,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.catalog
                    .estimate_max_with_local_cache(model, input, max_output, service_tier)
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_cache(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                estimated_cache_tokens: u64,
                can_cross_cache_cliff: bool,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.catalog
                    .estimate_max_with_cache(
                        model,
                        max_input,
                        max_output,
                        estimated_cache_tokens,
                        can_cross_cache_cliff,
                        service_tier,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_local_cache_and_images_for_context(
                &self,
                model: &str,
                input: cc_lb_pricing::LocalCacheInputEstimate,
                max_output: u64,
                use_image_rates: bool,
                service_tier: Option<&str>,
                pricing_context: cc_lb_pricing::PricingContext,
            ) -> Option<i64> {
                self.catalog
                    .estimate_max_with_local_cache_and_images_for_context(
                        model,
                        input,
                        max_output,
                        use_image_rates,
                        service_tier,
                        pricing_context,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_cache_and_images_for_context(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                estimated_cache_tokens: u64,
                can_cross_cache_cliff: bool,
                use_image_rates: bool,
                service_tier: Option<&str>,
                pricing_context: cc_lb_pricing::PricingContext,
            ) -> Option<i64> {
                self.catalog
                    .estimate_max_with_cache_and_images_for_context(
                        model,
                        max_input,
                        max_output,
                        estimated_cache_tokens,
                        can_cross_cache_cliff,
                        use_image_rates,
                        service_tier,
                        pricing_context,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
        }

        let catalog = cc_lb_pricing::PriceCatalog::new_empty();
        catalog.install_snapshot(CatalogSnapshot {
            models: HashMap::from([(
                "gpt-6.2-sol".to_owned(),
                Pricing {
                    native: None,
                    model: "gpt-6.2-sol".to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::from([(
                        "ultrafast".to_owned(),
                        TierRate {
                            input_per_million_usd: UsdPerMillion::from_whole_usd(30),
                            output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                        },
                    )]),
                },
            )]),
            status: CatalogStatus::Ok,
            ..CatalogSnapshot::empty_cost_disabled()
        });

        // 45M sits between 3x API ultrafast (~30M) and 6x OAuth Included ultrafast (~60M).
        let DeferredWsFixture {
            lifecycle,
            auth,
            headers,
            api_key_id,
            oauth_a_id,
            build_calls,
            request_events,
        } = setup_deferred_ws_fixture(
            vec![Limit {
                kind: LimitKind::CostUsd,
                window_secs: 60,
                cap_micros: 45_000_000,
            }],
            Some(Arc::new(LocalCatalogEstimator { catalog })),
        )
        .await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
            bus.attach_lifecycle_assembler(32),
            request_events.clone(),
            None,
            Arc::new(cc_lb_observability::NoopMetricsHook),
        );
        let lifecycle = Arc::new(lifecycle.with_event_bus(bus));

        let frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-6.2-sol",
                "service_tier": "ultrafast",
                "store": false,
                "max_output_tokens": 1_000_000,
                "input": [{"role": "user", "content": "hi"}]
            }))
            .unwrap(),
        );

        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1_024 * 1_024, 16);
        let dispatch = gw
            .client_message(auth.clone(), frame)
            .await
            .expect("initial api_key turn fits under 45M cap")
            .expect("dispatch returned");
        assert_eq!(dispatch.candidates[0].upstream_id, api_key_id);
        let deferred = gw.turns[&dispatch.turn_id]
            .prepared
            .deferred_limit_context
            .as_ref()
            .expect("failover-eligible WS turn retains limit resize context");
        assert_eq!(deferred.reserved_upstream_id, api_key_id);
        assert!(!deferred.body_resize_pending);
        assert!(
            deferred.ctx.body_bytes.is_empty(),
            "deferred WS limit context must drop original ingress frame bytes"
        );

        // Pre-send fallback onto OAuth must resize from 3x API to 6x OAuth and reject (429).
        let oauth_candidate = dispatch
            .candidates
            .iter()
            .find(|c| c.upstream_id == oauth_a_id)
            .expect("oauth fallback candidate present")
            .clone();
        let prep_job = gw
            .begin_connection_prepare(&dispatch, &oauth_candidate)
            .expect("prepare job builds");
        let prep_err = prep_job
            .run()
            .await
            .err()
            .expect("pre-send fallback to 6x OAuth must resize and exceed 45M cap");
        assert_eq!(prep_err.status, 429);
        assert_eq!(prep_err.code, error_codes::LIMIT_UNSATISFIABLE);
        assert_eq!(build_calls.load(Ordering::SeqCst), 0);

        let pre_err = gw
            .validate_candidate_for_send(dispatch.turn_id, oauth_a_id, None, false)
            .await
            .expect_err("validate_candidate_for_send on OAuth must exceed 45M cap");
        assert_eq!(pre_err.status, 429);
        assert_eq!(pre_err.code, error_codes::LIMIT_UNSATISFIABLE);

        // Post-send live 429 failover after commit_send_attempt must ALSO keep and resize limits.
        gw.assign_connection(dispatch.turn_id, 1, api_key_id, "api-key-primary");
        gw.validate_send(dispatch.turn_id)
            .await
            .expect("primary api_key send validates cleanly");
        let _ = gw.sent(dispatch.turn_id);
        assert!(
            gw.turns[&dispatch.turn_id]
                .prepared
                .deferred_limit_context
                .is_some(),
            "commit_send_attempt must retain limit resize context for live failover"
        );

        let rate_limited = Bytes::from(
            serde_json::json!({
                "type": "error",
                "status": 429,
                "error": {"code": "rate_limit_exceeded", "message": "rate limited"}
            })
            .to_string(),
        );
        let failover_res = gw
            .provider_message_with_pool_and_opcode(
                1,
                &rate_limited,
                false,
                &WsRelayPoolSnapshot::default(),
            )
            .await
            .expect("live 429 triggers unpinned failover");
        assert_eq!(failover_res.dispatches.len(), 1);
        assert_eq!(
            failover_res.dispatches[0].candidates[0].upstream_id,
            oauth_a_id
        );

        let live_err = gw
            .validate_candidate_for_send(dispatch.turn_id, oauth_a_id, None, false)
            .await
            .expect_err("live failover from 3x API to 6x OAuth must resize and hit 45M cap");
        assert!(live_err.is_local_admission_rejection());

        let prepared = &gw.turns[&dispatch.turn_id].prepared;
        let limit_engine = prepared
            .limit_engine
            .clone()
            .expect("limit engine is configured");
        let reservation_id = prepared
            .reservation
            .as_ref()
            .expect("resize rejection leaves the prior reservation held")
            .id()
            .to_owned();
        let (ready, error) = gw
            .fail_dispatch_with_recovery(dispatch.turn_id, Some(oauth_a_id), &live_err)
            .await;
        assert!(ready.is_empty());
        let error = error.expect("emit the local rejection instead of the original provider error");
        assert_eq!(error.status, 429);
        assert_eq!(error.code, error_codes::LIMIT_UNSATISFIABLE);
        assert!(
            limit_engine.refund_by_id(&reservation_id),
            "the terminal handoff must leave the reservation for the subscriber"
        );

        assembler.shutdown().await;
        let cursor = request_events
            .current_request_event_cursor()
            .await
            .expect("read request event cursor");
        let events = request_events
            .query_request_events_between_cursors(
                0,
                cursor,
                2,
                &RequestEventStreamFilters::default(),
            )
            .await
            .expect("read persisted WebSocket terminal");
        let [(_, event)] = events.as_slice() else {
            panic!("expected one WebSocket terminal, got {}", events.len());
        };
        assert_eq!(event.status, 429);
        assert_eq!(
            event.error_code.as_deref(),
            Some(error_codes::LIMIT_UNSATISFIABLE)
        );
        assert_eq!(event.upstream_error_type, None);
        assert_eq!(event.upstream_error_message, None);
    }

    #[tokio::test]
    async fn custom_body_inspecting_limit_subject_provider_resizes_and_revalidates_deferred_ws_reservation()
     {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::limit_engine::LimitEngine;
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, TierRate, UsdPerMillion};
        use cc_lb_storage_api::principal::{Limit, LimitKind};
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher")
            }
        }
        struct LocalCatalogEstimator(Arc<cc_lb_pricing::PriceCatalog>);
        impl crate::LimitCostEstimator for LocalCatalogEstimator {
            fn estimate_max(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.0
                    .estimate_max(model, max_input, max_output, service_tier)
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_local_cache(
                &self,
                model: &str,
                input: cc_lb_pricing::LocalCacheInputEstimate,
                max_output: u64,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_local_cache(model, input, max_output, service_tier)
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_cache(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                estimated_cache_tokens: u64,
                can_cross_cache_cliff: bool,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_cache(
                        model,
                        max_input,
                        max_output,
                        estimated_cache_tokens,
                        can_cross_cache_cliff,
                        service_tier,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_local_cache_and_images_for_context(
                &self,
                model: &str,
                input: cc_lb_pricing::LocalCacheInputEstimate,
                max_output: u64,
                use_image_rates: bool,
                service_tier: Option<&str>,
                pricing_context: cc_lb_pricing::PricingContext,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_local_cache_and_images_for_context(
                        model,
                        input,
                        max_output,
                        use_image_rates,
                        service_tier,
                        pricing_context,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_cache_and_images_for_context(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                estimated_cache_tokens: u64,
                can_cross_cache_cliff: bool,
                use_image_rates: bool,
                service_tier: Option<&str>,
                pricing_context: cc_lb_pricing::PricingContext,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_cache_and_images_for_context(
                        model,
                        max_input,
                        max_output,
                        estimated_cache_tokens,
                        can_cross_cache_cliff,
                        use_image_rates,
                        service_tier,
                        pricing_context,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
        }
        struct BodyInspectingSubjectProvider {
            revalidate_ok: Arc<AtomicBool>,
        }
        #[async_trait::async_trait]
        impl crate::lifecycle::LimitSubjectProvider for BodyInspectingSubjectProvider {
            async fn limit_subject(
                &self,
                ctx: &RequestContext,
                _principal: &Principal,
                authn_success: &cc_lb_control::api_keys::builtin_authn::AuthnSuccess,
            ) -> Option<AuthLimitSubject> {
                // Only resolves when raw request bytes are still present (at initial admission).
                (!ctx.body_bytes.is_empty()).then(|| {
                    let mut record = authn_success.record.clone();
                    record.key_hash_b64 = authn_success.key_id.clone();
                    AuthLimitSubject {
                        principal_id: authn_success.principal_id.clone(),
                        key_id: authn_success.key_id.clone(),
                        record,
                    }
                })
            }
            async fn revalidate_limit_subject(
                &self,
                subject: &AuthLimitSubject,
                _principal: &Principal,
                authn_success: &cc_lb_control::api_keys::builtin_authn::AuthnSuccess,
            ) -> Option<AuthLimitSubject> {
                if !self.revalidate_ok.load(Ordering::SeqCst)
                    || subject.principal_id != authn_success.principal_id
                    || subject.key_id != authn_success.key_id
                {
                    return None;
                }
                let mut record = authn_success.record.clone();
                record.key_hash_b64 = authn_success.key_id.clone();
                Some(AuthLimitSubject {
                    principal_id: authn_success.principal_id.clone(),
                    key_id: authn_success.key_id.clone(),
                    record,
                })
            }
        }

        const NOW_SECS: u64 = 1_700_000_000;
        // 45M sits between 3x API ultrafast (~30M) and 6x OAuth Included ultrafast (~60M);
        // TotalTokens cap 5_000 accepts baseline body (~1_200) but rejects resized 10_000 output tokens.
        let limits = vec![
            Limit {
                kind: LimitKind::CostUsd,
                window_secs: 60,
                cap_micros: 45_000_000,
            },
            Limit {
                kind: LimitKind::TotalTokens,
                window_secs: 60,
                cap_micros: 5_000,
            },
        ];
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW_SECS));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage));
        let (key_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "body-inspecting-subject".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: limits.clone(),
                },
            )
            .await
            .expect("issue key");
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: Vec::new(),
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        );
        let pview = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            limits,
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(Arc::clone(&keys), clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("auth");

        let revalidate_ok = Arc::new(AtomicBool::new(true));
        let subject_provider = Arc::new(BodyInspectingSubjectProvider {
            revalidate_ok: Arc::clone(&revalidate_ok),
        });

        let api_key_id = Uuid::from_u128(0x1111);
        let oauth_id = Uuid::from_u128(0x2222);
        let upstreams = vec![
            UpstreamRecord {
                id: api_key_id,
                name: "api-key-primary".to_owned(),
                kind: StorageRecordKind::OpenaiApiKey,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: oauth_id,
                name: "oauth-a".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                ..Default::default()
            },
        ];
        let catalog = cc_lb_pricing::PriceCatalog::new_empty();
        catalog.install_snapshot(CatalogSnapshot {
            models: HashMap::from([(
                "gpt-6.2-sol".to_owned(),
                Pricing {
                    native: None,
                    model: "gpt-6.2-sol".to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::from([(
                        "ultrafast".to_owned(),
                        TierRate {
                            input_per_million_usd: UsdPerMillion::from_whole_usd(30),
                            output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                        },
                    )]),
                },
            )]),
            status: CatalogStatus::Ok,
            ..CatalogSnapshot::empty_cost_disabled()
        });

        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(Arc::clone(&pview))
            .upstream_records(upstreams)
            .build();
        let engine = LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone());
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                Arc::clone(&authn),
                Arc::new(DynamicViewHolder::new(dynamic)),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock,
            )
            .with_limit_engine(engine, subject_provider)
            .with_limit_cost_estimator(Arc::new(LocalCatalogEstimator(catalog))),
        );

        // Failover resize (`api_key -> oauth` with empty `deferred.ctx.body_bytes`) must still
        // revalidate the bound subject and reject at 429 instead of silently returning Ok.
        let frame_failover = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-6.2-sol",
                "service_tier": "ultrafast",
                "store": false,
                "max_output_tokens": 200,
                "input": [{"role": "user", "content": "hi"}]
            }))
            .unwrap(),
        );
        let mut gw2 = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            1_024 * 1_024,
            16,
        );
        let d2 = gw2
            .client_message(auth.clone(), frame_failover)
            .await
            .expect("initial admission fits under 500 tokens")
            .expect("dispatch");
        assert!(
            gw2.turns[&d2.turn_id]
                .prepared
                .deferred_limit_context
                .as_ref()
                .expect("deferred ctx")
                .ctx
                .body_bytes
                .is_empty()
        );
        // 1) Resizing on the same upstream must still enforce the bound subject's 5,000-token cap.
        let bloated_body = Arc::new(serde_json::json!({
            "type": "response.create",
            "model": "gpt-6.2-sol",
            "service_tier": "ultrafast",
            "store": false,
            "max_output_tokens": 10_000,
            "input": [{"role": "user", "content": "hi"}]
        }));
        let mut same_ctx = gw2.turns[&d2.turn_id]
            .prepared
            .deferred_limit_context
            .clone()
            .expect("deferred ctx");
        same_ctx.body_resize_pending = true;
        let same_res_id = gw2.turns[&d2.turn_id]
            .prepared
            .reservation
            .as_ref()
            .expect("reservation")
            .id()
            .to_owned();
        let same_err = lifecycle
            .resize_websocket_deferred_limit(
                &auth,
                &headers,
                &same_ctx,
                api_key_id,
                &bloated_body,
                Some(&same_res_id),
                None,
            )
            .await
            .err()
            .expect("same-upstream resize must enforce bound subject limit even when ctx.body_bytes is empty");
        assert_eq!(same_err.status, 429);
        assert_eq!(same_err.code, error_codes::LIMIT_UNSATISFIABLE);

        // 2) Revalidation failure (`revalidate_limit_subject -> None`) must fail closed (401),
        //    never silently return Ok.
        revalidate_ok.store(false, Ordering::SeqCst);
        let small_body = Arc::new(serde_json::json!({
            "type": "response.create",
            "model": "gpt-6.2-sol",
            "service_tier": "ultrafast",
            "store": false,
            "max_output_tokens": 100,
            "input": [{"role": "user", "content": "hi"}]
        }));
        let reval_err = lifecycle
            .resize_websocket_deferred_limit(
                &auth,
                &headers,
                &same_ctx,
                oauth_id,
                &small_body,
                Some(&same_res_id),
                None,
            )
            .await
            .err()
            .expect("failed revalidation must reject closed");
        assert_eq!(reval_err.status, 401);
        assert_eq!(reval_err.code, "authentication_error");
        revalidate_ok.store(true, Ordering::SeqCst);

        // 3) Failover to OAuth succeeds when under caps and resizes against bound subject.
        let _ok_resize = lifecycle
            .resize_websocket_deferred_limit(
                &auth,
                &headers,
                &same_ctx,
                oauth_id,
                &small_body,
                Some(&same_res_id),
                None,
            )
            .await
            .expect("failover resize with valid revalidation succeeds");

        // 4) Tightening the key's DB `limit_overrides` between admission and deferred resize
        //    must reject even though `same_ctx.limit_subject` still holds the admission-time record:
        //    max_output_tokens=3_000 (~180_000+ micros on OAuth 6x, <=5_000 TotalTokens) fits under
        //    admission-time 45M CostUsd, but must reject when key cap is tightened to 150_000 micros.
        keys.patch(
            DIRECT_PRINCIPAL,
            &key_record.key_hash_b64,
            cc_lb_storage_api::ApiKeyMutation {
                label: None,
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Some(vec![
                    Limit {
                        kind: LimitKind::CostUsd,
                        window_secs: 60,
                        cap_micros: 150_000,
                    },
                    Limit {
                        kind: LimitKind::TotalTokens,
                        window_secs: 60,
                        cap_micros: 5_000,
                    },
                ]),
            },
        )
        .await
        .expect("tighten key cost cap");
        let tightened_auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("re-auth after tightened cap");
        let medium_cost_body = Arc::new(serde_json::json!({
            "type": "response.create",
            "model": "gpt-6.2-sol",
            "service_tier": "ultrafast",
            "store": false,
            "max_output_tokens": 3_000,
            "input": [{"role": "user", "content": "hi"}]
        }));
        let tightened_err = lifecycle
            .resize_websocket_deferred_limit(
                &tightened_auth,
                &headers,
                &same_ctx,
                oauth_id,
                &medium_cost_body,
                Some(&same_res_id),
                None,
            )
            .await
            .err()
            .expect("revalidation must enforce freshly tightened CostUsd cap");
        assert_eq!(tightened_err.status, 429);
        assert_eq!(tightened_err.code, error_codes::LIMIT_UNSATISFIABLE);

        // 5) Failover rejection on CostUsd cap when OAuth 6x crosses 9M cap:
        //    max_output_tokens=180_000 at $30/M = 5.4M API vs $60/M = 10.8M OAuth.
        keys.patch(
            DIRECT_PRINCIPAL,
            &key_record.key_hash_b64,
            cc_lb_storage_api::ApiKeyMutation {
                label: None,
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Some(vec![
                    Limit {
                        kind: LimitKind::CostUsd,
                        window_secs: 60,
                        cap_micros: 9_000_000,
                    },
                    Limit {
                        kind: LimitKind::TotalTokens,
                        window_secs: 60,
                        cap_micros: 500_000,
                    },
                ]),
            },
        )
        .await
        .expect("update key cap to 9M");
        let cap9m_auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("re-auth after 9M cap");
        let huge_cost_body = Arc::new(serde_json::json!({
            "type": "response.create",
            "model": "gpt-6.2-sol",
            "service_tier": "ultrafast",
            "store": false,
            "max_output_tokens": 180_000,
            "input": [{"role": "user", "content": "hi"}]
        }));
        let failover_cost_err = lifecycle
            .resize_websocket_deferred_limit(
                &cap9m_auth,
                &headers,
                &same_ctx,
                oauth_id,
                &huge_cost_body,
                Some(&same_res_id),
                None,
            )
            .await
            .err()
            .expect("failover resize to OAuth 6x must reject when exceeding CostUsd cap");
        assert_eq!(failover_cost_err.status, 429);
        assert_eq!(failover_cost_err.code, error_codes::LIMIT_UNSATISFIABLE);

        gw2.fail_dispatch(d2.turn_id, &failover_cost_err).await;
    }

    #[tokio::test]
    async fn ws_deferred_resize_and_assign_connection_exempt_openai_oauth_272k_while_api_key_applies_threshold()
     {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::limit_engine::LimitEngine;
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_control::event_bus::{InMemoryBus, RequestEventBus};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_pricing::{
            CatalogSnapshot, CatalogStatus, Pricing, ThresholdBand, ThresholdRate, UsdPerMillion,
        };
        use cc_lb_storage_api::principal::{Limit, LimitKind};
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };
        use std::collections::BTreeMap;

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher")
            }
        }
        struct LocalCatalogEstimator(Arc<cc_lb_pricing::PriceCatalog>);
        impl crate::LimitCostEstimator for LocalCatalogEstimator {
            fn estimate_max(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.0
                    .estimate_max(model, max_input, max_output, service_tier)
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_local_cache(
                &self,
                model: &str,
                input: cc_lb_pricing::LocalCacheInputEstimate,
                max_output: u64,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_local_cache(model, input, max_output, service_tier)
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_cache(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                estimated_cache_tokens: u64,
                can_cross_cache_cliff: bool,
                service_tier: Option<&str>,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_cache(
                        model,
                        max_input,
                        max_output,
                        estimated_cache_tokens,
                        can_cross_cache_cliff,
                        service_tier,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_local_cache_and_images_for_context(
                &self,
                model: &str,
                input: cc_lb_pricing::LocalCacheInputEstimate,
                max_output: u64,
                use_image_rates: bool,
                service_tier: Option<&str>,
                pricing_context: cc_lb_pricing::PricingContext,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_local_cache_and_images_for_context(
                        model,
                        input,
                        max_output,
                        use_image_rates,
                        service_tier,
                        pricing_context,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
            fn estimate_max_with_cache_and_images_for_context(
                &self,
                model: &str,
                max_input: u64,
                max_output: u64,
                estimated_cache_tokens: u64,
                can_cross_cache_cliff: bool,
                use_image_rates: bool,
                service_tier: Option<&str>,
                pricing_context: cc_lb_pricing::PricingContext,
            ) -> Option<i64> {
                self.0
                    .estimate_max_with_cache_and_images_for_context(
                        model,
                        max_input,
                        max_output,
                        estimated_cache_tokens,
                        can_cross_cache_cliff,
                        use_image_rates,
                        service_tier,
                        pricing_context,
                    )
                    .and_then(|c| i64::try_from(c).ok())
            }
        }

        const NOW_SECS: u64 = 1_700_000_000;
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW_SECS));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-oauth-272k-exemption".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue key");
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: Vec::new(),
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        );
        // 500k output tokens at $10/M (exempt) = $5 = 5_000_000 micros; at $20/M (272k+) = 10_000_000 micros.
        // Cap = 7_500_000 micros sits squarely between OAuth exempt (~5.8M) and API key >272k surcharge (~18M).
        let pview = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            vec![Limit {
                kind: LimitKind::CostUsd,
                window_secs: 60,
                cap_micros: 7_500_000,
            }],
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("auth");

        let oauth_a_id = Uuid::from_u128(0xE111);
        let oauth_b_id = Uuid::from_u128(0xE222);
        let api_key_id = Uuid::from_u128(0xE333);
        let upstreams = vec![
            UpstreamRecord {
                id: oauth_a_id,
                name: "oauth-a".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: oauth_b_id,
                name: "oauth-b".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: api_key_id,
                name: "api-key".to_owned(),
                kind: StorageRecordKind::OpenaiApiKey,
                enabled: true,
                ..Default::default()
            },
        ];
        let catalog = cc_lb_pricing::PriceCatalog::new_empty();
        catalog.install_snapshot(CatalogSnapshot {
            models: HashMap::from([(
                "gpt-6.2-sol".to_owned(),
                Pricing {
                    native: None,
                    model: "gpt-6.2-sol".to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                },
            )]),
            above_tokens_rates: HashMap::from([(
                "gpt-6.2-sol".to_owned(),
                BTreeMap::from([(
                    272_000,
                    ThresholdBand {
                        default: ThresholdRate {
                            input_per_million_usd: Some(UsdPerMillion::from_whole_usd(20)),
                            output_per_million_usd: Some(UsdPerMillion::from_whole_usd(20)),
                            ..Default::default()
                        },
                        by_tier: BTreeMap::new(),
                    },
                )]),
            )]),
            status: CatalogStatus::Ok,
            ..CatalogSnapshot::empty_cost_disabled()
        });

        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(pview)
            .upstream_records(upstreams)
            .build();
        let dynamic_view = Arc::new(DynamicViewHolder::new(dynamic));
        let bus = Arc::new(InMemoryBus::new());
        let mut lifecycle_rx = bus.subscribe_lifecycle();
        let engine = LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone());
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn.clone(),
                Arc::clone(&dynamic_view),
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock,
            )
            .with_event_bus(bus)
            .with_limit_engine(engine, authn)
            .with_limit_cost_estimator(Arc::new(LocalCatalogEstimator(catalog))),
        );

        let long_text = "x".repeat(1_600_000);
        let frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-6.2-sol",
                "store": false,
                "max_output_tokens": 500_000,
                "input": [{"role": "user", "content": long_text}]
            }))
            .unwrap(),
        );
        let mut gw = ResponsesWebSocketGateway::new(
            lifecycle.clone(),
            &auth,
            headers.clone(),
            4 * 1024 * 1024,
            16,
        );
        let dispatch = gw
            .client_message(auth.clone(), frame)
            .await
            .expect("OpenaiOauth oauth-a stays exempt at admission (~5.8M < 7.5M cap)")
            .expect("dispatch");
        assert_eq!(
            gw.turns[&dispatch.turn_id]
                .prepared
                .route_info
                .upstream_kind
                .as_deref(),
            Some("openai_oauth")
        );

        // Same-upstream resize (`body_resize_pending = true`) on `oauth_a_id` stays exempt.
        let mut same_ctx = gw.turns[&dispatch.turn_id]
            .prepared
            .deferred_limit_context
            .clone()
            .expect("deferred ctx");
        same_ctx.body_resize_pending = true;
        let same_res_id = gw.turns[&dispatch.turn_id]
            .prepared
            .reservation
            .as_ref()
            .expect("res")
            .id()
            .to_owned();
        let _resized_same = lifecycle
            .resize_websocket_deferred_limit(
                &auth,
                &headers,
                &same_ctx,
                oauth_a_id,
                &gw.turns[&dispatch.turn_id].body,
                Some(&same_res_id),
                None,
            )
            .await
            .expect("same-upstream OAuth resize stays exempt under 7.5M cap");

        // Failover to `api_key_id` MUST apply the >272K surcharge (~18M > 7.5M cap) and reject.
        let api_err = gw
            .validate_candidate_for_send(dispatch.turn_id, api_key_id, None, false)
            .await
            .expect_err(
                "failover to OpenaiApiKey must apply >272K surcharge and reject under 7.5M cap",
            );
        assert_eq!(api_err.status, 429);
        assert_eq!(api_err.code, error_codes::LIMIT_UNSATISFIABLE);

        // Failover to `oauth_b_id` MUST remain exempt (~5.8M < 7.5M cap) and emit openai_oauth on assign.
        gw.validate_candidate_for_send(dispatch.turn_id, oauth_b_id, None, false)
            .await
            .expect("failover to OpenaiOauth oauth-b stays exempt under 7.5M cap");
        gw.assign_connection(dispatch.turn_id, 9, oauth_b_id, "oauth-b");
        assert_eq!(
            gw.turns[&dispatch.turn_id]
                .prepared
                .route_info
                .upstream_kind
                .as_deref(),
            Some("openai_oauth")
        );

        let routes = std::iter::from_fn(|| lifecycle_rx.try_recv().ok())
            .filter_map(|event| match event {
                LifecycleEvent::RouteCompleted {
                    result: Ok(info), ..
                } => Some((info.upstream_id, info.upstream_kind)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            routes,
            vec![
                (oauth_a_id, Some("openai_oauth".to_owned())),
                (oauth_b_id, Some("openai_oauth".to_owned())),
            ],
            "emitted RouteCompleted events must reflect OAuth route and failover"
        );

        gw.fail_dispatch(
            dispatch.turn_id,
            &WebSocketError::new(429, "limit_rejected", "cleanup"),
        )
        .await;
    }

    #[tokio::test]
    async fn ws_multiplexed_sent_collision_emits_turn_attempt_num_and_clears_ambiguity_on_retry() {
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut pricing_rx = bus.attach_lifecycle_pricing(16);
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-retry-collision".to_owned(), bus, &clock);
        observer.mark_authn_reached();

        let mut gateway = terminal_fixture_gateway(&fixture, None);
        // Turn 1 is already active & sent on connection 1. Insert retried Turn 2 sharing connection 1.
        let mut turn2 = Turn {
            auth: fixture.auth.clone(),
            prepared_signers: HashMap::new(),
            initial_selected_upstream_id: Some(Uuid::nil()),
            candidate_oauth: HashMap::new(),
            prepared: PreparedWebSocketTurn {
                oauth_compat: false,
                oauth_transport: true,
                explicit_store: Some(false),
                candidates: Vec::new(),
                observer: Some(observer),
                completion_observer: Arc::new(crate::completion_observer::CompletionObserver::new()),
                prompt_cache_observation_context: None,
                reservation: None,
                deferred_limit_context: None,
                limit_engine: None,
                principal_id: DIRECT_PRINCIPAL.to_owned(),
                key_id: fixture.record.key_hash_b64.clone(),
                model: "gpt-6.2-sol".to_owned(),
                store: false,
                span: Span::none(),
                setup_timings: Default::default(),
                route_info: serde_json::from_value(serde_json::json!({
                    "upstream_id": Uuid::nil(), "upstream_name": "assigned", "model": "gpt-6.2-sol"
                }))
                .unwrap(),
                request_id: "retry-turn".to_owned(),
                unknown_reasoning_plan: WsUnknownReasoningPlan::None,
                has_explicit_affinity: false,
                owner_failover_fallback: None,
                reconciled_body: None,
            },
            body: Arc::new(serde_json::json!({})),
            frame: Bytes::new(),
            lane: Some("lane-2".to_owned()),
            connection_id: Some(1),
            upstream_id: Some(Uuid::nil()),
            pinned: None,
            response_id: Some("resp_retry_2".to_owned()),
            previous_response_id: None,
            steer_parent: None,
            steer_submissions: 0,
            accepted_steers: HashSet::new(),
            controls: VecDeque::new(),
            sent: false,
            attempted: false,
            attempt_num: 1,
            charged_bytes: 0,
            usage: None,
            usage_complete: false,
            incomplete_reason: None,
            plugin_request: None,
            sent_service_tier: None,
            echo_metadata: None,
            metrics: ResponsesStreamMetrics::new(),
            funding_ambiguous: true,
            matched_funding: None,
            matched_funding_response_id: None,
            response_created: false,
            output_recorded: false,
            overload_recorded: false,
            provider_frame_forwarded: false,
            unknown_reasoning_retry: None,
            unknown_reasoning_retried: false,
            pending_affinity_keys: Vec::new(),
            deferred_unestablished: None,
            has_any_oauth_candidate: false,
            all_candidates_oauth: false,
            admitted_session_upstream: None,
            owner_failover_replacement: false,
            owner_failover_requires_api_key: false,
            owner_failover_fallback: None,
            live_failover_candidates: Vec::new(),
            suppressed_failover_error: None,
            rate_limit_epoch: 0,
        };
        turn2.attempt_num = 1;
        gateway.turns.insert(2, turn2);

        gateway.commit_send_attempt(2);
        assert_eq!(gateway.turns[&2].attempt_num, 2);
        assert!(
            !gateway.turns[&2].funding_ambiguous,
            "new attempt commit must clear prior turn ambiguity"
        );

        let _ = gateway.sent(2);
        assert!(gateway.turns[&2].funding_ambiguous);

        let mut observed_attempts = Vec::new();
        while let Ok(event) = pricing_rx.try_recv() {
            if let LifecycleEvent::RequestFundingObserved {
                attempt_num,
                ambiguous,
                ..
            } = event
            {
                observed_attempts.push((attempt_num, ambiguous));
            }
        }
        assert!(
            observed_attempts.contains(&(2, true)),
            "sent() must emit turn's actual attempt_num (2), got: {observed_attempts:?}"
        );
        assert!(!observed_attempts.iter().any(|(attempt, _)| *attempt == 1));
    }

    #[test]
    fn deferred_ws_limit_context_drops_ingress_frame_bytes() {
        let ingress = Bytes::from(vec![b'x'; 4096]);
        let ctx = crate::RequestContext::builder().body_bytes(ingress).build();
        assert_eq!(ctx.body_bytes.len(), 4096);
        let deferred = DeferredWebSocketLimitContext::new(
            ctx,
            Principal {
                id: "test-principal".to_owned(),
                kind: cc_lb_domain::PrincipalKind::ApiKey,
            },
            Vec::new(),
            Uuid::nil(),
            None,
            false,
        );
        assert!(deferred.ctx.body_bytes.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ws_terminal_carries_matched_codex_rate_limits_funding_and_clears_on_retry() {
        use cc_lb_request_log::RequestFunding;

        // Case 1: matched `codex.rate_limits` propagates onto `RequestTerminated`
        // even when a subscriber never sees `UpstreamQuotaFrameObserved`.
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut assembler_rx = bus.attach_lifecycle_assembler(16);
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-terminal-credits".to_owned(), bus, &clock);
        observer.mark_authn_reached();

        let mut gateway = terminal_fixture_gateway(&fixture, Some(observer));
        gateway.connections.insert(1, Uuid::nil());
        gateway.connection_lanes.insert(1, None);
        gateway.turns.get_mut(&1).unwrap().prepared.oauth_transport = true;
        gateway.turns.get_mut(&1).unwrap().response_id = None;

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_ws_credits","status":"in_progress","store":false}}"#,
        );
        assert!(gateway.provider_message(1, &created).await.unwrap().forward);
        // Connection-only `codex.rate_limits` without `response_id` must remain account-only.
        let connection_only_frame = Bytes::from_static(
            br#"{"type":"codex.rate_limits","limit_id":"codex","primary":{"window_minutes":300,"used_percent":100.0},"secondary":{"window_minutes":10080,"used_percent":50.0},"credits":{"has_credits":true,"unlimited":false,"balance":"5.00"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &connection_only_frame)
                .await
                .unwrap()
                .forward
        );
        assert_eq!(gateway.turns[&1].matched_funding, None);
        assert_eq!(gateway.turns[&1].matched_funding_response_id, None);
        // Response-attributed `codex.rate_limits` binds to the active turn and propagates onto `RequestTerminated`.
        let credits_frame = Bytes::from_static(
            br#"{"type":"codex.rate_limits","response_id":"resp_ws_credits","limit_id":"codex","primary":{"window_minutes":300,"used_percent":100.0},"secondary":{"window_minutes":10080,"used_percent":50.0},"credits":{"has_credits":true,"unlimited":false,"balance":"5.00"}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &credits_frame)
                .await
                .unwrap()
                .forward
        );
        let completed = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_ws_credits","status":"completed","service_tier":"ultrafast","usage":{"input_tokens":100,"output_tokens":100}}}"#,
        );
        assert!(
            gateway
                .provider_message(1, &completed)
                .await
                .unwrap()
                .forward
        );

        let mut terminated = None;
        while let Ok(event) = assembler_rx.try_recv() {
            if let LifecycleEvent::RequestTerminated {
                funding_ambiguous,
                funding,
                funding_response_id,
                ..
            } = event
            {
                terminated = Some((funding_ambiguous, funding, funding_response_id));
            }
        }
        assert_eq!(
            terminated,
            Some((false, Some(RequestFunding::CreditsEstimated), None))
        );

        // Case 2: committing a retry attempt clears attempt-1 recorded funding.
        let bus2 = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut assembler_rx2 = bus2.attach_lifecycle_assembler(16);
        let observer2 = LifecycleContext::new("ws-terminal-retry-clear".to_owned(), bus2, &clock);
        observer2.mark_authn_reached();
        observer2.record_attempt_funding(
            1,
            Some(RequestFunding::CreditsEstimated),
            Some("resp_attempt_1".to_owned()),
        );
        let mut gateway2 = terminal_fixture_gateway(&fixture, Some(observer2));
        let turn = gateway2.turns.get_mut(&1).unwrap();
        turn.attempted = false;
        turn.attempt_num = 1;
        turn.upstream_id = Some(Uuid::nil());
        turn.matched_funding = Some(RequestFunding::CreditsEstimated);
        turn.matched_funding_response_id = Some("resp_attempt_1".to_owned());
        gateway2.commit_send_attempt(1);
        assert_eq!(gateway2.turns[&1].attempt_num, 2);
        assert_eq!(gateway2.turns[&1].matched_funding, None);
        assert_eq!(gateway2.turns[&1].matched_funding_response_id, None);
        gateway2.finish_turn(1, None);

        let mut terminated2 = None;
        while let Ok(event) = assembler_rx2.try_recv() {
            if let LifecycleEvent::RequestTerminated {
                funding_ambiguous,
                funding,
                funding_response_id,
                ..
            } = event
            {
                terminated2 = Some((funding_ambiguous, funding, funding_response_id));
            }
        }
        assert_eq!(terminated2, Some((false, None, None)));

        // Case 3: mismatched `funding_response_id` fails closed before `RequestTerminated`.
        let bus3 = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut assembler_rx3 = bus3.attach_lifecycle_assembler(16);
        let observer3 =
            LifecycleContext::new("ws-terminal-response-id-mismatch".to_owned(), bus3, &clock);
        observer3.mark_authn_reached();
        observer3.record_attempt_funding(
            1,
            Some(RequestFunding::CreditsEstimated),
            Some("resp_other".to_owned()),
        );
        let mut gateway3 = terminal_fixture_gateway(&fixture, Some(observer3));
        gateway3.finish_turn(1, None);

        let mut terminated3 = None;
        while let Ok(event) = assembler_rx3.try_recv() {
            if let LifecycleEvent::RequestTerminated {
                funding_ambiguous,
                funding,
                funding_response_id,
                ..
            } = event
            {
                terminated3 = Some((funding_ambiguous, funding, funding_response_id));
            }
        }
        assert_eq!(terminated3, Some((true, None, None)));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn observerless_ws_finish_prices_matched_codex_credits_at_api_tier_and_unmatched_at_included()
     {
        struct RestoreCatalog(Arc<cc_lb_pricing::CatalogSnapshot>);
        impl Drop for RestoreCatalog {
            fn drop(&mut self) {
                cc_lb_pricing::global_catalog().install_snapshot(self.0.as_ref().clone());
            }
        }

        let _guard = DIRECT_PRICING_LOCK.lock().await;
        let _restore = RestoreCatalog(cc_lb_pricing::global_catalog().current());
        cc_lb_pricing::global_catalog().install_snapshot(cc_lb_pricing::CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                "gpt-6.2-sol".to_owned(),
                cc_lb_pricing::Pricing {
                    native: None,
                    model: "gpt-6.2-sol".to_owned(),
                    input_per_million_usd: cc_lb_pricing::UsdPerMillion::from_whole_usd(2),
                    output_per_million_usd: cc_lb_pricing::UsdPerMillion::from_whole_usd(10),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: std::collections::BTreeMap::from([(
                        "ultrafast".to_owned(),
                        cc_lb_pricing::TierRate {
                            input_per_million_usd: cc_lb_pricing::UsdPerMillion::from_whole_usd(6),
                            output_per_million_usd: cc_lb_pricing::UsdPerMillion::from_whole_usd(
                                30,
                            ),
                        },
                    )]),
                },
            )]),
            status: cc_lb_pricing::CatalogStatus::Ok,
            ..cc_lb_pricing::CatalogSnapshot::empty_cost_disabled()
        });

        for (quota_frame, expected_cost) in [
            // Matched `response_id` CreditsEstimated uses catalog 3x ultrafast: 100*$6/M + 100*$30/M = 3_600 micros.
            (
                Some(
                    br#"{"type":"codex.rate_limits","response_id":"resp_embedded_oauth","limit_id":"codex","primary":{"window_minutes":300,"used_percent":100.0},"secondary":{"window_minutes":10080,"used_percent":50.0},"credits":{"has_credits":true,"unlimited":false,"balance":"5.00"}}"#
                        .as_slice(),
                ),
                3_600_i64,
            ),
            // Connection-only `codex.rate_limits` without `response_id` stays unattributed -> 6x Included (7_200).
            (
                Some(
                    br#"{"type":"codex.rate_limits","limit_id":"codex","primary":{"window_minutes":300,"used_percent":100.0},"secondary":{"window_minutes":10080,"used_percent":50.0},"credits":{"has_credits":true,"unlimited":false,"balance":"5.00"}}"#
                        .as_slice(),
                ),
                7_200_i64,
            ),
            // No quota frame falls back to 6x OAuth Included: 100*$12/M + 100*$60/M = 7_200 micros.
            (None, 7_200_i64),
        ] {
            let fixture = DirectAccountingFixture::new().await;
            let reservation = fixture.reserve("gpt-6.2-sol");
            let reservation_id = reservation.id().to_owned();
            let mut gateway = ResponsesWebSocketGateway::new(
                fixture.lifecycle.clone(),
                &fixture.auth,
                HeaderMap::new(),
                16_384,
                8,
            );
            gateway.connections.insert(1, Uuid::nil());
            gateway.connection_lanes.insert(1, None);
            gateway.turns.insert(
                1,
                Turn {
                    auth: fixture.auth.clone(),
                    prepared_signers: HashMap::new(),
                    initial_selected_upstream_id: Some(Uuid::nil()),
                    candidate_oauth: HashMap::new(),
                    prepared: PreparedWebSocketTurn {
                        oauth_compat: false,
                        oauth_transport: true,
                        explicit_store: Some(false),
                        candidates: Vec::new(),
                        observer: None,
                        completion_observer: Arc::new(
                            crate::completion_observer::CompletionObserver::new(),
                        ),
                        prompt_cache_observation_context: None,
                        reservation: Some(reservation),
                        deferred_limit_context: None,
                        limit_engine: Some(fixture.engine.clone()),
                        principal_id: DIRECT_PRINCIPAL.to_owned(),
                        key_id: fixture.record.key_hash_b64.clone(),
                        model: "gpt-6.2-sol".to_owned(),
                        store: false,
                        span: Span::none(),
                        setup_timings: Default::default(),
                        route_info: serde_json::from_value(serde_json::json!({
                            "upstream_id": Uuid::nil(), "upstream_name": "embedded-oauth", "model": "gpt-6.2-sol"
                        }))
                        .unwrap(),
                        request_id: "embedded-oauth-turn".to_owned(),
                        unknown_reasoning_plan: WsUnknownReasoningPlan::None,
                        has_explicit_affinity: false,
                        owner_failover_fallback: None,
                        reconciled_body: None,
input_tokens_estimate: None,
                    },
                    body: Arc::new(serde_json::json!({})),
                    frame: Bytes::new(),
                    lane: None,
                    connection_id: Some(1),
                    upstream_id: Some(Uuid::nil()),
                    pinned: None,
                    response_id: None,
                    previous_response_id: None,
                    steer_parent: None,
                    steer_submissions: 0,
                    accepted_steers: HashSet::new(),
                    controls: VecDeque::new(),
                    sent: true,
                    attempted: true,
                    attempt_num: 1,
                    charged_bytes: 0,
body_charged_bytes: 0,
                    usage: None,
                    usage_complete: false,
                    incomplete_reason: None,
                    plugin_request: None,
                    sent_service_tier: Some("ultrafast".to_owned()),
                    echo_metadata: None,
                    metrics: ResponsesStreamMetrics::new(),
                    funding_ambiguous: false,
                    matched_funding: None,
                    matched_funding_response_id: None,
                    response_created: false,
            output_recorded: false,
            overload_recorded: false,
                    provider_frame_forwarded: false,
                    unknown_reasoning_retry: None,
                    unknown_reasoning_retried: false,
                    pending_affinity_keys: Vec::new(),
                    deferred_unestablished: None,
                    has_any_oauth_candidate: false,
                    all_candidates_oauth: false,
                    admitted_session_upstream: None,
                    owner_failover_replacement: false,
                    owner_failover_requires_api_key: false,
                    owner_failover_fallback: None,
                    live_failover_candidates: Vec::new(),
                    suppressed_failover_error: None,
                    rate_limit_epoch: 0,
                },
            );
            gateway.lanes.insert(
                None,
                Lane {
                    active: Some(1),
                    ..Default::default()
                },
            );

            let created = Bytes::from_static(
                br#"{"type":"response.created","response":{"id":"resp_embedded_oauth","status":"in_progress","store":false}}"#,
            );
            assert!(gateway.provider_message(1, &created).await.unwrap().forward);
            if let Some(frame_bytes) = quota_frame {
                let credits_frame = Bytes::from_static(frame_bytes);
                assert!(
                    gateway
                        .provider_message(1, &credits_frame)
                        .await
                        .unwrap()
                        .forward
                );
            }
            let completed = Bytes::from_static(
                br#"{"type":"response.completed","response":{"id":"resp_embedded_oauth","status":"completed","service_tier":"ultrafast","usage":{"input_tokens":100,"output_tokens":100}}}"#,
            );
            assert!(
                gateway
                    .provider_message(1, &completed)
                    .await
                    .unwrap()
                    .forward
            );
            assert!(gateway.turns.is_empty());
            drop(gateway);
            fixture
                .assert_settled(&reservation_id, "gpt-6.2-sol", expected_cost, 100, 100)
                .await;
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ws_multiplexed_ambiguity_cleared_on_oauth_failover_and_terminal_carries_attempt_credits()
     {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, RouterPipelineCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_domain::TerminalStrategy;
        use cc_lb_request_log::RequestFunding;
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in ws failover funding test")
            }
        }

        const NOW_SECS: u64 = 1_700_000_000;
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW_SECS));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage));
        let (_record, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-mux-failover-credits".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue key");
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: Vec::new(),
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        );
        let pview = Arc::new(PrincipalView::for_tests(
            DIRECT_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            chains,
        ));
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        let auth = crate::authenticate_first(&authn, &headers, &pview)
            .await
            .expect("auth");

        let api_key_id = Uuid::from_u128(0x1111);
        let oauth_a_id = Uuid::from_u128(0x2222);
        let upstreams = vec![
            UpstreamRecord {
                id: api_key_id,
                name: "api-key-primary".to_owned(),
                kind: StorageRecordKind::OpenaiApiKey,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: oauth_a_id,
                name: "oauth-a".to_owned(),
                kind: StorageRecordKind::OpenaiOauth,
                enabled: true,
                ..Default::default()
            },
        ];
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(pview)
            .upstream_records(upstreams)
            .build();
        let dynamic_view = Arc::new(DynamicViewHolder::new(dynamic));
        let bus = Arc::new(cc_lb_control::event_bus::InMemoryBus::new());
        let mut rx = bus.attach_lifecycle_pricing(64);
        let lifecycle = Arc::new(
            Lifecycle::new_with_dynamic_view(
                authn,
                dynamic_view,
                Arc::new(UnusedDispatcher),
                crate::LifecycleConfig::default(),
                clock,
            )
            .with_event_bus(bus),
        );

        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, 1_024 * 1_024, 16);
        let lane_frame = |lane: &str| {
            Bytes::from(
                serde_json::to_vec(&serde_json::json!({
                    "type": "response.create",
                    "stream_id": lane,
                    "model": "gpt-6.2-sol",
                    "service_tier": "ultrafast",
                    "store": false,
                    "input": [{"role": "user", "content": lane}]
                }))
                .unwrap(),
            )
        };
        let d1 = gw
            .client_message(auth.clone(), lane_frame("lane-1"))
            .await
            .expect("admit lane-1")
            .expect("dispatch lane-1");
        gw.assign_connection(d1.turn_id, 1, api_key_id, "api-key-primary");
        gw.validate_send(d1.turn_id).await.expect("validate lane-1");
        let _ = gw.sent(d1.turn_id);

        let d2 = gw
            .client_message(auth.clone(), lane_frame("lane-2"))
            .await
            .expect("admit lane-2")
            .expect("dispatch lane-2");
        let turn2_event_id = gw.turns[&d2.turn_id]
            .prepared
            .observer
            .as_ref()
            .expect("observer attached")
            .event_id()
            .to_owned();
        gw.assign_connection(d2.turn_id, 1, api_key_id, "api-key-primary");
        gw.validate_send(d2.turn_id).await.expect("validate lane-2");
        // Multiplexing on the shared API-key socket emits pre-response attempt-1 ambiguity.
        let _ = gw.sent(d2.turn_id);
        assert!(gw.turns[&d2.turn_id].funding_ambiguous);

        // Pre-response 429 on lane-2 triggers live failover onto OAuth candidate.
        let rate_limited = Bytes::from(
            serde_json::json!({
                "type": "error",
                "status": 429,
                "stream_id": "lane-2",
                "error": {"code": "rate_limit_exceeded", "message": "rate limited"}
            })
            .to_string(),
        );
        let failover = gw
            .provider_message_with_pool_and_opcode(
                1,
                &rate_limited,
                false,
                &WsRelayPoolSnapshot::default(),
            )
            .await
            .expect("429 fails over");
        assert_eq!(failover.dispatches.len(), 1);
        assert_eq!(failover.dispatches[0].candidates[0].upstream_id, oauth_a_id);

        gw.mark_failover_replacement_dialed(d2.turn_id);
        gw.assign_connection(d2.turn_id, 2, oauth_a_id, "oauth-a");
        gw.validate_send(d2.turn_id)
            .await
            .expect("validate failover send on oauth");
        assert_eq!(gw.turns[&d2.turn_id].attempt_num, 2);
        let _ = gw.sent(d2.turn_id);

        for frame in [
            Bytes::from_static(
                br#"{"type":"response.created","stream_id":"lane-2","response":{"id":"resp_ws_failover_credits","status":"in_progress","store":false}}"#,
            ),
            Bytes::from_static(
                br#"{"type":"codex.rate_limits","stream_id":"lane-2","response_id":"resp_ws_failover_credits","limit_id":"codex","primary":{"window_minutes":300,"used_percent":100.0},"secondary":{"window_minutes":10080,"used_percent":50.0},"credits":{"has_credits":true,"unlimited":false,"balance":"5.00"}}"#,
            ),
            Bytes::from_static(
                br#"{"type":"response.completed","stream_id":"lane-2","response":{"id":"resp_ws_failover_credits","status":"completed","service_tier":"ultrafast","usage":{"input_tokens":100,"output_tokens":100}}}"#,
            ),
        ] {
            assert!(
                gw.provider_message_with_pool_and_opcode(
                    2,
                    &frame,
                    false,
                    &WsRelayPoolSnapshot::default(),
                )
                .await
                .expect("oauth response frame")
                .forward
            );
        }
        gw.finish_turn(d1.turn_id, None);

        let mut saw_attempt1_ambig = false;
        let mut saw_attempt2 = false;
        let mut terminal = None;
        while let Ok(event) = rx.try_recv() {
            if event.event_id() != &turn2_event_id {
                continue;
            }
            match event {
                LifecycleEvent::RequestFundingObserved {
                    attempt_num: 1,
                    ambiguous: true,
                    ..
                } => saw_attempt1_ambig = true,
                LifecycleEvent::UpstreamAttempt { attempt_num: 2, .. } => saw_attempt2 = true,
                LifecycleEvent::RequestTerminated {
                    funding_attempt,
                    funding_ambiguous,
                    funding,
                    funding_response_id,
                    upstream_kind,
                    ..
                } => {
                    terminal = Some((
                        funding_attempt,
                        funding_ambiguous,
                        funding,
                        funding_response_id,
                        upstream_kind,
                    ));
                }
                _ => {}
            }
        }
        assert!(saw_attempt1_ambig);
        assert!(saw_attempt2);
        assert_eq!(
            terminal,
            Some((
                Some(2),
                false,
                Some(RequestFunding::CreditsEstimated),
                None,
                Some("openai_oauth".to_owned()),
            ))
        );
    }

    #[tokio::test]
    async fn begin_connection_prepare_strips_renamed_proxy_headers_and_preserves_plugin_cf_access_headers()
     {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, ShapePluginCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in begin_connection_prepare test")
            }
        }
        struct CfAccessInjectingDialect {
            seen_headers: Arc<std::sync::Mutex<Option<HeaderMap>>>,
        }
        impl cc_lb_upstream::UpstreamDialect for CfAccessInjectingDialect {
            fn shape(
                &self,
                context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                *self.seen_headers.lock().expect("seen_headers lock") =
                    Some(context.downstream_headers.clone());
                let mut out_headers = context.downstream_headers.clone();
                out_headers.insert(
                    "cf-access-client-id",
                    http::HeaderValue::from_static("plugin-client-id"),
                );
                out_headers.insert(
                    "cf-access-client-secret",
                    http::HeaderValue::from_static("plugin-client-secret"),
                );
                let url =
                    url::Url::parse("https://gateway.example/responses").expect("valid test URL");
                Ok(builder.shaped_request(
                    url,
                    context.method.clone(),
                    out_headers,
                    context.body_bytes.clone(),
                ))
            }
        }

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage));
        let (_rec, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-proxy-header-shape-test".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue test key");

        let upstream_id = Uuid::from_u128(0xCAFE_BEEF);
        let upstream = UpstreamRecord {
            id: upstream_id,
            name: "gateway".to_owned(),
            kind: StorageRecordKind::OpenaiApiKey,
            enabled: true,
            base_url: Some(url::Url::parse("https://gateway.example/").expect("valid test URL")),
            ..Default::default()
        };

        let seen_headers = Arc::new(std::sync::Mutex::new(None));
        let dialect = Arc::new(CfAccessInjectingDialect {
            seen_headers: Arc::clone(&seen_headers),
        });
        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (None, DialectCache::Explicit(ShapePluginCache { dialect })),
        );

        let view_v1 = Arc::new(
            PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains.clone(),
            )
            .with_proxy_headers(
                Vec::new(),
                vec![http::header::HeaderName::from_static("x-old-iap-jwt")],
                1,
            ),
        );
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut client_headers = HeaderMap::new();
        client_headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        client_headers.insert(
            "x-old-iap-jwt",
            http::HeaderValue::from_static("old-secret"),
        );
        client_headers.insert(
            "x-new-iap-jwt",
            http::HeaderValue::from_static("new-secret"),
        );
        client_headers.insert(
            "cf-access-jwt-assertion",
            http::HeaderValue::from_static("cf-secret"),
        );

        let auth = crate::authenticate_first(&authn, &client_headers, &view_v1)
            .await
            .expect("authenticate at upgrade");

        let dynamic_v1 = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(view_v1)
            .upstream_records(vec![upstream.clone()])
            .build();
        let holder = Arc::new(DynamicViewHolder::new(dynamic_v1));
        let lifecycle = Arc::new(Lifecycle::new_with_dynamic_view(
            authn,
            Arc::clone(&holder),
            Arc::new(UnusedDispatcher),
            crate::LifecycleConfig::default(),
            clock,
        ));

        // Rotate proxy_header config after WebSocket upgrade so current view only names x-new-iap-jwt.
        let view_v2 = Arc::new(
            PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains,
            )
            .with_proxy_headers(
                Vec::new(),
                vec![http::header::HeaderName::from_static("x-new-iap-jwt")],
                2,
            ),
        );
        let dynamic_v2 = DynamicViewBuilder::new(1)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(view_v2)
            .upstream_records(vec![upstream])
            .build();
        holder.store(dynamic_v2);

        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle, &auth, client_headers, 1_024 * 1_024, 16);
        let frame = Bytes::from_static(
            br#"{"type":"response.create","model":"gpt-5","store":false,"input":[{"role":"user","content":"hi"}]}"#,
        );
        let dispatch = gw
            .client_message(auth, frame)
            .await
            .expect("admit ok")
            .expect("dispatch returned");
        let candidate = dispatch.candidates[0].clone();
        let job = gw
            .begin_connection_prepare(&dispatch, &candidate)
            .expect("begin_connection_prepare succeeds");

        let plugin_input = seen_headers
            .lock()
            .expect("seen_headers lock")
            .clone()
            .expect("dialect shape invoked");
        assert!(plugin_input.get("x-old-iap-jwt").is_none());
        assert!(plugin_input.get("x-new-iap-jwt").is_none());
        assert!(plugin_input.get("cf-access-jwt-assertion").is_none());

        assert!(job.sign_headers.get("x-old-iap-jwt").is_none());
        assert!(job.sign_headers.get("x-new-iap-jwt").is_none());
        assert!(job.sign_headers.get("cf-access-jwt-assertion").is_none());
        assert_eq!(
            job.sign_headers
                .get("cf-access-client-id")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-id")
        );
        assert_eq!(
            job.sign_headers
                .get("cf-access-client-secret")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-secret")
        );

        let signed = job.run().await.expect("job.run succeeds");
        assert!(signed.headers.get("x-old-iap-jwt").is_none());
        assert!(signed.headers.get("x-new-iap-jwt").is_none());
        assert!(signed.headers.get("cf-access-jwt-assertion").is_none());
        assert_eq!(
            signed
                .headers
                .get("cf-access-client-id")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-id")
        );
        assert_eq!(
            signed
                .headers
                .get("cf-access-client-secret")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-secret")
        );
    }

    #[tokio::test]
    async fn begin_connection_prepare_strips_proxy_header_registered_during_shaping_while_preserving_plugin_cf_access_headers()
     {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, ShapePluginCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        struct DummySignerFactory;
        impl ApiKeyAwareSignerFactory for DummySignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for DummySignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(DummySigner))
            }
        }
        struct DummySigner;
        #[async_trait::async_trait]
        impl Signer for DummySigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in during-shaping proxy header test")
            }
        }
        struct SwapDuringShapeDialect {
            pending_swap: std::sync::Mutex<
                Option<(
                    Arc<DynamicViewHolder>,
                    Arc<cc_lb_control::dynamic_view::DynamicView>,
                )>,
            >,
        }
        impl cc_lb_upstream::UpstreamDialect for SwapDuringShapeDialect {
            fn shape(
                &self,
                context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                if let Some((holder, next_view)) =
                    self.pending_swap.lock().expect("pending_swap lock").take()
                {
                    holder.store(next_view);
                }
                let mut out_headers = context.downstream_headers.clone();
                out_headers.insert(
                    "cf-access-client-id",
                    http::HeaderValue::from_static("plugin-client-id"),
                );
                out_headers.insert(
                    "cf-access-client-secret",
                    http::HeaderValue::from_static("plugin-client-secret"),
                );
                let url =
                    url::Url::parse("https://gateway.example/responses").expect("valid test URL");
                Ok(builder.shaped_request(
                    url,
                    context.method.clone(),
                    out_headers,
                    context.body_bytes.clone(),
                ))
            }
        }

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage));
        let (_rec, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-during-shape-proxy-header-test".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue test key");

        let upstream_id = Uuid::from_u128(0xCAFE_BABE);
        let upstream = UpstreamRecord {
            id: upstream_id,
            name: "gateway".to_owned(),
            kind: StorageRecordKind::OpenaiApiKey,
            enabled: true,
            base_url: Some(url::Url::parse("https://gateway.example/").expect("valid test URL")),
            ..Default::default()
        };

        let dialect = Arc::new(SwapDuringShapeDialect {
            pending_swap: std::sync::Mutex::new(None),
        });
        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (
                None,
                DialectCache::Explicit(ShapePluginCache {
                    dialect: dialect.clone(),
                }),
            ),
        );

        let view_v1 = Arc::new(
            PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains.clone(),
            )
            .with_proxy_headers(
                Vec::new(),
                vec![http::header::HeaderName::from_static("x-old-iap-jwt")],
                1,
            ),
        );
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut client_headers = HeaderMap::new();
        client_headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        client_headers.insert(
            "x-old-iap-jwt",
            http::HeaderValue::from_static("old-secret"),
        );
        client_headers.insert(
            "x-during-shape-iap-jwt",
            http::HeaderValue::from_static("during-secret"),
        );
        client_headers.insert(
            "cf-access-jwt-assertion",
            http::HeaderValue::from_static("cf-secret"),
        );

        let auth = crate::authenticate_first(&authn, &client_headers, &view_v1)
            .await
            .expect("authenticate at upgrade");

        let dynamic_v1 = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(view_v1)
            .upstream_records(vec![upstream.clone()])
            .build();
        let holder = Arc::new(DynamicViewHolder::new(dynamic_v1));
        let view_v2 = Arc::new(
            PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains,
            )
            .with_proxy_headers(
                Vec::new(),
                vec![http::header::HeaderName::from_static(
                    "x-during-shape-iap-jwt",
                )],
                2,
            ),
        );
        let dynamic_v2 = DynamicViewBuilder::new(1)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(view_v2)
            .upstream_records(vec![upstream])
            .build();
        *dialect.pending_swap.lock().expect("pending_swap lock") =
            Some((Arc::clone(&holder), dynamic_v2));

        let lifecycle = Arc::new(Lifecycle::new_with_dynamic_view(
            authn,
            holder,
            Arc::new(UnusedDispatcher),
            crate::LifecycleConfig::default(),
            clock,
        ));
        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle, &auth, client_headers, 1_024 * 1_024, 16);
        let frame = Bytes::from_static(
            br#"{"type":"response.create","model":"gpt-5","store":false,"input":[{"role":"user","content":"hi"}]}"#,
        );
        let dispatch = gw
            .client_message(auth, frame)
            .await
            .expect("admit ok")
            .expect("dispatch returned");
        let candidate = dispatch.candidates[0].clone();
        let job = gw
            .begin_connection_prepare(&dispatch, &candidate)
            .expect("begin_connection_prepare succeeds");

        assert!(job.sign_headers.get("x-old-iap-jwt").is_none());
        assert!(job.sign_headers.get("x-during-shape-iap-jwt").is_none());
        assert!(job.sign_headers.get("cf-access-jwt-assertion").is_none());
        assert_eq!(
            job.sign_headers
                .get("cf-access-client-id")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-id")
        );
        assert_eq!(
            job.sign_headers
                .get("cf-access-client-secret")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-secret")
        );

        let signed = job.run().await.expect("job.run succeeds");
        assert!(signed.headers.get("x-old-iap-jwt").is_none());
        assert!(signed.headers.get("x-during-shape-iap-jwt").is_none());
        assert!(signed.headers.get("cf-access-jwt-assertion").is_none());
        assert_eq!(
            signed
                .headers
                .get("cf-access-client-id")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-id")
        );
        assert_eq!(
            signed
                .headers
                .get("cf-access-client-secret")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-secret")
        );
    }

    #[tokio::test]
    async fn prepared_ws_connect_job_strips_proxy_header_registered_during_async_signing_and_preserves_plugin_credentials()
     {
        use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
        use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
        use cc_lb_control::api_keys::principal_view::{
            DialectCache, PrincipalView, ShapePluginCache,
        };
        use cc_lb_control::dynamic_view::{DynamicViewBuilder, DynamicViewHolder};
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};
        use cc_lb_upstream::{
            ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer,
            SignerError, SignerFactory, SigningCapability, UpstreamError,
        };

        type PendingViewSwap = Arc<
            std::sync::Mutex<
                Option<(
                    Arc<DynamicViewHolder>,
                    Arc<cc_lb_control::dynamic_view::DynamicView>,
                )>,
            >,
        >;

        struct SwapDuringSignSignerFactory {
            pending_swap: PendingViewSwap,
        }
        impl ApiKeyAwareSignerFactory for SwapDuringSignSignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self {
                    pending_swap: Arc::clone(&self.pending_swap),
                })
            }
        }
        #[async_trait::async_trait]
        impl SignerFactory for SwapDuringSignSignerFactory {
            async fn build(
                &self,
                _upstream: &cc_lb_domain::Upstream,
            ) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(SwapDuringSignSigner {
                    pending_swap: Arc::clone(&self.pending_swap),
                }))
            }
        }
        struct SwapDuringSignSigner {
            pending_swap: PendingViewSwap,
        }
        #[async_trait::async_trait]
        impl Signer for SwapDuringSignSigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                tokio::task::yield_now().await;
                if let Some((holder, next_view)) =
                    self.pending_swap.lock().expect("pending_swap lock").take()
                {
                    holder.store(next_view);
                }
                Ok(SignedRequest::from_shaped(shaped, capability))
            }
            async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }
        struct UnusedDispatcher;
        #[async_trait::async_trait]
        impl crate::UpstreamDispatch for UnusedDispatcher {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<http::Response<crate::Body>, crate::DispatchError> {
                unreachable!("unused dispatcher in during-async-signing proxy header test")
            }
        }
        struct PluginCredsAppendDialect;
        impl cc_lb_upstream::UpstreamDialect for PluginCredsAppendDialect {
            fn shape(
                &self,
                context: &cc_lb_upstream::DialectShapeContext,
                _upstream: &cc_lb_domain::Upstream,
                _principal: &cc_lb_domain::Principal,
                builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                assert!(
                    context
                        .downstream_headers
                        .get("cf-access-client-id")
                        .is_none(),
                    "ingress cf-* headers must already be stripped before dialect shaping"
                );
                let mut out_headers = context.downstream_headers.clone();
                out_headers.insert(
                    "cf-access-client-id",
                    http::HeaderValue::from_static("shared-plugin-client-id"),
                );
                out_headers.insert(
                    "cf-access-client-secret",
                    http::HeaderValue::from_static("plugin-client-secret"),
                );
                let url =
                    url::Url::parse("https://gateway.example/responses").expect("valid test URL");
                Ok(builder.shaped_request(
                    url,
                    context.method.clone(),
                    out_headers,
                    context.body_bytes.clone(),
                ))
            }
        }

        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
                .await
                .expect("open in-memory db"),
        );
        storage.initialize().await.expect("migrate db");
        let keys = Arc::new(KeyStore::new(storage));
        let (_rec, secret) = keys
            .create(
                DIRECT_PRINCIPAL,
                CreateParams {
                    label: "ws-during-sign-proxy-header-test".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("issue test key");

        let upstream_id = Uuid::from_u128(0xCAFE_F00D);
        let upstream = UpstreamRecord {
            id: upstream_id,
            name: "gateway".to_owned(),
            kind: StorageRecordKind::OpenaiApiKey,
            enabled: true,
            base_url: Some(url::Url::parse("https://gateway.example/").expect("valid test URL")),
            ..Default::default()
        };

        let mut chains = HashMap::new();
        chains.insert(
            DIRECT_PRINCIPAL.to_owned(),
            (
                None,
                DialectCache::Explicit(ShapePluginCache {
                    dialect: Arc::new(PluginCredsAppendDialect),
                }),
            ),
        );

        let view_v1 = Arc::new(
            PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains.clone(),
            )
            .with_proxy_headers(
                Vec::new(),
                vec![http::header::HeaderName::from_static("x-old-iap-jwt")],
                1,
            ),
        );
        let authn = Arc::new(BuiltinAuthn::new(keys, clock.clone()));
        let mut client_headers = HeaderMap::new();
        client_headers.insert(
            "x-api-key",
            secret.expose().parse().expect("valid auth header"),
        );
        client_headers.insert(
            "x-old-iap-jwt",
            http::HeaderValue::from_static("old-secret"),
        );
        client_headers.insert(
            "x-reauth-only-iap-jwt",
            http::HeaderValue::from_static("reauth-secret"),
        );
        client_headers.insert(
            "x-during-sign-iap-jwt",
            http::HeaderValue::from_static("sign-secret"),
        );
        client_headers.insert(
            "cf-access-client-id",
            http::HeaderValue::from_static("shared-plugin-client-id"),
        );

        let auth = crate::authenticate_first(&authn, &client_headers, &view_v1)
            .await
            .expect("authenticate at upgrade");

        let pending_swap = Arc::new(std::sync::Mutex::new(None));
        let signer_factory = Arc::new(SwapDuringSignSignerFactory {
            pending_swap: Arc::clone(&pending_swap),
        });
        let dynamic_v1 = DynamicViewBuilder::new(0)
            .signer_factory(signer_factory.clone())
            .principal_view(view_v1)
            .upstream_records(vec![upstream.clone()])
            .build();
        let holder = Arc::new(DynamicViewHolder::new(dynamic_v1));
        let view_v2 = Arc::new(
            PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains.clone(),
            )
            .with_proxy_headers(
                Vec::new(),
                vec![http::header::HeaderName::from_static(
                    "x-reauth-only-iap-jwt",
                )],
                2,
            ),
        );
        let dynamic_v2 = DynamicViewBuilder::new(1)
            .signer_factory(signer_factory.clone())
            .principal_view(view_v2)
            .upstream_records(vec![upstream.clone()])
            .build();
        let view_v3 = Arc::new(
            PrincipalView::for_tests(
                DIRECT_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                chains,
            )
            .with_proxy_headers(
                Vec::new(),
                vec![
                    http::header::HeaderName::from_static("x-during-sign-iap-jwt"),
                    http::header::HeaderName::from_static("cf-access-client-id"),
                ],
                3,
            ),
        );
        let dynamic_v3 = DynamicViewBuilder::new(2)
            .signer_factory(signer_factory)
            .principal_view(view_v3)
            .upstream_records(vec![upstream])
            .build();
        *pending_swap.lock().expect("pending_swap lock") = Some((Arc::clone(&holder), dynamic_v3));

        let lifecycle = Arc::new(Lifecycle::new_with_dynamic_view(
            authn,
            Arc::clone(&holder),
            Arc::new(UnusedDispatcher),
            crate::LifecycleConfig::default(),
            clock,
        ));
        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle, &auth, client_headers, 1_024 * 1_024, 16);
        let frame = Bytes::from_static(
            br#"{"type":"response.create","model":"gpt-5","store":false,"input":[{"role":"user","content":"hi"}]}"#,
        );
        let dispatch = gw
            .client_message(auth, frame)
            .await
            .expect("admit ok")
            .expect("dispatch returned");
        let candidate = dispatch.candidates[0].clone();
        let job = gw
            .begin_connection_prepare(&dispatch, &candidate)
            .expect("begin_connection_prepare succeeds");

        // Publish view_v2 so job.run() reauthentication captures x-reauth-only-iap-jwt before
        // async signing swaps to view_v3 (which drops x-reauth-only-iap-jwt and adds cf-access-client-id).
        holder.store(dynamic_v2);

        let signed = job.run().await.expect("job.run succeeds");
        assert!(signed.headers.get("x-old-iap-jwt").is_none());
        assert!(signed.headers.get("x-reauth-only-iap-jwt").is_none());
        assert!(signed.headers.get("x-during-sign-iap-jwt").is_none());
        let client_ids: Vec<&str> = signed
            .headers
            .get_all("cf-access-client-id")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        assert_eq!(
            client_ids,
            vec!["shared-plugin-client-id"],
            "plugin-generated credential equal in value to stripped ingress header must survive even when cf-access-client-id is configured"
        );
        assert_eq!(
            signed
                .headers
                .get("cf-access-client-secret")
                .and_then(|v| v.to_str().ok()),
            Some("plugin-client-secret")
        );
    }

    #[tokio::test]
    async fn ws_prewarm_never_probes_or_heals_probe_ready_or_cusum() {
        use crate::upstream_health::{CandidateHealth, HealthDegradationReason, LaneAState};
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        // upstream_b has lower quota (0.10 vs 0.80) so it would normally win.
        // Push upstream_b into Demoted then advance clock past half_open_after (30s) -> ProbeReady.
        for _ in 0..3 {
            fixture.lifecycle.record_upstream_overload(
                fixture.upstream_b,
                None,
                HealthDegradationReason::Overload,
            );
        }
        fixture.clock.advance(std::time::Duration::from_secs(35));
        let now_ms =
            u64::try_from(cc_lb_clock::unix_millis(fixture.clock.now())).expect("clock ms");
        assert_eq!(
            fixture
                .lifecycle
                .upstream_availability()
                .classify_candidate(fixture.upstream_b, now_ms),
            CandidateHealth::ProbeReady
        );
        let cusum_before = fixture
            .lifecycle
            .upstream_availability()
            .slot_snapshot(fixture.upstream_b)
            .expect("slot b")
            .cusum_milli;

        // 1. WS prewarm (`generate: false`) must avoid ProbeReady upstream_b and pick healthy upstream_a.
        let mut gw = fixture.gateway(fixture.headers.clone());
        let prewarm_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "generate": false,
                "store": false,
                "input": [{"role": "user", "content": "warm"}]
            }))
            .unwrap(),
        );
        let d_prewarm = gw
            .client_message(fixture.auth.clone(), prewarm_frame)
            .await
            .unwrap()
            .unwrap();
        assert!(d_prewarm.is_prewarm);
        assert_eq!(d_prewarm.candidates[0].upstream_id, fixture.upstream_a);

        // 2. Even if a prewarm turn completes on upstream_b (e.g. Panic Mode), it must NOT
        //    call record_upstream_success_with_epoch or alter Demoted/CUSUM state.
        complete_gateway_turn(
            &mut gw,
            &d_prewarm,
            1,
            fixture.upstream_b,
            "oauth-b",
            "resp_ws_prewarm_b",
        )
        .await;
        let slot_after_prewarm = fixture
            .lifecycle
            .upstream_availability()
            .slot_snapshot(fixture.upstream_b)
            .expect("slot b after prewarm");
        assert_eq!(slot_after_prewarm.lane_a, LaneAState::Demoted);
        assert_eq!(slot_after_prewarm.cusum_milli, cusum_before);

        // Control: real generation turn (no `generate: false`) marks is_prewarm = false and
        // decrements CUSUM on `response.completed`.
        let mut gw_gen = fixture.gateway(fixture.headers.clone());
        let gen_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "store": false,
                "input": [{"role": "user", "content": "real work"}]
            }))
            .unwrap(),
        );
        let d_gen = gw_gen
            .client_message(fixture.auth.clone(), gen_frame)
            .await
            .unwrap()
            .unwrap();
        assert!(!d_gen.is_prewarm);
        complete_gateway_turn(
            &mut gw_gen,
            &d_gen,
            2,
            fixture.upstream_b,
            "oauth-b",
            "resp_ws_gen_b",
        )
        .await;
        let slot_after_gen = fixture
            .lifecycle
            .upstream_availability()
            .slot_snapshot(fixture.upstream_b)
            .expect("slot b after gen");
        assert!(
            slot_after_gen.cusum_milli < cusum_before,
            "real WS generation completion must decrement CUSUM"
        );
    }

    #[tokio::test]
    async fn codex_ws_replays_original_wire_on_pre_response_529() {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let mut gw = fixture.gateway(fixture.headers.clone());
        let frame = Bytes::from_static(
            br#"{ "type":"response.create", "model":"gpt-5.4", "store":false, "input":[{"role":"user","content":"hello"}] }"#,
        );
        let dispatch = gw
            .client_message(fixture.auth.clone(), frame.clone())
            .await
            .unwrap()
            .unwrap();
        let selected = dispatch.candidates[0].upstream_id;
        gw.assign_connection(dispatch.turn_id, 1, selected, "oauth");
        gw.commit_send_attempt(dispatch.turn_id);
        assert_eq!(gw.frame_for_send(&dispatch).unwrap(), frame);
        gw.sent(dispatch.turn_id);
        let overload = Bytes::from_static(
            br#"{"type":"error","status":529,"error":{"code":"overloaded_error","message":"overloaded"}}"#,
        );
        let result = gw.provider_message(1, &overload).await.unwrap();
        assert!(!result.forward);
        assert_eq!(result.dispatches.len(), 1);
        let retry = &result.dispatches[0];
        assert_eq!(retry.frame, frame);
        let replacement = retry.candidates[0].upstream_id;
        assert_ne!(replacement, selected);
        gw.assign_connection(retry.turn_id, 2, replacement, "replacement");
        gw.commit_send_attempt(retry.turn_id);
        assert_eq!(gw.frame_for_send(retry).unwrap(), frame);
    }

    #[tokio::test]
    async fn codex_ws_pre_created_503_records_lane_a_excludes_session_clears_hint_and_fails_over() {
        use crate::upstream_health::LaneAState;

        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let mut headers = fixture.headers.clone();
        headers.insert("session_id", "qa4-session".parse().unwrap());

        // Seed openai_session_hint -> upstream_a (even though upstream_b has better quota 0.10 < 0.80).
        fixture.lifecycle.record_openai_session_hint(
            fixture.auth.principal_id(),
            &headers,
            &serde_json::json!({
                "model": "gpt-5.4",
                "prompt_cache_key": "qa4-hint-key"
            }),
            fixture.upstream_a,
        );

        let prewarm_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "generate": false,
                "prompt_cache_key": "qa4-hint-key",
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        // Confirm hint initially steers reconnect prewarm to upstream_a despite worse quota (0.80 > 0.10).
        let mut hint_before_gw = fixture.gateway(headers.clone());
        let d_hint_before = hint_before_gw
            .client_message(fixture.auth.clone(), prewarm_frame.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_hint_before.candidates[0].upstream_id, fixture.upstream_a);
        hint_before_gw.close();

        // Give upstream_a lower utilization (0.05) for a real generation turn that hits 503.
        {
            let mut guard = fixture.quota_cache.snapshots.lock().unwrap();
            guard.insert(
                fixture.upstream_a,
                vec![
                    prewarm_quota_snapshot("5h", 0.05, "allowed", 1_700_010_000),
                    prewarm_quota_snapshot("7d", 0.05, "allowed", 1_700_100_000),
                ],
            );
        }

        let mut gw = fixture.gateway(headers.clone());
        let frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "prompt_cache_key": "qa4-hint-key",
                "store": false,
                "input": [{"role": "user", "content": "hello"}]
            }))
            .unwrap(),
        );
        let d1 = gw
            .client_message(fixture.auth.clone(), frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d1.candidates[0].upstream_id, fixture.upstream_a);

        gw.assign_connection(d1.turn_id, 1, fixture.upstream_a, "oauth-a");
        gw.commit_send_attempt(d1.turn_id);
        let _ = gw.sent(d1.turn_id);

        // Pre-response.created 503 overload from upstream_a must live-failover to upstream_b,
        // record Lane A only (NOT Lane B 429 cooldown), exclude upstream_a for this session,
        // and clear the matching openai_session_hint.
        let res = gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "error",
                        "error": {
                            "type": "server_is_overloaded",
                            "code": "server_is_overloaded",
                            "message": "The server is currently overloaded."
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(!res.forward);
        assert!(res.errors.is_empty());
        assert_eq!(res.dispatches.len(), 1);
        assert_eq!(
            res.dispatches[0].candidates[0].upstream_id,
            fixture.upstream_b
        );
        assert_eq!(res.dispatches[0].frame, d1.frame);
        assert!(
            gw.session_overloaded_upstreams
                .contains(&fixture.upstream_a)
        );
        assert!(
            !gw.session_rate_limited_upstreams
                .contains(&fixture.upstream_a)
        );

        let slot_a = fixture
            .lifecycle
            .upstream_availability()
            .slot_snapshot(fixture.upstream_a)
            .expect("slot a");
        assert_eq!(slot_a.lane_a, LaneAState::Healthy);
        assert!(slot_a.cusum_milli > 0);
        let now_unix = cc_lb_clock::unix_secs(fixture.clock.now());
        assert!(
            !fixture
                .lifecycle
                .is_ws_rate_limited(fixture.upstream_a, now_unix)
        );

        // Also verify pre-response.created `response.failed` (503/529) triggers the same
        // live failover, Lane A overload recording, session exclusion, and hint clearing.
        {
            let mut guard = fixture.quota_cache.snapshots.lock().unwrap();
            guard.insert(
                fixture.upstream_a,
                vec![
                    prewarm_quota_snapshot("5h", 0.05, "allowed", 1_700_010_000),
                    prewarm_quota_snapshot("7d", 0.05, "allowed", 1_700_100_000),
                ],
            );
        }
        fixture.lifecycle.record_openai_session_hint(
            fixture.auth.principal_id(),
            &headers,
            &serde_json::json!({
                "model": "gpt-5.4",
                "prompt_cache_key": "qa4-hint-key"
            }),
            fixture.upstream_a,
        );
        let mut gw_failed_frame = fixture.gateway(headers.clone());
        let d_failed_frame = gw_failed_frame
            .client_message(
                fixture.auth.clone(),
                Bytes::from(
                    serde_json::to_vec(&serde_json::json!({
                        "type": "response.create",
                        "model": "gpt-5.4",
                        "prompt_cache_key": "qa4-hint-key",
                        "store": false,
                        "input": [{"role": "user", "content": "pre-created response.failed"}]
                    }))
                    .unwrap(),
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_failed_frame.candidates[0].upstream_id, fixture.upstream_a);
        gw_failed_frame.assign_connection(d_failed_frame.turn_id, 1, fixture.upstream_a, "oauth-a");
        gw_failed_frame.commit_send_attempt(d_failed_frame.turn_id);
        let _ = gw_failed_frame.sent(d_failed_frame.turn_id);
        let res_failed_frame = gw_failed_frame
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.failed",
                        "response": {
                            "id": "resp_pre_created_503",
                            "status": "failed",
                            "store": false,
                            "error": {
                                "code": "server_is_overloaded",
                                "message": "The server is currently overloaded."
                            }
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(!res_failed_frame.forward);
        assert!(res_failed_frame.errors.is_empty());
        assert_eq!(res_failed_frame.dispatches.len(), 1);
        assert_eq!(
            res_failed_frame.dispatches[0].candidates[0].upstream_id,
            fixture.upstream_b
        );
        assert!(
            gw_failed_frame
                .session_overloaded_upstreams
                .contains(&fixture.upstream_a)
        );
        assert!(
            !gw_failed_frame
                .session_rate_limited_upstreams
                .contains(&fixture.upstream_a)
        );

        // Restore upstream_a quota to 0.80 (> upstream_b 0.10). A fresh socket's prewarm must now
        // pick upstream_b, proving openai_session_hint pointing to upstream_a was cleared.
        {
            let mut guard = fixture.quota_cache.snapshots.lock().unwrap();
            guard.insert(
                fixture.upstream_a,
                vec![
                    prewarm_quota_snapshot("5h", 0.80, "allowed", 1_700_010_000),
                    prewarm_quota_snapshot("7d", 0.80, "allowed", 1_700_100_000),
                ],
            );
        }
        let mut fresh_gw = fixture.gateway(headers);
        let fresh_dispatch = fresh_gw
            .client_message(fixture.auth.clone(), prewarm_frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fresh_dispatch.candidates[0].upstream_id, fixture.upstream_b);
    }

    #[tokio::test]
    async fn isac_pi_codex_ws_post_created_503_evicts_owner_clears_hint_and_escapes_while_globally_healthy()
     {
        use crate::upstream_health::LaneAState;

        let fixture = PrewarmMultiUpstreamFixture::with_owner_policy(
            cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
        )
        .await;
        let bear = fixture.upstream_a;
        let isac = fixture.upstream_b;
        {
            let mut guard = fixture.quota_cache.snapshots.lock().unwrap();
            guard.insert(
                bear,
                vec![
                    prewarm_quota_snapshot("5h", 0.05, "allowed", 1_700_010_000),
                    prewarm_quota_snapshot("7d", 0.05, "allowed", 1_700_100_000),
                ],
            );
            guard.insert(
                isac,
                vec![
                    prewarm_quota_snapshot("5h", 0.20, "allowed", 1_700_010_000),
                    prewarm_quota_snapshot("7d", 0.20, "allowed", 1_700_100_000),
                ],
            );
        }

        let mut headers = fixture.headers.clone();
        headers.insert("session_id", "isac-pi-session".parse().unwrap());
        let mut ws_gw = fixture.gateway(headers.clone());

        // Turn 1 establishes session_upstream = bear, previous_response_id owner = bear, and session hint = bear.
        let t1_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "prompt_cache_key": "isac-pi-cache",
                "store": false,
                "include": ["reasoning.encrypted_content"],
                "input": [{"role": "user", "content": "turn1"}]
            }))
            .unwrap(),
        );
        let d1 = ws_gw
            .client_message(fixture.auth.clone(), t1_frame)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d1.candidates[0].upstream_id, bear);
        complete_gateway_turn(&mut ws_gw, &d1, 1, bear, "oauth-a", "resp_bear_t1").await;

        // Turn 2 sends previous_response_id = resp_bear_t1, gets response.created then response.failed (503).
        let t2_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "prompt_cache_key": "isac-pi-cache",
                "previous_response_id": "resp_bear_t1",
                "store": false,
                "input": [{"type": "function_call_output", "call_id": "c1", "output": "ok"}]
            }))
            .unwrap(),
        );
        let d2 = ws_gw
            .client_message(fixture.auth.clone(), t2_frame.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d2.candidates[0].upstream_id, bear);
        ws_gw.assign_connection(d2.turn_id, 1, bear, "oauth-a");
        ws_gw.commit_send_attempt(d2.turn_id);
        let _ = ws_gw.sent(d2.turn_id);
        let _ = ws_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.created",
                        "response": {"id": "resp_bear_t2", "status": "in_progress", "store": false}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        let ov_res = ws_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.failed",
                        "response": {
                            "id": "resp_bear_t2",
                            "status": "failed",
                            "store": false,
                            "error": {
                                "code": "server_is_overloaded",
                                "message": "The server is currently overloaded. Please try again later."
                            }
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(
            ov_res.forward,
            "post-response.created 503 forwards raw error frame"
        );
        assert!(ws_gw.session_overloaded_upstreams.contains(&bear));
        let bear_slot = fixture
            .lifecycle
            .upstream_availability()
            .slot_snapshot(bear)
            .expect("bear slot");
        assert_eq!(
            bear_slot.lane_a,
            LaneAState::Healthy,
            "single 503 leaves bear globally Healthy (< failures_to_open=3)"
        );
        assert!(bear_slot.cusum_milli > 0);
        let now_unix = cc_lb_clock::unix_secs(fixture.clock.now());
        assert!(!fixture.lifecycle.is_ws_rate_limited(bear, now_unix));

        // (a) Retry with previous_response_id=resp_bear_t1 returns 400 previous_response_not_found
        //     (since resp_bear_t2 replaced recent and Turn 2's failure collected resp_bear_t1),
        //     and referencing live owner resp_bear_t2 triggers evict_upstream_for_failover(bear),
        //     clearing ws_gw.session_upstream immediately and returning 400 previous_response_not_found.
        let prev_t1_err = ws_gw
            .client_message(fixture.auth.clone(), t2_frame)
            .await
            .expect_err("collected resp_bear_t1 returns previous_response_not_found");
        assert_eq!(prev_t1_err.status, 400);
        assert_eq!(prev_t1_err.code, "previous_response_not_found");

        let t2_owner_retry = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "prompt_cache_key": "isac-pi-cache",
                "previous_response_id": "resp_bear_t2",
                "store": false,
                "input": [{"type": "function_call_output", "call_id": "c1", "output": "ok"}]
            }))
            .unwrap(),
        );
        let prev_t2_err = ws_gw
            .client_message(fixture.auth.clone(), t2_owner_retry)
            .await
            .expect_err("live owner resp_bear_t2 in session_overloaded_upstreams evicts bear and returns previous_response_not_found");
        assert_eq!(prev_t2_err.status, 400);
        assert_eq!(prev_t2_err.code, "previous_response_not_found");
        assert!(prev_t2_err.message.contains("unavailable"));
        assert!(ws_gw.session_upstream.is_none());

        // (b) Next turn (or replay) without previous_response_id escapes bear and routes to isac,
        //     even though bear still has lower utilization (0.05 < 0.20) and is globally Healthy.
        let escape_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "prompt_cache_key": "isac-pi-cache",
                "store": false,
                "input": [{"role": "user", "content": "replay turn2"}]
            }))
            .unwrap(),
        );
        let d_escape = ws_gw
            .client_message(fixture.auth.clone(), escape_frame.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_escape.candidates[0].upstream_id, isac);

        // (c) Verify openai_session_hint for bear was cleared: if bear quota rises above isac,
        //     a fresh socket's prewarm does NOT steer back to bear via stale hint.
        {
            let mut guard = fixture.quota_cache.snapshots.lock().unwrap();
            guard.insert(
                bear,
                vec![
                    prewarm_quota_snapshot("5h", 0.50, "allowed", 1_700_010_000),
                    prewarm_quota_snapshot("7d", 0.50, "allowed", 1_700_100_000),
                ],
            );
        }
        let reconnect_prewarm = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "generate": false,
                "prompt_cache_key": "isac-pi-cache",
                "store": false,
                "input": []
            }))
            .unwrap(),
        );
        let mut reconnect_gw = fixture.gateway(headers);
        let d_reconnect = reconnect_gw
            .client_message(fixture.auth.clone(), reconnect_prewarm)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_reconnect.candidates[0].upstream_id, isac);
    }

    #[tokio::test]
    async fn ws_session_overloaded_panic_fallback_and_xai_pinning_preserved() {
        use cc_lb_storage_api::upstream::{UpstreamKind as StorageRecordKind, UpstreamRecord};

        let fixture = PrewarmMultiUpstreamFixture::new().await;

        // Part A: When all upstreams are session-overloaded on Codex WS, Panic fallback still yields candidates.
        let mut codex_gw = fixture.gateway(fixture.headers.clone());
        codex_gw.record_session_overloaded(fixture.upstream_a);
        codex_gw.record_session_overloaded(fixture.upstream_b);
        let codex_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "gpt-5.4",
                "store": false,
                "input": [{"role": "user", "content": "panic fallback"}]
            }))
            .unwrap(),
        );
        let d_panic = codex_gw
            .client_message(fixture.auth.clone(), codex_frame)
            .await
            .expect("all-session-overloaded Codex WS must fall back in Panic mode")
            .unwrap();
        assert!(!d_panic.candidates.is_empty());

        // Part B: xAI WS pinning (ADR 0017) is preserved: record_session_overloaded and post-created 503
        // never populate session_overloaded_upstreams, and generate:false sets is_prewarm = false.
        let xai_a = Uuid::from_u128(0xAAA1);
        let xai_b = Uuid::from_u128(0xBBB2);
        let xai_upstreams = vec![
            UpstreamRecord {
                id: xai_a,
                name: "xai-a".to_owned(),
                kind: StorageRecordKind::XaiApiKey,
                enabled: true,
                ..Default::default()
            },
            UpstreamRecord {
                id: xai_b,
                name: "xai-b".to_owned(),
                kind: StorageRecordKind::XaiApiKey,
                enabled: true,
                ..Default::default()
            },
        ];
        let current = fixture.dynamic_view.load();
        fixture.dynamic_view.store(
            cc_lb_control::dynamic_view::DynamicViewBuilder::from_view(&current)
                .upstream_records(xai_upstreams)
                .build(),
        );

        let mut xai_gw = ResponsesWebSocketGateway::new(
            fixture.lifecycle.clone(),
            &fixture.auth,
            fixture.headers.clone(),
            1_024 * 1_024,
            16,
        )
        .with_provider(Some(cc_lb_domain::Provider::Xai));
        xai_gw.record_session_overloaded(xai_a);
        assert!(xai_gw.session_overloaded_upstreams.is_empty());

        let xai_frame = Bytes::from(
            serde_json::to_vec(&serde_json::json!({
                "type": "response.create",
                "model": "grok-4.7",
                "generate": false,
                "store": true,
                "input": [{"role": "user", "content": "xai turn"}]
            }))
            .unwrap(),
        );
        let d_xai = xai_gw
            .client_message(fixture.auth.clone(), xai_frame)
            .await
            .unwrap()
            .unwrap();
        assert!(!d_xai.is_prewarm);
        xai_gw.assign_connection(d_xai.turn_id, 1, xai_a, "xai-a");
        xai_gw.commit_send_attempt(d_xai.turn_id);
        let _ = xai_gw.sent(d_xai.turn_id);
        let _ = xai_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.created",
                        "response": {"id": "resp_xai_1", "status": "in_progress", "store": true}
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        let _ = xai_gw
            .provider_message(
                1,
                &Bytes::from(
                    serde_json::json!({
                        "type": "response.failed",
                        "response": {
                            "id": "resp_xai_1",
                            "status": "failed",
                            "error": {"code": "server_is_overloaded", "message": "overloaded"}
                        }
                    })
                    .to_string(),
                ),
            )
            .await
            .unwrap();
        assert!(
            xai_gw.session_overloaded_upstreams.is_empty(),
            "xAI WS must never enter session_overloaded_upstreams"
        );
    }

    #[tokio::test]
    async fn admission_previous_response_not_found_emits_parse_completed_with_model_and_body_bytes()
    {
        let fixture = PrewarmMultiUpstreamFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut assembler_rx = bus.attach_lifecycle_assembler(32);
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("ws-admit-prnf".to_owned(), bus, &clock);
        observer.mark_authn_reached();

        let mut gateway = fixture.gateway(HeaderMap::new());
        gateway.session_oauth = true;

        let body = serde_json::json!({
            "type": "response.create",
            "model": "gpt-6.2-sol",
            "reasoning": { "effort": "high" },
            "previous_response_id": "resp_missing_from_connection",
            "store": false,
            "input": []
        });
        let frame = Bytes::from(serde_json::to_vec(&body).unwrap());
        let expected_len = frame.len() as u64;
        let err = gateway
            .admit_client(
                fixture.auth.clone(),
                frame,
                body,
                Some(observer.clone()),
                "req-admit-prnf",
                std::time::Instant::now(),
                None,
            )
            .await
            .expect_err("unknown previous_response_id on oauth session must return 400");
        terminate_error(&observer, &err);
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "previous_response_not_found");

        let mut parse_info = None;
        let mut terminated_msg = None;
        while let Ok(event) = assembler_rx.try_recv() {
            match event {
                LifecycleEvent::ParseCompleted {
                    result: Ok(info), ..
                } => {
                    parse_info = Some(info);
                }
                LifecycleEvent::RequestTerminated {
                    internal_errors, ..
                } => {
                    terminated_msg = internal_errors.into_iter().find_map(|err| err.message);
                }
                _ => {}
            }
        }
        let info = parse_info.expect("admit_client 400 must emit ParseCompleted");
        assert_eq!(info.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(info.body_bytes, expected_len);
        assert_eq!(info.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(
            terminated_msg.as_deref(),
            Some("The previous response is not available on this connection")
        );
    }

    #[tokio::test]
    async fn ws_large_full_history_replays_do_not_exhaust_ownership_budget() {
        let (lifecycle, auth, headers, upstream_a, _upstream_b, quota_cache, _store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        let max_frame = 256 * 1024;
        let mut gw = ResponsesWebSocketGateway::new(lifecycle, &auth, headers, max_frame, 8)
            .with_session_byte_cap(max_frame * 4)
            .with_codex_backend(true);

        // Build a ~160 KiB JSON request with many nested items so `json_owned_bytes`
        // alone exceeds `max_frame` (> 500 KiB), mirroring the real 7.9 MiB Codex replay.
        let items: Vec<Value> = (0..1200)
            .map(|idx| {
                serde_json::json!({
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": format!("turn-history-item-{idx:04}-{}", "a".repeat(40)) }]
                })
            })
            .collect();
        let req_body = serde_json::json!({
            "type": "response.create",
            "model": "gpt-6.2-sol",
            "instructions": "x".repeat(8192),
            "store": false,
            "input": items,
        });
        assert!(
            json_owned_bytes(&req_body) > max_frame,
            "fixture AST must exceed max_frame to prove AST inflation is not charged"
        );
        let frame = Bytes::from(serde_json::to_vec(&req_body).unwrap());
        assert!(frame.len() < max_frame);

        // Turn 1: full history -> response.created -> response.completed
        let d1 = gw
            .client_message(auth.clone(), frame.clone())
            .await
            .expect("first large turn must be admitted")
            .expect("dispatch");
        gw.connections.insert(1, upstream_a);
        gw.connection_lanes.insert(1, None);
        gw.assign_connection(d1.turn_id, 1, upstream_a, "codex-a");
        gw.commit_send_attempt(d1.turn_id);
        gw.sent(d1.turn_id);

        let created1 = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_large_1","status":"in_progress","store":false}}"#,
        );
        gw.provider_message(1, &created1)
            .await
            .expect("bind_owner must succeed for large turn");
        assert!(
            gw.owners["resp_large_1"].body.get("input").is_none(),
            "ResponseOwner must not retain input payload"
        );
        assert!(
            gw.owners["resp_large_1"].body.get("instructions").is_none(),
            "ResponseOwner must not retain instructions payload"
        );
        assert!(
            gw.turns[&d1.turn_id].body.get("input").is_none(),
            "committed Turn must drop full input payload"
        );
        assert!(
            gw.used_bytes < 8192,
            "post-commit in-flight retained bytes should be bounded metadata only (no frame/AST), got {}",
            gw.used_bytes
        );

        let completed1 = Bytes::from_static(
            br#"{"type":"response.completed","response":{"id":"resp_large_1","status":"completed","usage":{"input_tokens":100,"output_tokens":10}}}"#,
        );
        gw.provider_message(1, &completed1).await.unwrap();
        assert!(
            gw.used_bytes < 1024,
            "post-completion owner+lane metadata must be < 1 KiB, got {}",
            gw.used_bytes
        );

        // Turn 2: consecutive full-history replay while resp_large_1 is still in `recent`.
        let d2 = gw
            .client_message(auth.clone(), frame)
            .await
            .expect("second consecutive large replay must be admitted")
            .expect("dispatch");
        gw.assign_connection(d2.turn_id, 1, upstream_a, "codex-a");
        gw.commit_send_attempt(d2.turn_id);
        gw.sent(d2.turn_id);
        let created2 = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_large_2","status":"in_progress","store":false}}"#,
        );
        gw.provider_message(1, &created2)
            .await
            .expect("second bind_owner must succeed");
        assert!(gw.used_bytes < 8192);
        gw.connection_closed(1, "done");
        gw.close();
        assert_eq!(gw.used_bytes, 0);
    }

    #[tokio::test]
    async fn ws_local_proxy_budget_rejection_settles_as_proxy_error_not_upstream_stream_error() {
        let fixture = DirectAccountingFixture::new().await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.attach_lifecycle_assembler(32);
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = LifecycleContext::new("turn-budget".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let event_id = observer.event_id().to_owned();

        let mut gw = terminal_fixture_gateway(&fixture, Some(observer));
        gw.connections.insert(1, Uuid::nil());
        gw.connection_lanes.insert(1, None);
        gw.slot_cap = 0; // force bind_owner 503 overloaded_error
        gw.turns.get_mut(&1).unwrap().response_id = None;

        let created = Bytes::from_static(
            br#"{"type":"response.created","response":{"id":"resp_overflow","status":"in_progress","store":false}}"#,
        );
        let Err(err) = gw.provider_message(1, &created).await else {
            panic!("slot_cap=0 must reject bind_owner with LocalProxyBudget");
        };
        assert_eq!(err.status, 503);
        assert_eq!(err.code, "overloaded_error");
        assert!(err.is_local_proxy_budget());

        let _ = gw.connection_closed_with_error(1, &err);

        let mut terminal_reason = None;
        let mut terminal_stage = None;
        let mut saw_stream_completed = false;
        while let Ok(event) = events.try_recv() {
            match event {
                LifecycleEvent::StreamCompleted {
                    event_id: ev_id, ..
                } if ev_id == event_id => {
                    saw_stream_completed = true;
                }
                LifecycleEvent::RequestTerminated {
                    event_id: ev_id,
                    reason,
                    internal_errors,
                    ..
                } if ev_id == event_id => {
                    terminal_reason = Some(reason);
                    terminal_stage = internal_errors.first().map(|e| e.stage.clone());
                }
                _ => {}
            }
        }
        assert!(
            !saw_stream_completed,
            "local proxy budget rejection must not emit upstream StreamCompleted"
        );
        assert_eq!(
            terminal_reason,
            Some(cc_lb_lifecycle::TerminationReason::ErrorCode(
                "overloaded_error".to_owned()
            )),
            "local proxy budget rejection must not be disguised as upstream_stream_error"
        );
        assert_eq!(
            terminal_stage,
            Some(cc_lb_domain::InternalErrorStage::Relay)
        );
    }

    #[tokio::test]
    async fn ws_turn_rate_limit_exceeded_fails_over_as_overload_without_rate_limit_cooldown() {
        let (lifecycle, auth, headers, upstream_a, upstream_b, quota_cache, _store) =
            setup_codex_ws_quota_fixture(
                cc_lb_domain::UnavailableOpenaiReasoningOwnerPolicy::StripAndFailover,
            )
            .await;
        quota_cache.set_state(upstream_a, 0.05, "allowed");
        quota_cache.set_state(upstream_b, 0.1, "allowed");

        let mut gw =
            ResponsesWebSocketGateway::new(lifecycle.clone(), &auth, headers, 1024 * 1024, 16)
                .with_codex_backend(true);

        let req = Bytes::from(
            serde_json::json!({
                "type": "response.create",
                "model": "gpt-6.2-sol",
                "store": false,
                "input": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        );
        let d = gw
            .client_message(auth.clone(), req)
            .await
            .unwrap()
            .expect("dispatch");
        assert_eq!(d.candidates[0].upstream_id, upstream_a);
        gw.connections.insert(1, upstream_a);
        gw.connection_lanes.insert(1, None);
        gw.assign_connection(d.turn_id, 1, upstream_a, "oauth-a");
        gw.commit_send_attempt(d.turn_id);
        gw.sent(d.turn_id);

        // Pre-output Codex capacity error (`turn_rate_limit_exceeded`), even with explicit status 429.
        let capacity_err = Bytes::from_static(
            br#"{"type":"error","status":429,"error":{"type":"turn_rate_limit_exceeded","code":"turn_rate_limit_exceeded","message":"Codex is at capacity, please try again later"}}"#,
        );
        let result = gw
            .provider_message_with_pool_and_opcode(
                1,
                &capacity_err,
                false,
                &WsRelayPoolSnapshot::default(),
            )
            .await
            .expect("pre-output capacity overload should live-failover");
        assert!(
            !result.forward,
            "suppressed pre-output capacity error must not be forwarded"
        );
        assert_eq!(
            result.dispatches.len(),
            1,
            "must dispatch live failover to peer upstream"
        );
        assert_eq!(result.dispatches[0].candidates[0].upstream_id, upstream_b);
        assert!(
            gw.session_overloaded_upstreams.contains(&upstream_a),
            "must isolate upstream_a in session_overloaded_upstreams"
        );
        assert!(
            !gw.session_rate_limited_upstreams.contains(&upstream_a),
            "capacity overload must NOT poison session_rate_limited_upstreams"
        );
    }

    #[test]
    fn compact_owner_body_preserves_xai_hermes_and_oversized_metadata_identities() {
        let xai_str = serde_json::json!({
            "model": "grok-4.7",
            "conversation": "conv_xai_123",
            "input": "x".repeat(100_000),
        });
        let compact = compact_owner_body(&xai_str);
        assert_eq!(compact["conversation"], "conv_xai_123");
        assert!(compact.get("input").is_none());

        let xai_obj = serde_json::json!({
            "model": "grok-4.7",
            "conversation": {"id": "conv_obj_456", "extra": "ignored"},
            "input": "x".repeat(100_000),
        });
        let compact = compact_owner_body(&xai_obj);
        assert_eq!(compact["conversation"]["id"], "conv_obj_456");

        let hermes = serde_json::json!({
            "model": "gpt-6.2-sol",
            "session_id": "hermes_sess_789",
            "tags": ["product=hermes-agent", "conversation=hermes_conv_1", "noise=ignored"],
            "metadata": {
                "user_id": "user_session_abc",
                "blob": "z".repeat(10_000),
            },
            "client_metadata": {
                "session_id": "cm_sess_1",
                "blob": "w".repeat(10_000),
            },
            "input": "x".repeat(100_000),
        });
        let compact = compact_owner_body(&hermes);
        assert_eq!(compact["session_id"], "hermes_sess_789");
        assert_eq!(
            compact["tags"],
            serde_json::json!(["product=hermes-agent", "conversation=hermes_conv_1"])
        );
        assert_eq!(compact["metadata"]["user_id"], "user_session_abc");
        assert!(compact["metadata"].get("blob").is_none());
        assert_eq!(compact["client_metadata"]["session_id"], "cm_sess_1");
        assert!(compact["client_metadata"].get("blob").is_none());
    }
}
