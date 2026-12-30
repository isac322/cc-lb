//! Per-request guard that guarantees exactly one
//! `LifecycleEvent::RequestTerminated` is emitted per Anthropic-bound request,
//! except for hard process kills (SIGKILL, abort, OOM, power-loss).
//!
//! # Lifecycle
//!
//! 1. `LifecycleContext::new(...)` is constructed at the top of
//!    `lifecycle::handle` (before authn). It generates a fresh `event_id`
//!    (UUID v7) used as the DB row uniqueness key. Until the request
//!    reaches authentication, emitted events stay buffered inside the
//!    context and nothing is published to the bus.
//! 2. As each request phase completes, the lifecycle code calls
//!    `emit_lifecycle` with a `LifecycleEvent::*` variant. The event-driven
//!    subscribers (assembler, pricing, cache observation, etc.) rebuild the
//!    request-event row from those events.
//! 3. On normal completion the lifecycle calls [`LifecycleContext::finish`]
//!    which atomically CAS-es `finalized: false → true` and emits
//!    `LifecycleEvent::RequestTerminated`.
//! 4. On abnormal termination (Drop) the guard runs the same emit path with
//!    `reason = TerminationReason::Dropped`, or as a client-closed request
//!    after [`LifecycleContext::mark_client_left`].
//!
//! [`LifecycleContext::mark_authn_reached`] runs immediately before the
//! authentication attempt and replays the buffer in order. Terminating
//! earlier (router fallback, drain rejection, body-read failure,
//! pre-handler timeout) discards it and suppresses `RequestTerminated`,
//! so a request that never reaches authentication produces no request-log
//! row.
//!
//! # Race safety
//!
//! `finalized` is an `AtomicBool` set via `compare_exchange`. Exactly one of
//! `{finish, Drop}` ever emits. The UNIQUE INDEX on `event_id` in
//! `request_events_v1` is the DB-side safety net for any residual race or
//! restart-after-fallback corner case.

use std::error::Error as StdError;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cc_lb_control::RequestEventBus;
use cc_lb_domain::{InternalError, InternalErrorKind, InternalErrorStage};
use cc_lb_lifecycle::{
    AttemptStageTimings, LifecycleEvent, RequestIoTimings, RequestSetupTimings, TerminationReason,
};
use cc_lb_observability::{RedactionPolicy, redact_internal_errors, truncate_reason};
use cc_lb_storage_api::PrincipalKindLite;
use http::StatusCode;
use uuid::Uuid;

use crate::body_io_timing::BodyIoTiming;
use crate::request_timing::RequestStageTimings;

use cc_lb_clock::{ClockHandle, unix_millis};

const STREAM_ERROR_CHAIN_MAX_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StreamTerminationOutcome {
    Completed,
    UpstreamError,
    ProxyError,
    ClientCancelled,
}

impl StreamTerminationOutcome {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::UpstreamError => "upstream_error",
            Self::ProxyError => "proxy_error",
            Self::ClientCancelled => "client_cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StreamTerminationCause {
    None,
    ProviderError,
    TransportError,
    H2Cancel,
    H2Reset,
    IoReset,
    IoTimeout,
    UnexpectedEof,
    DecodeError,
    FramingError,
    TransformError,
    AffinityError,
    Unknown,
}

impl StreamTerminationCause {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ProviderError => "provider_error",
            Self::TransportError => "transport_error",
            Self::H2Cancel => "h2_cancel",
            Self::H2Reset => "h2_reset",
            Self::IoReset => "io_reset",
            Self::IoTimeout => "io_timeout",
            Self::UnexpectedEof => "unexpected_eof",
            Self::DecodeError => "decode_error",
            Self::FramingError => "framing_error",
            Self::TransformError => "transform_error",
            Self::AffinityError => "affinity_error",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StreamErrorClassification {
    pub(crate) cause: StreamTerminationCause,
    pub(crate) redacted_message: String,
    pub(crate) redacted_chain: String,
    pub(crate) io_kind: Option<String>,
    pub(crate) io_os_error: Option<i32>,
    pub(crate) h2_reason: Option<String>,
}
/// Record the terminal outcome and bounded provider close/error diagnostics on
/// a WebSocket stream span. WebSocket close reasons are provider-controlled,
/// so they must pass through the same redaction and size cap as HTTP errors.
pub(crate) fn record_websocket_terminal_span(
    span: &tracing::Span,
    outcome: StreamTerminationOutcome,
    cause: StreamTerminationCause,
    error_type: Option<&str>,
    error_message: Option<&str>,
) {
    span.record("stream.outcome", outcome.as_str());
    span.record("error.cause", cause.as_str());
    if let Some(error_type) = error_type {
        span.record("error.type", error_type);
    }
    if let Some(error_message) = error_message {
        let policy = RedactionPolicy::default();
        let bounded = truncate_reason(&policy.redact_text(error_message));
        span.record("error.chain", bounded.as_str());
    }
}

pub(crate) fn classify_stream_error(error: &(dyn StdError + 'static)) -> StreamErrorClassification {
    let policy = RedactionPolicy::default();
    let redacted_message = truncate_reason(&policy.redact_text(&error.to_string()));
    let redacted_chain = redacted_error_chain(error, &policy, &redacted_message);
    let mut current = Some(error);
    let mut hyper_error = None;
    let mut h2_error = None;
    let mut io_error = None;

    for _ in 0..STREAM_ERROR_CHAIN_MAX_DEPTH {
        let Some(source) = current else {
            break;
        };
        hyper_error = hyper_error.or_else(|| source.downcast_ref::<hyper::Error>());
        h2_error = h2_error.or_else(|| source.downcast_ref::<h2::Error>());
        io_error = io_error.or_else(|| source.downcast_ref::<io::Error>());
        current = source.source();
    }

    let h2_reason = h2_error
        .and_then(h2::Error::reason)
        .map(|reason| reason.to_string());
    let io_error = h2_error.and_then(h2::Error::get_io).or(io_error);
    let io_kind = io_error.map(|error| format!("{:?}", error.kind()));
    let io_os_error = io_error.and_then(io::Error::raw_os_error);

    let cause = if let Some(error) = h2_error {
        if error.reason() == Some(h2::Reason::CANCEL) {
            StreamTerminationCause::H2Cancel
        } else if error.is_reset() || error.reason().is_some() {
            StreamTerminationCause::H2Reset
        } else if let Some(error) = error.get_io() {
            classify_io_error(error)
        } else {
            StreamTerminationCause::TransportError
        }
    } else if let Some(error) = io_error {
        classify_io_error(error)
    } else if let Some(error) = hyper_error {
        if error.is_incomplete_message() {
            StreamTerminationCause::UnexpectedEof
        } else if error.is_timeout() {
            StreamTerminationCause::IoTimeout
        } else {
            StreamTerminationCause::TransportError
        }
    } else {
        StreamTerminationCause::Unknown
    };

    StreamErrorClassification {
        cause,
        redacted_message,
        redacted_chain,
        io_kind,
        io_os_error,
        h2_reason,
    }
}

fn classify_io_error(error: &io::Error) -> StreamTerminationCause {
    match error.kind() {
        io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::NotConnected => StreamTerminationCause::IoReset,
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => StreamTerminationCause::IoTimeout,
        io::ErrorKind::UnexpectedEof => StreamTerminationCause::UnexpectedEof,
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => {
            StreamTerminationCause::DecodeError
        }
        _ => StreamTerminationCause::TransportError,
    }
}

fn redacted_error_chain(
    error: &(dyn StdError + 'static),
    policy: &RedactionPolicy,
    redacted_message: &str,
) -> String {
    let mut messages = Vec::with_capacity(STREAM_ERROR_CHAIN_MAX_DEPTH);
    messages.push(redacted_message.to_owned());
    let mut current = error.source();

    for _ in 1..STREAM_ERROR_CHAIN_MAX_DEPTH {
        let Some(source) = current else {
            break;
        };
        let message = truncate_reason(&policy.redact_text(&source.to_string()));
        if messages.last() != Some(&message) {
            messages.push(message);
        }
        current = source.source();
    }
    if current.is_some() {
        messages.push("[error chain truncated]".to_owned());
    }

    truncate_reason(&messages.join(": "))
}

pub mod error_codes {
    pub const BODY_TOO_LARGE: &str = "body_too_large";
    pub const BODY_READ_FAILED: &str = "body_read_failed";
    pub const INVALID_JSON: &str = "invalid_json";
    pub const AUTHENTICATION_FAILED: &str = "authentication_failed";
    pub const PRINCIPAL_MISSING: &str = "principal_missing";
    pub const ROUTER_PIPELINE_UNAVAILABLE: &str = "router_pipeline_unavailable";
    pub const ROUTE_NO_UPSTREAM_AFTER_FILTER: &str = "route_no_upstream_after_filter";
    pub const ROUTE_NOT_CONFIGURED: &str = "route_not_configured";
    pub const ROUTE_NOT_FOUND: &str = "route_not_found";
    pub const METHOD_NOT_ALLOWED: &str = "method_not_allowed";
    pub const OPERATION_NOT_SUPPORTED: &str = "operation_not_supported";
    pub const COMPAT_UNSUPPORTED_PARAMETER: &str = "compat_unsupported_parameter";
    pub const DRAIN_REJECTED: &str = "drain_rejected";
    pub const UPSTREAM_AFFINITY_UNAVAILABLE: &str = "upstream_affinity_unavailable";
    pub const LIMIT_REJECTED: &str = "limit_rejected";
    pub const SIGNER_FAILED: &str = "signer_failed";
    pub const UPSTREAM_DISPATCH_FAILED: &str = "upstream_dispatch_failed";
    pub const UPSTREAM_4XX: &str = "upstream_4xx";
    pub const UPSTREAM_5XX: &str = "upstream_5xx";
    pub const UPSTREAM_STREAM_ERROR: &str = "upstream_stream_error";
    pub const UPSTREAM_REFUSAL: &str = "upstream_refusal";
    pub const UPSTREAM_CONTEXT_WINDOW_EXCEEDED: &str = "upstream_context_window_exceeded";
    pub const UPSTREAM_ABNORMAL_STOP: &str = "upstream_abnormal_stop";
    pub const TOWER_TIMEOUT: &str = "tower_timeout";
    pub const TERMINAL_DROPPED: &str = "terminal_dropped";
    pub const CLIENT_CLOSED_REQUEST: &str = "client_closed_request";
    pub const MODEL_NOT_ALLOWED: &str = "model_not_allowed";
    pub const PRINCIPAL_DISABLED: &str = "principal_disabled";
    pub const KEY_REVOKED: &str = "key_revoked";
    pub const KEY_EXPIRED: &str = "key_expired";
    pub const OUTPUT_CAP_EXCEEDED: &str = "output_cap_exceeded";
    pub const LIMIT_UNSATISFIABLE: &str = "limit_unsatisfiable";
    pub const LIMIT_UNAVAILABLE: &str = "limit_unavailable";
    pub const MUSE_SUBSCRIPTION_REQUIRES_MUSE_CODE: &str =
        crate::muse::SUBSCRIPTION_CLIENT_ERROR_CODE;

    /// Request error codes in the order of the shared web contract.
    pub const ALL: &[&str] = &[
        BODY_TOO_LARGE,
        BODY_READ_FAILED,
        INVALID_JSON,
        AUTHENTICATION_FAILED,
        PRINCIPAL_MISSING,
        ROUTER_PIPELINE_UNAVAILABLE,
        ROUTE_NO_UPSTREAM_AFTER_FILTER,
        ROUTE_NOT_CONFIGURED,
        ROUTE_NOT_FOUND,
        METHOD_NOT_ALLOWED,
        OPERATION_NOT_SUPPORTED,
        COMPAT_UNSUPPORTED_PARAMETER,
        DRAIN_REJECTED,
        UPSTREAM_AFFINITY_UNAVAILABLE,
        LIMIT_REJECTED,
        SIGNER_FAILED,
        UPSTREAM_DISPATCH_FAILED,
        UPSTREAM_4XX,
        UPSTREAM_5XX,
        UPSTREAM_STREAM_ERROR,
        UPSTREAM_REFUSAL,
        UPSTREAM_CONTEXT_WINDOW_EXCEEDED,
        UPSTREAM_ABNORMAL_STOP,
        TOWER_TIMEOUT,
        TERMINAL_DROPPED,
        CLIENT_CLOSED_REQUEST,
        MODEL_NOT_ALLOWED,
        PRINCIPAL_DISABLED,
        KEY_REVOKED,
        KEY_EXPIRED,
        OUTPUT_CAP_EXCEEDED,
        LIMIT_UNSATISFIABLE,
        LIMIT_UNAVAILABLE,
        MUSE_SUBSCRIPTION_REQUIRES_MUSE_CODE,
    ];
}

/// Terminal classification carried from a non-handler response producer to
/// `lifecycle_middleware` as a response extension.
///
/// Handlers that answer locally (router fallback, drain gate, local JSON
/// endpoints) attach one of these to the response instead of touching
/// [`LifecycleContext`]; the middleware reads it and calls
/// [`LifecycleContext::terminate_local`] exactly once. Responses without the
/// marker are left to the `Drop` backstop, which is what keeps streaming
/// proxy responses unfinalized until their body finishes.
///
/// Known internal failures (tower timeout, request-body read failure) do NOT
/// use this marker: they attach [`InternalFailure`] instead so the terminal
/// commit carries a typed `InternalError` cause. The marker only classifies
/// the terminal outcome. A request-log row is still produced only when the
/// request reached authentication ([`LifecycleContext::mark_authn_reached`]);
/// a marked response on a pre-authentication request terminates it without
/// emitting anything.
#[derive(Clone, Copy, Debug)]
pub struct TerminalClassification {
    /// Client-visible status recorded as the terminal outcome.
    pub status: StatusCode,
    /// Error classification; `None` means the status itself is the outcome.
    /// Private so producers cannot attach a reasonless internal error code —
    /// only the fixed local catalog below may set one.
    error_code: Option<&'static str>,
}

impl TerminalClassification {
    /// Router fallback: no registered route matched the path.
    pub const ROUTE_NOT_FOUND: Self = Self {
        status: StatusCode::NOT_FOUND,
        error_code: Some(error_codes::ROUTE_NOT_FOUND),
    };
    /// A registered, authenticated operation outside the consistency-safe
    /// provider capability boundary.
    pub const OPERATION_NOT_SUPPORTED: Self = Self {
        status: StatusCode::NOT_FOUND,
        error_code: Some(error_codes::OPERATION_NOT_SUPPORTED),
    };
    /// Only a Muse Code subscription could serve a request from another client.
    pub const MUSE_SUBSCRIPTION_REQUIRES_MUSE_CODE: Self = Self {
        status: StatusCode::FORBIDDEN,
        error_code: Some(error_codes::MUSE_SUBSCRIPTION_REQUIRES_MUSE_CODE),
    };
    /// Method-not-allowed fallback on an otherwise registered path.
    pub const METHOD_NOT_ALLOWED: Self = Self {
        status: StatusCode::METHOD_NOT_ALLOWED,
        error_code: Some(error_codes::METHOD_NOT_ALLOWED),
    };
    /// Drain gate rejected the request while the instance is shutting down.
    pub const DRAIN_REJECTED: Self = Self {
        status: StatusCode::SERVICE_UNAVAILABLE,
        error_code: Some(error_codes::DRAIN_REJECTED),
    };

    pub const MODEL_NOT_ALLOWED: Self = Self {
        status: StatusCode::FORBIDDEN,
        error_code: Some(error_codes::MODEL_NOT_ALLOWED),
    };
    pub const PRINCIPAL_DISABLED: Self = Self {
        status: StatusCode::FORBIDDEN,
        error_code: Some(error_codes::PRINCIPAL_DISABLED),
    };
    pub const PRINCIPAL_MISSING_FORBIDDEN: Self = Self {
        status: StatusCode::FORBIDDEN,
        error_code: Some(error_codes::PRINCIPAL_MISSING),
    };
    pub const KEY_REVOKED: Self = Self {
        status: StatusCode::UNAUTHORIZED,
        error_code: Some(error_codes::KEY_REVOKED),
    };
    pub const KEY_EXPIRED: Self = Self {
        status: StatusCode::UNAUTHORIZED,
        error_code: Some(error_codes::KEY_EXPIRED),
    };
    pub const OUTPUT_CAP_EXCEEDED: Self = Self {
        status: StatusCode::BAD_REQUEST,
        error_code: Some(error_codes::OUTPUT_CAP_EXCEEDED),
    };
    pub const LIMIT_REJECTED: Self = Self {
        status: StatusCode::TOO_MANY_REQUESTS,
        error_code: Some(error_codes::LIMIT_REJECTED),
    };
    pub const LIMIT_UNSATISFIABLE: Self = Self {
        status: StatusCode::TOO_MANY_REQUESTS,
        error_code: Some(error_codes::LIMIT_UNSATISFIABLE),
    };

    /// A locally produced response with no error classification; the status
    /// itself is the outcome.
    pub const fn local(status: StatusCode) -> Self {
        Self {
            status,
            error_code: None,
        }
    }

    /// Error classification carried by this marker; `None` means the status
    /// itself is the outcome.
    pub const fn error_code(&self) -> Option<&'static str> {
        self.error_code
    }
}

/// A known internal failure that terminates the request.
///
/// Carries the client-visible outcome (`status` + `error_code`) together with
/// the typed diagnostic `error` in a single value so a terminal commit can
/// never record the outcome without its cause. Producers attach this to the
/// response as an extension (or call [`LifecycleContext::terminate_failure`]
/// directly); `error.message` is redacted centrally at commit time.
#[derive(Clone, Debug)]
pub struct InternalFailure {
    /// Client-visible status recorded as the terminal outcome.
    pub status: StatusCode,
    /// Terminal `error_code` from the `error_codes` catalog.
    pub error_code: &'static str,
    /// Typed diagnostic appended to the request's `internal_errors` history.
    pub error: InternalError,
}

/// Upstream-returned terminal error codes — the only codes that may be
/// recorded without an `InternalError` cause, because the diagnostic lives in
/// the `upstream_error_*` columns instead of `internal_errors`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpstreamErrorCode {
    /// Upstream answered a 4xx status.
    Upstream4xx,
    /// Upstream answered a 5xx status.
    Upstream5xx,
    /// The upstream response stream failed mid-body.
    StreamError,
    /// Upstream stopped the response abnormally (refusal stop reason).
    Refusal,
    /// Upstream rejected the request for exceeding the context window.
    ContextWindowExceeded,
    /// Upstream ended the response early for another reason, such as an
    /// invalid tool call.
    AbnormalStop,
}

impl UpstreamErrorCode {
    /// Terminal `error_code` string for this classification.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upstream4xx => error_codes::UPSTREAM_4XX,
            Self::Upstream5xx => error_codes::UPSTREAM_5XX,
            Self::StreamError => error_codes::UPSTREAM_STREAM_ERROR,
            Self::Refusal => error_codes::UPSTREAM_REFUSAL,
            Self::ContextWindowExceeded => error_codes::UPSTREAM_CONTEXT_WINDOW_EXCEEDED,
            Self::AbnormalStop => error_codes::UPSTREAM_ABNORMAL_STOP,
        }
    }
}
impl InternalFailure {
    /// Request-body transport failure while reading the request body (400).
    pub fn body_read_failed(error: InternalError) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error_code: error_codes::BODY_READ_FAILED,
            error,
        }
    }

    /// Tower timeout elapsed before the handler produced a response (504).
    pub fn tower_timeout(error: InternalError) -> Self {
        Self {
            status: StatusCode::GATEWAY_TIMEOUT,
            error_code: error_codes::TOWER_TIMEOUT,
            error,
        }
    }
}

