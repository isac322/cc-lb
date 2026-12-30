use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    AuthFailure, AuthInfo, LimitDecisionKind, ParseFailure, ParseInfo, RouteFailure, RouteInfo,
    StreamError, StreamSuccess, TerminationReason, UsageSnapshot, UsageSource,
};

/// Default sliding idle TTL before an inactive partial or reservation is swept.
pub const DEFAULT_LIFECYCLE_IDLE_TTL: Duration = Duration::from_secs(300);

/// Default hard upper bound on how long an active partial or reservation may
/// stay live via [`LifecycleEvent::RequestActivity`] heartbeats. Covers the
/// longest Gemini Live connection, 60 minutes, plus 10 minutes to open and
/// settle it.
pub const DEFAULT_LIFECYCLE_MAX_TTL: Duration = Duration::from_secs(4200);

/// Default minimum interval between throttled [`LifecycleEvent::RequestActivity`]
/// emissions on an active stream.
pub const DEFAULT_STREAM_ACTIVITY_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);

/// Application-generated unique identifier for a single request lifecycle.
///
/// Same value the `LifecycleContext` generates as a UUID v7 string. Used as
/// the DB row uniqueness key and for cross-subscriber correlation.
pub type EventId = String;

/// Optional request-scoped setup timings. `serde(flatten)` keeps the eight
/// fields at the top level of the terminal lifecycle event while allowing
/// producers and fixtures to pass them as one value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RequestSetupTimings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_parse_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_structure_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_token_key_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_count_lookup_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_tokenizer_queue_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_serialize_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_tokenize_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare_signer_ms: Option<f64>,
}

/// Timings of one upstream dispatch attempt. `serde(flatten)` keeps the fields
/// at the top level of the terminal lifecycle event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptStageTimings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_ms: Option<u64>,
    /// Dispatch start through response headers. When the attempt ended without
    /// headers, the time spent waiting for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_ttfb_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulkhead_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_reused: Option<bool>,
}

/// Optional request/response I/O observations collected across the request
/// lifecycle. Producers record only finite, nonnegative values. These are
/// nested under `io_timings` on the terminal lifecycle event; persisted
/// request-log DTOs expose the individual fields directly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RequestIoTimings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_first_chunk_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_receive_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_wait_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_process_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_chunk_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_wait_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_process_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_downstream_poll_gap_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_overhead_ms: Option<f64>,
}

/// How the upstream response body ended when it did not end cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamBodyEnd {
    /// The upstream transport reported an error while reading the body.
    TransportError,
    /// The raw body ended cleanly but decoding failed at finish
    /// (for example a missing or mismatched gzip trailer).
    DecodeErrorAfterCleanEnd,
    /// Decoding failed while the raw body was still being received.
    DecodeErrorMidBody,
}

impl UpstreamBodyEnd {
    /// Stable snake_case label, identical to the serde representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TransportError => "transport_error",
            Self::DecodeErrorAfterCleanEnd => "decode_error_after_clean_end",
            Self::DecodeErrorMidBody => "decode_error_mid_body",
        }
    }
}

/// Provider transport/body attribution for a stream, including native WebSocket
/// close diagnostics. Emitted at most once per request, before `StreamCompleted`,
/// via `LifecycleEvent::UpstreamStreamDiagnosticsObserved`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpstreamStreamDiagnostics {
    pub http_version: Option<String>,
    pub request_id: Option<String>,
    pub content_encoding: Option<String>,
    pub content_length: Option<u64>,
    pub body_bytes: u64,
    pub body_end: Option<UpstreamBodyEnd>,
    /// `StreamTerminationCause` snake_case label.
    pub body_error_cause: Option<String>,
    pub body_error_io_kind: Option<String>,
    pub body_error_h2_reason: Option<String>,
    pub message_stop_ms: Option<u64>,
    /// Optional warning or close diagnostic retained after a stream ended.
    /// This may describe a trailing body/decode failure or another
    /// provider-neutral transport condition.
    pub warning_type: Option<String>,
    pub warning_message: Option<String>,
}

/// Fixed vocabulary of events emitted during a single request's lifecycle.
///
/// See the crate-level documentation for the expected sequences.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LifecycleEvent {
    /// Handler entry; emitted once per request before any pipeline work.
    RequestStarted {
        event_id: EventId,
        request_id: String,
        ts_ms: u64,
        stream: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_ref_id: Option<String>,
        /// Endpoint classification resolved at the earliest request boundary
        /// (ingress path via `cc_lb_request_log::RequestEventKind::from_path`,
        /// or `Renewal` for scheduler keepalive publishes). `None` means the
        /// producer did not classify the request.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        event_kind: Option<cc_lb_request_log::RequestEventKind>,
        /// Provider that owns the ingress route, known before routing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ingress_provider: Option<cc_lb_domain::Provider>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<cc_lb_request_log::RequestProtocol>,
    },
    /// Body parsing and shape validation completed.
    ParseCompleted {
        event_id: EventId,
        result: Result<ParseInfo, ParseFailure>,
    },
    /// Authentication (bearer token, principal lookup) completed.
    AuthCompleted {
        event_id: EventId,
        result: Result<AuthInfo, AuthFailure>,
    },
    AuthenticationCompleted {
        event_id: EventId,
        principal_id: String,
        principal_kind: cc_lb_domain::PrincipalKindLite,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_ms: Option<u64>,
    },
    /// Router selection completed.
    RouteCompleted {
        event_id: EventId,
        result: Result<RouteInfo, RouteFailure>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routing_trace: Option<cc_lb_routing_trace::RoutingTrace>,
    },
    /// The provider confirmed the model of a session that was opened without
    /// one. The latest value names the request.
    ModelResolved { event_id: EventId, model: String },
    /// Rate-limit / quota decision.
    LimitDecision {
        event_id: EventId,
        decision: LimitDecisionKind,
    },
    /// An attempt to dispatch to an upstream (may be retried).
    UpstreamAttempt {
        event_id: EventId,
        attempt_num: u32,
        upstream_id: Uuid,
    },
    /// Upstream returned response headers (may be pre-body).
    UpstreamResponseStarted {
        event_id: EventId,
        status: u16,
        #[serde(
            default,
            skip_serializing_if = "cc_lb_request_log::HeaderSnapshot::is_empty"
        )]
        headers: cc_lb_request_log::HeaderSnapshot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bulkhead_wait_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dns_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connect_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection_reused: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shape_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sign_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_ttfb_ms: Option<u64>,
        /// Capture time of the HTTP response headers, before off-path processing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observed_at_unix_millis: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<cc_lb_request_log::RequestProtocol>,
        /// Stored OAuth token generation of the credential that signed this
        /// attempt (HTTP request or WebSocket handshake). Set only for
        /// `openai_oauth` upstreams; `None` means no provenance is known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth_token_generation: Option<u64>,
    },
    /// Provider quota frame handed to off-path consumers without parsing or
    /// copying its bytes. A missing matched response remains account-only.
    UpstreamQuotaFrameObserved {
        event_id: EventId,
        upstream_id: Uuid,
        observed_at_unix_millis: u64,
        frame: bytes::Bytes,
        matched_response_id: Option<String>,
        /// Stored OAuth token generation of the credential that signed the
        /// WebSocket connection carrying this frame. Set only for
        /// `openai_oauth` upstreams.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth_token_generation: Option<u64>,
    },
    /// Off-path estimate from an own-response meter. Ambiguous WebSocket turns
    /// invalidate earlier estimates and remain unknown.
    RequestFundingObserved {
        event_id: EventId,
        attempt_num: u32,
        funding: Option<cc_lb_request_log::RequestFunding>,
        response_id: Option<String>,
        ambiguous: bool,
    },
    RequestLogUpstreamErrorObserved {
        event_id: EventId,
        error_type: String,
        error_message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_error_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after: Option<String>,
    },
    /// Upstream body attribution for an abnormally ended streaming response.
    /// Emitted at most once, before `StreamCompleted`.
    UpstreamStreamDiagnosticsObserved {
        event_id: EventId,
        diagnostics: UpstreamStreamDiagnostics,
    },
    /// Usage counts were observed from an SSE frame or non-stream body.
    UsageObserved {
        event_id: EventId,
        usage: UsageSnapshot,
        source: UsageSource,
    },
    /// The streaming (or non-streaming) response body completed.
    StreamCompleted {
        event_id: EventId,
        result: Result<StreamSuccess, StreamError>,
    },
    /// Terminal event; exactly one per request unless the process is
    /// killed with SIGKILL. See PR #222 observation guarantee.
    RequestTerminated {
        event_id: EventId,
        reason: TerminationReason,
        client_status: u16,
        duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_body_read_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_body_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proxy_setup_ms: Option<u64>,
        #[serde(default, flatten)]
        setup_timings: RequestSetupTimings,
        #[serde(default)]
        io_timings: RequestIoTimings,
        /// Timings of the last dispatch attempt. The terminal snapshot carries
        /// them so that a request ending before `UpstreamResponseStarted`
        /// still persists what was measured.
        #[serde(default, flatten)]
        attempt_timings: AttemptStageTimings,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_body_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_content_delta_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_body_chunk_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finalize_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        internal_errors: Vec<cc_lb_domain::InternalError>,
        /// Endpoint classification mirrored from `RequestStarted` so the
        /// terminal event still categorizes the row when the start event is
        /// lost on the writer channel. `None` means the producer did not
        /// classify the request.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        event_kind: Option<cc_lb_request_log::RequestEventKind>,
        /// Mirrored from `RequestStarted` for the same reason as `event_kind`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ingress_provider: Option<cc_lb_domain::Provider>,
        /// Attempt number whose funding state (`funding_ambiguous`, `funding`,
        /// `funding_response_id`) this terminal snapshot reports.
        ///
        /// `None` on legacy or synthetic terminal events without
        /// producer-tracked attempt funding; `Some(n)` (`n >= 1`) on
        /// producer-emitted terminal events. When `Some(n)` matches or
        /// advances past a subscriber's last observed `UpstreamAttempt`, this
        /// validated terminal funding state overrides earlier attempt-scoped
        /// observations (including stale ambiguity from a retried attempt or
        /// a discarded truncation response).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        funding_attempt: Option<u32>,
        /// Whether late or ambiguous quota evidence invalidated funding.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        funding_ambiguous: bool,
        /// Final unambiguous attempt-scoped funding observed by the producer,
        /// carried on termination so a full subscriber inbox cannot drop
        /// funding evidence and diverge billing from the assembler.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        funding: Option<cc_lb_request_log::RequestFunding>,
        /// Provider response ID matched to `funding` (for WebSocket turns),
        /// verified against `provider_session_id` before applying `funding`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        funding_response_id: Option<String>,
        /// Final routed upstream kind mirrored from the latest successful
        /// `RouteCompleted`, so a full subscriber inbox cannot drop routing
        /// context and misprice an OAuth or failover settlement.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upstream_kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<cc_lb_request_log::RequestProtocol>,
        /// The response carried generated audio. Pricing decides whether the
        /// model bills a flat fee for it, even without token counts. Carried on
        /// termination so that a full subscriber inbox cannot drop it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        audio_returned: bool,
    },
    /// Emitted by the pricing subscriber after cost is computed from usage
    /// counts, model, and upstream kind. The assembler merges these micros
    /// into the request row's cost columns.
    Priced {
        event_id: EventId,
        cost: cc_lb_request_log::CostBreakdown,
    },
    /// Low-frequency liveness heartbeat emitted while an active stream
    /// continues to make progress. Refreshes sliding idle TTLs on already-
    /// tracked partials and limit reservations up to their hard max-TTL cap
    /// without creating new partials or publishing UI updates.
    RequestActivity { event_id: EventId },
}