#[derive(Clone)]
pub struct LifecycleContext {
    inner: Arc<Inner>,
}

struct Inner {
    event_id: String,
    bus: Arc<dyn RequestEventBus>,
    /// Set once the request reaches the authentication attempt. Until then
    /// lifecycle events are buffered in `TerminalState::pending_events`
    /// instead of reaching the bus.
    authn_reached: AtomicBool,
    funding_ambiguous: AtomicBool,
    funding_recorded: AtomicBool,
    funding_attempt: AtomicU32,
    started_unix_ms: u64,
    started: Instant,
    state: Mutex<TerminalState>,
    finalized: AtomicBool,
    /// Guarantees `AuthenticationCompleted` is published at most once per
    /// request, whether emitted at the HTTP handler entry or inside
    /// `Lifecycle::handle`.
    authentication_completed_emitted: AtomicBool,
    client_left: AtomicBool,
    limit_reservation: Mutex<
        Option<(
            Arc<cc_lb_control::api_keys::limit_engine::LimitEngine>,
            String,
        )>,
    >,
}

/// Status recorded for an HTTP request whose client left early.
pub(crate) const CLIENT_CLOSED_STATUS: u16 = 499;

#[derive(Default)]
struct TerminalState {
    request_id: String,
    event_kind: Option<cc_lb_request_log::RequestEventKind>,
    ingress_provider: Option<cc_lb_domain::Provider>,
    protocol: Option<cc_lb_request_log::RequestProtocol>,
    stream: bool,
    status: u16,
    error_code: Option<&'static str>,
    internal_errors: Vec<InternalError>,
    request_span: Option<tracing::Span>,
    response_stream_span: Option<tracing::Span>,
    retry_count: Option<u32>,
    first_content_delta_ms: Option<u64>,
    usage: Option<TerminalUsage>,
    request_body_read_ms: Option<u64>,
    request_body_bytes: Option<u64>,
    auth_ms: Option<u64>,
    proxy_setup_ms: Option<u64>,
    setup_timings: RequestSetupTimings,
    io_timings: RequestIoTimings,
    attempt_timings: AttemptStageTimings,
    dispatch: Option<PendingDispatch>,
    /// First dispatch of a request whose next attempt has not begun.
    retry_since: Option<Instant>,
    /// Keep-alive registration time of the current attempt. It runs between
    /// signing and dispatch and is reported as part of `proxy_setup_ms`.
    registration_ms: u64,
    upstream_body_ms: Option<u64>,
    first_body_chunk_ms: Option<u64>,
    /// Response-body interval of the current attempt. Termination closes it
    /// when the request ends before the relay reports `upstream_body_ms`.
    response_body: Option<BodyIoTiming>,
    finalize_ms: Option<u64>,
    request_started_emitted: bool,
    funding: Option<cc_lb_request_log::RequestFunding>,
    funding_response_id: Option<String>,
    funding_2xx_seen: bool,
    funding_header_seen: bool,
    audio_returned: bool,
    upstream_kind: Option<String>,
    /// Lifecycle events emitted before the request reached authentication.
    /// Flushed to the bus in order by `mark_authn_reached`, or discarded if
    /// the request terminates first.
    pending_events: Vec<LifecycleEvent>,
}

#[derive(Clone, Copy)]
struct TerminalUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    complete: bool,
}

impl LifecycleContext {
    pub fn new(request_id: String, bus: Arc<dyn RequestEventBus>, clock: &ClockHandle) -> Self {
        Self::started_at(request_id, bus, clock, Instant::now())
    }

    /// Observe a request whose measured duration begins at `started`.
    pub(crate) fn started_at(
        request_id: String,
        bus: Arc<dyn RequestEventBus>,
        clock: &ClockHandle,
        started: Instant,
    ) -> Self {
        let event_id = Uuid::now_v7().to_string();
        let started_unix_ms = (unix_millis(clock.now()).min(u128::from(u64::MAX)) as u64)
            .saturating_sub(elapsed_ms(started, Instant::now()));
        Self {
            inner: Arc::new(Inner {
                event_id,
                bus,
                started_unix_ms,
                started,
                state: Mutex::new(TerminalState {
                    request_id,
                    ..TerminalState::default()
                }),
                finalized: AtomicBool::new(false),
                authn_reached: AtomicBool::new(false),
                funding_ambiguous: AtomicBool::new(false),
                funding_recorded: AtomicBool::new(false),
                funding_attempt: AtomicU32::new(1),
                authentication_completed_emitted: AtomicBool::new(false),
                client_left: AtomicBool::new(false),
                limit_reservation: Mutex::new(None),
            }),
        }
    }

    pub(crate) fn event_id(&self) -> &str {
        &self.inner.event_id
    }

    pub(crate) fn set_success_status(&self, status: StatusCode) {
        let mut state = self.lock_state();
        state.status = status.as_u16();
    }
    pub(crate) fn set_request_span(&self, span: tracing::Span) {
        self.lock_state().request_span.get_or_insert(span);
    }
    pub(crate) fn set_response_stream_span(&self, span: tracing::Span) {
        self.lock_state().response_stream_span.get_or_insert(span);
    }

    pub(crate) fn set_first_content_delta_ms(&self, elapsed_ms: u64) {
        self.lock_state()
            .first_content_delta_ms
            .get_or_insert(elapsed_ms);
    }