impl LifecycleEvent {
    /// Extract the correlation ID.
    pub fn event_id(&self) -> &EventId {
        match self {
            Self::RequestStarted { event_id, .. }
            | Self::ParseCompleted { event_id, .. }
            | Self::AuthCompleted { event_id, .. }
            | Self::AuthenticationCompleted { event_id, .. }
            | Self::RouteCompleted { event_id, .. }
            | Self::ModelResolved { event_id, .. }
            | Self::LimitDecision { event_id, .. }
            | Self::UpstreamAttempt { event_id, .. }
            | Self::UpstreamResponseStarted { event_id, .. }
            | Self::UpstreamQuotaFrameObserved { event_id, .. }
            | Self::RequestFundingObserved { event_id, .. }
            | Self::RequestLogUpstreamErrorObserved { event_id, .. }
            | Self::UpstreamStreamDiagnosticsObserved { event_id, .. }
            | Self::UsageObserved { event_id, .. }
            | Self::StreamCompleted { event_id, .. }
            | Self::RequestTerminated { event_id, .. }
            | Self::RequestActivity { event_id }
            | Self::Priced { event_id, .. } => event_id,
        }
    }

    /// Static label suitable for Prometheus metric cardinality.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::RequestStarted { .. } => "request_started",
            Self::ParseCompleted { .. } => "parse_completed",
            Self::AuthCompleted { .. } => "auth_completed",
            Self::AuthenticationCompleted { .. } => "authentication_completed",
            Self::RouteCompleted { .. } => "route_completed",
            Self::ModelResolved { .. } => "model_resolved",
            Self::LimitDecision { .. } => "limit_decision",
            Self::UpstreamAttempt { .. } => "upstream_attempt",
            Self::UpstreamResponseStarted { .. } => "upstream_response_started",
            Self::UpstreamQuotaFrameObserved { .. } => "upstream_quota_frame_observed",
            Self::RequestFundingObserved { .. } => "request_funding_observed",
            Self::RequestLogUpstreamErrorObserved { .. } => "request_log_upstream_error_observed",
            Self::UpstreamStreamDiagnosticsObserved { .. } => {
                "upstream_stream_diagnostics_observed"
            }
            Self::UsageObserved { .. } => "usage_observed",
            Self::StreamCompleted { .. } => "stream_completed",
            Self::RequestTerminated { .. } => "request_terminated",
            Self::RequestActivity { .. } => "request_activity",
            Self::Priced { .. } => "priced",
        }
    }
}