    pub(crate) fn set_usage_counts(
        &self,
        usage: &crate::usage_parser::UsageCounts,
        complete: bool,
    ) {
        if !usage.present {
            return;
        }
        let mut state = self.lock_state();
        let complete = complete || state.usage.is_some_and(|usage| usage.complete);
        state.usage = Some(TerminalUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            complete,
        });
    }

    /// Record the endpoint classification resolved from the ingress path at
    /// the earliest request boundary. Emitted on `RequestStarted` so early
    /// rejections (400/413/auth) are categorized before parsing runs.
    pub fn set_event_kind(&self, event_kind: cc_lb_request_log::RequestEventKind) {
        self.lock_state().event_kind = Some(event_kind);
    }

    /// Record the endpoint kind and the provider that owns the ingress route.
    /// An explicit provider scope wins; an unprefixed path is attributed only
    /// when it belongs to exactly one provider.
    pub fn set_ingress(
        &self,
        method: &http::Method,
        path: &str,
        scope: Option<cc_lb_domain::Provider>,
    ) {
        let provider = scope.or_else(|| {
            crate::provider_capability::classify_spelling(method, path, None)
                .map(crate::provider_capability::ProviderCapability::provider)
        });
        let mut state = self.lock_state();
        state.event_kind = Some(cc_lb_request_log::RequestEventKind::from_path(path));
        state.ingress_provider = provider;
    }

    pub(crate) fn set_ingress_provider(&self, provider: cc_lb_domain::Provider) {
        self.lock_state().ingress_provider = Some(provider);
    }

    pub(crate) fn set_protocol(&self, protocol: cc_lb_request_log::RequestProtocol) {
        self.lock_state().protocol = Some(protocol);
    }

    pub(crate) fn set_retained_http_funding(
        &self,
        attempt_num: u32,
        status: StatusCode,
        headers: &cc_lb_request_log::HeaderSnapshot,
    ) {
        let target_attempt = attempt_num.max(1);
        if target_attempt != self.inner.funding_attempt.load(Ordering::Acquire) {
            return;
        }
        let is_2xx = status.is_success();
        let has_codex_headers = is_2xx
            && headers
                .provider_headers
                .keys()
                .any(|key| key.starts_with("x-codex-"));
        let funding = if has_codex_headers {
            cc_lb_request_log::funding_from_header_snapshot(headers)
        } else {
            None
        };
        let mut state = self.lock_state();
        if target_attempt != self.inner.funding_attempt.load(Ordering::Acquire) {
            return;
        }
        self.inner.funding_ambiguous.store(false, Ordering::Release);
        self.inner.funding_recorded.store(true, Ordering::Release);
        state.funding = funding;
        state.funding_response_id = None;
        state.funding_2xx_seen = is_2xx;
        state.funding_header_seen = has_codex_headers;
    }

    pub(crate) fn record_attempt_funding(
        &self,
        attempt_num: u32,
        funding: Option<cc_lb_request_log::RequestFunding>,
        response_id: Option<String>,
    ) {
        if attempt_num != self.inner.funding_attempt.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.lock_state();
        if attempt_num != self.inner.funding_attempt.load(Ordering::Acquire) {
            return;
        }
        if funding.is_none() && state.funding.is_some() {
            self.inner.funding_ambiguous.store(true, Ordering::Release);
            state.funding = None;
            state.funding_response_id = None;
            self.inner.funding_recorded.store(true, Ordering::Release);
        } else {
            state.funding = funding;
            state.funding_response_id = response_id;
            if funding.is_some() {
                self.inner.funding_recorded.store(true, Ordering::Release);
            }
        }
    }

    pub(crate) fn finalize_attempt_funding(
        &self,
        attempt_num: u32,
        provider_session_id: Option<&str>,
    ) {
        if attempt_num != self.inner.funding_attempt.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.lock_state();
        if attempt_num != self.inner.funding_attempt.load(Ordering::Acquire) {
            return;
        }
        if state.funding.is_some()
            && let Some(expected_response_id) = state.funding_response_id.as_deref()
        {
            if provider_session_id == Some(expected_response_id) {
                state.funding_response_id = None;
            } else {
                self.inner.funding_ambiguous.store(true, Ordering::Release);
                state.funding = None;
                state.funding_response_id = None;
                self.inner.funding_recorded.store(true, Ordering::Release);
            }
        }
    }

    pub(crate) fn stream_requested(&self) -> bool {
        self.lock_state().stream
    }

    pub(crate) fn set_attempt_timings(
        &self,
        shape_ms: Option<u64>,
        sign_ms: Option<u64>,
        upstream_ttfb_ms: Option<u64>,
    ) {
        let mut state = self.lock_state();
        if let Some(value) = shape_ms {
            state.attempt_timings.shape_ms = Some(value);
        }
        if let Some(value) = sign_ms {
            state.attempt_timings.sign_ms = Some(value);
        }
        if let Some(value) = upstream_ttfb_ms {
            state.attempt_timings.upstream_ttfb_ms = Some(value);
        }
    }

    /// Record everything measured for the current attempt, replacing any
    /// earlier attempt. The terminal event then describes one whole attempt.
    pub(crate) fn replace_attempt_timings(&self, timings: AttemptStageTimings) {
        self.lock_state().attempt_timings = timings;
    }

    /// Record connection timings measured for the current dispatch attempt.
    /// `Some` values merge without clobbering; `None` leaves the existing
    /// observation untouched so a partially measured failure cannot erase a
    /// successful stage.
    pub(crate) fn set_attempt_connection_timings(
        &self,
        dns_ms: Option<u64>,
        connect_ms: Option<u64>,
        connection_reused: Option<bool>,
    ) {
        let mut state = self.lock_state();
        if let Some(value) = dns_ms {
            state.attempt_timings.dns_ms = Some(value);
        }
        if let Some(value) = connect_ms {
            state.attempt_timings.connect_ms = Some(value);
        }
        if let Some(value) = connection_reused {
            state.attempt_timings.connection_reused = Some(value);
        }
    }

    /// Clear all per-attempt timings before a retry so a later attempt never
    /// inherits the previous attempt's measurements.
    pub(crate) fn reset_attempt_timings(&self) {
        let mut state = self.lock_state();
        state.attempt_timings = AttemptStageTimings::default();
        state.dispatch = None;
        state.registration_ms = 0;
        state.response_body = None;
    }

    /// Count everything since the first dispatch as retry overhead until the
    /// next attempt begins, or until the request ends without one.
    pub(crate) fn begin_retry(&self, first_dispatch: Instant) {
        self.lock_state().retry_since = Some(first_dispatch);
    }

    /// An attempt starts shaping its request.
    pub(crate) fn begin_attempt(&self, started: Instant) {
        let mut state = self.lock_state();
        close_retry(&mut state, started);
        state
            .dispatch
            .get_or_insert_with(|| PendingDispatch::started_at(started));
    }

    pub(crate) fn begin_signing(&self, started: Instant) {
        self.enter_step(DispatchStep::Sign, started);
    }

    pub(crate) fn begin_registration(&self, started: Instant) {
        self.enter_step(DispatchStep::Register, started);
    }

    pub(crate) fn begin_header_wait(
        &self,
        started: Instant,
        connection: Arc<Mutex<RequestStageTimings>>,
    ) {
        if let Some(dispatch) = self.lock_state().dispatch.as_mut() {
            dispatch.enter(DispatchStep::Headers, started);
            dispatch.connection.get_or_insert(connection);
        }
    }

    fn enter_step(&self, step: DispatchStep, started: Instant) {
        if let Some(dispatch) = self.lock_state().dispatch.as_mut() {
            dispatch.enter(step, started);
        }
    }

    /// Response headers arrived: the body interval takes over from the header
    /// wait, whose duration the caller reports as `upstream_ttfb_ms`.
    pub(crate) fn set_response_body(&self, timing: BodyIoTiming) {
        let mut state = self.lock_state();
        if let Some(dispatch) = state.dispatch.take() {
            state.registration_ms = dispatch.registration_ms;
        }
        state.response_body = Some(timing);
    }

    pub(crate) fn set_attempt_bulkhead_wait_ms(&self, elapsed_ms: Option<u64>) {
        if let Some(elapsed_ms) = elapsed_ms {
            self.lock_state().attempt_timings.bulkhead_wait_ms = Some(elapsed_ms);
        }
    }

    /// Record an upstream-returned terminal outcome. Upstream error codes are
    /// the only codes that may be committed without an `InternalError` cause:
    /// their diagnostic lives in the `upstream_error_*` columns, not
    /// `internal_errors`. Known internal failures must use
    /// [`Self::set_failure`]/[`Self::terminate_failure`] instead — there is no
    /// reasonless API that accepts them.
    pub(crate) fn set_upstream_error(&self, status: StatusCode, code: UpstreamErrorCode) {
        let mut state = self.lock_state();
        state.status = status.as_u16();
        state.error_code = Some(code.as_str());
    }

    /// Record a client-closed terminal outcome. HTTP callers use 499;
    /// WebSocket callers use the established 101 lifecycle status.
    pub(crate) fn set_client_closed(&self, status: StatusCode) {
        let mut state = self.lock_state();
        state.status = status.as_u16();
        state.error_code = Some(error_codes::CLIENT_CLOSED_REQUEST);
    }

    /// The client disconnected before the proxy had a response for it. Only
    /// names the Drop backstop, so work that outlives the connection can still
    /// record its real outcome.
    pub fn mark_client_left(&self) {
        self.inner.client_left.store(true, Ordering::Release);
    }

    /// Commit a known internal failure: status, error code, and typed cause
    /// in a single state update so the outcome can never be recorded without
    /// its reason. The cause is appended to the accumulated
    /// `internal_errors` history (after any non-fatal diagnostics) and its
    /// message is redacted centrally. No-op once finalized.
    pub(crate) fn set_failure(&self, failure: InternalFailure) {
        let mut state = self.lock_state();
        if self.inner.finalized.load(Ordering::Acquire) {
            return;
        }
        state.status = failure.status.as_u16();
        state.error_code = Some(failure.error_code);
        push_internal_error(&mut state, failure.error);
    }

    /// Append a non-fatal internal diagnostic (e.g. a filter or shape
    /// fallback that recovered). The message is redacted centrally. No-op
    /// once finalized — a diagnostic recorded after the terminal snapshot
    /// would never be persisted.
    pub(crate) fn record_internal_error(&self, error: InternalError) {
        let mut state = self.lock_state();
        if self.inner.finalized.load(Ordering::Acquire) {
            return;
        }
        push_internal_error(&mut state, error);
    }

    pub(crate) fn set_termination_timings(
        &self,
        proxy_setup_ms: Option<u64>,
        upstream_body_ms: Option<u64>,
        first_body_chunk_ms: Option<u64>,
    ) {
        let mut state = self.lock_state();
        if let Some(value) = proxy_setup_ms {
            state.proxy_setup_ms = Some(value);
        }
        if let Some(value) = upstream_body_ms {
            state.upstream_body_ms = Some(value);
        }
        if let Some(value) = first_body_chunk_ms {
            state.first_body_chunk_ms = Some(value);
        }
    }

    /// Store the measured ingress body read duration and, on success, its
    /// exact collected byte length.
    pub fn set_request_body_timing(
        &self,
        request_body_read_ms: u64,
        request_body_bytes: Option<u64>,
    ) {
        let mut state = self.lock_state();
        state.request_body_read_ms = Some(request_body_read_ms);
        if let Some(value) = request_body_bytes {
            state.request_body_bytes = Some(value);
        }
    }
    /// Merge a completed request/response I/O timing snapshot.
    ///
    /// Missing fields never erase observations recorded by another lifecycle
    /// owner, so ingress, response, and cancellation paths may publish
    /// independent snapshots before finalization.
    pub fn set_io_timings(&self, timings: RequestIoTimings) {
        let mut state = self.lock_state();
        merge_io_timings(&mut state.io_timings, timings);
    }

    pub(crate) fn set_finalize_ms(&self, finalize_ms: u64) {
        self.lock_state().finalize_ms = Some(finalize_ms);
    }

    pub(crate) fn set_upstream_body_ms_if_absent(&self, upstream_body_ms: u64) {
        let mut state = self.lock_state();
        state.upstream_body_ms.get_or_insert(upstream_body_ms);
    }

    pub(crate) fn set_setup_timings(&self, timings: RequestSetupTimings) {
        self.lock_state().setup_timings = timings;
    }

    pub(crate) fn finish(&self) {
        if self
            .inner
            .finalized
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        self.inner.emit_terminated(None);
    }

    /// Marks that this request reached the authentication attempt. Until this
    /// is called, no lifecycle event reaches the bus: pre-auth events are
    /// buffered and replayed here, or discarded if the request terminates
    /// first.
    ///
    /// The state lock is held across the flag flip and the drain so a
    /// concurrent `emit_or_buffer` waiting on that lock cannot publish a later
    /// event ahead of the buffered earlier ones.
    pub fn mark_authn_reached(&self) {
        let mut state = self.lock_state();
        if self.inner.authn_reached.swap(true, Ordering::AcqRel) {
            return;
        }
        for event in std::mem::take(&mut state.pending_events) {
            self.inner.bus.publish_lifecycle(event);
        }
    }

    /// Terminal entry point for locally produced responses classified by a
    /// [`TerminalClassification`] response extension. Emits `RequestStarted`
    /// if it has not been emitted, records the classification, and publishes
    /// `RequestTerminated`. Idempotent: a later call is a no-op once
    /// finalized.
    ///
    /// `classification.error_code()` of `None` means the status itself is the
    /// outcome, with no error classification (a locally produced response).
    /// Known internal failures must not pass through here — they carry an
    /// [`InternalFailure`] extension and commit via [`Self::terminate_failure`].
    pub fn terminate_local(&self, classification: TerminalClassification) {
        self.emit_request_started(false);
        match classification.error_code() {
            Some(code) => {
                let mut state = self.lock_state();
                state.status = classification.status.as_u16();
                state.error_code = Some(code);
            }
            None => self.set_success_status(classification.status),
        }
        self.finish();
    }

    /// Terminal entry point for a known internal failure. Emits
    /// `RequestStarted` if it has not been emitted, commits status + error
    /// code + typed cause in one state update via [`Self::set_failure`], and
    /// publishes `RequestTerminated`. Idempotent: a later call is a no-op
    /// once finalized.
    pub fn terminate_failure(&self, failure: InternalFailure) {
        self.emit_request_started(false);
        self.set_failure(failure);
        self.finish();
    }

    /// Body-cap rejection before the server has read the request body.
    ///
    /// The sole dedicated terminal entry point: unlike every other
    /// classification it must also emit `ParseCompleted::BodyTooLarge`, which
    /// callers cannot express through [`Self::terminate_failure`].
    pub fn terminate_body_too_large(&self, limit_bytes: u64) {
        self.emit_request_started(false);
        self.emit_lifecycle(LifecycleEvent::ParseCompleted {
            event_id: self.event_id().to_owned(),
            result: Err(cc_lb_lifecycle::ParseFailure::BodyTooLarge { limit_bytes }),
        });
        self.set_failure(InternalFailure {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            error_code: error_codes::BODY_TOO_LARGE,
            error: InternalError {
                stage: InternalErrorStage::Ingress,
                kind: InternalErrorKind::InvalidInput,
                message: Some(format!(
                    "request body exceeded limit of {limit_bytes} bytes"
                )),
            },
        });
        self.finish();
    }

    /// Publish the `RequestStarted` lifecycle event.
    ///
    /// Should be called exactly once at handler entry, after the request has
    /// been parsed enough to know whether the client asked for a streaming
    /// response. Idempotent: a second call is a no-op, so terminal paths may
    /// emit it unconditionally to cover requests the handler never saw.
    pub(crate) fn emit_request_started(&self, stream: bool) {
        let (request_id, event_kind, ingress_provider, protocol) = {
            let mut state = self.lock_state();
            if state.request_started_emitted {
                return;
            }
            state.request_started_emitted = true;
            state.stream = stream;
            (
                state.request_id.clone(),
                state.event_kind,
                state.ingress_provider,
                state.protocol,
            )
        };
        self.inner.emit_or_buffer(LifecycleEvent::RequestStarted {
            event_id: self.inner.event_id.clone(),
            request_id,
            ts_ms: self.inner.started_unix_ms,
            stream,
            source_kind: Some("proxy".to_owned()),
            source_ref_id: None,
            ingress_provider,
            event_kind,
            protocol,
        });
    }

    /// Publish a lifecycle event on the bus.
    ///
    /// Call sites construct the event with `event_id: self.event_id().to_owned()`.
    /// This is fire-and-forget: overflow drops the event and increments the
    /// bus-side drop counter.
    pub(crate) fn emit_lifecycle(&self, event: LifecycleEvent) {
        match &event {
            LifecycleEvent::AuthCompleted {
                result: Ok(info), ..
            } => {
                self.lock_state().auth_ms = info.auth_ms;
            }
            LifecycleEvent::UpstreamAttempt { attempt_num, .. } => {
                self.lock_state().retry_count = Some(attempt_num.saturating_sub(1));
            }
            LifecycleEvent::UpstreamResponseStarted {
                bulkhead_wait_ms,
                dns_ms,
                connect_ms,
                connection_reused,
                protocol,
                ..
            } => {
                let mut state = self.lock_state();
                state.attempt_timings.bulkhead_wait_ms = *bulkhead_wait_ms;
                state.attempt_timings.dns_ms = *dns_ms;
                state.attempt_timings.connect_ms = *connect_ms;
                state.attempt_timings.connection_reused = *connection_reused;
                if let Some(protocol) = protocol {
                    state.protocol = Some(*protocol);
                }
            }
            _ => {}
        }
        self.inner.emit_or_buffer(event);
    }

    pub(crate) fn set_audio_returned(&self) {
        self.lock_state().audio_returned = true;
    }

    /// Attach or replace the admitted `LimitEngine` reservation directly so
    /// stream activity heartbeats refresh its idle TTL losslessly even across
    /// failover attempts or saturated subscriber channels.
    pub(crate) fn attach_limit_reservation(
        &self,
        engine: Arc<cc_lb_control::api_keys::limit_engine::LimitEngine>,
        reservation_id: String,
    ) {
        let mut slot = self
            .inner
            .limit_reservation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = (!reservation_id.is_empty()).then_some((engine, reservation_id));
    }

    /// Clear any currently attached `LimitEngine` reservation (e.g., when a
    /// failover attempt drops and refunds a prior reservation before retry).
    pub(crate) fn clear_limit_reservation(&self) {
        *self
            .inner
            .limit_reservation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Emit a low-frequency stream activity heartbeat while an active request
    /// continues to make progress. Checks `finalized` atomically so completed
    /// observers skip work without acquiring `TerminalState`.
    pub(crate) fn emit_request_activity(&self) {
        if self.inner.finalized.load(Ordering::Acquire) {
            return;
        }
        let target = self
            .inner
            .limit_reservation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some((engine, reservation_id)) = target {
            engine.touch_reservation_by_id(&reservation_id);
        }
        self.inner.emit_or_buffer(LifecycleEvent::RequestActivity {
            event_id: self.inner.event_id.clone(),
        });
    }

    /// Record the authenticated principal identity for this request.
    ///
    /// Emitted once per request as early as the `Authenticated` proof exists —
    /// at the server handler right after `Lifecycle::authenticate`, before the
    /// body is read — so requests that terminate on body-read, size-cap, or
    /// JSON-validation exits still carry their real principal in metrics and
    /// their authentication time in the request row.
    /// Idempotent: exactly one `AuthenticationCompleted` per request, even when
    /// both the server handler entry and `Lifecycle::handle` emit.
    pub(crate) fn emit_authentication_completed(
        &self,
        principal_id: String,
        principal_kind: PrincipalKindLite,
        auth_ms: u64,
    ) {
        // Idempotent: exactly one `AuthenticationCompleted` per request, even
        // when both the server handler entry and `Lifecycle::handle` emit.
        if self
            .inner
            .authentication_completed_emitted
            .swap(true, Ordering::AcqRel)
        {
            return;
        }
        self.lock_state().auth_ms = Some(auth_ms);
        self.inner
            .emit_or_buffer(LifecycleEvent::AuthenticationCompleted {
                event_id: self.inner.event_id.clone(),
                principal_id,
                principal_kind,
                auth_ms: Some(auth_ms),
            });
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, TerminalState> {
        self.inner
            .state
            .lock()
            .expect("terminal observer state mutex poisoned")
    }
}

// OTLP integers are signed. Keep unrepresentable unsigned values on tracing's
// original decimal-string path instead of truncating or rounding them.
pub(crate) use cc_lb_proxy_telemetry::completion_observer::numeric_attribute;

fn record_terminal_span(
    span: &tracing::Span,
    state: &TerminalState,
    error_code: Option<&'static str>,
    duration_ms: u64,
    unaccounted_ms: u64,
) {
    let outcome = match error_code {
        Some(code) if code == error_codes::CLIENT_CLOSED_REQUEST => "client_cancelled",
        _ if state.status == 499 => "client_cancelled",
        _ if state.status == 408 || state.status == 504 => "timeout",
        _ if error_code.is_some() => "error",
        _ => "success",
    };
    let status_code = (state.status != 0).then_some(i64::from(state.status));
    let otel_status_code = error_code
        .filter(|code| *code != error_codes::CLIENT_CLOSED_REQUEST)
        .map(|_| "ERROR");
    let retry_count = state.retry_count.map(i64::from);
    let input_tokens = state.usage.map(|usage| usage.input_tokens);
    let output_tokens = state.usage.map(|usage| usage.output_tokens);
    let cache_creation_input_tokens = state.usage.map(|usage| usage.cache_creation_input_tokens);
    let cache_read_input_tokens = state.usage.map(|usage| usage.cache_read_input_tokens);
    let usage_completeness = state.usage.map(|usage| {
        if usage.complete && error_code.is_none() {
            "complete"
        } else {
            "partial"
        }
    });

    tracing::record_all!(
        span,
        "cc_lb.request.outcome" = outcome,
        "http.response.status_code" = status_code,
        "error.type" = error_code,
        "otel.status_code" = otel_status_code,
        "cc_lb.request.duration_ms" = numeric_attribute(Some(duration_ms)).as_value(),
        "cc_lb.request.unaccounted_ms" = numeric_attribute(Some(unaccounted_ms)).as_value(),
        "cc_lb.request.finalize_ms" = numeric_attribute(state.finalize_ms).as_value(),
        "cc_lb.upstream.bulkhead_wait_ms" =
            numeric_attribute(state.attempt_timings.bulkhead_wait_ms).as_value(),
        "cc_lb.upstream.dns_ms" = numeric_attribute(state.attempt_timings.dns_ms).as_value(),
        "cc_lb.upstream.connect_ms" =
            numeric_attribute(state.attempt_timings.connect_ms).as_value(),
        "cc_lb.upstream.shape_ms" = numeric_attribute(state.attempt_timings.shape_ms).as_value(),
        "cc_lb.upstream.sign_ms" = numeric_attribute(state.attempt_timings.sign_ms).as_value(),
        "cc_lb.upstream.ttfb_ms" =
            numeric_attribute(state.attempt_timings.upstream_ttfb_ms).as_value(),
        "cc_lb.response.first_body_chunk_ms" =
            numeric_attribute(state.first_body_chunk_ms).as_value(),
        "cc_lb.response.first_content_delta_ms" =
            numeric_attribute(state.first_content_delta_ms).as_value(),
        "cc_lb.upstream.connection_reused" = state.attempt_timings.connection_reused,
        "cc_lb.request.retry_count" = retry_count,
        "gen_ai.usage.input_tokens" = numeric_attribute(input_tokens).as_value(),
        "gen_ai.usage.output_tokens" = numeric_attribute(output_tokens).as_value(),
        "gen_ai.usage.cache_creation_input_tokens" =
            numeric_attribute(cache_creation_input_tokens).as_value(),
        "gen_ai.usage.cache_read_input_tokens" =
            numeric_attribute(cache_read_input_tokens).as_value(),
        "cc_lb.usage.completeness" = usage_completeness,
    );
}

/// Append a diagnostic to the accumulated internal-error history with its
/// message redacted and truncated through the central policy. The observer is
/// the sole owner of this vector; every producer enters through here so no
/// unredacted message can reach the terminal snapshot.
fn push_internal_error(state: &mut TerminalState, error: InternalError) {
    let mut redacted = redact_internal_errors(std::slice::from_ref(&error));
    state.internal_errors.append(&mut redacted);
}
fn merge_io_timings(current: &mut RequestIoTimings, update: RequestIoTimings) {
    if let Some(value) = update.request_body_first_chunk_ms {
        current.request_body_first_chunk_ms = Some(value);
    }
    if let Some(value) = update.request_body_receive_ms {
        current.request_body_receive_ms = Some(value);
    }
    if let Some(value) = update.request_body_wait_ms {
        current.request_body_wait_ms = Some(value);
    }
    if let Some(value) = update.request_body_process_ms {
        current.request_body_process_ms = Some(value);
    }
    if let Some(value) = update.request_body_chunk_count {
        current.request_body_chunk_count = Some(value);
    }
    if let Some(value) = update.response_body_wait_ms {
        current.response_body_wait_ms = Some(value);
    }
    if let Some(value) = update.response_body_process_ms {
        current.response_body_process_ms = Some(value);
    }
    if let Some(value) = update.response_body_downstream_poll_gap_ms {
        current.response_body_downstream_poll_gap_ms = Some(value);
    }
    if let Some(value) = update.retry_overhead_ms {
        current.retry_overhead_ms = Some(value);
    }
}

/// The local and header-wait steps of an attempt, in order.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum DispatchStep {
    Shape,
    Sign,
    /// Registering the request with cache keep-alive.
    Register,
    Headers,
}

/// An attempt that has not received response headers. Exactly one step is open
/// at a time, so an attempt that ends early still accounts for all its time.
/// Concurrent fan-out calls share it: it follows the furthest call.
struct PendingDispatch {
    step: DispatchStep,
    step_started: Instant,
    shape_ms: Option<u64>,
    sign_ms: Option<u64>,
    registration_ms: u64,
    headers_ms: Option<u64>,
    connection: Option<Arc<Mutex<RequestStageTimings>>>,
}

impl PendingDispatch {
    fn started_at(started: Instant) -> Self {
        Self {
            step: DispatchStep::Shape,
            step_started: started,
            shape_ms: None,
            sign_ms: None,
            registration_ms: 0,
            headers_ms: None,
            connection: None,
        }
    }

    fn end_step(&mut self, now: Instant) {
        let elapsed = elapsed_ms(self.step_started, now);
        match self.step {
            DispatchStep::Shape => self.shape_ms = Some(elapsed),
            DispatchStep::Sign => self.sign_ms = Some(elapsed),
            DispatchStep::Register => self.registration_ms = elapsed,
            DispatchStep::Headers => self.headers_ms = Some(elapsed),
        }
    }

    /// Steps only advance, so a slower concurrent call cannot rewind the clock.
    fn enter(&mut self, step: DispatchStep, now: Instant) {
        if step <= self.step {
            return;
        }
        self.end_step(now);
        self.step = step;
        self.step_started = now;
    }
}

fn elapsed_ms(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

fn close_retry(state: &mut TerminalState, now: Instant) {
    if let Some(since) = state.retry_since.take() {
        state.io_timings.retry_overhead_ms =
            Some(now.saturating_duration_since(since).as_secs_f64() * 1_000.0);
    }
}

fn close_dispatch(state: &mut TerminalState, now: Instant) {
    let Some(mut dispatch) = state.dispatch.take() else {
        return;
    };
    if state.attempt_timings.upstream_ttfb_ms.is_some() {
        // A failed truncation retry: the relayed response keeps the timings of
        // the attempt that produced it, and its body interval spans the retry.
        return;
    }
    dispatch.end_step(now);
    state.registration_ms = dispatch.registration_ms;
    let timings = &mut state.attempt_timings;
    // One fan-out call's own durations can overlap the steps recorded here.
    timings.shape_ms = dispatch.shape_ms;
    timings.sign_ms = dispatch.sign_ms;
    timings.upstream_ttfb_ms = dispatch.headers_ms;
    if let Some(connection) = dispatch.connection {
        let connection = connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        timings.bulkhead_wait_ms = timings.bulkhead_wait_ms.or(connection.bulkhead_wait_ms);
        timings.dns_ms = timings.dns_ms.or(connection.dns_ms);
        timings.connect_ms = timings.connect_ms.or(connection.connect_ms);
        timings.connection_reused = timings.connection_reused.or(connection.connection_reused);
    }
}

fn close_response_body(state: &mut TerminalState) {
    let Some(timing) = state.response_body.take() else {
        return;
    };
    if state.upstream_body_ms.is_some() {
        return;
    }
    let now = Instant::now();
    let opened_at = timing.opened_at();
    let since_open = |at: Instant| elapsed_ms(opened_at, at);
    state.upstream_body_ms = Some(since_open(now));
    state.first_body_chunk_ms = timing.first_chunk_at().map(since_open);
    merge_io_timings(&mut state.io_timings, timing.snapshot_at(now));
}

fn retry_overhead_ms_for_accounting(retry_overhead_ms: Option<f64>) -> Option<u64> {
    retry_overhead_ms
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value as u64)
}

fn terminal_accounted_ms(state: &TerminalState) -> u64 {
    [
        state.request_body_read_ms,
        state.auth_ms,
        state.proxy_setup_ms,
        state.attempt_timings.shape_ms,
        state.attempt_timings.sign_ms,
        state.attempt_timings.upstream_ttfb_ms,
        state.upstream_body_ms,
        state.finalize_ms,
        retry_overhead_ms_for_accounting(state.io_timings.retry_overhead_ms),
    ]
    .into_iter()
    .flatten()
    .fold(0_u64, u64::saturating_add)
}

impl Inner {
    /// Publish a lifecycle event on the bus, or buffer it until the request
    /// reaches authentication.
    fn emit_or_buffer(&self, event: LifecycleEvent) {
        match &event {
            LifecycleEvent::RouteCompleted {
                result: Ok(info), ..
            } => {
                let mut state = self
                    .state
                    .lock()
                    .expect("terminal observer state mutex poisoned");
                state.upstream_kind = info.upstream_kind.clone();
            }
            LifecycleEvent::UpstreamAttempt { attempt_num, .. } => {
                self.funding_attempt.store(*attempt_num, Ordering::Release);
                self.funding_ambiguous.store(false, Ordering::Release);
                if self.funding_recorded.swap(false, Ordering::AcqRel) {
                    let mut state = self
                        .state
                        .lock()
                        .expect("terminal observer state mutex poisoned");
                    state.funding = None;
                    state.funding_response_id = None;
                    state.funding_2xx_seen = false;
                    state.funding_header_seen = false;
                }
            }
            LifecycleEvent::UpstreamResponseStarted {
                status, headers, ..
            } if (200..300).contains(status) => {
                let has_codex_headers = headers
                    .provider_headers
                    .keys()
                    .any(|key| key.starts_with("x-codex-"));
                let observed = if has_codex_headers {
                    cc_lb_request_log::funding_from_header_snapshot(headers)
                } else {
                    None
                };
                let mut state = self
                    .state
                    .lock()
                    .expect("terminal observer state mutex poisoned");
                self.funding_recorded.store(true, Ordering::Release);
                if state.funding_2xx_seen {
                    if state.funding_header_seen != has_codex_headers
                        || (has_codex_headers && state.funding != observed)
                    {
                        self.funding_ambiguous.store(true, Ordering::Release);
                    }
                } else {
                    state.funding_2xx_seen = true;
                    state.funding_header_seen = has_codex_headers;
                    if has_codex_headers {
                        state.funding = observed;
                        state.funding_response_id = None;
                    }
                }
            }
            LifecycleEvent::RequestFundingObserved {
                attempt_num,
                ambiguous: true,
                ..
            } if *attempt_num == self.funding_attempt.load(Ordering::Acquire) => {
                let mut state = self
                    .state
                    .lock()
                    .expect("terminal observer state mutex poisoned");
                if *attempt_num == self.funding_attempt.load(Ordering::Acquire) {
                    self.funding_ambiguous.store(true, Ordering::Release);
                    state.funding = None;
                    state.funding_response_id = None;
                    self.funding_recorded.store(true, Ordering::Release);
                }
            }
            LifecycleEvent::RequestFundingObserved {
                attempt_num,
                funding,
                response_id,
                ambiguous: false,
                ..
            } if *attempt_num == self.funding_attempt.load(Ordering::Acquire) => {
                let mut state = self
                    .state
                    .lock()
                    .expect("terminal observer state mutex poisoned");
                if *attempt_num == self.funding_attempt.load(Ordering::Acquire) {
                    state.funding = *funding;
                    state.funding_response_id = response_id.clone();
                    self.funding_recorded.store(true, Ordering::Release);
                }
            }
            LifecycleEvent::UpstreamQuotaFrameObserved {
                matched_response_id: None,
                ..
            } => {
                self.funding_ambiguous.store(true, Ordering::Release);
            }
            _ => {}
        }
        if self.authn_reached.load(Ordering::Acquire) {
            self.bus.publish_lifecycle(event);
            return;
        }
        let mut state = self
            .state
            .lock()
            .expect("terminal observer state mutex poisoned");
        // Re-check under the lock: `mark_authn_reached` may have flipped the
        // flag and drained the buffer between the load and the lock.
        if self.authn_reached.load(Ordering::Acquire) {
            drop(state);
            self.bus.publish_lifecycle(event);
        } else {
            state.pending_events.push(event);
        }
    }

    fn emit_terminated(&self, fallback_error_code: Option<&'static str>) {
        let mut state = self
            .state
            .lock()
            .expect("terminal observer state mutex poisoned");
        // A request that never reached authentication leaves no request-log
        // row: drop any buffered pre-auth events and skip `RequestTerminated`.
        // When authentication was reached, any events still buffered are
        // drained here so they always precede `RequestTerminated` on the bus.
        let publish_terminated = self.authn_reached.load(Ordering::Acquire);
        let pending = std::mem::take(&mut state.pending_events);
        let effective_error_code = state.error_code.or(fallback_error_code);
        let reason = match effective_error_code {
            None => TerminationReason::Success,
            Some(code) if code == error_codes::TERMINAL_DROPPED => TerminationReason::Dropped,
            Some(code) => TerminationReason::ErrorCode(code.to_owned()),
        };
        let now = Instant::now();
        close_retry(&mut state, now);
        close_dispatch(&mut state, now);
        close_response_body(&mut state);
        let registration_ms = state.registration_ms;
        state.proxy_setup_ms = state
            .proxy_setup_ms
            .map(|setup_ms| setup_ms.saturating_add(registration_ms));
        let duration_ms = self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        // I/O child intervals and diagnostic markers overlap their parent stages.
        // Retry overhead is a disjoint parent interval and is accounted once.
        let accounted_ms = terminal_accounted_ms(&state);
        let unaccounted_ms = duration_ms.saturating_sub(accounted_ms);
        for span in [
            state.request_span.as_ref(),
            state.response_stream_span.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            record_terminal_span(
                span,
                &state,
                effective_error_code,
                duration_ms,
                unaccounted_ms,
            );
        }
        if publish_terminated {
            for event in pending {
                self.bus.publish_lifecycle(event);
            }
            let funding_attempt = Some(self.funding_attempt.load(Ordering::Acquire).max(1));
            let funding_ambiguous = self.funding_ambiguous.load(Ordering::Acquire);
            let funding = (!funding_ambiguous).then_some(state.funding).flatten();
            let funding_response_id = if !funding_ambiguous && funding.is_some() {
                state.funding_response_id.clone()
            } else {
                None
            };
            self.bus
                .publish_lifecycle(LifecycleEvent::RequestTerminated {
                    event_id: self.event_id.clone(),
                    reason,
                    client_status: state.status,
                    duration_ms,
                    request_body_read_ms: state.request_body_read_ms,
                    request_body_bytes: state.request_body_bytes,
                    proxy_setup_ms: state.proxy_setup_ms,
                    setup_timings: state.setup_timings,
                    io_timings: state.io_timings,
                    attempt_timings: state.attempt_timings,
                    upstream_body_ms: state.upstream_body_ms,
                    first_content_delta_ms: state.first_content_delta_ms,
                    first_body_chunk_ms: state.first_body_chunk_ms,
                    finalize_ms: state.finalize_ms,
                    internal_errors: state.internal_errors.clone(),
                    ingress_provider: state.ingress_provider,
                    event_kind: state.event_kind,
                    funding_attempt,
                    funding_ambiguous,
                    funding,
                    funding_response_id,
                    upstream_kind: state.upstream_kind.clone(),
                    protocol: state.protocol,
                    audio_returned: state.audio_returned,
                });
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if self.finalized.load(Ordering::Acquire) {
            return;
        }
        if self
            .finalized
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        if self.client_left.load(Ordering::Acquire) {
            let state = self
                .state
                .get_mut()
                .expect("terminal observer state mutex poisoned");
            if state.error_code.is_none() {
                state.status = CLIENT_CLOSED_STATUS;
            }
            self.emit_terminated(Some(error_codes::CLIENT_CLOSED_REQUEST));
        } else {
            self.emit_terminated(Some(error_codes::TERMINAL_DROPPED));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing_subscriber::layer::{Context as LayerContext, SubscriberExt as _};
    use tracing_subscriber::{Layer, Registry};

    use super::*;
    use cc_lb_clock::SystemClock;
    use cc_lb_control::event_bus::InMemoryBus;

    #[test]
    fn request_error_codes_match_web_contract() {
        let codes: Vec<String> = serde_json::from_str(include_str!(
            "../../../web/src/lib/__contract__/request_error_codes.json"
        ))
        .expect("request error code contract must be a JSON array of strings");

        assert_eq!(codes, error_codes::ALL);
        for (index, code) in codes.iter().enumerate() {
            assert!(
                !codes.iter().take(index).any(|previous| previous == code),
                "duplicate request error code: {code}"
            );
        }
    }

    fn subscribe(bus: &Arc<InMemoryBus>) -> tokio::sync::broadcast::Receiver<LifecycleEvent> {
        bus.subscribe_lifecycle()
    }
    #[derive(Clone, Default)]
    struct RequestTimingLayer {
        span_ids: Arc<Mutex<Vec<Id>>>,
        values: Arc<Mutex<HashMap<String, u64>>>,
    }

    impl<S> Layer<S> for RequestTimingLayer
    where
        S: Subscriber,
    {
        fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, _ctx: LayerContext<'_, S>) {
            if attrs.metadata().name() == "proxy.handle" {
                self.span_ids
                    .lock()
                    .expect("request timing span ids lock")
                    .push(id.clone());
            }
        }

        fn on_record(&self, id: &Id, values: &Record<'_>, _ctx: LayerContext<'_, S>) {
            if self
                .span_ids
                .lock()
                .expect("request timing span ids lock")
                .contains(id)
            {
                values.record(&mut RequestTimingVisitor {
                    values: &self.values,
                });
            }
        }
    }

    struct RequestTimingVisitor<'a> {
        values: &'a Arc<Mutex<HashMap<String, u64>>>,
    }

    impl Visit for RequestTimingVisitor<'_> {
        fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
        fn record_i64(&mut self, field: &Field, value: i64) {
            self.record_u64(
                field,
                u64::try_from(value).expect("nonnegative request timing"),
            );
        }

        fn record_u64(&mut self, field: &Field, value: u64) {
            if matches!(
                field.name(),
                "cc_lb.request.finalize_ms" | "cc_lb.request.unaccounted_ms"
            ) {
                self.values
                    .lock()
                    .expect("request timing values lock")
                    .insert(field.name().to_owned(), value);
            }
        }
    }

    fn request_span() -> (tracing::Span, Arc<Mutex<HashMap<String, u64>>>) {
        let layer = RequestTimingLayer::default();
        let values = Arc::clone(&layer.values);
        let subscriber = Registry::default().with(layer);
        let span = tracing::subscriber::with_default(subscriber, || {
            tracing::info_span!(
                "proxy.handle",
                cc_lb.request.finalize_ms = tracing::field::Empty,
                cc_lb.request.unaccounted_ms = tracing::field::Empty,
            )
        });
        (span, values)
    }

    type TerminalSpanValues = Arc<Mutex<HashMap<Id, HashMap<String, String>>>>;

    #[derive(Clone, Default)]
    struct TerminalSpanLayer {
        values: TerminalSpanValues,
    }

    impl<S: Subscriber> Layer<S> for TerminalSpanLayer {
        fn on_record(&self, id: &Id, values: &Record<'_>, _ctx: LayerContext<'_, S>) {
            let mut recorded = self.values.lock().expect("terminal span values lock");
            values.record(&mut TerminalSpanVisitor {
                values: recorded.entry(id.clone()).or_default(),
            });
        }
    }

    struct TerminalSpanVisitor<'a> {
        values: &'a mut HashMap<String, String>,
    }

    impl Visit for TerminalSpanVisitor<'_> {
        fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
        fn record_i64(&mut self, field: &Field, value: i64) {
            self.values
                .insert(field.name().to_owned(), value.to_string());
        }

        fn record_u64(&mut self, field: &Field, value: u64) {
            self.values
                .insert(field.name().to_owned(), value.to_string());
        }

        fn record_bool(&mut self, field: &Field, value: bool) {
            self.values
                .insert(field.name().to_owned(), value.to_string());
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            self.values
                .insert(field.name().to_owned(), value.to_owned());
        }
    }

    fn terminal_spans() -> ([tracing::Span; 2], TerminalSpanValues) {
        let layer = TerminalSpanLayer::default();
        let values = Arc::clone(&layer.values);
        let subscriber = Registry::default().with(layer);
        let spans = tracing::subscriber::with_default(subscriber, new_terminal_spans);
        (spans, values)
    }

    fn new_terminal_spans() -> [tracing::Span; 2] {
        macro_rules! span {
            ($name:literal) => {
                tracing::info_span!(
                    $name,
                    cc_lb.request.outcome = tracing::field::Empty,
                    cc_lb.request.duration_ms = tracing::field::Empty,
                    cc_lb.request.retry_count = tracing::field::Empty,
                    cc_lb.request.unaccounted_ms = tracing::field::Empty,
                    http.response.status_code = tracing::field::Empty,
                    error.type = tracing::field::Empty,
                    error.cause = tracing::field::Empty,
                    error.chain = tracing::field::Empty,
                    stream.outcome = tracing::field::Empty,
                    provider_session_id = tracing::field::Empty,
                    provider_connection_id = tracing::field::Empty,
                    otel.status_code = tracing::field::Empty,
                    cc_lb.request.finalize_ms = tracing::field::Empty,
                    cc_lb.upstream.bulkhead_wait_ms = tracing::field::Empty,
                    cc_lb.upstream.shape_ms = tracing::field::Empty,
                    cc_lb.upstream.sign_ms = tracing::field::Empty,
                    cc_lb.upstream.ttfb_ms = tracing::field::Empty,
                    cc_lb.upstream.dns_ms = tracing::field::Empty,
                    cc_lb.upstream.connect_ms = tracing::field::Empty,
                    cc_lb.upstream.connection_reused = tracing::field::Empty,
                    cc_lb.response.first_body_chunk_ms = tracing::field::Empty,
                    cc_lb.response.first_content_delta_ms = tracing::field::Empty,
                    gen_ai.usage.input_tokens = tracing::field::Empty,
                    gen_ai.usage.output_tokens = tracing::field::Empty,
                    gen_ai.usage.cache_creation_input_tokens = tracing::field::Empty,
                    gen_ai.usage.cache_read_input_tokens = tracing::field::Empty,
                    cc_lb.usage.completeness = tracing::field::Empty,
                )
            };
        }
        [span!("proxy.handle"), span!("proxy.response_stream")]
    }
    #[test]
    fn websocket_terminal_span_records_bounded_close_diagnostics() {
        let (spans, values) = terminal_spans();
        let message = "provider close ".to_owned() + &"x".repeat(4096);
        record_websocket_terminal_span(
            &spans[1],
            StreamTerminationOutcome::UpstreamError,
            StreamTerminationCause::ProviderError,
            Some("upstream_connection_closed"),
            Some(&message),
        );
        let values = values.lock().expect("terminal span values lock");
        let recorded = values
            .values()
            .find(|values| values.get("stream.outcome").is_some())
            .expect("websocket terminal span was recorded");
        assert_eq!(
            recorded.get("stream.outcome").map(String::as_str),
            Some("upstream_error")
        );
        assert_eq!(
            recorded.get("error.cause").map(String::as_str),
            Some("provider_error")
        );
        assert_eq!(
            recorded.get("error.type").map(String::as_str),
            Some("upstream_connection_closed")
        );
        assert!(
            recorded
                .get("error.chain")
                .is_some_and(|value| value.len() < message.len()),
            "provider close diagnostics must be bounded",
        );
    }

    #[test]
    fn otlp_terminal_attributes_are_exact_integers_with_lossless_unsigned_fallback() {
        use opentelemetry::Value;
        use opentelemetry::trace::TracerProvider as _;
        use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};

        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = Registry::default()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("terminal")));
        let state = TerminalState {
            status: 200,
            retry_count: Some(u32::MAX),
            finalize_ms: Some(0),
            attempt_timings: AttemptStageTimings {
                bulkhead_wait_ms: Some(2),
                dns_ms: Some(0),
                connect_ms: None,
                shape_ms: Some(3),
                sign_ms: Some(4),
                upstream_ttfb_ms: Some(5),
                connection_reused: Some(true),
            },
            first_body_chunk_ms: Some(6),
            first_content_delta_ms: Some(7),
            usage: Some(TerminalUsage {
                input_tokens: i64::MAX as u64,
                output_tokens: 0,
                cache_creation_input_tokens: i64::MAX as u64 + 1,
                cache_read_input_tokens: u64::MAX,
                complete: true,
            }),
            ..Default::default()
        };
        tracing::subscriber::with_default(subscriber, || {
            for span in new_terminal_spans() {
                record_terminal_span(&span, &state, None, i64::MAX as u64, 0);
            }
        });
        provider.force_flush().expect("flush terminal spans");
        let spans = exporter
            .get_finished_spans()
            .expect("exported terminal spans");
        assert_eq!(spans.len(), 2);
        for span in spans {
            let attributes = span
                .attributes
                .iter()
                .map(|attr| (attr.key.as_str(), &attr.value))
                .collect::<HashMap<_, _>>();
            for (name, expected) in [
                ("http.response.status_code", 200),
                ("cc_lb.request.duration_ms", i64::MAX),
                ("cc_lb.request.unaccounted_ms", 0),
                ("cc_lb.request.finalize_ms", 0),
                ("cc_lb.request.retry_count", i64::from(u32::MAX)),
                ("cc_lb.upstream.bulkhead_wait_ms", 2),
                ("cc_lb.upstream.dns_ms", 0),
                ("cc_lb.upstream.shape_ms", 3),
                ("cc_lb.upstream.sign_ms", 4),
                ("cc_lb.upstream.ttfb_ms", 5),
                ("cc_lb.response.first_body_chunk_ms", 6),
                ("cc_lb.response.first_content_delta_ms", 7),
                ("gen_ai.usage.input_tokens", i64::MAX),
                ("gen_ai.usage.output_tokens", 0),
            ] {
                assert_eq!(attributes.get(name), Some(&&Value::I64(expected)), "{name}");
            }
            assert_eq!(
                attributes.get("gen_ai.usage.cache_creation_input_tokens"),
                Some(&&Value::String("9223372036854775808".into())),
            );
            assert_eq!(
                attributes.get("gen_ai.usage.cache_read_input_tokens"),
                Some(&&Value::String("18446744073709551615".into())),
            );
            assert_eq!(
                attributes.get("cc_lb.request.outcome"),
                Some(&&Value::String("success".into())),
            );
            assert_eq!(
                attributes.get("cc_lb.usage.completeness"),
                Some(&&Value::String("complete".into())),
            );
            assert_eq!(
                attributes.get("cc_lb.upstream.connection_reused"),
                Some(&&Value::Bool(true)),
            );
            assert!(!attributes.contains_key("cc_lb.upstream.connect_ms"));
            assert!(!attributes.contains_key("error.type"));
        }
        provider.shutdown().expect("shutdown terminal provider");
    }

    #[test]
    fn otlp_terminal_absence_cancellation_and_error_precedence_are_preserved() {
        use opentelemetry::Value;
        use opentelemetry::trace::{Status, TracerProvider as _};
        use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};

        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = Registry::default()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("terminal-errors")));
        tracing::subscriber::with_default(subscriber, || {
            for (status, error_code) in [
                (0, None),
                (499, Some(error_codes::CLIENT_CLOSED_REQUEST)),
                (504, Some(error_codes::TOWER_TIMEOUT)),
                (200, Some(error_codes::UPSTREAM_STREAM_ERROR)),
            ] {
                let state = TerminalState {
                    status,
                    usage: (status != 0).then_some(TerminalUsage {
                        input_tokens: 11,
                        output_tokens: 0,
                        cache_creation_input_tokens: 0,
                        cache_read_input_tokens: 0,
                        complete: true,
                    }),
                    ..Default::default()
                };
                record_terminal_span(&new_terminal_spans()[0], &state, error_code, 0, 0);
            }
        });
        provider.force_flush().expect("flush terminal error spans");
        let spans = exporter
            .get_finished_spans()
            .expect("exported terminal error spans");
        let handles = spans
            .iter()
            .filter(|span| span.name == "proxy.handle")
            .collect::<Vec<_>>();
        assert_eq!(handles.len(), 4);
        for (span, (status, outcome, sdk_error)) in handles.into_iter().zip([
            (0, "success", false),
            (499, "client_cancelled", false),
            (504, "timeout", true),
            (200, "error", true),
        ]) {
            let attributes = span
                .attributes
                .iter()
                .map(|attr| (attr.key.as_str(), &attr.value))
                .collect::<HashMap<_, _>>();
            assert_eq!(
                attributes.get("http.response.status_code").copied(),
                (status != 0).then_some(&Value::I64(status)),
            );
            assert_eq!(
                attributes.get("cc_lb.request.outcome"),
                Some(&&Value::String(outcome.into())),
            );
            assert_eq!(matches!(span.status, Status::Error { .. }), sdk_error);
            for name in [
                "cc_lb.request.retry_count",
                "cc_lb.upstream.dns_ms",
                "cc_lb.response.first_content_delta_ms",
            ] {
                assert!(!attributes.contains_key(name), "{name}");
            }
            if status == 0 {
                assert!(!attributes.contains_key("gen_ai.usage.input_tokens"));
                assert!(!attributes.contains_key("cc_lb.usage.completeness"));
            } else {
                assert_eq!(
                    attributes.get("gen_ai.usage.output_tokens"),
                    Some(&&Value::I64(0)),
                );
                assert_eq!(
                    attributes.get("cc_lb.usage.completeness"),
                    Some(&&Value::String("partial".into())),
                );
            }
        }
        provider
            .shutdown()
            .expect("shutdown terminal error provider");
    }

    #[test]
    fn terminal_spans_use_final_attempt_and_complete_observed_usage() {
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new("terminal_spans".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let (spans, values) = terminal_spans();
        observer.set_request_span(spans[0].clone());
        observer.set_response_stream_span(spans[1].clone());
        observer.set_attempt_connection_timings(Some(11), Some(19), Some(false));
        observer.reset_attempt_timings();
        observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
            event_id: observer.event_id().to_owned(),
            attempt_num: 2,
            upstream_id: Uuid::nil(),
        });
        observer.set_attempt_connection_timings(Some(0), None, Some(true));
        observer.set_termination_timings(None, None, Some(3));
        observer.set_first_content_delta_ms(7);
        observer.set_usage_counts(
            &crate::usage_parser::UsageCounts {
                present: true,
                billable_present: true,
                input_tokens: 41,
                output_tokens: 0,
                ..Default::default()
            },
            true,
        );
        observer.set_success_status(StatusCode::OK);
        assert!(values.lock().expect("terminal values lock").is_empty());
        observer.finish();
        let values = values.lock().expect("terminal values lock");
        for span in spans {
            let recorded = &values[&span.id().expect("enabled terminal span")];
            for (field, expected) in [
                ("cc_lb.request.outcome", "success"),
                ("http.response.status_code", "200"),
                ("cc_lb.request.retry_count", "1"),
                ("cc_lb.upstream.dns_ms", "0"),
                ("cc_lb.upstream.connection_reused", "true"),
                ("cc_lb.response.first_body_chunk_ms", "3"),
                ("cc_lb.response.first_content_delta_ms", "7"),
                ("gen_ai.usage.input_tokens", "41"),
                ("gen_ai.usage.output_tokens", "0"),
                ("cc_lb.usage.completeness", "complete"),
            ] {
                assert_eq!(recorded.get(field).map(String::as_str), Some(expected));
            }
            assert!(!recorded.contains_key("cc_lb.upstream.connect_ms"));
            assert!(!recorded.contains_key("error.type"));
            assert!(recorded.contains_key("cc_lb.request.duration_ms"));
        }
    }

    #[test]
    fn cancelled_terminal_span_marks_partial_usage_without_inventing_observations() {
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new("cancelled_span".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let (spans, values) = terminal_spans();
        observer.set_request_span(spans[0].clone());
        observer.set_usage_counts(
            &crate::usage_parser::UsageCounts {
                present: true,
                billable_present: true,
                input_tokens: 41,
                ..Default::default()
            },
            false,
        );
        observer.set_client_closed(StatusCode::from_u16(499).expect("client closed status"));
        drop(observer);
        let values = values.lock().expect("terminal values lock");
        let recorded = &values[&spans[0].id().expect("enabled handle span")];
        for (field, expected) in [
            ("cc_lb.request.outcome", "client_cancelled"),
            ("http.response.status_code", "499"),
            ("error.type", error_codes::CLIENT_CLOSED_REQUEST),
            ("cc_lb.usage.completeness", "partial"),
        ] {
            assert_eq!(recorded.get(field).map(String::as_str), Some(expected));
        }
        assert!(!recorded.contains_key("cc_lb.response.first_content_delta_ms"));
        assert!(!recorded.contains_key("cc_lb.upstream.dns_ms"));
        assert!(!recorded.contains_key("cc_lb.request.retry_count"));
    }

    #[test]
    fn terminal_stream_error_preserves_client_status_and_absent_usage() {
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new("error_span".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let (spans, values) = terminal_spans();
        observer.set_request_span(spans[0].clone());
        observer.set_response_stream_span(spans[1].clone());
        observer.set_usage_counts(&crate::usage_parser::UsageCounts::default(), true);
        observer.set_upstream_error(StatusCode::OK, UpstreamErrorCode::StreamError);
        observer.finish();
        let values = values.lock().expect("terminal values lock");
        for span in spans.iter() {
            let recorded = &values[&span.id().expect("enabled terminal span")];
            for (field, expected) in [
                ("cc_lb.request.outcome", "error"),
                ("http.response.status_code", "200"),
                ("error.type", error_codes::UPSTREAM_STREAM_ERROR),
            ] {
                assert_eq!(recorded.get(field).map(String::as_str), Some(expected));
            }
            assert!(!recorded.contains_key("gen_ai.usage.input_tokens"));
            assert!(!recorded.contains_key("cc_lb.usage.completeness"));
        }
    }
    #[test]
    fn terminal_span_status_takes_precedence_over_error_code() {
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new("timeout_span".to_owned(), bus, &clock);
        observer.mark_authn_reached();
        let (spans, values) = terminal_spans();
        observer.set_request_span(spans[0].clone());
        observer.set_upstream_error(StatusCode::GATEWAY_TIMEOUT, UpstreamErrorCode::StreamError);
        observer.finish();

        let values = values.lock().expect("terminal values lock");
        let recorded = &values[&spans[0].id().expect("enabled handle span")];
        assert_eq!(
            recorded.get("cc_lb.request.outcome").map(String::as_str),
            Some("timeout")
        );
        assert_eq!(
            recorded
                .get("http.response.status_code")
                .map(String::as_str),
            Some("504")
        );
        assert_eq!(
            recorded.get("error.type").map(String::as_str),
            Some(error_codes::UPSTREAM_STREAM_ERROR)
        );
    }

    fn expect_terminated(event: LifecycleEvent) -> (String, TerminationReason, u16) {
        match event {
            LifecycleEvent::RequestTerminated {
                event_id,
                reason,
                client_status,
                ..
            } => (event_id, reason, client_status),
            other => panic!("expected RequestTerminated, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn request_started_marks_proxy_source() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_proxy_source".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();

        observer.emit_request_started(false);

        let event = rx.recv().await.expect("request started delivered");
        assert!(matches!(
            event,
            LifecycleEvent::RequestStarted {
                source_kind: Some(ref source_kind),
                source_ref_id: None,
                ..
            } if source_kind == "proxy"
        ));
    }

    #[tokio::test]
    async fn finish_emits_request_terminated_with_error_code() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_finish".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        let expected_event_id = observer.event_id().to_owned();
        observer.set_upstream_error(StatusCode::OK, UpstreamErrorCode::Upstream4xx);
        observer.finish();

        let (event_id, reason, status) =
            expect_terminated(rx.recv().await.expect("event delivered"));
        assert_eq!(event_id, expected_event_id);
        assert_eq!(status, StatusCode::OK.as_u16());
        assert!(
            matches!(reason, TerminationReason::ErrorCode(ref code) if code == error_codes::UPSTREAM_4XX)
        );
    }
    #[tokio::test]
    async fn terminal_event_carries_first_content_delta_for_cancellation() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req-first-content-cancel".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.set_first_content_delta_ms(12);
        observer.set_client_closed(StatusCode::from_u16(499).expect("client closed status"));
        observer.finish();

        let LifecycleEvent::RequestTerminated {
            first_content_delta_ms,
            client_status,
            ..
        } = rx.recv().await.expect("terminal event delivered")
        else {
            panic!("expected request termination");
        };
        assert_eq!(client_status, 499);
        assert_eq!(first_content_delta_ms, Some(12));
    }

    #[tokio::test]
    async fn drop_without_finish_emits_terminal_dropped() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        {
            let observer = LifecycleContext::new(
                "req_drop".to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            let _ = observer.event_id();
        }
        let (_id, reason, _status) =
            expect_terminated(rx.recv().await.expect("drop fallback delivered"));
        assert!(matches!(reason, TerminationReason::Dropped));
    }

    #[tokio::test]
    async fn terminal_event_carries_recorded_event_kind_on_finish_and_drop() {
        for finish_explicitly in [true, false] {
            let bus = Arc::new(InMemoryBus::new());
            let mut rx = subscribe(&bus);
            let clock: ClockHandle = Arc::new(SystemClock);
            {
                let observer = LifecycleContext::new(
                    "req-event-kind".to_owned(),
                    bus.clone() as Arc<dyn RequestEventBus>,
                    &clock,
                );
                observer.mark_authn_reached();
                observer.set_event_kind(cc_lb_request_log::RequestEventKind::Messages);
                if finish_explicitly {
                    observer.finish();
                }
            }

            let event = rx.recv().await.expect("terminal event delivered");
            let LifecycleEvent::RequestTerminated { event_kind, .. } = event else {
                panic!("expected request termination");
            };
            assert_eq!(
                event_kind,
                Some(cc_lb_request_log::RequestEventKind::Messages)
            );
        }
    }

    #[tokio::test]
    async fn finish_and_drop_preserve_completed_setup_timings() {
        for finish_explicitly in [true, false] {
            let bus = Arc::new(InMemoryBus::new());
            let mut rx = subscribe(&bus);
            let clock: ClockHandle = Arc::new(SystemClock);
            {
                let observer = LifecycleContext::new(
                    "req-setup-timings".to_owned(),
                    bus.clone() as Arc<dyn RequestEventBus>,
                    &clock,
                );
                observer.mark_authn_reached();
                observer.set_setup_timings(RequestSetupTimings {
                    json_parse_ms: Some(0.125),
                    cache_structure_ms: Some(0.25),
                    cache_token_key_ms: Some(0.375),
                    cache_count_lookup_ms: Some(0.5),
                    cache_tokenizer_queue_ms: Some(0.625),
                    cache_serialize_ms: Some(0.75),
                    cache_tokenize_ms: Some(0.0),
                    prepare_signer_ms: Some(1.25),
                });
                if finish_explicitly {
                    observer.finish();
                }
            }

            let event = rx.recv().await.expect("terminal event delivered");
            let LifecycleEvent::RequestTerminated { setup_timings, .. } = event else {
                panic!("expected request termination");
            };
            assert_eq!(setup_timings.json_parse_ms, Some(0.125));
            assert_eq!(setup_timings.cache_structure_ms, Some(0.25));
            assert_eq!(setup_timings.cache_token_key_ms, Some(0.375));
            assert_eq!(setup_timings.cache_count_lookup_ms, Some(0.5));
            assert_eq!(setup_timings.cache_tokenizer_queue_ms, Some(0.625));
            assert_eq!(setup_timings.cache_serialize_ms, Some(0.75));
            assert_eq!(setup_timings.cache_tokenize_ms, Some(0.0));
            assert_eq!(setup_timings.prepare_signer_ms, Some(1.25));
        }
    }

    #[tokio::test]
    async fn drop_after_finish_does_not_emit_twice() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        {
            let observer = LifecycleContext::new(
                "req_norace".to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            observer.set_upstream_error(StatusCode::OK, UpstreamErrorCode::Upstream4xx);
            observer.finish();
        }
        let (_id, reason, _status) = expect_terminated(rx.recv().await.expect("first delivered"));
        assert!(
            matches!(reason, TerminationReason::ErrorCode(ref code) if code == error_codes::UPSTREAM_4XX)
        );
        let try_again = rx.try_recv();
        assert!(
            try_again.is_err(),
            "Drop must not re-emit after finish; got {try_again:?}"
        );
    }

    #[tokio::test]
    async fn shared_clone_drop_emits_once_on_last_arc() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_shared".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        let clone1 = observer.clone();
        let clone2 = observer.clone();
        drop(observer);
        drop(clone1);
        assert!(
            rx.try_recv().is_err(),
            "emit must not fire while at least one observer Arc lives",
        );
        drop(clone2);
        let (_id, reason, _status) = expect_terminated(rx.recv().await.expect("emit on last drop"));
        assert!(matches!(reason, TerminationReason::Dropped));
    }
    #[tokio::test]
    async fn terminal_event_preserves_completed_latency_stages() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_latency_stages".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.set_io_timings(RequestIoTimings {
            request_body_first_chunk_ms: Some(0.125),
            request_body_receive_ms: Some(3.5),
            request_body_wait_ms: Some(2.25),
            request_body_process_ms: Some(0.0),
            request_body_chunk_count: Some(0),
            ..RequestIoTimings::default()
        });
        observer.set_io_timings(RequestIoTimings {
            response_body_wait_ms: Some(8.75),
            response_body_process_ms: Some(1.5),
            response_body_downstream_poll_gap_ms: Some(0.0),
            retry_overhead_ms: Some(12.625),
            ..RequestIoTimings::default()
        });
        observer.set_io_timings(RequestIoTimings::default());
        observer.set_request_body_timing(7, Some(4_096));
        observer.set_request_body_timing(8, None);
        observer.set_termination_timings(Some(3), Some(4), Some(5));
        observer.set_termination_timings(None, None, None);
        observer.set_upstream_body_ms_if_absent(99);
        observer.set_finalize_ms(6);
        observer.finish();

        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            request_body_read_ms,
            request_body_bytes,
            proxy_setup_ms,
            upstream_body_ms,
            first_body_chunk_ms,
            finalize_ms,
            io_timings,
            ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert_eq!(request_body_read_ms, Some(8));
        assert_eq!(request_body_bytes, Some(4_096));
        assert_eq!(proxy_setup_ms, Some(3));
        assert_eq!(upstream_body_ms, Some(4));
        assert_eq!(first_body_chunk_ms, Some(5));
        assert_eq!(finalize_ms, Some(6));
        assert_eq!(
            io_timings,
            RequestIoTimings {
                request_body_first_chunk_ms: Some(0.125),
                request_body_receive_ms: Some(3.5),
                request_body_wait_ms: Some(2.25),
                request_body_process_ms: Some(0.0),
                request_body_chunk_count: Some(0),
                response_body_wait_ms: Some(8.75),
                response_body_process_ms: Some(1.5),
                response_body_downstream_poll_gap_ms: Some(0.0),
                retry_overhead_ms: Some(12.625),
            }
        );
    }
    #[test]
    fn attempt_timings_preserve_present_zero_across_missing_updates() {
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_attempt_timings".to_owned(),
            bus as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();

        observer.set_attempt_timings(Some(0), Some(2), Some(3));
        observer.set_attempt_timings(None, None, None);

        let state = observer.lock_state();
        assert_eq!(state.attempt_timings.shape_ms, Some(0));
        assert_eq!(state.attempt_timings.sign_ms, Some(2));
        assert_eq!(state.attempt_timings.upstream_ttfb_ms, Some(3));
    }

    #[test]
    fn a_slower_concurrent_call_does_not_rewind_the_header_wait() {
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_concurrent_dispatch".to_owned(),
            bus as Arc<dyn RequestEventBus>,
            &clock,
        );
        let start = Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        let connection = || Arc::new(Mutex::new(RequestStageTimings::default()));

        observer.begin_attempt(at(0));
        observer.begin_signing(at(5));
        observer.begin_attempt(at(6));
        observer.begin_registration(at(10));
        observer.begin_header_wait(at(20), connection());
        observer.begin_signing(at(30));
        observer.begin_registration(at(200));
        observer.begin_header_wait(at(210), connection());
        // The slower call fails and reports its own overlapping durations.
        observer.set_attempt_timings(Some(1), Some(170), None);

        let mut state = observer.lock_state();
        close_dispatch(&mut state, at(300));
        assert_eq!(state.attempt_timings.shape_ms, Some(5));
        assert_eq!(state.attempt_timings.sign_ms, Some(5));
        assert_eq!(state.registration_ms, 10);
        assert_eq!(state.attempt_timings.upstream_ttfb_ms, Some(280));
    }

    #[test]
    fn an_attempt_does_not_inherit_the_connection_of_an_earlier_one() {
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_attempts".to_owned(),
            bus as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.replace_attempt_timings(AttemptStageTimings {
            dns_ms: Some(5),
            connect_ms: Some(40),
            connection_reused: Some(false),
            ..Default::default()
        });
        let reused = AttemptStageTimings {
            upstream_ttfb_ms: Some(20),
            connection_reused: Some(true),
            ..Default::default()
        };
        observer.replace_attempt_timings(reused);
        let state = observer.lock_state();
        assert_eq!(state.attempt_timings.dns_ms, None);
        assert_eq!(state.attempt_timings.connect_ms, None);
        assert_eq!(state.attempt_timings.upstream_ttfb_ms, Some(20));
    }

    #[test]
    fn retry_parent_is_accounted_once_without_counting_io_children() {
        let mut state = TerminalState {
            request_body_read_ms: Some(3),
            auth_ms: Some(2),
            proxy_setup_ms: Some(4),
            attempt_timings: AttemptStageTimings {
                shape_ms: Some(5),
                sign_ms: Some(6),
                upstream_ttfb_ms: Some(7),
                ..AttemptStageTimings::default()
            },
            upstream_body_ms: Some(8),
            finalize_ms: Some(9),
            ..TerminalState::default()
        };
        assert_eq!(terminal_accounted_ms(&state), 44);

        state.io_timings = RequestIoTimings {
            request_body_first_chunk_ms: Some(100.0),
            request_body_receive_ms: Some(100.0),
            request_body_wait_ms: Some(100.0),
            request_body_process_ms: Some(100.0),
            request_body_chunk_count: Some(1),
            response_body_wait_ms: Some(100.0),
            response_body_process_ms: Some(100.0),
            response_body_downstream_poll_gap_ms: Some(100.0),
            retry_overhead_ms: None,
        };
        assert_eq!(terminal_accounted_ms(&state), 44);

        state.io_timings.retry_overhead_ms = Some(8.625);
        assert_eq!(terminal_accounted_ms(&state), 52);
        state.io_timings.retry_overhead_ms = Some(-1.0);
        assert_eq!(terminal_accounted_ms(&state), 44);
        state.io_timings.retry_overhead_ms = Some(f64::INFINITY);
        assert_eq!(terminal_accounted_ms(&state), 44);
        state.io_timings.retry_overhead_ms = Some(f64::MAX);
        assert_eq!(terminal_accounted_ms(&state), u64::MAX);
    }

    #[tokio::test]
    async fn request_span_records_event_finalize_and_saturating_unaccounted() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_request_span_timings".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        let (span, recorded) = request_span();
        observer.set_request_span(span);
        observer.set_request_body_timing(u64::MAX, None);
        observer.set_termination_timings(Some(7), Some(11), None);
        observer.set_attempt_timings(Some(13), Some(17), Some(19));
        observer.set_finalize_ms(23);
        observer.finish();

        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            duration_ms,
            finalize_ms,
            ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert_eq!(finalize_ms, Some(23));
        assert_eq!(duration_ms.saturating_sub(u64::MAX), 0);

        let recorded = recorded.lock().expect("request timing values lock");
        assert_eq!(recorded.get("cc_lb.request.finalize_ms"), Some(&23));
        assert_eq!(recorded.get("cc_lb.request.unaccounted_ms"), Some(&0));
    }

    #[tokio::test]
    async fn body_read_failure_finishes_explicitly_with_ingress_timing() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_body_read_failure".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.set_request_body_timing(12, None);
        observer.terminate_failure(InternalFailure::body_read_failed(InternalError {
            stage: InternalErrorStage::Ingress,
            kind: InternalErrorKind::InvalidInput,
            message: Some("client closed the request body early".to_owned()),
        }));

        assert!(matches!(
            rx.recv().await.expect("request started delivered"),
            LifecycleEvent::RequestStarted { .. }
        ));
        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            reason,
            client_status,
            request_body_read_ms,
            request_body_bytes,
            ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert!(matches!(
            &reason,
            TerminationReason::ErrorCode(code) if code == error_codes::BODY_READ_FAILED
        ));
        assert_eq!(client_status, StatusCode::BAD_REQUEST.as_u16());
        assert_eq!(request_body_read_ms, Some(12));
        assert_eq!(request_body_bytes, None);
        drop(observer);
        assert!(
            rx.try_recv().is_err(),
            "explicit body read failure must not re-emit through Drop"
        );
    }

    #[tokio::test]
    async fn body_too_large_rejection_preserves_ingress_timing_without_bytes() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_body_too_large".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.set_request_body_timing(3, None);
        observer.terminate_body_too_large(1_024);

        assert!(matches!(
            rx.recv().await.expect("request started delivered"),
            LifecycleEvent::RequestStarted { .. }
        ));
        assert!(matches!(
            rx.recv().await.expect("parse failure delivered"),
            LifecycleEvent::ParseCompleted {
                result: Err(cc_lb_lifecycle::ParseFailure::BodyTooLarge { limit_bytes: 1_024 }),
                ..
            }
        ));
        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            client_status,
            request_body_read_ms,
            request_body_bytes,
            ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert_eq!(client_status, StatusCode::PAYLOAD_TOO_LARGE.as_u16());
        assert_eq!(request_body_read_ms, Some(3));
        assert_eq!(request_body_bytes, None);
    }

    #[tokio::test]
    async fn early_rejections_carry_the_ingress_provider() {
        use cc_lb_domain::Provider;

        for (path, scope, expected) in [
            ("/v1/messages", Some(Provider::Muse), Some(Provider::Muse)),
            (
                "/v1/messages",
                Some(Provider::Anthropic),
                Some(Provider::Anthropic),
            ),
            ("/v1/messages", None, Some(Provider::Anthropic)),
            ("/v1/responses", None, Some(Provider::Openai)),
            ("/v1/chat/completions", None, None),
            (
                "/v1beta/models/a/../b:generateContent",
                None,
                Some(Provider::Gemini),
            ),
        ] {
            let bus = Arc::new(InMemoryBus::new());
            let mut rx = subscribe(&bus);
            let clock: ClockHandle = Arc::new(SystemClock);
            let observer = LifecycleContext::new(
                "req_ingress".to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            observer.set_ingress(&http::Method::POST, path, scope);
            observer.terminate_body_too_large(1_024);

            let started = rx.recv().await.expect("request started delivered");
            let LifecycleEvent::RequestStarted {
                ingress_provider, ..
            } = started
            else {
                panic!("expected request started");
            };
            assert_eq!(ingress_provider, expected, "{path} {scope:?}");
            let _ = rx.recv().await.expect("parse failure delivered");
            let terminated = rx.recv().await.expect("terminal event delivered");
            let LifecycleEvent::RequestTerminated {
                ingress_provider, ..
            } = terminated
            else {
                panic!("expected request termination");
            };
            assert_eq!(ingress_provider, expected, "{path} {scope:?}");
        }
    }

    #[tokio::test]
    async fn early_rejections_carry_classified_event_kind_on_request_started() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_event_kind".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.set_event_kind(cc_lb_request_log::RequestEventKind::CountTokens);
        observer.terminate_body_too_large(1_024);

        let started = rx.recv().await.expect("request started delivered");
        let LifecycleEvent::RequestStarted { event_kind, .. } = started else {
            panic!("expected request started");
        };
        assert_eq!(
            event_kind,
            Some(cc_lb_request_log::RequestEventKind::CountTokens),
            "413 rejection must carry the ingress classification"
        );

        let observer = LifecycleContext::new(
            "req_event_kind_read".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.set_event_kind(cc_lb_request_log::RequestEventKind::Files);
        observer.terminate_failure(InternalFailure::body_read_failed(InternalError {
            stage: InternalErrorStage::Ingress,
            kind: InternalErrorKind::InvalidInput,
            message: Some("client closed the request body early".to_owned()),
        }));

        // Drain the first request's terminal event, then the second start.
        let _ = rx.recv().await.expect("first terminal delivered");
        let _ = rx.recv().await.expect("first parse failure delivered");
        let started = rx.recv().await.expect("second request started delivered");
        let LifecycleEvent::RequestStarted { event_kind, .. } = started else {
            panic!("expected request started");
        };
        assert_eq!(
            event_kind,
            Some(cc_lb_request_log::RequestEventKind::Files),
            "400 read failure must carry the ingress classification"
        );
    }

    #[test]
    fn stream_error_classifier_extracts_io_reset_and_redacts_bounded_chain() {
        let secret = "Bearer abcdef.ghijkl";
        let error = io::Error::new(
            io::ErrorKind::ConnectionReset,
            format!("{secret} {}", "x".repeat(4_096)),
        );

        let classification = classify_stream_error(&error);

        assert_eq!(classification.cause, StreamTerminationCause::IoReset);
        assert_eq!(classification.io_kind.as_deref(), Some("ConnectionReset"));
        assert!(!classification.redacted_message.contains(secret));
        assert!(
            classification
                .redacted_message
                .contains(cc_lb_observability::REDACTED)
        );
        assert!(classification.redacted_message.len() <= cc_lb_domain::MAX_ERROR_MESSAGE_LEN);
        assert!(!classification.redacted_chain.contains(secret));
        assert!(
            classification
                .redacted_chain
                .contains(cc_lb_observability::REDACTED)
        );
        assert_eq!(classification.io_os_error, None);
        assert!(classification.redacted_chain.len() <= cc_lb_domain::MAX_ERROR_MESSAGE_LEN);
    }

    #[test]
    fn stream_error_classifier_extracts_h2_cancel_reason() {
        let error = h2::Error::from(h2::Reason::CANCEL);

        let classification = classify_stream_error(&error);

        assert_eq!(
            classification.h2_reason,
            Some(h2::Reason::CANCEL.to_string())
        );
    }

    #[test]
    fn stream_error_classifier_distinguishes_unexpected_eof() {
        let error = io::Error::new(io::ErrorKind::UnexpectedEof, "truncated response");

        let classification = classify_stream_error(&error);

        assert_eq!(classification.cause, StreamTerminationCause::UnexpectedEof);
        assert_eq!(classification.io_kind.as_deref(), Some("UnexpectedEof"));
        assert_eq!(classification.redacted_message, "truncated response");
    }

    #[test]
    fn stream_error_chain_deduplicates_wrappers_and_retains_inner_cause() {
        #[derive(Debug)]
        struct Wrapper {
            message: &'static str,
            source: Box<dyn StdError + Send + Sync>,
        }

        impl std::fmt::Display for Wrapper {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.message)
            }
        }

        impl StdError for Wrapper {
            fn source(&self) -> Option<&(dyn StdError + 'static)> {
                Some(self.source.as_ref())
            }
        }

        let error = Wrapper {
            message: "delegating wrapper",
            source: Box::new(Wrapper {
                message: "delegating wrapper",
                source: Box::new(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "distinct inner cause",
                )),
            }),
        };

        let classification = classify_stream_error(&error);

        assert_eq!(classification.redacted_message, "delegating wrapper");
        assert_eq!(
            classification.redacted_chain,
            "delegating wrapper: distinct inner cause"
        );
        assert_eq!(classification.cause, StreamTerminationCause::IoReset);
    }
    #[tokio::test]
    async fn classifies_real_hyper_http2_cancelled_body() {
        use http::Request;
        use http_body_util::{BodyExt as _, Full};
        use hyper::client::conn::http2;
        use hyper_util::rt::{TokioExecutor, TokioIo};
        use tokio::net::{TcpListener, TcpStream};
        use tokio::sync::oneshot;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("HTTP/2 test listener binds");
        let address = listener.local_addr().expect("HTTP/2 listener address");
        let (headers_received_tx, headers_received_rx) = oneshot::channel();
        let (reset_observed_tx, reset_observed_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("HTTP/2 client connects");
            let mut connection = h2::server::handshake(socket)
                .await
                .expect("HTTP/2 server handshake");
            let (_request, mut respond) = connection
                .accept()
                .await
                .expect("HTTP/2 request present")
                .expect("HTTP/2 request accepted");
            let response = http::Response::builder()
                .status(StatusCode::OK)
                .body(())
                .expect("HTTP/2 response builds");
            let mut body = respond
                .send_response(response, false)
                .expect("HTTP/2 response headers sent");
            tokio::select! {
                received = headers_received_rx => {
                    received.expect("client confirms response headers");
                }
                _ = connection.accept() => {
                    panic!("HTTP/2 connection ended before response-header acknowledgement");
                }
            }
            body.send_reset(h2::Reason::CANCEL);
            tokio::pin!(reset_observed_rx);
            loop {
                tokio::select! {
                    observed = &mut reset_observed_rx => {
                        observed.expect("client observes RST_STREAM");
                        break;
                    }
                    accepted = connection.accept() => {
                        assert!(
                            accepted.is_some(),
                            "HTTP/2 connection closed before reset was observed"
                        );
                    }
                }
            }
        });

        let socket = TcpStream::connect(address)
            .await
            .expect("HTTP/2 client connects");
        let (mut sender, connection) = http2::handshake(TokioExecutor::new(), TokioIo::new(socket))
            .await
            .expect("Hyper HTTP/2 client handshake");
        let client_connection = tokio::spawn(connection);
        let request = Request::builder()
            .uri(format!("http://{address}/cancel"))
            .body(Full::new(bytes::Bytes::new()))
            .expect("HTTP/2 request builds");
        let mut response = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            sender.send_request(request),
        )
        .await
        .expect("HTTP/2 response headers are flushed")
        .expect("response headers received");
        assert_eq!(response.status(), StatusCode::OK);
        headers_received_tx
            .send(())
            .expect("server waits for response-header acknowledgement");
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            response.body_mut().frame(),
        )
        .await
        .expect("HTTP/2 reset is flushed")
        .expect("reset produces a body frame result")
        .expect_err("RST_STREAM CANCEL produces a Hyper body error");

        let classification = classify_stream_error(&error);

        assert_eq!(classification.cause, StreamTerminationCause::H2Cancel);
        assert_eq!(
            classification.h2_reason,
            Some(h2::Reason::CANCEL.to_string())
        );
        reset_observed_tx
            .send(())
            .expect("server waits until Hyper exposes the reset");
        server.await.expect("HTTP/2 server task completes");
        client_connection.abort();
    }

    #[tokio::test]
    async fn pre_authn_termination_publishes_no_events() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_pre_authn".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );

        observer.terminate_local(TerminalClassification::ROUTE_NOT_FOUND);
        assert!(
            rx.try_recv().is_err(),
            "pre-authn termination must not publish any lifecycle event"
        );

        drop(observer);
        assert!(
            rx.try_recv().is_err(),
            "dropping a pre-authn context must not publish any lifecycle event"
        );
    }

    #[tokio::test]
    async fn authn_reached_replays_buffered_events_in_order() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_authn_replay".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );

        observer.emit_request_started(true);
        assert!(
            rx.try_recv().is_err(),
            "pre-authn events must be buffered, not published"
        );

        observer.mark_authn_reached();
        assert!(matches!(
            rx.recv().await.expect("buffered request started delivered"),
            LifecycleEvent::RequestStarted { .. }
        ));

        observer.finish();
        let (_id, _reason, _status) =
            expect_terminated(rx.recv().await.expect("terminal event delivered"));
    }

    #[tokio::test]
    async fn authentication_completed_is_emitted_once() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_authn_once".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();

        // The HTTP handler emits at entry and `Lifecycle::handle` emits again;
        // only the first reaches the bus.
        observer.emit_authentication_completed(
            "principal-a".to_owned(),
            PrincipalKindLite::Human,
            3,
        );
        observer.emit_authentication_completed(
            "principal-b".to_owned(),
            PrincipalKindLite::Machine,
            4,
        );

        let mut seen = Vec::new();
        while let Ok(event) = rx.try_recv() {
            seen.push(event);
        }
        let completed: Vec<_> = seen
            .iter()
            .filter(|event| matches!(event, LifecycleEvent::AuthenticationCompleted { .. }))
            .collect();
        assert_eq!(completed.len(), 1, "exactly one AuthenticationCompleted");
        assert!(matches!(
            completed[0],
            LifecycleEvent::AuthenticationCompleted {
                principal_id,
                principal_kind: PrincipalKindLite::Human,
                ..
            } if principal_id.as_str() == "principal-a"
        ));
    }

    #[tokio::test]
    async fn terminate_failure_carries_cause_and_accumulated_history() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_failure".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();

        // A non-fatal diagnostic recorded earlier must survive in the
        // terminal snapshot ahead of the fatal cause.
        observer.record_internal_error(InternalError {
            stage: InternalErrorStage::RouterFilter,
            kind: InternalErrorKind::InvalidOutput,
            message: Some("filter returned invalid output; fell back".to_owned()),
        });
        observer.terminate_failure(InternalFailure {
            status: StatusCode::BAD_GATEWAY,
            error_code: error_codes::UPSTREAM_DISPATCH_FAILED,
            error: InternalError {
                stage: InternalErrorStage::Relay,
                kind: InternalErrorKind::Unavailable,
                message: Some("connection refused".to_owned()),
            },
        });

        assert!(matches!(
            rx.recv().await.expect("request started delivered"),
            LifecycleEvent::RequestStarted { .. }
        ));
        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            reason,
            client_status,
            internal_errors,
            ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert!(matches!(
            &reason,
            TerminationReason::ErrorCode(code) if code == error_codes::UPSTREAM_DISPATCH_FAILED
        ));
        assert_eq!(client_status, StatusCode::BAD_GATEWAY.as_u16());
        assert_eq!(
            internal_errors,
            vec![
                InternalError {
                    stage: InternalErrorStage::RouterFilter,
                    kind: InternalErrorKind::InvalidOutput,
                    message: Some("filter returned invalid output; fell back".to_owned()),
                },
                InternalError {
                    stage: InternalErrorStage::Relay,
                    kind: InternalErrorKind::Unavailable,
                    message: Some("connection refused".to_owned()),
                },
            ],
            "terminal snapshot must carry the full accumulated history"
        );
    }

    #[tokio::test]
    async fn internal_error_messages_are_redacted_centrally() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_redact".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();

        let secret = "Bearer abcdef.ghijkl";
        observer.record_internal_error(InternalError {
            stage: InternalErrorStage::Signer,
            kind: InternalErrorKind::PluginError,
            message: Some(format!("signer failed: {secret}")),
        });
        observer.finish();

        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            internal_errors, ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert_eq!(internal_errors.len(), 1);
        let message = internal_errors[0].message.as_deref().expect("message");
        assert!(
            !message.contains(secret),
            "secret must not persist: {message}"
        );
        assert!(message.contains(cc_lb_observability::REDACTED));
        assert!(message.len() <= cc_lb_domain::MAX_ERROR_MESSAGE_LEN);
    }

    #[tokio::test]
    async fn record_internal_error_after_finalize_is_ignored() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_late".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.finish();

        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            internal_errors, ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert!(internal_errors.is_empty());

        // Late mutation must not panic and must not emit a second snapshot.
        observer.record_internal_error(InternalError {
            stage: InternalErrorStage::Relay,
            kind: InternalErrorKind::Timeout,
            message: Some("late".to_owned()),
        });
        observer.set_failure(InternalFailure {
            status: StatusCode::BAD_GATEWAY,
            error_code: error_codes::UPSTREAM_DISPATCH_FAILED,
            error: InternalError {
                stage: InternalErrorStage::Relay,
                kind: InternalErrorKind::Unavailable,
                message: Some("late".to_owned()),
            },
        });
        assert!(
            rx.try_recv().is_err(),
            "post-finalize mutation must not emit another terminal event"
        );
    }

    #[tokio::test]
    async fn terminal_snapshot_carries_attempt_connection_timings() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_conn_timings".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();

        observer.set_attempt_connection_timings(Some(7), Some(42), Some(false));
        // Absent values must not clobber recorded ones.
        observer.set_attempt_connection_timings(None, None, None);
        observer.finish();

        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            attempt_timings:
                AttemptStageTimings {
                    dns_ms,
                    connect_ms,
                    connection_reused,
                    ..
                },
            ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert_eq!(dns_ms, Some(7));
        assert_eq!(connect_ms, Some(42));
        assert_eq!(connection_reused, Some(false));
    }

    #[tokio::test]
    async fn reset_attempt_timings_clears_connection_fields() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_conn_reset".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();

        observer.set_attempt_connection_timings(Some(7), Some(42), Some(false));
        observer.reset_attempt_timings();
        observer.finish();

        let event = rx.recv().await.expect("terminal event delivered");
        let LifecycleEvent::RequestTerminated {
            attempt_timings:
                AttemptStageTimings {
                    dns_ms,
                    connect_ms,
                    connection_reused,
                    ..
                },
            ..
        } = event
        else {
            panic!("expected request termination");
        };
        assert_eq!(dns_ms, None);
        assert_eq!(connect_ms, None);
        assert_eq!(connection_reused, None);
    }

    #[tokio::test]
    async fn terminate_local_records_classification_code() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_local".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.terminate_local(TerminalClassification::DRAIN_REJECTED);

        assert!(matches!(
            rx.recv().await.expect("request started delivered"),
            LifecycleEvent::RequestStarted { .. }
        ));
        let (_id, reason, status) =
            expect_terminated(rx.recv().await.expect("terminal event delivered"));
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE.as_u16());
        assert!(matches!(
            &reason,
            TerminationReason::ErrorCode(code) if code == error_codes::DRAIN_REJECTED
        ));
    }

    #[tokio::test]
    async fn terminate_local_without_code_is_success() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_local_ok".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );
        observer.mark_authn_reached();
        observer.terminate_local(TerminalClassification::local(StatusCode::OK));

        let _started = rx.recv().await.expect("request started delivered");
        let (_id, reason, status) =
            expect_terminated(rx.recv().await.expect("terminal event delivered"));
        assert_eq!(status, StatusCode::OK.as_u16());
        assert!(matches!(reason, TerminationReason::Success));
    }
    #[tokio::test]
    async fn terminal_snapshot_carries_ambiguous_funding() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_funding_ambiguous".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );

        observer.mark_authn_reached();
        observer.emit_lifecycle(LifecycleEvent::RequestFundingObserved {
            event_id: observer.event_id().to_owned(),
            attempt_num: 1,
            funding: None,
            response_id: None,
            ambiguous: true,
        });
        observer.finish();

        let LifecycleEvent::RequestTerminated {
            funding_ambiguous, ..
        } = rx.recv().await.expect("terminal event delivered")
        else {
            panic!("expected request termination");
        };
        assert!(funding_ambiguous);
    }

    #[tokio::test]
    async fn upstream_attempt_resets_funding_ambiguous_and_ignores_stale_attempt_ambiguity() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = LifecycleContext::new(
            "req_funding_retry_reset".to_owned(),
            bus.clone() as Arc<dyn RequestEventBus>,
            &clock,
        );

        observer.mark_authn_reached();
        observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
            event_id: observer.event_id().to_owned(),
            attempt_num: 1,
            upstream_id: Uuid::new_v4(),
        });
        observer.emit_lifecycle(LifecycleEvent::RequestFundingObserved {
            event_id: observer.event_id().to_owned(),
            attempt_num: 1,
            funding: None,
            response_id: None,
            ambiguous: true,
        });
        observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
            event_id: observer.event_id().to_owned(),
            attempt_num: 2,
            upstream_id: Uuid::new_v4(),
        });
        // Late ambiguous observation from superseded attempt 1 must not clobber attempt 2.
        observer.emit_lifecycle(LifecycleEvent::RequestFundingObserved {
            event_id: observer.event_id().to_owned(),
            attempt_num: 1,
            funding: None,
            response_id: None,
            ambiguous: true,
        });
        observer.finish();

        let mut terminated = None;
        while let Ok(event) = rx.try_recv() {
            if let LifecycleEvent::RequestTerminated {
                funding_ambiguous, ..
            } = event
            {
                terminated = Some(funding_ambiguous);
            }
        }
        assert_eq!(terminated, Some(false));
    }

    fn direct_touch_fixture(
        principal_id: &str,
        key_id: &str,
        req_id: &str,
    ) -> (
        Arc<cc_lb_control::api_keys::limit_engine::LimitEngine>,
        cc_lb_control::api_keys::principal_view::PrincipalView,
        cc_lb_storage_api::StoredApiKeyRecord,
        cc_lb_control::api_keys::limit_engine::ReservationTtlSweeperHandle,
        LifecycleContext,
    ) {
        use cc_lb_control::api_keys::{
            concurrent_guard::KeyConcurrencyManager,
            limit_engine::{LimitEngine, spawn_reservation_ttl_sweeper_with_max_ttl},
            principal_view::PrincipalView,
        };
        use cc_lb_storage_api::{StoredApiKeyRecord, principal::Limit, principal::LimitKind};

        let limits = vec![Limit {
            kind: LimitKind::TotalTokens,
            window_secs: 60,
            cap_micros: 1_000,
        }];
        let view = PrincipalView::for_tests(
            principal_id,
            true,
            vec!["gpt-5-codex".to_owned()],
            limits,
            std::collections::HashMap::new(),
        );
        let record = StoredApiKeyRecord {
            key_hash_b64: key_id.to_owned(),
            ..Default::default()
        };
        let engine = LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000)),
        );
        let sweeper = spawn_reservation_ttl_sweeper_with_max_ttl(
            engine.clone(),
            std::time::Duration::from_secs(300),
            std::time::Duration::from_secs(900),
            std::time::Duration::from_secs(30),
        );
        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer =
            LifecycleContext::new(req_id.to_owned(), bus as Arc<dyn RequestEventBus>, &clock);
        observer.mark_authn_reached();
        (engine, view, record, sweeper, observer)
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn attach_limit_reservation_refreshes_limit_engine_directly_on_activity() {
        let (engine, view, record, sweeper, observer) = direct_touch_fixture(
            "direct-touch-principal",
            "direct-touch-key",
            "req_direct_touch",
        );
        let res = engine
            .reserve(
                &view,
                &record,
                "direct-touch-principal",
                "gpt-5-codex",
                Some(100),
                0,
                None,
            )
            .expect("initial reservation");
        let res_id = res.id().to_owned();
        res.forget();
        observer.attach_limit_reservation(engine.clone(), res_id.clone());

        for _ in 0..4 {
            tokio::time::advance(std::time::Duration::from_secs(90)).await;
            observer.emit_request_activity();
            tokio::task::yield_now().await;
        }
        assert!(
            engine.reconcile_by_id(&res_id, 5, 10, None),
            "direct touch must preserve reservation past idle_ttl even without subscriber queue",
        );
        sweeper.shutdown().await;
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn attach_limit_reservation_replaces_previous_reservation_on_failover() {
        let (engine, view, record, sweeper, observer) = direct_touch_fixture(
            "failover-replace-principal",
            "failover-replace-key",
            "req_failover_replace",
        );
        let first = engine
            .reserve(
                &view,
                &record,
                "failover-replace-principal",
                "gpt-5-codex",
                Some(100),
                0,
                None,
            )
            .expect("first reservation");
        let first_id = first.id().to_owned();
        observer.attach_limit_reservation(engine.clone(), first_id.clone());

        // Simulate failover discarding the first attempt's reservation and admitting a replacement.
        drop(first);
        observer.clear_limit_reservation();
        assert!(!engine.refund_by_id(&first_id));

        let second = engine
            .reserve(
                &view,
                &record,
                "failover-replace-principal",
                "gpt-5-codex",
                Some(200),
                0,
                None,
            )
            .expect("replacement reservation");
        let second_id = second.id().to_owned();
        second.forget();
        observer.attach_limit_reservation(engine.clone(), second_id.clone());

        for _ in 0..4 {
            tokio::time::advance(std::time::Duration::from_secs(90)).await;
            observer.emit_request_activity();
            tokio::task::yield_now().await;
        }
        assert!(
            engine.reconcile_by_id(&second_id, 10, 20, None),
            "heartbeats after failover must refresh the replacement reservation past idle_ttl",
        );

        observer.clear_limit_reservation();
        observer.emit_request_activity();
        sweeper.shutdown().await;
    }

    #[tokio::test]
    async fn terminal_snapshot_mirrors_latest_route_completed_pricing_context() {
        let bus = Arc::new(InMemoryBus::new());
        let mut rx = subscribe(&bus);
        let clock: ClockHandle = Arc::new(SystemClock);
        let route_event = |event_id: &str, kind: &str| LifecycleEvent::RouteCompleted {
            event_id: event_id.to_owned(),
            result: Ok(cc_lb_lifecycle::RouteInfo {
                cache_breakpoints: None,
                cache_prefix_hash: None,
                upstream_id: Uuid::new_v4(),
                upstream_name: kind.to_owned(),
                model: Some("gpt-6.2-sol".to_owned()),
                upstream_kind: Some(kind.to_owned()),
                route_ms: None,
                routing_trace: None,
                predicted_cache_read_tokens: None,
                matched_v3_cache_key: None,
                breakpoint_content_block_index: None,
                matched_content_block_index: None,
                lookback_distance: None,
                predicted_cache_creation_tokens_5m: None,
                predicted_cache_creation_tokens_1h: None,
                token_estimate_source: None,
                cache_value_micros: None,
                formula_winner_upstream_id: None,
                kept_upstream_id: None,
                quota_urgency_5h: None,
                quota_urgency_7d: None,
                quota_urgency_combined: None,
                quota_warning_multiplier: None,
                vertex_regional_endpoint: false,
            }),
            routing_trace: None,
        };

        // 1) Initial API route overwritten by OAuth failover.
        {
            let observer = LifecycleContext::new(
                "req_route_failover_oauth".to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            observer.emit_lifecycle(route_event(observer.event_id(), "openai_key"));
            observer.emit_lifecycle(route_event(observer.event_id(), "openai_oauth"));
            observer.finish();

            let mut observed = None;
            while let Ok(event) = rx.try_recv() {
                if let LifecycleEvent::RequestTerminated { upstream_kind, .. } = event {
                    observed = Some(upstream_kind);
                }
            }
            assert_eq!(observed, Some(Some("openai_oauth".to_owned())));
        }

        // 2) Initial OAuth route overwritten by API failover.
        {
            let observer = LifecycleContext::new(
                "req_route_failover_api".to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            observer.emit_lifecycle(route_event(observer.event_id(), "openai_oauth"));
            observer.emit_lifecycle(route_event(observer.event_id(), "openai_key"));
            observer.finish();

            let mut observed = None;
            while let Ok(event) = rx.try_recv() {
                if let LifecycleEvent::RequestTerminated { upstream_kind, .. } = event {
                    observed = Some(upstream_kind);
                }
            }
            assert_eq!(observed, Some(Some("openai_key".to_owned())));
        }
    }

    #[tokio::test]
    async fn terminal_snapshot_preserves_http_funding_and_retry_and_fanout_ambiguity() {
        use cc_lb_request_log::{HeaderSnapshot, RequestFunding};

        #[derive(Clone, Copy)]
        enum HeaderMode {
            Credits,
            Included,
            None,
        }

        let make_response = |event_id: &str, status: u16, mode: HeaderMode| {
            let mut headers = HeaderSnapshot::default();
            if !matches!(mode, HeaderMode::None) {
                headers.provider_headers.insert(
                    "x-codex-primary-window-minutes".to_owned(),
                    "300".to_owned(),
                );
                let primary_used = if matches!(mode, HeaderMode::Credits) {
                    "100"
                } else {
                    "25"
                };
                headers.provider_headers.insert(
                    "x-codex-primary-used-percent".to_owned(),
                    primary_used.to_owned(),
                );
                headers.provider_headers.insert(
                    "x-codex-secondary-window-minutes".to_owned(),
                    "10080".to_owned(),
                );
                headers
                    .provider_headers
                    .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
                if matches!(mode, HeaderMode::Credits) {
                    headers
                        .provider_headers
                        .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
                    headers
                        .provider_headers
                        .insert("x-codex-credits-balance".to_owned(), "5.00".to_owned());
                }
            }
            LifecycleEvent::UpstreamResponseStarted {
                event_id: event_id.to_owned(),
                status,
                headers,
                bulkhead_wait_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                shape_ms: None,
                sign_ms: None,
                upstream_ttfb_ms: None,
                observed_at_unix_millis: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::Http),
                oauth_token_generation: None,
            }
        };

        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let run = |tag: &str, steps: Vec<(u32, Vec<(u16, HeaderMode)>)>| {
            let mut rx = subscribe(&bus);
            let observer = LifecycleContext::new(
                tag.to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            for (attempt_num, responses) in steps {
                observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
                    event_id: observer.event_id().to_owned(),
                    attempt_num,
                    upstream_id: Uuid::new_v4(),
                });
                for (status, mode) in responses {
                    observer.emit_lifecycle(make_response(observer.event_id(), status, mode));
                }
            }
            observer.finish();
            let mut observed = None;
            while let Ok(event) = rx.try_recv() {
                if let LifecycleEvent::RequestTerminated {
                    funding,
                    funding_response_id,
                    funding_ambiguous,
                    ..
                } = event
                {
                    observed = Some((funding, funding_response_id, funding_ambiguous));
                }
            }
            observed.expect("RequestTerminated emitted")
        };

        // 1) Single 200 OAuth Credits / Included responses preserve funding cleanly.
        assert_eq!(
            run("http-credits", vec![(1, vec![(200, HeaderMode::Credits)])]),
            (Some(RequestFunding::CreditsEstimated), None, false)
        );
        assert_eq!(
            run(
                "http-included",
                vec![(1, vec![(200, HeaderMode::Included)])]
            ),
            (Some(RequestFunding::IncludedEstimated), None, false)
        );

        // 2) Non-2xx response with Credits headers must not affect subsequent 200 Included.
        assert_eq!(
            run(
                "http-non2xx-then-200",
                vec![(
                    1,
                    vec![(429, HeaderMode::Credits), (200, HeaderMode::Included)]
                )],
            ),
            (Some(RequestFunding::IncludedEstimated), None, false)
        );

        // 3) Retry resets previous attempt's 2xx funding and ambiguity state cleanly.
        assert_eq!(
            run(
                "http-retry-credits-to-included",
                vec![
                    (1, vec![(200, HeaderMode::Credits)]),
                    (2, vec![(200, HeaderMode::Included)]),
                ],
            ),
            (Some(RequestFunding::IncludedEstimated), None, false)
        );
        assert_eq!(
            run(
                "http-retry-headerless-to-credits",
                vec![
                    (1, vec![(200, HeaderMode::None)]),
                    (2, vec![(200, HeaderMode::Credits)]),
                ],
            ),
            (Some(RequestFunding::CreditsEstimated), None, false)
        );
        assert_eq!(
            run(
                "http-retry-ambiguous-to-credits",
                vec![
                    (1, vec![(200, HeaderMode::Credits), (200, HeaderMode::None)],),
                    (2, vec![(200, HeaderMode::Credits)]),
                ],
            ),
            (Some(RequestFunding::CreditsEstimated), None, false)
        );

        // 4) Same-attempt fan-out mirrors subscriber/assembler ambiguity rules symmetrically.
        assert_eq!(
            run(
                "http-fanout-matching-credits",
                vec![(
                    1,
                    vec![(200, HeaderMode::Credits), (200, HeaderMode::Credits)]
                )],
            ),
            (Some(RequestFunding::CreditsEstimated), None, false)
        );
        assert_eq!(
            run(
                "http-fanout-credits-included",
                vec![(
                    1,
                    vec![(200, HeaderMode::Credits), (200, HeaderMode::Included)]
                )],
            ),
            (None, None, true)
        );
        assert_eq!(
            run(
                "http-fanout-credits-headerless",
                vec![(1, vec![(200, HeaderMode::Credits), (200, HeaderMode::None)])],
            ),
            (None, None, true)
        );
        assert_eq!(
            run(
                "http-fanout-headerless-credits",
                vec![(1, vec![(200, HeaderMode::None), (200, HeaderMode::Credits)])],
            ),
            (None, None, true)
        );
        assert_eq!(
            run(
                "http-fanout-both-headerless",
                vec![(1, vec![(200, HeaderMode::None), (200, HeaderMode::None)])],
            ),
            (None, None, false)
        );
    }

    #[tokio::test]
    async fn terminal_snapshot_reports_funding_attempt_and_retained_http_funding_override() {
        use cc_lb_request_log::{HeaderSnapshot, RequestFunding};

        let mut credits_headers = HeaderSnapshot::default();
        credits_headers.provider_headers.insert(
            "x-codex-primary-window-minutes".to_owned(),
            "300".to_owned(),
        );
        credits_headers
            .provider_headers
            .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
        credits_headers.provider_headers.insert(
            "x-codex-secondary-window-minutes".to_owned(),
            "10080".to_owned(),
        );
        credits_headers
            .provider_headers
            .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
        credits_headers
            .provider_headers
            .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
        credits_headers
            .provider_headers
            .insert("x-codex-credits-balance".to_owned(), "5.00".to_owned());

        let started_with = |event_id: &str, headers| LifecycleEvent::UpstreamResponseStarted {
            event_id: event_id.to_owned(),
            status: 200,
            headers,
            bulkhead_wait_ms: None,
            dns_ms: None,
            connect_ms: None,
            connection_reused: None,
            shape_ms: None,
            sign_ms: None,
            upstream_ttfb_ms: None,
            observed_at_unix_millis: None,
            protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
            oauth_token_generation: None,
        };

        let bus = Arc::new(InMemoryBus::new());
        let clock: ClockHandle = Arc::new(SystemClock);
        let read_terminated = |rx: &mut tokio::sync::broadcast::Receiver<LifecycleEvent>| {
            let mut observed = None;
            while let Ok(event) = rx.try_recv() {
                if let LifecycleEvent::RequestTerminated {
                    funding_attempt,
                    funding_ambiguous,
                    funding,
                    funding_response_id,
                    ..
                } = event
                {
                    observed = Some((
                        funding_attempt,
                        funding_ambiguous,
                        funding,
                        funding_response_id,
                    ));
                }
            }
            observed.expect("RequestTerminated emitted")
        };

        // 1) Retained Credits HTTP response clears prior same-attempt ambiguity and reports attempt 1.
        {
            let mut rx = subscribe(&bus);
            let observer = LifecycleContext::new(
                "req_retained_credits".to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
                event_id: observer.event_id().to_owned(),
                attempt_num: 1,
                upstream_id: Uuid::new_v4(),
            });
            observer.emit_lifecycle(started_with(observer.event_id(), HeaderSnapshot::default()));
            observer.emit_lifecycle(started_with(observer.event_id(), credits_headers.clone()));
            observer.set_retained_http_funding(1, StatusCode::OK, &credits_headers);
            // Mismatched attempt number must be ignored without clobbering attempt 1 state.
            observer.set_retained_http_funding(2, StatusCode::OK, &HeaderSnapshot::default());
            observer.finish();

            assert_eq!(
                read_terminated(&mut rx),
                (Some(1), false, Some(RequestFunding::CreditsEstimated), None)
            );
        }

        // 2) Retained headerless HTTP response clears prior Credits ambiguity and reports None,
        //    and UpstreamAttempt(2) advances terminal `funding_attempt` to Some(2).
        {
            let mut rx = subscribe(&bus);
            let observer = LifecycleContext::new(
                "req_retained_headerless_and_attempt2".to_owned(),
                bus.clone() as Arc<dyn RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
                event_id: observer.event_id().to_owned(),
                attempt_num: 1,
                upstream_id: Uuid::new_v4(),
            });
            observer.emit_lifecycle(started_with(observer.event_id(), credits_headers.clone()));
            observer.emit_lifecycle(started_with(observer.event_id(), HeaderSnapshot::default()));
            observer.set_retained_http_funding(1, StatusCode::OK, &HeaderSnapshot::default());
            observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
                event_id: observer.event_id().to_owned(),
                attempt_num: 2,
                upstream_id: Uuid::new_v4(),
            });
            // Mismatched attempt 1 override must be ignored once attempt 2 started.
            observer.set_retained_http_funding(1, StatusCode::OK, &credits_headers);
            observer.finish();

            assert_eq!(read_terminated(&mut rx), (Some(2), false, None, None));
        }
    }
}
