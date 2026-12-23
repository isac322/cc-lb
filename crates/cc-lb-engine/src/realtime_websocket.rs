//! Connection-pinned OpenAI Realtime, Gemini Live, and Muse admission/accounting.
use crate::completion_observer::{CompletionObserver, StreamCompletionLog, StreamLatency};
use crate::downstream_stream_drop_guard::record_stream_termination_metric;
use crate::responses_websocket::WebSocketCandidate;
use crate::terminal_observer::{
    InternalFailure, LifecycleContext, StreamErrorClassification, StreamTerminationCause,
    StreamTerminationOutcome, UpstreamErrorCode, classify_stream_error,
    record_websocket_terminal_span,
};
use crate::usage_parser::{UsageCounts, merge_usage_value, merge_usage_value_for_shape};
use bytes::Bytes;
use cc_lb_control::api_keys::limit_engine::{LimitEngine, Reservation};
use cc_lb_domain::{InternalError, InternalErrorKind, InternalErrorStage, Provider};
use cc_lb_lifecycle::{LifecycleEvent, StreamError, StreamSuccess, UsageSnapshot, UsageSource};
use cc_lb_observability::{RedactionPolicy, truncate_reason};
use cc_lb_upstream::{
    RealtimeFrameDirection, RealtimeFrameKind, TransformRealtimeFrameRequest,
    TransformRealtimeFrameResult,
};
use http::{HeaderMap, StatusCode};
use serde_json::Value;
use std::error::Error as StdError;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

fn duration_to_ms(duration: Duration) -> u64 {
    duration.as_millis().min(u128::from(u64::MAX)) as u64
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RealtimeWebSocketKind {
    Openai,
    Gemini,
    /// Muse streaming transcription: binary audio in, JSON events out.
    MuseAsr,
    /// Muse speech-to-speech: JSON text frames both ways.
    MuseVoice,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RealtimeWebSocketTermination {
    Completed,
    ProviderClosed,
    ProxyRelayError,
    /// The downstream sent a normal WebSocket close (1000).
    DownstreamClosed,
    /// The downstream disconnected before the current turn completed.
    DownstreamCancelled,
}

/// Bounded transport diagnostics retained independently of provider frame bodies.
#[derive(Default)]
pub struct RealtimeWebSocketDiagnostics {
    close: Option<(u16, String)>,
    relay_error: Option<StreamErrorClassification>,
}

impl RealtimeWebSocketDiagnostics {
    pub fn with_close(mut self, code: u16, reason: &str) -> Self {
        self.close = Some((
            code,
            truncate_reason(&RedactionPolicy::default().redact_text(reason)),
        ));
        self
    }

    /// Classify the real relay error chain without inventing HTTP/2 attribution.
    pub fn with_relay_error(mut self, error: &(dyn StdError + 'static)) -> Self {
        let mut classified = classify_stream_error(error);
        let mut source = Some(error);
        let mut io_cause = None;
        for _ in 0..8 {
            let Some(error) = source else {
                break;
            };
            if let Some(error) = error.downcast_ref::<std::io::Error>() {
                io_cause = Some(classify_stream_error(error).cause);
                break;
            }
            source = error.source();
        }
        classified.cause = io_cause.unwrap_or(StreamTerminationCause::TransportError);
        classified.h2_reason = None;
        self.relay_error = Some(classified);
        self
    }

    fn message(&self) -> Option<String> {
        match (&self.close, &self.relay_error) {
            (Some((code, reason)), Some(error)) => Some(truncate_reason(&format!(
                "websocket close code={code} reason={reason}; {}",
                error.redacted_chain,
            ))),
            (Some((code, reason)), None) => Some(truncate_reason(&format!(
                "websocket close code={code} reason={reason}",
            ))),
            (None, Some(error)) => Some(error.redacted_chain.clone()),
            (None, None) => None,
        }
    }
}

/// Cheap cloneable handle passed to the usage worker, never the relay parser.
#[derive(Clone)]
pub struct RealtimeUsageObserver {
    observer: Option<LifecycleContext>,
    /// The Muse voice handshake asked Meta to run a separately billed model.
    muse_server_delegation: bool,
}

fn realtime_stream_complete(
    termination: RealtimeWebSocketTermination,
    usage_complete: bool,
) -> bool {
    match termination {
        RealtimeWebSocketTermination::Completed => true,
        RealtimeWebSocketTermination::ProviderClosed
        | RealtimeWebSocketTermination::DownstreamClosed => usage_complete,
        RealtimeWebSocketTermination::ProxyRelayError
        | RealtimeWebSocketTermination::DownstreamCancelled => false,
    }
}

fn realtime_terminal_outcome(
    termination: RealtimeWebSocketTermination,
    complete: bool,
) -> (StreamTerminationOutcome, StreamTerminationCause) {
    match termination {
        RealtimeWebSocketTermination::Completed => (
            StreamTerminationOutcome::Completed,
            StreamTerminationCause::None,
        ),
        RealtimeWebSocketTermination::ProviderClosed if complete => (
            StreamTerminationOutcome::Completed,
            StreamTerminationCause::None,
        ),
        RealtimeWebSocketTermination::ProviderClosed => (
            StreamTerminationOutcome::UpstreamError,
            StreamTerminationCause::ProviderError,
        ),
        RealtimeWebSocketTermination::ProxyRelayError => (
            StreamTerminationOutcome::ProxyError,
            StreamTerminationCause::TransportError,
        ),
        RealtimeWebSocketTermination::DownstreamClosed if complete => (
            StreamTerminationOutcome::Completed,
            StreamTerminationCause::None,
        ),
        RealtimeWebSocketTermination::DownstreamClosed
        | RealtimeWebSocketTermination::DownstreamCancelled => (
            StreamTerminationOutcome::ClientCancelled,
            StreamTerminationCause::None,
        ),
    }
}

fn openai_response_done_complete(value: &Value) -> bool {
    matches!(
        value.pointer("/response/status").and_then(Value::as_str),
        None | Some("completed")
    )
}

fn has_provider_metadata_marker(kind: RealtimeWebSocketKind, frame: &[u8]) -> bool {
    if !is_json_object_frame(frame) {
        return false;
    }
    match kind {
        RealtimeWebSocketKind::Openai => contains_bytes(frame, b"session.created"),
        RealtimeWebSocketKind::Gemini => {
            contains_bytes(frame, b"setupComplete")
                || contains_bytes(frame, b"sessionResumptionUpdate")
        }
        RealtimeWebSocketKind::MuseAsr => contains_bytes(frame, b"sessionId"),
        RealtimeWebSocketKind::MuseVoice => contains_bytes(frame, b"session.created"),
    }
}

/// Time in which the provider owed the client an answer.
///
/// Both sides pace a realtime connection, so silence alone says nothing about
/// who is slow. The protocols do say it: the client ends its input, and the
/// provider ends its answer. Only the time between those two is a wait.
#[derive(Debug, Default)]
struct ProviderWait {
    total: Duration,
    owed_since: Option<Instant>,
    /// The provider's last word on an answer that may never come. The wait
    /// ends here unless output follows.
    settled_at: Option<Instant>,
    /// Gemini reported speech that it has not reported as ended.
    speech_open: bool,
    /// OpenAI can run several responses at once on one connection.
    open_responses: u32,
    /// OpenAI responses the client requested that have not started.
    requested_responses: u32,
}

impl ProviderWait {
    /// The client ended its input, so an answer is due.
    fn begin(&mut self, now: Instant) {
        if self.owed_since.is_none() || self.settled_at.is_some() {
            self.end(now);
            self.owed_since = Some(now);
        }
    }

    /// The provider is producing the answer.
    fn working(&mut self, now: Instant) {
        self.settled_at = None;
        self.owed_since.get_or_insert(now);
    }

    /// The provider may have nothing to answer.
    fn settle(&mut self, now: Instant) {
        if self.owed_since.is_some() {
            self.settled_at.get_or_insert(now);
        }
    }

    /// The answer is complete, or none will come.
    fn end(&mut self, now: Instant) {
        self.total = self.total_at(now);
        self.owed_since = None;
        self.settled_at = None;
    }

    /// Time before the first provider frame already belongs to TTFB.
    fn start_body(&mut self, now: Instant) {
        self.total = Duration::ZERO;
        self.owed_since = self.owed_since.map(|_| now);
        self.settled_at = None;
    }

    fn total_at(&self, now: Instant) -> Duration {
        self.total
            + self.owed_since.map_or(Duration::ZERO, |since| {
                self.settled_at
                    .unwrap_or(now)
                    .saturating_duration_since(since)
            })
    }
}

/// The fields of a Gemini Live client frame that hand the turn over.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiClientFrame {
    #[serde(alias = "realtime_input")]
    realtime_input: Option<GeminiRealtimeInput>,
    #[serde(alias = "client_content")]
    client_content: Option<GeminiClientContent>,
    #[serde(alias = "tool_response")]
    tool_response: Option<GeminiToolResponse>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiToolResponse {
    #[serde(default, alias = "function_responses")]
    function_responses: Vec<GeminiFunctionResponse>,
}

impl GeminiToolResponse {
    /// A `SILENT` result only adds context, so it asks for no answer.
    fn asks_for_an_answer(&self) -> bool {
        self.function_responses.iter().any(|result| {
            let nested = result
                .response
                .as_ref()
                .and_then(|r| r.scheduling.as_deref());
            result.scheduling.as_deref().or(nested) != Some("SILENT")
        })
    }
}

#[derive(serde::Deserialize)]
struct GeminiFunctionResponse {
    scheduling: Option<String>,
    /// Some clients put `scheduling` inside the result.
    response: Option<GeminiFunctionResult>,
}

#[derive(serde::Deserialize)]
struct GeminiFunctionResult {
    scheduling: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiRealtimeInput {
    #[serde(alias = "activity_start")]
    activity_start: Option<serde::de::IgnoredAny>,
    #[serde(alias = "activity_end")]
    activity_end: Option<serde::de::IgnoredAny>,
    #[serde(alias = "audio_stream_end")]
    audio_stream_end: Option<bool>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiClientContent {
    #[serde(alias = "turn_complete")]
    turn_complete: Option<bool>,
}

#[derive(serde::Deserialize)]
struct OpenaiClientFrame<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Debug)]
pub struct RealtimeStreamMetrics {
    started: Instant,
    relay_started: Option<Instant>,
    first_frame_ms: Option<u64>,
    last_frame_ms: Option<u64>,
    last_activity_heartbeat_ms: u64,
    event_count: u64,
    ping_count: u64,
    total_bytes: u64,
    provider_session_id: Option<String>,
    provider_connection_id: Option<String>,
    /// When Muse voice accepted the handshake and session billing began.
    muse_voice_accepted_at: Option<Instant>,
    /// Completion state for the current provider turn. `None` means that no
    /// turn boundary has been observed on the relay path yet.
    turn_complete: Option<bool>,
    provider_wait: ProviderWait,
}

impl RealtimeStreamMetrics {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            relay_started: None,
            first_frame_ms: None,
            last_frame_ms: None,
            last_activity_heartbeat_ms: 0,
            event_count: 0,
            ping_count: 0,
            total_bytes: 0,
            provider_session_id: None,
            provider_connection_id: None,
            muse_voice_accepted_at: None,
            turn_complete: None,
            provider_wait: ProviderWait::default(),
        }
    }

    fn maybe_record_heartbeat(&mut self, elapsed_ms: u64, interval_ms: u64) -> bool {
        if interval_ms > 0
            && elapsed_ms.saturating_sub(self.last_activity_heartbeat_ms) >= interval_ms
        {
            self.last_activity_heartbeat_ms = elapsed_ms;
            true
        } else {
            false
        }
    }

    pub fn heartbeat_due(&mut self) -> bool {
        let interval_ms = cc_lb_lifecycle::DEFAULT_STREAM_ACTIVITY_HEARTBEAT_INTERVAL
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        let elapsed_ms = self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        self.maybe_record_heartbeat(elapsed_ms, interval_ms)
    }

    pub fn observe_frame(&mut self, bytes: &[u8]) -> bool {
        self.observe_frame_at(bytes, Instant::now())
    }

    pub fn observe_frame_at(&mut self, bytes: &[u8], now: Instant) -> bool {
        if self.relay_started.is_none() {
            self.provider_wait.start_body(now);
        }
        let relay_start = *self.relay_started.get_or_insert(now);
        let frame_elapsed_ms = now
            .saturating_duration_since(relay_start)
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        self.first_frame_ms.get_or_insert(frame_elapsed_ms);
        self.last_frame_ms = Some(frame_elapsed_ms);
        self.event_count = self.event_count.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(bytes.len() as u64);
        let heartbeat_elapsed_ms = now
            .saturating_duration_since(self.started)
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        let interval_ms = cc_lb_lifecycle::DEFAULT_STREAM_ACTIVITY_HEARTBEAT_INTERVAL
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        self.maybe_record_heartbeat(heartbeat_elapsed_ms, interval_ms)
    }

    pub fn first_frame_at(&self) -> Option<Instant> {
        self.relay_started
    }

    /// Observe the client events that end an input. A marker check keeps
    /// ordinary audio frames from being parsed.
    pub fn observe_client_frame_at(
        &mut self,
        kind: RealtimeWebSocketKind,
        frame: &[u8],
        now: Instant,
    ) {
        if !is_json_object_frame(frame) {
            return;
        }
        match kind {
            RealtimeWebSocketKind::Openai => {
                if contains_bytes(frame, b"response.create")
                    && sonic_rs::from_slice::<OpenaiClientFrame>(frame)
                        .is_ok_and(|event| event.kind.as_deref() == Some("response.create"))
                {
                    let wait = &mut self.provider_wait;
                    wait.requested_responses = wait.requested_responses.saturating_add(1);
                    wait.begin(now);
                }
            }
            RealtimeWebSocketKind::Gemini => {
                // Each marker matches the camelCase and snake_case spelling.
                let markers: [&[u8]; 5] = [
                    b"ctivity",
                    b"treamEnd",
                    b"tream_end",
                    b"complete",
                    b"Complete",
                ];
                if !markers.iter().any(|marker| contains_bytes(frame, marker))
                    && !contains_bytes(frame, b"toolResponse")
                    && !contains_bytes(frame, b"tool_response")
                {
                    return;
                }
                let Ok(event) = sonic_rs::from_slice::<GeminiClientFrame>(frame) else {
                    return;
                };
                if let Some(input) = event.realtime_input {
                    // The provider may still be answering the previous input.
                    if input.activity_start.is_some() && self.provider_wait.settled_at.is_some() {
                        self.provider_wait.end(now);
                    }
                    // `audioStreamEnd` after silence gets no reply at all.
                    if input.activity_end.is_some()
                        || (input.audio_stream_end == Some(true) && self.provider_wait.speech_open)
                    {
                        self.provider_wait.begin(now);
                    }
                }
                if event
                    .tool_response
                    .is_some_and(|response| response.asks_for_an_answer())
                    || event
                        .client_content
                        .is_some_and(|content| content.turn_complete == Some(true))
                {
                    self.provider_wait.begin(now);
                }
            }
            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {}
        }
    }

    /// Observe provider turn boundaries on the relay path, which sees every
    /// frame. Usage accounting is intentionally marker-filtered and therefore
    /// cannot observe OpenAI `response.created` frames reliably.
    pub fn observe_turn_boundary_at(
        &mut self,
        kind: RealtimeWebSocketKind,
        frame: &[u8],
        now: Instant,
    ) {
        if !is_json_object_frame(frame) {
            return;
        }
        let has_boundary_marker = match kind {
            RealtimeWebSocketKind::Openai => {
                contains_bytes(frame, b"response.created")
                    || contains_bytes(frame, b"response.done")
                    || contains_bytes(frame, b"speech_stopped")
                    || contains_bytes(frame, b"timeout_triggered")
                    || contains_bytes(frame, b"\"error\"")
            }
            RealtimeWebSocketKind::Gemini => [
                "modelTurn",
                "turnComplete",
                "generationComplete",
                "interrupted",
                "waitingForInput",
                "toolCall",
                "voiceActivity",
            ]
            .iter()
            .any(|marker| contains_bytes(frame, marker.as_bytes())),
            // The close code, not a turn event, decides Muse completion.
            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => return,
        };
        if !has_boundary_marker {
            return;
        }
        let Ok(value) = sonic_rs::from_slice::<Value>(frame) else {
            return;
        };
        self.observe_provider_wait(kind, &value, now);
        let complete = match kind {
            RealtimeWebSocketKind::Openai => match value.get("type").and_then(Value::as_str) {
                Some("response.created") => Some(false),
                Some("response.done") => Some(openai_response_done_complete(&value)),
                _ => None,
            },
            RealtimeWebSocketKind::Gemini => {
                if value
                    .pointer("/serverContent/turnComplete")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    Some(true)
                } else if value.pointer("/serverContent/modelTurn").is_some() {
                    Some(false)
                } else {
                    None
                }
            }
            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => None,
        };
        if let Some(complete) = complete {
            self.turn_complete = Some(complete);
        }
    }

    fn observe_provider_wait(&mut self, kind: RealtimeWebSocketKind, value: &Value, now: Instant) {
        let wait = &mut self.provider_wait;
        match kind {
            RealtimeWebSocketKind::Openai => match value.get("type").and_then(Value::as_str) {
                Some("response.created") => {
                    wait.requested_responses = wait.requested_responses.saturating_sub(1);
                    wait.open_responses = wait.open_responses.saturating_add(1);
                    wait.working(now);
                }
                Some("response.done") => {
                    wait.open_responses = wait.open_responses.saturating_sub(1);
                    if wait.open_responses == 0 && wait.requested_responses == 0 {
                        wait.end(now);
                    }
                }
                // Server turn detection usually starts a response next, but a
                // transcription session never does.
                Some(
                    "input_audio_buffer.speech_stopped" | "input_audio_buffer.timeout_triggered",
                ) if wait.owed_since.is_none() || wait.settled_at.is_some() => {
                    wait.begin(now);
                    wait.settle(now);
                }
                // Taken as a rejected request. An unrelated error can only end
                // a queued wait early, never extend one.
                Some("error") => {
                    wait.requested_responses = wait.requested_responses.saturating_sub(1);
                    if wait.open_responses == 0 && wait.requested_responses == 0 {
                        wait.end(now);
                    }
                }
                _ => {}
            },
            RealtimeWebSocketKind::Gemini => {
                let is_true =
                    |pointer: &str| value.pointer(pointer).and_then(Value::as_bool) == Some(true);
                if value.pointer("/serverContent/modelTurn").is_some()
                    || is_true("/serverContent/generationComplete")
                    || value.get("toolCall").is_some()
                {
                    wait.working(now);
                }
                // `toolCall` hands the turn to the client.
                if [
                    "/serverContent/generationComplete",
                    "/serverContent/turnComplete",
                    "/serverContent/interrupted",
                    "/serverContent/waitingForInput",
                ]
                .into_iter()
                .any(is_true)
                    || value.get("toolCall").is_some()
                {
                    wait.end(now);
                }
                match value.pointer("/voiceActivity/type").and_then(Value::as_str) {
                    Some("ACTIVITY_START") => {
                        wait.speech_open = true;
                        if wait.settled_at.is_some() {
                            wait.end(now);
                        }
                    }
                    // Silence ends here without any other reply.
                    Some("ACTIVITY_END") => {
                        wait.speech_open = false;
                        wait.settle(now);
                    }
                    _ => {}
                }
            }
            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {}
        }
    }

    /// Part of the relay in which the provider owed an answer. `None` before
    /// the first provider frame, when there is no relay interval to split, and
    /// for Muse, whose events are not known to say when an answer is owed.
    fn provider_wait_ms_at(&self, kind: RealtimeWebSocketKind, now: Instant) -> Option<f64> {
        if matches!(
            kind,
            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice
        ) {
            return None;
        }
        self.relay_started
            .map(|_| self.provider_wait.total_at(now).as_secs_f64() * 1_000.0)
    }

    pub fn turn_complete(&self) -> Option<bool> {
        self.turn_complete
    }

    /// Capture bounded provider-native setup/session identifiers without
    /// retaining arbitrary frame payloads.
    pub fn observe_provider_metadata(&mut self, kind: RealtimeWebSocketKind, frame: &[u8]) {
        if !has_provider_metadata_marker(kind, frame) {
            return;
        }
        let Ok(value) = sonic_rs::from_slice::<Value>(frame) else {
            return;
        };
        let bounded = |value: Option<&Value>| {
            let value = value.and_then(Value::as_str)?;
            (!value.is_empty() && value.len() <= 512).then(|| value.to_owned())
        };
        match kind {
            RealtimeWebSocketKind::Openai
                if value.get("type").and_then(Value::as_str) == Some("session.created") =>
            {
                self.provider_session_id =
                    bounded(value.pointer("/session/id")).or(self.provider_session_id.take());
                self.provider_connection_id = bounded(value.pointer("/session/connection_id"))
                    .or(self.provider_connection_id.take());
            }
            RealtimeWebSocketKind::Gemini => {
                self.provider_session_id = bounded(value.pointer("/setupComplete/sessionId"))
                    .or_else(|| bounded(value.pointer("/setupComplete/session_id")))
                    .or_else(|| bounded(value.pointer("/sessionResumptionUpdate/newSessionId")))
                    .or(self.provider_session_id.take());
                self.provider_connection_id = bounded(value.pointer("/setupComplete/connectionId"))
                    .or_else(|| bounded(value.pointer("/setupComplete/connection_id")))
                    .or(self.provider_connection_id.take());
            }
            RealtimeWebSocketKind::MuseAsr => {
                self.provider_session_id =
                    bounded(value.get("sessionId")).or(self.provider_session_id.take());
            }
            RealtimeWebSocketKind::MuseVoice
                if value.get("type").and_then(Value::as_str) == Some("session.created") =>
            {
                self.muse_voice_accepted_at.get_or_insert_with(Instant::now);
                self.provider_session_id = bounded(value.pointer("/message/session/id"))
                    .or(self.provider_session_id.take());
            }
            _ => {}
        }
    }

    pub fn observe_ping(&mut self) {
        self.ping_count = self.ping_count.saturating_add(1);
    }
    #[cfg(test)]
    fn latency(&self, status: u16) -> StreamLatency {
        self.latency_at(status, Instant::now())
    }

    fn latency_at(&self, status: u16, now: Instant) -> StreamLatency {
        let stream_total_ms = self.relay_started.map_or(0, |start| {
            now.saturating_duration_since(start)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64
        });
        let inter_output_avg_ms = match (self.first_frame_ms, self.last_frame_ms) {
            (Some(first), Some(last)) if self.event_count > 1 => {
                Some(last.saturating_sub(first) / (self.event_count - 1))
            }
            _ => None,
        };
        StreamLatency {
            status,
            stream_first_chunk_ms: self.first_frame_ms,
            stream_message_start_ms: None,
            stream_content_block_start_ms: None,
            stream_first_content_delta_ms: None,
            stream_last_content_delta_ms: None,
            stream_message_stop_ms: None,
            stream_last_chunk_ms: self.last_frame_ms,
            stream_first_output_ms: self.first_frame_ms,
            stream_last_output_ms: self.last_frame_ms,
            stream_event_count: self.event_count,
            stream_inter_output_avg_ms: inter_output_avg_ms,
            provider_session_id: self.provider_session_id.clone(),
            provider_connection_id: self.provider_connection_id.clone(),
            stream_total_ms,
            // Realtime and Gemini Live frames are not SSE events or
            // Anthropic content deltas. Keep those legacy counters at zero.
            sse_event_count: 0,
            content_delta_count: 0,
            ping_count: self.ping_count,
            inter_token_avg_ms: None,
            total_bytes: self.total_bytes,
        }
    }
}

impl Default for RealtimeStreamMetrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Provider endpoint details used when preparing a pinned WebSocket connection.
pub struct RealtimeWebSocketTarget<'a> {
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub model: Option<&'a str>,
    pub codex_backend: bool,
}

impl RealtimeWebSocketKind {
    pub const fn provider(self) -> Provider {
        match self {
            Self::Openai => Provider::Openai,
            Self::Gemini => Provider::Gemini,
            Self::MuseAsr | Self::MuseVoice => Provider::Muse,
        }
    }

    /// A cheap marker check avoids parsing audio and other ordinary relay frames.
    pub fn may_report_usage(self, frame: &[u8]) -> bool {
        if !is_json_object_frame(frame) {
            return false;
        }
        match self {
            Self::Openai => contains_bytes(frame, b"response.done"),
            Self::Gemini => ["usageMetadata", "turnComplete"]
                .iter()
                .any(|marker| contains_bytes(frame, marker.as_bytes())),
            Self::MuseAsr => contains_bytes(frame, b"audioProcessedMs"),
            Self::MuseVoice => contains_bytes(frame, b"delegation."),
        }
    }
}

fn is_json_object_frame(frame: &[u8]) -> bool {
    matches!(frame.iter().find(|b| !b.is_ascii_whitespace()), Some(b'{'))
}

pub(crate) fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(haystack, needle).is_some()
}

#[must_use]
#[derive(Clone)]
pub struct RealtimeWebSocketObservation {
    pub(crate) observer: Option<LifecycleContext>,
    pub(crate) completion_observer: Arc<CompletionObserver>,
    pub(crate) request_id: String,
    pub(crate) authenticated_at: Instant,
    /// Time spent waiting for the client's setup frame, when it sends one.
    pub(crate) setup_frame_wait_ms: Option<u64>,
}

impl RealtimeWebSocketObservation {
    /// The wait for the client's setup frame ended, with its size if it
    /// arrived. The frame is this connection's request body.
    pub fn record_setup_frame_wait(&mut self, frame_bytes: Option<usize>) {
        let waited = self.authenticated_at.elapsed();
        let waited_ms = duration_to_ms(waited);
        self.setup_frame_wait_ms = Some(waited_ms);
        if let Some(observer) = &self.observer {
            observer.set_request_body_timing(waited_ms, frame_bytes.map(|bytes| bytes as u64));
            observer.set_io_timings(cc_lb_lifecycle::RequestIoTimings {
                request_body_wait_ms: Some(waited.as_secs_f64() * 1_000.0),
                ..Default::default()
            });
        }
    }

    /// Setup time so far, for a connection that ends before it is dispatched.
    pub(crate) fn record_setup_end(&self) {
        if let Some(observer) = &self.observer {
            let setup_ms = duration_to_ms(self.authenticated_at.elapsed())
                .saturating_sub(self.setup_frame_wait_ms.unwrap_or(0));
            observer.set_termination_timings(Some(setup_ms), None, None);
        }
    }

    pub fn reject_unsupported_operation(
        self,
        provider: Provider,
        canonical_path: &str,
    ) -> axum::response::Response<axum::body::Body> {
        if let Some(observer) = &self.observer {
            observer.terminate_local(
                crate::terminal_observer::TerminalClassification::OPERATION_NOT_SUPPORTED,
            );
        }
        crate::error_format::provider_scope_error_response(
            provider,
            StatusCode::NOT_FOUND,
            "operation_not_supported",
            &format!("GET {canonical_path} is not supported by cc-lb yet"),
        )
    }

    pub fn reject_no_eligible_upstream(
        self,
        provider: Provider,
    ) -> axum::response::Response<axum::body::Body> {
        const MESSAGE: &str = "no eligible provider API-key upstream";
        if let Some(observer) = &self.observer {
            observer.emit_lifecycle(LifecycleEvent::RouteCompleted {
                event_id: observer.event_id().to_owned(),
                result: Err(cc_lb_lifecycle::RouteFailure::RouteNoUpstreamAfterFilter),
                routing_trace: None,
            });
            observer.terminate_failure(InternalFailure {
                status: StatusCode::SERVICE_UNAVAILABLE,
                error_code: crate::terminal_observer::error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                error: InternalError {
                    stage: InternalErrorStage::RouterFilter,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(MESSAGE.to_owned()),
                },
            });
        }
        crate::error_format::provider_scope_error_response(
            provider,
            StatusCode::SERVICE_UNAVAILABLE,
            "route_no_upstream_after_filter",
            MESSAGE,
        )
    }

    /// Records a local rejection that happens before provider selection.
    pub fn finish_rejected(self, error: &crate::responses_websocket::WebSocketError) {
        self.record_setup_end();
        if let Some(observer) = &self.observer {
            observer.terminate_failure(InternalFailure {
                status: StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
                error_code: error.code,
                error: InternalError {
                    stage: InternalErrorStage::Router,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(error.message.clone()),
                },
            });
        }
    }

    pub fn finish_draining(self) {
        self.finish_draining_with_status(StatusCode::SWITCHING_PROTOCOLS);
    }

    pub fn finish_draining_with_status(self, status: StatusCode) {
        self.record_setup_end();
        if let Some(observer) = &self.observer {
            observer.set_failure(InternalFailure {
                status,
                error_code: crate::terminal_observer::error_codes::DRAIN_REJECTED,
                error: InternalError {
                    stage: InternalErrorStage::Relay,
                    kind: InternalErrorKind::Unavailable,
                    message: Some("server is draining".to_owned()),
                },
            });
            observer.finish();
        }
    }

    /// Finish an authenticated handshake whose client disconnected before
    /// sending the provider setup frame. This is a cancellation, not a
    /// successful WebSocket upgrade.
    pub fn finish_client_closed(self) {
        self.record_setup_end();
        if let Some(observer) = &self.observer {
            observer.set_client_closed(StatusCode::SWITCHING_PROTOCOLS);
            observer.finish();
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RealtimeConnectionTimings {
    pub bulkhead_wait_ms: Option<u64>,
    pub dns_ms: Option<u64>,
    pub connect_ms: Option<u64>,
    pub connection_reused: Option<bool>,
}

pub(crate) struct RealtimeResignContext {
    pub(crate) signer: Arc<dyn cc_lb_upstream::Signer>,
    pub(crate) shaped: cc_lb_upstream::ShapedRequest,
    pub(crate) add_alpha_header: bool,
    pub(crate) retried: bool,
}

pub struct RealtimeWebSocketSession {
    /// Other Vertex locations this session may use until setup completes.
    pub(crate) locations: Option<crate::lifecycle::LiveLocations>,
    /// Identity of the upstream that will own this session's resumption
    /// handles. `None` when the setup did not ask for any.
    pub(crate) resumption_owner_epoch: Option<u64>,
    /// Handshakes sent to the provider, including refused ones.
    pub(crate) handshakes: u32,
    pub(crate) kind: RealtimeWebSocketKind,
    /// Set only for Muse, whose key travels in the first frame.
    pub(crate) muse_credential: Option<crate::muse_websocket::MuseFrameCredential>,
    /// Set when the Muse handshake is authorized, before the relay starts.
    pub(crate) muse_server_delegation: bool,
    pub(crate) upstream_kind: cc_lb_storage_api::upstream::UpstreamKind,
    /// Revision of the upstream record this session was signed from.
    pub(crate) credential_revision: u64,
    pub candidate: WebSocketCandidate,
    pub url: Url,
    pub headers: HeaderMap,
    pub(crate) observer: Option<LifecycleContext>,
    pub(crate) completion_observer: Arc<CompletionObserver>,
    pub(crate) stream_span: tracing::Span,
    pub(crate) reservation: Option<Reservation>,
    pub(crate) limit_engine: Option<Arc<LimitEngine>>,
    pub(crate) model: String,
    pub(crate) principal: cc_lb_domain::Principal,
    pub(crate) vertex_config: Option<cc_lb_domain::VertexUpstreamConfig>,
    pub(crate) upstream: cc_lb_domain::Upstream,
    pub(crate) path: String,
    pub(crate) dialect: Arc<dyn cc_lb_upstream::UpstreamDialect>,
    pub(crate) provider_request_id: Option<String>,
    pub(crate) proxy_setup_ms: Option<u64>,
    pub(crate) setup_timings: cc_lb_lifecycle::RequestSetupTimings,
    pub(crate) sign_ms: Option<u64>,
    /// Stored OAuth generation of the credential that signed the handshake
    /// (or its single re-sign); `openai_oauth` only.
    pub(crate) oauth_token_generation: Option<u64>,
    pub(crate) connection_timings: RealtimeConnectionTimings,
    /// Start of the current handshake attempt.
    pub(crate) attempt_started: Instant,
    /// The rejected handshake and credential refresh before this attempt.
    pub(crate) retry_overhead: Option<Duration>,
    pub(crate) connected_at: Option<Instant>,
    pub(crate) first_frame_observed: bool,
    pub(crate) resign: Option<RealtimeResignContext>,
}

impl RealtimeWebSocketSession {
    pub fn has_frame_transform(&self) -> bool {
        self.dialect.realtime_frame_transform_hook().is_some()
    }
    /// Adds the upstream key to `frame`, the Muse handshake after plugins. The
    /// result goes straight to the provider and must not reach plugins or logs.
    pub fn authorize_muse_handshake(
        &mut self,
        handshake: crate::muse_websocket::MuseHandshake,
        frame: &[u8],
    ) -> Option<String> {
        self.muse_server_delegation = handshake.server_delegation();
        self.muse_credential
            .as_ref()?
            .authorize(self.kind, handshake, frame)
    }

    pub fn vertex_config(&self) -> Option<&cc_lb_domain::VertexUpstreamConfig> {
        self.vertex_config.as_ref()
    }

    /// Records a durable API-key stop when the provider rejected this
    /// session's handshake with explicit invalid-key or billing evidence.
    pub fn record_handshake_rejection(
        &self,
        lifecycle: &crate::Lifecycle,
        status: u16,
        body: &[u8],
    ) -> bool {
        lifecycle.record_websocket_api_key_stop(
            self.candidate.upstream_id,
            self.credential_revision,
            &self.model,
            status,
            body,
        )
    }

    /// Attempts one credential refresh and re-sign after an upstream HTTP 401
    /// during the realtime/live WebSocket handshake.
    pub async fn refresh_after_unauthorized(
        &mut self,
    ) -> Result<bool, crate::responses_websocket::WebSocketError> {
        let Some(ctx) = self.resign.as_mut() else {
            return Ok(false);
        };
        if ctx.retried {
            return Ok(false);
        }
        ctx.retried = true;
        let cc_lb_upstream::RetryDecision::Refresh { new_signer } = ctx
            .signer
            .on_unauthorized(&cc_lb_upstream::UpstreamError::Unauthorized {
                status: StatusCode::UNAUTHORIZED,
                body: None,
            })
            .await
        else {
            return Ok(false);
        };
        let sign_started = Instant::now();
        let signed = cc_lb_upstream::sign_request(new_signer.as_ref(), ctx.shaped.clone())
            .await
            .map_err(|_| {
                crate::responses_websocket::WebSocketError::new(
                    502,
                    "upstream_signing_failed",
                    "could not sign provider WebSocket request",
                )
            })?;
        ctx.signer = new_signer;
        let add_alpha_header = ctx.add_alpha_header;
        self.begin_signed_attempt(sign_started);
        self.oauth_token_generation = signed.oauth_token_generation();
        let mut signed_headers = signed.headers().clone();
        crate::strip_hop_by_hop(&mut signed_headers);
        if let Some(credential) = self.muse_credential.as_mut() {
            *credential =
                crate::muse_websocket::MuseFrameCredential::take_from(&mut signed_headers)?;
        }
        if add_alpha_header {
            let (name, value) = crate::openai_compat::realtime::REALTIME_ALPHA_HEADER;
            signed_headers
                .entry(name)
                .or_insert(http::HeaderValue::from_static(value));
        }
        self.headers = signed_headers;
        Ok(true)
    }

    /// Closes the previous attempt when its replacement has just been signed.
    /// The previous attempt, its signature and the preparation since then are
    /// retry overhead; the new signature is its own stage.
    pub(crate) fn begin_signed_attempt(&mut self, sign_started: Instant) {
        let signed_at = Instant::now();
        let previous_sign = Duration::from_millis(self.sign_ms.unwrap_or(0));
        self.retry_overhead = Some(
            self.retry_overhead
                .unwrap_or_default()
                .saturating_add(sign_started.saturating_duration_since(self.attempt_started))
                .saturating_add(previous_sign),
        );
        self.sign_ms = Some(duration_to_ms(
            signed_at.saturating_duration_since(sign_started),
        ));
        self.attempt_started = signed_at;
    }

    /// Counts and reports a handshake. Call it immediately before dialing.
    pub fn announce_handshake(&mut self) {
        self.handshakes += 1;
        if let Some(observer) = &self.observer {
            if self.handshakes > 1 {
                observer.reset_attempt_timings();
            }
            observer.emit_lifecycle(LifecycleEvent::UpstreamAttempt {
                event_id: observer.event_id().to_owned(),
                attempt_num: self.handshakes,
                upstream_id: self.candidate.upstream_id,
            });
        }
    }

    /// Notifies the retried signer if the second handshake attempt also fails with HTTP 401.
    pub async fn notify_retry_unauthorized(&self) {
        if let Some(ctx) = self.resign.as_ref() {
            ctx.signer
                .on_retry_unauthorized(&cc_lb_upstream::UpstreamError::Unauthorized {
                    status: StatusCode::UNAUTHORIZED,
                    body: None,
                })
                .await;
        }
    }

    /// Transforms a provider WebSocket frame using the configured upstream hook.
    pub fn transform_frame(
        &self,
        direction: RealtimeFrameDirection,
        kind: RealtimeFrameKind,
        payload: Bytes,
    ) -> Result<TransformRealtimeFrameResult, cc_lb_upstream::ResponseTransformError> {
        let Some(hook) = self.dialect.realtime_frame_transform_hook() else {
            return Ok(TransformRealtimeFrameResult::Unchanged);
        };
        hook.transform_realtime_frame(TransformRealtimeFrameRequest {
            request_id: self
                .observer
                .as_ref()
                .map(|observer| observer.event_id().to_owned())
                .unwrap_or_default(),
            principal: self.principal.clone(),
            upstream: self.upstream.clone(),
            request_method: http::Method::GET,
            request_path: self.path.clone(),
            canonical_model_id: self.model.clone(),
            direction,
            kind,
            payload,
        })
    }

    /// Publish the actual successful provider upgrade, not an HTTP body milestone.
    pub fn connected(&mut self, response_headers: &HeaderMap) {
        self.connected_with_timings(response_headers, RealtimeConnectionTimings::default());
    }

    /// Publish the actual successful provider upgrade along with dial/queue timings.
    pub fn connected_with_timings(
        &mut self,
        response_headers: &HeaderMap,
        timings: RealtimeConnectionTimings,
    ) {
        self.connection_timings = timings;
        self.connected_at = Some(Instant::now());
        self.first_frame_observed = false;
        self.provider_request_id = ["x-request-id", "request-id", "x-goog-request-id"]
            .iter()
            .find_map(|name| {
                let value = response_headers.get(*name)?.to_str().ok()?;
                (!value.is_empty() && value.len() <= 512)
                    .then(|| truncate_reason(&RedactionPolicy::default().redact_text(value)))
            });
        if let Some(observer) = &self.observer {
            observer.set_response_stream_span(self.stream_span.clone());
            observer.set_attempt_bulkhead_wait_ms(timings.bulkhead_wait_ms);
            observer.set_attempt_connection_timings(
                timings.dns_ms,
                timings.connect_ms,
                timings.connection_reused,
            );
            observer.set_attempt_timings(None, self.sign_ms, None);
            observer.set_success_status(StatusCode::SWITCHING_PROTOCOLS);
            observer.emit_lifecycle(LifecycleEvent::UpstreamResponseStarted {
                event_id: observer.event_id().to_owned(),
                status: StatusCode::SWITCHING_PROTOCOLS.as_u16(),
                headers: Default::default(),
                bulkhead_wait_ms: timings.bulkhead_wait_ms,
                dns_ms: timings.dns_ms,
                connect_ms: timings.connect_ms,
                connection_reused: timings.connection_reused,
                shape_ms: None,
                sign_ms: self.sign_ms,
                upstream_ttfb_ms: None,
                observed_at_unix_millis: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::Websocket),
                oauth_token_generation: self.oauth_token_generation,
            });
        }
    }

    /// Record first-byte/first-frame latency when the first provider data frame arrives,
    /// including the connection phase (`bulkhead_wait_ms + dns_ms + connect_ms`) and the
    /// setup/send wait after upgrade.
    pub fn record_first_provider_frame_at(&mut self, observed_at: Instant) -> Option<u64> {
        if self.first_frame_observed {
            return None;
        }
        self.first_frame_observed = true;
        let wait_ms = self.connected_at.map_or(0, |connected| {
            observed_at
                .saturating_duration_since(connected)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64
        });
        let ttfb_ms = self
            .connection_timings
            .bulkhead_wait_ms
            .unwrap_or(0)
            .saturating_add(self.connection_timings.dns_ms.unwrap_or(0))
            .saturating_add(self.connection_timings.connect_ms.unwrap_or(0))
            .saturating_add(wait_ms);
        if let Some(observer) = &self.observer {
            observer.set_attempt_timings(None, self.sign_ms, Some(ttfb_ms));
        }
        Some(ttfb_ms)
    }

    /// Trace propagation belongs to the engine-created connection child span.
    pub fn inject_trace_context(&self, headers: &mut HeaderMap) {
        // Muse receives the client's identity headers exactly as sent.
        if self.kind.provider() == Provider::Muse {
            return;
        }
        self.stream_span.in_scope(|| {
            cc_lb_observability::inject_current_trace_context(headers);
        });
    }

    pub fn usage_observer(&self) -> RealtimeUsageObserver {
        RealtimeUsageObserver {
            observer: self.observer.clone(),
            muse_server_delegation: self.muse_server_delegation,
        }
    }

    pub fn emit_request_activity(&self) {
        if let Some(observer) = &self.observer {
            observer.emit_request_activity();
        }
    }

    /// Called after the usage worker drains; emits one terminal event per connection.
    pub fn finish(
        mut self,
        mut usage: RealtimeUsage,
        metrics: RealtimeStreamMetrics,
        termination: RealtimeWebSocketTermination,
        diagnostics: RealtimeWebSocketDiagnostics,
    ) {
        let status = StatusCode::SWITCHING_PROTOCOLS;
        // A proxy relay error or downstream cancellation always wins over a
        // completion marker from an earlier turn on the same connection.
        // Completion is scoped to the terminal transport path, rather than
        // allowing sticky usage state to turn a later failure into success.
        let protocol_complete = match self.kind {
            RealtimeWebSocketKind::Openai | RealtimeWebSocketKind::Gemini => {
                metrics.turn_complete().unwrap_or(usage.complete)
            }
            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                matches!(&diagnostics.close, Some((1000, _)))
            }
        };
        let complete = realtime_stream_complete(termination, protocol_complete);
        usage.settle_muse(
            &metrics,
            Instant::now(),
            termination == RealtimeWebSocketTermination::ProviderClosed && !complete,
        );
        let (outcome, mut cause) = realtime_terminal_outcome(termination, complete);
        if !complete && let Some(error) = &diagnostics.relay_error {
            cause = error.cause;
        }
        record_stream_termination_metric(
            outcome,
            cause,
            &self.candidate.upstream_name,
            Some(&self.model),
        );
        let (error_type, error_message) = if complete {
            (None, None)
        } else {
            (
                Some(match termination {
                    RealtimeWebSocketTermination::DownstreamClosed
                    | RealtimeWebSocketTermination::DownstreamCancelled => "client_closed_request",
                    RealtimeWebSocketTermination::ProxyRelayError => "proxy_relay_error",
                    RealtimeWebSocketTermination::ProviderClosed
                    | RealtimeWebSocketTermination::Completed => "realtime_stream_incomplete",
                }),
                Some("realtime WebSocket stream ended before completion"),
            )
        };
        let diagnostic_message = diagnostics.message();
        let error_message = diagnostic_message.as_deref().or(error_message);
        if let Some((code, reason)) = &diagnostics.close {
            self.stream_span
                .record("websocket.close.code", i64::from(*code));
            self.stream_span
                .record("websocket.close.reason", reason.as_str());
        }
        if let Some(error) = &diagnostics.relay_error {
            self.stream_span
                .record("error.io.kind", error.io_kind.as_deref());
            self.stream_span
                .record("error.io.os_error", error.io_os_error);
        }
        record_websocket_terminal_span(
            &self.stream_span,
            outcome,
            cause,
            error_type,
            if complete { None } else { error_message },
        );
        if !self.first_frame_observed
            && let Some(first_frame_at) = metrics.first_frame_at()
        {
            self.record_first_provider_frame_at(first_frame_at);
        }
        if let Some(observer) = &self.observer {
            if let Some(counts) = usage.counts.as_ref() {
                observer.set_usage_counts(counts, complete);
                observer.emit_lifecycle(LifecycleEvent::UsageObserved {
                    event_id: observer.event_id().to_owned(),
                    usage: usage.snapshot(),
                    source: UsageSource::NonStreamBody,
                });
            }
            if !complete || diagnostics.close.is_some() || self.provider_request_id.is_some() {
                observer.emit_lifecycle(LifecycleEvent::UpstreamStreamDiagnosticsObserved {
                    event_id: observer.event_id().to_owned(),
                    diagnostics: cc_lb_lifecycle::UpstreamStreamDiagnostics {
                        // The upgraded WebSocket has no HTTP response body.
                        http_version: None,
                        request_id: self.provider_request_id.clone(),
                        body_bytes: metrics.total_bytes,
                        body_end: diagnostics
                            .relay_error
                            .as_ref()
                            .map(|_| cc_lb_lifecycle::UpstreamBodyEnd::TransportError),
                        body_error_cause: (!complete).then(|| cause.as_str().to_owned()),
                        body_error_io_kind: diagnostics
                            .relay_error
                            .as_ref()
                            .and_then(|error| error.io_kind.clone()),
                        warning_type: diagnostics
                            .close
                            .as_ref()
                            .map(|_| "websocket_close".to_owned()),
                        warning_message: diagnostics
                            .close
                            .as_ref()
                            .and_then(|_| diagnostic_message.clone()),
                        ..Default::default()
                    },
                });
            }
            let relay_ended = Instant::now();
            let latency = metrics.latency_at(status.as_u16(), relay_ended);
            observer.set_io_timings(cc_lb_lifecycle::RequestIoTimings {
                // The parent is whole milliseconds; its child cannot exceed it.
                response_body_wait_ms: metrics
                    .provider_wait_ms_at(self.kind, relay_ended)
                    .map(|wait_ms| wait_ms.min(latency.stream_total_ms as f64)),
                ..Default::default()
            });
            latency.record_on_span(&self.stream_span);
            let finalize_started = Instant::now();
            observer.set_setup_timings(self.setup_timings);
            if self.first_frame_observed {
                observer.set_termination_timings(
                    self.proxy_setup_ms,
                    Some(latency.stream_total_ms),
                    latency.stream_first_output_ms,
                );
                self.record_retry_overhead(observer);
            } else {
                self.record_open_attempt();
            }
            observer.emit_lifecycle(LifecycleEvent::StreamCompleted {
                event_id: observer.event_id().to_owned(),
                result: if complete {
                    Ok(StreamSuccess {
                        usage: usage.snapshot(),
                        usage_present: usage.counts.is_some(),
                        sse_event_count: latency.sse_event_count,
                        body_bytes: Some(latency.total_bytes),
                        // WebSocket output frames use the provider-neutral
                        // chunk count; never expose them as Anthropic SSE
                        // events or content deltas.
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
                } else {
                    Err(StreamError {
                        error_type: match termination {
                            RealtimeWebSocketTermination::DownstreamClosed
                            | RealtimeWebSocketTermination::DownstreamCancelled => {
                                "client_closed_request"
                            }
                            RealtimeWebSocketTermination::ProxyRelayError => "proxy_relay_error",
                            _ => "realtime_stream_incomplete",
                        }
                        .to_owned(),
                        error_message: error_message
                            .unwrap_or("realtime WebSocket stream ended before completion")
                            .to_owned(),
                        upstream_error_code: None,
                        body_bytes: Some(latency.total_bytes),
                        body_chunk_count: Some(latency.stream_event_count),
                        first_body_chunk_ms: latency.stream_first_output_ms,
                        stream_last_chunk_ms: latency.stream_last_output_ms,
                        stream_total_ms: Some(latency.stream_total_ms),
                        ping_count: Some(latency.ping_count),
                        stream_inter_output_avg_ms: latency.stream_inter_output_avg_ms,
                        provider_session_id: latency.provider_session_id.clone(),
                        provider_connection_id: latency.provider_connection_id.clone(),
                    })
                },
            });
            if let Some(reservation) = self.reservation.take() {
                reservation.handoff_after_response();
            }
            match termination {
                RealtimeWebSocketTermination::DownstreamClosed
                | RealtimeWebSocketTermination::DownstreamCancelled => {
                    if complete {
                        observer.set_success_status(status);
                    } else {
                        observer.set_client_closed(status);
                    }
                }
                RealtimeWebSocketTermination::ProxyRelayError => {
                    observer.set_failure(InternalFailure {
                        status,
                        error_code: UpstreamErrorCode::StreamError.as_str(),
                        error: InternalError {
                            stage: InternalErrorStage::Relay,
                            kind: InternalErrorKind::Unavailable,
                            message: Some(
                                error_message
                                    .unwrap_or("realtime WebSocket relay failed before provider completion")
                                    .to_owned(),
                            ),
                        },
                    });
                }
                RealtimeWebSocketTermination::Completed => {
                    observer.set_success_status(status);
                }
                RealtimeWebSocketTermination::ProviderClosed if complete => {
                    observer.set_success_status(status);
                }
                RealtimeWebSocketTermination::ProviderClosed => {
                    observer.set_upstream_error(status, UpstreamErrorCode::StreamError);
                }
            }
            observer.set_finalize_ms(
                finalize_started
                    .elapsed()
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
            );
            observer.finish();
            if let Some(dispatch) = tracing::enabled!(
                target: "cc_lb_engine::lifecycle",
                tracing::Level::DEBUG
            )
            .then(|| tracing::dispatcher::get_default(|dispatch| dispatch.clone()))
            {
                let _ = self.completion_observer.enqueue(StreamCompletionLog::new(
                    observer.event_id().to_owned(),
                    &self.stream_span,
                    latency,
                    dispatch,
                ));
            }
        } else if let (Some(engine), Some(reservation), Some(counts)) = (
            self.limit_engine.as_ref(),
            self.reservation.take(),
            usage.counts.as_ref(),
        ) {
            let pricing_context =
                cc_lb_pricing::PricingContext::from_upstream_kind(self.upstream_kind, None);
            let cost = if self.kind.provider() == Provider::Muse {
                cc_lb_pricing::compute_usage_snapshot_cost_with_context(
                    &self.model,
                    &usage.snapshot(),
                    true,
                    pricing_context,
                )
            } else {
                cc_lb_pricing::virtual_cost_micros_full_with_context_and_provider_writes_for_context(
                &self.model,
                counts.input_tokens,
                counts.output_tokens,
                counts.input_image_tokens.unwrap_or(0),
                counts.output_image_tokens.unwrap_or(0),
                counts.cache_creation_input_tokens,
                counts.cache_creation_input_tokens_5m,
                counts.cache_creation_input_tokens_1h,
                counts.cache_read_input_tokens,
                counts.cache_write_input_tokens,
                counts.cache_write_input_tokens_30m,
                counts.cache_write_input_tokens_12h,
                counts.service_tier.as_deref(),
                pricing_context,
            )
            .unwrap_or_else(cc_lb_pricing::ComputedCostBreakdown::unknown)
            };
            engine.reconcile(
                reservation,
                counts.input_tokens,
                counts.output_tokens,
                (cost.pricing_status == cc_lb_pricing::PricingStatus::Known)
                    .then_some(cost.total_micros),
            );
        }
    }

    /// Publish the timings of a connection that ends before any provider frame:
    /// the wait since this attempt started is its partial first-frame wait.
    fn record_open_attempt(&self) {
        let Some(observer) = &self.observer else {
            return;
        };
        let waited_ms = duration_to_ms(self.attempt_started.elapsed());
        observer.set_attempt_timings(None, self.sign_ms, Some(waited_ms));
        observer.set_setup_timings(self.setup_timings);
        observer.set_termination_timings(self.proxy_setup_ms, None, None);
        self.record_retry_overhead(observer);
    }

    fn record_retry_overhead(&self, observer: &LifecycleContext) {
        if let Some(overhead) = self.retry_overhead {
            observer.set_io_timings(cc_lb_lifecycle::RequestIoTimings {
                retry_overhead_ms: Some(overhead.as_secs_f64() * 1_000.0),
                ..Default::default()
            });
        }
    }

    /// Finish a failed provider handshake without treating HTTP errors as a
    /// successful relay response.
    pub fn finish_handshake(mut self, status: StatusCode) {
        self.record_open_attempt();
        if let Some(observer) = &self.observer {
            if let Some(reservation) = self.reservation.take() {
                reservation.handoff_after_response();
            }
            if status.is_client_error() {
                observer.set_upstream_error(status, UpstreamErrorCode::Upstream4xx);
            } else if status.is_server_error() {
                observer.set_upstream_error(status, UpstreamErrorCode::Upstream5xx);
            } else {
                observer.set_success_status(status);
            }
            observer.finish();
        }
    }

    /// Finish a session that cc-lb could not prepare for its next location.
    pub fn finish_setup_failure(self, error: &crate::responses_websocket::WebSocketError) {
        self.record_open_attempt();
        if let Some(observer) = &self.observer {
            observer.terminate_failure(InternalFailure {
                status: StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
                error_code: error.code,
                error: InternalError {
                    stage: InternalErrorStage::Router,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(error.message.clone()),
                },
            });
        }
    }

    /// Finalize a pending Realtime upgrade canceled by graceful drain before
    /// relaying began.
    pub fn finish_draining(mut self, status: StatusCode) {
        self.record_open_attempt();
        if let Some(observer) = &self.observer {
            if let Some(reservation) = self.reservation.take() {
                reservation.handoff_after_response();
            }
            observer.set_failure(InternalFailure {
                status,
                error_code: crate::terminal_observer::error_codes::DRAIN_REJECTED,
                error: InternalError {
                    stage: InternalErrorStage::Relay,
                    kind: InternalErrorKind::Unavailable,
                    message: Some("server is draining".to_owned()),
                },
            });
            observer.finish();
        }
    }
}

#[derive(Default)]
pub struct RealtimeUsage {
    counts: Option<UsageCounts>,
    complete: bool,
    observer: Option<RealtimeUsageObserver>,
    published: Option<UsageSnapshot>,
    muse_transcript_seen: bool,
    muse_delegated: bool,
}

impl RealtimeUsage {
    pub fn with_observer(observer: RealtimeUsageObserver) -> Self {
        Self {
            observer: Some(observer),
            ..Default::default()
        }
    }

    /// Turns the Muse session facts into billed units once the socket ends.
    fn settle_muse(
        &mut self,
        metrics: &RealtimeStreamMetrics,
        ended_at: Instant,
        provider_failed: bool,
    ) {
        if let Some(accepted_at) = metrics.muse_voice_accepted_at {
            let counts = self.counts.get_or_insert_with(UsageCounts::default);
            counts.present = true;
            counts.billable_present = true;
            counts.media_usage = Some(cc_lb_lifecycle::MediaUsage {
                session_seconds: Some(ended_at.saturating_duration_since(accepted_at).as_secs()),
                delegated: self.muse_delegated.then_some(true),
                ..Default::default()
            });
        }
        // Meta does not bill a transcription that fails before any transcript.
        if provider_failed
            && !self.muse_transcript_seen
            && let Some(audio_seconds) = self
                .counts
                .as_mut()
                .and_then(|counts| counts.media_usage.as_mut())
                .and_then(|media| media.audio_seconds.as_mut())
        {
            *audio_seconds = 0;
        }
    }

    /// Run on the bounded usage worker, never on the transport relay task.
    pub fn observe(&mut self, kind: RealtimeWebSocketKind, frame: &Bytes) {
        let Ok(value) = sonic_rs::from_slice::<Value>(frame) else {
            return;
        };
        let number =
            |value: &Value, name: &str| value.get(name).and_then(Value::as_u64).unwrap_or(0);
        match kind {
            RealtimeWebSocketKind::Openai => {
                match value.get("type").and_then(Value::as_str) {
                    Some("response.created") => {
                        // A single OpenAI Realtime connection can carry
                        // multiple response turns. Completion belongs to the
                        // current turn, not the lifetime of the socket.
                        self.complete = false;
                        return;
                    }
                    Some("response.done") => {}
                    _ => return,
                }
                self.complete = openai_response_done_complete(&value);
                let Some(usage) = value
                    .pointer("/response/usage")
                    .filter(|value| value.is_object())
                else {
                    return;
                };
                let mut normalized = UsageCounts {
                    present: true,
                    billable_present: true,
                    ..Default::default()
                };
                merge_usage_value_for_shape(
                    &mut normalized,
                    usage,
                    Some(crate::provider_capability::UsageShape::OpenaiResponses),
                );
                let counts = self.counts.get_or_insert_with(UsageCounts::default);
                counts.present = true;
                counts.billable_present = true;
                counts.input_tokens = counts.input_tokens.saturating_add(normalized.input_tokens);
                counts.output_tokens = counts
                    .output_tokens
                    .saturating_add(normalized.output_tokens);
                counts.cache_read_input_tokens = counts
                    .cache_read_input_tokens
                    .saturating_add(normalized.cache_read_input_tokens);
                if let Some(value) = normalized.cache_write_input_tokens {
                    counts.cache_write_input_tokens = Some(
                        counts
                            .cache_write_input_tokens
                            .unwrap_or_default()
                            .saturating_add(value),
                    );
                }
                if let Some(value) = normalized.cache_write_input_tokens_30m {
                    counts.cache_write_input_tokens_30m = Some(
                        counts
                            .cache_write_input_tokens_30m
                            .unwrap_or_default()
                            .saturating_add(value),
                    );
                }
                if let Some(value) = normalized.cache_write_input_tokens_12h {
                    counts.cache_write_input_tokens_12h = Some(
                        counts
                            .cache_write_input_tokens_12h
                            .unwrap_or_default()
                            .saturating_add(value),
                    );
                }
                if let Some(image_tokens) = normalized.input_image_tokens {
                    counts.input_image_tokens = Some(
                        counts
                            .input_image_tokens
                            .unwrap_or_default()
                            .saturating_add(image_tokens),
                    );
                }
                if let Some(image_tokens) = normalized.output_image_tokens {
                    counts.output_image_tokens = Some(
                        counts
                            .output_image_tokens
                            .unwrap_or_default()
                            .saturating_add(image_tokens),
                    );
                }
            }
            RealtimeWebSocketKind::Gemini => {
                if value.pointer("/serverContent/modelTurn").is_some() {
                    // Live turns can share one session; a new model turn
                    // invalidates the prior turn's completion marker.
                    self.complete = false;
                }
                if value
                    .pointer("/serverContent/turnComplete")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    self.complete = true;
                }
                let Some(usage) = value.get("usageMetadata").filter(|value| value.is_object())
                else {
                    return;
                };
                let mut normalized = UsageCounts {
                    present: true,
                    billable_present: true,
                    ..Default::default()
                };
                merge_usage_value(&mut normalized, usage);
                // Live usageMetadata is cumulative for the session, unlike Realtime response.done.
                normalized.output_tokens = number(usage, "responseTokenCount")
                    .saturating_add(number(usage, "thoughtsTokenCount"));
                self.counts = Some(normalized);
            }
            // Muse reports media progress too often to publish each step, so
            // `finish` emits the settled units once.
            RealtimeWebSocketKind::MuseAsr => {
                self.muse_transcript_seen |= matches!(
                    value.get("type").and_then(Value::as_str),
                    Some("transcript" | "speechComplete")
                );
                let _ = crate::usage_parser::accumulate_sse_usage_value_for_shape_with_policy(
                    &value,
                    None,
                    self.counts.get_or_insert_with(UsageCounts::default),
                    crate::provider_capability::UsageShape::MuseTranscribe,
                    crate::usage_parser::ServiceTierMergePolicy::Standard,
                );
                return;
            }
            RealtimeWebSocketKind::MuseVoice => {
                // `delegation.*` exists only when Meta runs the delegated model.
                // `conversation.delegation.created` also covers client delegation.
                let event_type = value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                self.muse_delegated |= event_type.starts_with("delegation.")
                    || (event_type == "conversation.delegation.created"
                        && self
                            .observer
                            .as_ref()
                            .is_some_and(|observer| observer.muse_server_delegation));
                return;
            }
        }
        if let Some(observer) = self
            .observer
            .as_ref()
            .and_then(|handle| handle.observer.as_ref())
            && let Some(counts) = self.counts.as_ref()
        {
            let snapshot = self.snapshot();
            if self.published.as_ref() != Some(&snapshot) {
                // Active counters are cumulative replacements. Only finish can
                // declare completeness after the terminal relay path is known.
                observer.set_usage_counts(counts, false);
                observer.emit_lifecycle(LifecycleEvent::UsageObserved {
                    event_id: observer.event_id().to_owned(),
                    usage: snapshot.clone(),
                    source: UsageSource::NonStreamBody,
                });
                self.published = Some(snapshot);
            }
        }
    }
    fn snapshot(&self) -> UsageSnapshot {
        self.counts
            .as_ref()
            .map(|counts| UsageSnapshot {
                input_tokens: counts.input_tokens,
                output_tokens: counts.output_tokens,
                input_image_tokens: counts.input_image_tokens,
                output_image_tokens: counts.output_image_tokens,
                cache_creation_input_tokens: counts.cache_creation_input_tokens,
                cache_creation_input_tokens_5m: counts.cache_creation_input_tokens_5m,
                cache_creation_input_tokens_1h: counts.cache_creation_input_tokens_1h,
                cache_read_input_tokens: counts.cache_read_input_tokens,
                cache_write_input_tokens: counts.cache_write_input_tokens,
                cache_write_evidence: match counts.cache_write_evidence {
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
                cache_write_input_tokens_30m: counts.cache_write_input_tokens_30m,
                cache_write_input_tokens_12h: counts.cache_write_input_tokens_12h,
                cache_read_evidence: match counts.cache_read_evidence {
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
                cache_creation_evidence: match counts.cache_creation_evidence {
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
                thinking_tokens: counts.thinking_tokens,
                tool_use_prompt_tokens: counts.tool_use_prompt_tokens,
                service_tier: counts.service_tier.clone(),
                iterations: counts.iterations.clone(),
                pricing_slices: counts.pricing_slices.clone(),
                provider_cost_usd_ticks: counts.provider_cost_usd_ticks,
                num_server_side_tools_used: counts.num_server_side_tools_used,
                num_sources_used: counts.num_sources_used,
                server_side_tool_usage: counts.server_side_tool_usage.clone(),
                prefer_provider_cost_when_zero_token: counts.prefer_provider_cost_when_zero_token,
                media_usage: counts.media_usage.clone(),
                input_history_unreported: counts.input_history_unreported,
            })
            .unwrap_or_default()
    }
}

/// Extract routing metadata only from the first authenticated Gemini setup frame.
pub fn gemini_setup_model(auth: &crate::Authenticated, frame: &[u8]) -> Option<String> {
    parse_gemini_setup(auth, frame)
        .as_ref()
        .and_then(gemini_model_from_setup)
        .map(str::to_owned)
}

pub(crate) fn parse_gemini_setup(_auth: &crate::Authenticated, frame: &[u8]) -> Option<Value> {
    sonic_rs::from_slice::<Value>(frame)
        .ok()?
        .get_mut("setup")
        .map(Value::take)
}

/// The setup's session resumption request, if it makes one.
pub(crate) fn gemini_resumption_from_setup(setup: &Value) -> Option<&Value> {
    either_case(setup, "sessionResumption", "session_resumption")
        .filter(|resumption| !resumption.is_null())
}

/// The handle a provider frame issues for resuming this session.
pub(crate) fn gemini_issued_handle(frame: &[u8]) -> Option<String> {
    if !contains_bytes(frame, b"newHandle") && !contains_bytes(frame, b"new_handle") {
        return None;
    }
    let value = sonic_rs::from_slice::<Value>(frame).ok()?;
    let update = either_case(
        &value,
        "sessionResumptionUpdate",
        "session_resumption_update",
    )?;
    either_case(update, "newHandle", "new_handle")?
        .as_str()
        .filter(|handle| !handle.is_empty())
        .map(str::to_owned)
}

fn either_case<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    value.get(camel).or_else(|| value.get(snake))
}

pub(crate) fn gemini_model_from_setup(setup: &Value) -> Option<&str> {
    setup
        .get("model")
        .and_then(Value::as_str)
        .map(|model| model.strip_prefix("models/").unwrap_or(model))
}

#[cfg(test)]
mod tests {
    use super::{
        RealtimeStreamMetrics, RealtimeUsage, RealtimeWebSocketKind, RealtimeWebSocketTermination,
        realtime_stream_complete, realtime_terminal_outcome, record_stream_termination_metric,
    };
    use crate::responses_websocket::tests::{
        DIRECT_PRICING_LOCK, DIRECT_PRINCIPAL, DirectAccountingFixture, install_direct_pricing,
    };
    use crate::terminal_observer::{StreamTerminationCause, StreamTerminationOutcome};
    use bytes::Bytes;
    use http::StatusCode;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn realtime_diagnostics_redact_bound_and_classify_real_io() {
        let reason = format!("Bearer abcdef.ghijkl {}", "x".repeat(4096));
        let error = std::io::Error::from_raw_os_error(54);
        let diagnostics = super::RealtimeWebSocketDiagnostics::default()
            .with_close(1011, &reason)
            .with_relay_error(&error);
        let message = diagnostics.message().expect("native close retained");
        assert!(message.starts_with("websocket close code=1011 reason="));
        assert!(!message.contains("Bearer abcdef.ghijkl"));
        assert!(message.len() <= cc_lb_observability::ROUTING_REASON_MAX_BYTES);
        let io = diagnostics.relay_error.expect("typed I/O classification");
        assert_eq!(io.io_os_error, Some(54));
        assert_eq!(io.io_kind, Some(format!("{:?}", error.kind())));
        assert_eq!(io.h2_reason, None);
    }

    #[test]
    fn realtime_relay_io_causes_remain_typed_without_h2() {
        for (kind, expected) in [
            (
                std::io::ErrorKind::ConnectionReset,
                StreamTerminationCause::IoReset,
            ),
            (
                std::io::ErrorKind::TimedOut,
                StreamTerminationCause::IoTimeout,
            ),
            (
                std::io::ErrorKind::UnexpectedEof,
                StreamTerminationCause::UnexpectedEof,
            ),
        ] {
            let error = std::io::Error::new(kind, "relay failed");
            let diagnostics =
                super::RealtimeWebSocketDiagnostics::default().with_relay_error(&error);
            let io = diagnostics.relay_error.expect("real transport error");
            assert_eq!(io.cause, expected);
            assert_eq!(io.io_kind, Some(format!("{kind:?}")));
            assert_eq!(io.h2_reason, None);
        }
    }

    #[test]
    fn realtime_usage_publishes_changed_cumulative_snapshots_before_finish() {
        use cc_lb_clock::{ClockHandle, SystemClock};
        use cc_lb_control::RequestEventBus;
        use cc_lb_control::event_bus::InMemoryBus;
        use cc_lb_lifecycle::LifecycleEvent;

        for kind in [RealtimeWebSocketKind::Openai, RealtimeWebSocketKind::Gemini] {
            let bus = Arc::new(InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let clock: ClockHandle = Arc::new(SystemClock);
            let observer = crate::terminal_observer::LifecycleContext::new(
                "realtime-usage".to_owned(),
                bus,
                &clock,
            );
            observer.mark_authn_reached();
            let mut usage = RealtimeUsage::with_observer(super::RealtimeUsageObserver {
                observer: Some(observer.clone()),
                muse_server_delegation: false,
            });
            let frames = match kind {
                RealtimeWebSocketKind::Openai => [
                    br#"{"type":"response.done","response":{"usage":{"input_tokens":10,"output_tokens":3}}}"#.as_slice(),
                    br#"{"type":"response.done","response":{"usage":{"input_tokens":10,"output_tokens":4}}}"#.as_slice(),
                ],
                RealtimeWebSocketKind::Gemini => [
                    br#"{"usageMetadata":{"promptTokenCount":10,"responseTokenCount":2,"thoughtsTokenCount":1,"cachedContentTokenCount":0,"toolUsePromptTokenCount":0}}"#.as_slice(),
                    br#"{"usageMetadata":{"promptTokenCount":25,"responseTokenCount":5,"thoughtsTokenCount":2,"cachedContentTokenCount":5,"toolUsePromptTokenCount":9}}"#.as_slice(),
                ],
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                    unreachable!("token-reporting kinds only")
                }
            };
            for (index, (frame, expected)) in frames.into_iter().zip([(10, 3), (20, 7)]).enumerate()
            {
                usage.observe(kind, &Bytes::copy_from_slice(frame));
                let LifecycleEvent::UsageObserved {
                    usage: snapshot, ..
                } = events.try_recv().expect("active snapshot before close")
                else {
                    panic!("expected only a usage observation");
                };
                assert_eq!((snapshot.input_tokens, snapshot.output_tokens), expected);
                if kind == RealtimeWebSocketKind::Gemini {
                    assert_eq!(snapshot.tool_use_prompt_tokens, Some([0, 9][index]));
                    assert_eq!(snapshot.thinking_tokens, [1, 2][index]);
                    assert_eq!(snapshot.cache_read_input_tokens, [0, 5][index]);
                    assert_eq!(
                        snapshot.cache_read_evidence,
                        Some(
                            [
                                cc_lb_request_log::RequestCacheEvidence::Zero,
                                cc_lb_request_log::RequestCacheEvidence::Positive,
                            ][index]
                        )
                    );
                }
                assert!(events.try_recv().is_err(), "no early terminal observation");
            }
            if kind == RealtimeWebSocketKind::Gemini {
                usage.observe(kind, &Bytes::copy_from_slice(frames[1]));
                assert!(
                    events.try_recv().is_err(),
                    "unchanged cumulative usage is deduplicated"
                );
            }
            usage.observe(kind, &Bytes::from_static(br#"{"ignored":true}"#));
            assert!(events.try_recv().is_err(), "ordinary frames are not usage");
            assert_eq!(
                (
                    usage.snapshot().input_tokens,
                    usage.snapshot().output_tokens
                ),
                (20, 7)
            );
            if kind == RealtimeWebSocketKind::Gemini {
                use cc_lb_request_log::RequestCacheEvidence;
                for (frame, tool_tokens, evidence) in [
                    (
                        br#"{"usageMetadata":{"promptTokenCount":20,"responseTokenCount":4}}"#.as_slice(),
                        None,
                        None,
                    ),
                    (
                        br#"{"usageMetadata":{"promptTokenCount":20,"responseTokenCount":4,"cachedContentTokenCount":0,"toolUsePromptTokenCount":0}}"#.as_slice(),
                        Some(0),
                        Some(RequestCacheEvidence::Zero),
                    ),
                    (
                        br#"{"usageMetadata":{"promptTokenCount":20,"responseTokenCount":4,"cachedContentTokenCount":"invalid"}}"#.as_slice(),
                        None,
                        Some(RequestCacheEvidence::Invalid),
                    ),
                ] {
                    usage.observe(kind, &Bytes::copy_from_slice(frame));
                    let LifecycleEvent::UsageObserved { usage: snapshot, .. } =
                        events.try_recv().expect("metadata changes remain observable")
                    else {
                        panic!("expected active usage metadata");
                    };
                    assert_eq!((snapshot.input_tokens, snapshot.output_tokens), (20, 4));
                    assert_eq!(snapshot.tool_use_prompt_tokens, tool_tokens);
                    assert_eq!(snapshot.thinking_tokens, 0);
                    assert_eq!(snapshot.cache_read_input_tokens, 0);
                    assert_eq!(snapshot.cache_read_evidence, evidence);
                    usage.observe(kind, &Bytes::copy_from_slice(frame));
                    assert!(events.try_recv().is_err(), "identical metadata is deduplicated");
                }
            }
            observer.finish();
            assert!(matches!(
                events.try_recv(),
                Ok(LifecycleEvent::RequestTerminated { .. })
            ));
        }
    }

    struct UnusedRealtimeDialect;

    impl cc_lb_upstream::UpstreamDialect for UnusedRealtimeDialect {
        fn shape(
            &self,
            _context: &cc_lb_upstream::DialectShapeContext,
            _upstream: &cc_lb_domain::Upstream,
            _principal: &cc_lb_domain::Principal,
            _builder: &mut cc_lb_upstream::ShapedRequestBuilder,
        ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
            unreachable!("settling an admitted session does not shape requests")
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn observerless_finish_settles_native_cache_unknown_and_zero_cost() {
        let _guard = DIRECT_PRICING_LOCK.lock().await;
        install_direct_pricing();
        for (kind, known, unknown) in [
            (
                RealtimeWebSocketKind::Openai,
                "ws-openai-known",
                "ws-openai-unknown",
            ),
            (
                RealtimeWebSocketKind::Gemini,
                "ws-gemini-known",
                "ws-gemini-unknown",
            ),
        ] {
            for (model, zero, expected) in [
                (known, false, 4_010),
                (unknown, false, 8_010),
                (known, true, 0),
            ] {
                let fixture = DirectAccountingFixture::new().await;
                let reservation = fixture.reserve(model);
                let reservation_id = reservation.id().to_owned();
                let frame = match kind {
                    RealtimeWebSocketKind::Openai => serde_json::json!({
                        "type": "response.done",
                        "response": { "usage": {
                            "input_tokens": if zero { 0 } else { 21_000 },
                            "output_tokens": if zero { 0 } else { 1 },
                            "input_token_details": { "cached_tokens": if zero { 0 } else { 20_000 } }
                        } }
                    }),
                    RealtimeWebSocketKind::Gemini => serde_json::json!({
                        "usageMetadata": {
                            "promptTokenCount": if zero { 0 } else { 21_000 },
                            "responseTokenCount": if zero { 0 } else { 1 },
                            "cachedContentTokenCount": if zero { 0 } else { 20_000 }
                        },
                        "serverContent": { "turnComplete": true }
                    }),
                    RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                        unreachable!("token-reporting kinds only")
                    }
                };
                let mut usage = RealtimeUsage::default();
                usage.observe(kind, &Bytes::from(serde_json::to_vec(&frame).unwrap()));
                let counts = usage
                    .counts
                    .as_ref()
                    .expect("provider-native terminal usage");
                assert_eq!(counts.input_tokens, if zero { 0 } else { 1_000 });
                assert_eq!(
                    counts.cache_read_input_tokens,
                    if zero { 0 } else { 20_000 }
                );
                let session = super::RealtimeWebSocketSession {
                    locations: None,
                    handshakes: 0,
                    resumption_owner_epoch: None,
                    kind,
                    muse_credential: None,
                    muse_server_delegation: false,
                    upstream_kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiApiKey,
                    credential_revision: 1,
                    candidate: crate::responses_websocket::WebSocketCandidate {
                        upstream_id: uuid::Uuid::nil(),
                        upstream_name: "embedded-realtime".to_owned(),
                        socket_per_lane: false,
                        is_api_key: false,
                    },
                    url: "wss://provider.invalid/realtime".parse().unwrap(),
                    headers: http::HeaderMap::new(),
                    observer: None,
                    completion_observer: Arc::new(
                        crate::completion_observer::CompletionObserver::new(),
                    ),
                    stream_span: tracing::Span::none(),
                    reservation: Some(reservation),
                    limit_engine: Some(fixture.engine.clone()),
                    model: model.to_owned(),
                    principal: cc_lb_domain::Principal {
                        id: DIRECT_PRINCIPAL.to_owned(),
                        kind: cc_lb_domain::PrincipalKind::InternalKey,
                    },
                    vertex_config: None,
                    upstream: match kind {
                        RealtimeWebSocketKind::Openai => {
                            cc_lb_domain::Upstream::OpenaiDirect { base_url: None }
                        }
                        RealtimeWebSocketKind::Gemini => {
                            cc_lb_domain::Upstream::GeminiDirect { base_url: None }
                        }
                        RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                            unreachable!("token-reporting kinds only")
                        }
                    },
                    path: "/realtime".to_owned(),
                    dialect: Arc::new(UnusedRealtimeDialect),
                    provider_request_id: None,
                    proxy_setup_ms: None,
                    setup_timings: Default::default(),
                    sign_ms: None,
                    oauth_token_generation: None,
                    connection_timings: Default::default(),
                    attempt_started: Instant::now(),
                    retry_overhead: None,
                    connected_at: None,
                    first_frame_observed: false,
                    resign: None,
                };
                session.finish(
                    usage,
                    RealtimeStreamMetrics::new(),
                    RealtimeWebSocketTermination::Completed,
                    super::RealtimeWebSocketDiagnostics::default(),
                );
                fixture
                    .assert_settled(
                        &reservation_id,
                        model,
                        expected,
                        if zero { 0 } else { 1_000 },
                        if zero { 0 } else { 1 },
                    )
                    .await;
            }
        }
    }
    #[test]
    fn realtime_usage_sums_only_response_done() {
        let mut usage = RealtimeUsage::default();
        usage.observe(
            RealtimeWebSocketKind::Openai,
            &Bytes::from_static(
                br#"{"type":"response.created","response":{"usage":{"input_tokens":999}}}"#,
            ),
        );
        for _ in 0..2 {
            usage.observe(RealtimeWebSocketKind::Openai, &Bytes::from_static(br#"{"type":"response.done","response":{"usage":{"input_tokens":10,"output_tokens":3,"input_token_details":{"cached_tokens":4}}}}"#));
        }
        assert!(usage.complete);
        let counts = usage.counts.unwrap();
        assert!(counts.present);
        assert!(counts.billable_present);
        assert_eq!(
            (
                counts.input_tokens,
                counts.output_tokens,
                counts.cache_read_input_tokens
            ),
            (12, 6, 8)
        );
    }
    #[test]
    fn realtime_usage_completion_is_reset_for_new_turns() {
        let mut openai = RealtimeUsage::default();
        openai.observe(
            RealtimeWebSocketKind::Openai,
            &Bytes::from_static(
                br#"{"type":"response.done","response":{"usage":{"input_tokens":1,"output_tokens":1}}}"#,
            ),
        );
        assert!(openai.complete);
        openai.observe(
            RealtimeWebSocketKind::Openai,
            &Bytes::from_static(br#"{"type":"response.created"}"#),
        );
        assert!(!openai.complete);

        let mut gemini = RealtimeUsage::default();
        gemini.observe(
            RealtimeWebSocketKind::Gemini,
            &Bytes::from_static(br#"{"serverContent":{"turnComplete":true}}"#),
        );
        assert!(gemini.complete);
        gemini.observe(
            RealtimeWebSocketKind::Gemini,
            &Bytes::from_static(br#"{"serverContent":{"modelTurn":{"parts":[]}}}"#),
        );
        assert!(!gemini.complete);
    }
    #[test]
    fn relay_turn_boundaries_reset_completion_before_later_termination() {
        let mut metrics = RealtimeStreamMetrics::new();
        metrics.observe_turn_boundary_at(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"response.done","response":{"usage":{"input_tokens":1}}}"#,
            Instant::now(),
        );
        assert_eq!(metrics.turn_complete(), Some(true));
        metrics.observe_turn_boundary_at(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"response.created","response":{"id":"later"}}"#,
            Instant::now(),
        );
        assert_eq!(metrics.turn_complete(), Some(false));

        for (termination, expected) in [
            (
                RealtimeWebSocketTermination::ProviderClosed,
                StreamTerminationOutcome::UpstreamError,
            ),
            (
                RealtimeWebSocketTermination::ProxyRelayError,
                StreamTerminationOutcome::ProxyError,
            ),
            (
                RealtimeWebSocketTermination::DownstreamCancelled,
                StreamTerminationOutcome::ClientCancelled,
            ),
        ] {
            let complete =
                realtime_stream_complete(termination, metrics.turn_complete().unwrap_or_default());
            assert!(!complete);
            assert_eq!(realtime_terminal_outcome(termination, complete).0, expected);
        }
    }
    #[test]
    fn normal_downstream_close_uses_only_the_latest_completed_turn() {
        for (kind, completed, next_turn) in [
            (
                RealtimeWebSocketKind::Openai,
                br#"{"type":"response.done"}"#.as_slice(),
                br#"{"type":"response.created"}"#.as_slice(),
            ),
            (
                RealtimeWebSocketKind::Gemini,
                br#"{"serverContent":{"modelTurn":{"parts":[]},"turnComplete":true}}"#.as_slice(),
                br#"{"serverContent":{"modelTurn":{"parts":[]}}}"#.as_slice(),
            ),
        ] {
            let mut metrics = RealtimeStreamMetrics::new();
            metrics.observe_turn_boundary_at(kind, completed, Instant::now());
            assert_eq!(metrics.turn_complete(), Some(true));
            let complete = realtime_stream_complete(
                RealtimeWebSocketTermination::DownstreamClosed,
                metrics.turn_complete().unwrap_or_default(),
            );
            assert!(complete);
            assert_eq!(
                realtime_terminal_outcome(RealtimeWebSocketTermination::DownstreamClosed, complete)
                    .0,
                StreamTerminationOutcome::Completed
            );

            metrics.observe_turn_boundary_at(kind, next_turn, Instant::now());
            assert_eq!(metrics.turn_complete(), Some(false));
            assert!(!realtime_stream_complete(
                RealtimeWebSocketTermination::DownstreamClosed,
                metrics.turn_complete().unwrap_or_default(),
            ));
            assert_eq!(
                realtime_terminal_outcome(RealtimeWebSocketTermination::DownstreamClosed, false).0,
                StreamTerminationOutcome::ClientCancelled
            );
            assert!(!realtime_stream_complete(
                RealtimeWebSocketTermination::DownstreamCancelled,
                true,
            ));
        }
    }

    #[test]
    fn realtime_openai_usage_propagates_image_details_only_for_openai() {
        let mut openai = RealtimeUsage::default();
        openai.observe(
            RealtimeWebSocketKind::Openai,
            &Bytes::from_static(
                br#"{"type":"response.done","response":{"usage":{"input_tokens":100,"output_tokens":7,"input_token_details":{"image_tokens":12},"output_tokens_details":{"image_tokens":4}}}}"#,
            ),
        );
        let counts = openai.counts.unwrap();
        assert_eq!(counts.input_image_tokens, Some(12));
        assert_eq!(counts.output_image_tokens, Some(4));

        let mut gemini = RealtimeUsage::default();
        gemini.observe(
            RealtimeWebSocketKind::Gemini,
            &Bytes::from_static(
                br#"{"usageMetadata":{"promptTokenCount":100,"responseTokenCount":7,"modalityTokenCount":[{"modality":"IMAGE","tokenCount":12}]}}"#,
            ),
        );
        let counts = gemini.counts.unwrap();
        assert_eq!(counts.input_image_tokens, None);
        assert_eq!(counts.output_image_tokens, None);
    }

    #[test]
    fn realtime_openai_usage_preserves_provider_cache_write_lifetimes() {
        let mut usage = RealtimeUsage::default();
        usage.observe(
            RealtimeWebSocketKind::Openai,
            &Bytes::from_static(
                br#"{"type":"response.done","response":{"usage":{"input_tokens":100,"output_tokens":7,"input_tokens_details":{"cache_write_tokens":30,"cache_write_tokens_details":{"ttl_30m_tokens":20,"ttl_12h_tokens":10}}}}}"#,
            ),
        );
        let counts = usage
            .counts
            .expect("provider cache writes should be present");
        assert_eq!(counts.cache_write_input_tokens, Some(30));
        assert_eq!(counts.cache_write_input_tokens_30m, Some(20));
        assert_eq!(counts.cache_write_input_tokens_12h, Some(10));
    }

    #[test]
    fn realtime_usage_subtracts_cached_input_tokens() {
        let mut openai = RealtimeUsage::default();
        openai.observe(
            RealtimeWebSocketKind::Openai,
            &Bytes::from_static(
                br#"{"type":"response.done","response":{"usage":{"input_tokens":1000,"output_tokens":7,"input_token_details":{"cached_tokens":900}}}}"#,
            ),
        );
        let counts = openai.counts.unwrap();
        assert_eq!(
            (
                counts.input_tokens,
                counts.output_tokens,
                counts.cache_read_input_tokens
            ),
            (100, 7, 900)
        );

        let mut gemini = RealtimeUsage::default();
        gemini.observe(
            RealtimeWebSocketKind::Gemini,
            &Bytes::from_static(
                br#"{"usageMetadata":{"promptTokenCount":1000,"cachedContentTokenCount":900,"responseTokenCount":7}}"#,
            ),
        );
        let counts = gemini.counts.unwrap();
        assert_eq!(
            (
                counts.input_tokens,
                counts.output_tokens,
                counts.cache_read_input_tokens
            ),
            (100, 7, 900)
        );
    }

    #[test]
    fn live_usage_uses_latest_cumulative_snapshot() {
        let mut usage = RealtimeUsage::default();
        usage.observe(
            RealtimeWebSocketKind::Gemini,
            &Bytes::from_static(
                br#"{"usageMetadata":{"promptTokenCount":10,"responseTokenCount":3}}"#,
            ),
        );
        usage.observe(RealtimeWebSocketKind::Gemini, &Bytes::from_static(br#"{"usageMetadata":{"promptTokenCount":20,"responseTokenCount":7,"thoughtsTokenCount":2}}"#));
        usage.observe(
            RealtimeWebSocketKind::Gemini,
            &Bytes::from_static(br#"{"serverContent":{"turnComplete":true}}"#),
        );
        assert!(usage.complete);
        let counts = usage.counts.unwrap();
        assert_eq!((counts.input_tokens, counts.output_tokens), (20, 9));
        assert!(
            RealtimeWebSocketKind::Gemini
                .may_report_usage(br#"{"serverContent":{"turnComplete":true}}"#)
        );
        assert!(
            !RealtimeWebSocketKind::Gemini
                .may_report_usage(br#"{"serverContent":{"audio":"abc"}}"#)
        );
    }

    #[test]
    fn realtime_usage_accounts_for_burst_beyond_relay_channel_capacity() {
        let mut usage = RealtimeUsage::default();
        let frame = Bytes::from_static(
            br#"{"type":"response.done","response":{"usage":{"input_tokens":1,"output_tokens":1}}}"#,
        );
        for _ in 0..64 {
            usage.observe(RealtimeWebSocketKind::Openai, &frame);
        }
        let counts = usage.counts.expect("usage should be present");
        assert_eq!((counts.input_tokens, counts.output_tokens), (64, 64));
    }

    #[test]
    fn realtime_stream_metrics_are_provider_neutral_and_bounded() {
        let mut metrics = RealtimeStreamMetrics::new();
        metrics.observe_frame(b"event");
        metrics.observe_ping();
        metrics.observe_frame(b"more");
        let latency = metrics.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.sse_event_count, 0);
        assert_eq!(latency.content_delta_count, 0);
        assert_eq!(latency.stream_event_count, 2);
        assert!(latency.stream_first_output_ms.is_some());
        assert!(latency.stream_last_output_ms.is_some());
        assert!(latency.stream_inter_output_avg_ms.is_some());
        assert_eq!(latency.ping_count, 1);
        assert_eq!(latency.total_bytes, 9);
        assert_eq!(latency.status, 101);
    }

    #[test]
    fn realtime_provider_metadata_is_bounded_and_protocol_specific() {
        let mut metrics = RealtimeStreamMetrics::new();
        metrics.observe_provider_metadata(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"session.created","session":{"id":"rt-session","connection_id":"rt-connection"}}"#,
        );
        let latency = metrics.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.provider_session_id.as_deref(), Some("rt-session"));
        assert_eq!(
            latency.provider_connection_id.as_deref(),
            Some("rt-connection")
        );

        let mut gemini = RealtimeStreamMetrics::new();
        gemini.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"setupComplete":{"sessionId":"live-session","connectionId":"live-connection"}}"#,
        );
        let latency = gemini.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.provider_session_id.as_deref(), Some("live-session"));
        assert_eq!(
            latency.provider_connection_id.as_deref(),
            Some("live-connection")
        );

        let mut bounded = RealtimeStreamMetrics::new();
        bounded.observe_provider_metadata(
            RealtimeWebSocketKind::Openai,
            format!(
                r#"{{"type":"session.created","session":{{"id":"{}"}}}}"#,
                "x".repeat(513)
            )
            .as_bytes(),
        );
        assert!(
            bounded
                .latency(StatusCode::SWITCHING_PROTOCOLS.as_u16())
                .provider_session_id
                .is_none()
        );
    }
    #[test]
    fn realtime_terminal_outcomes_cover_every_transport_path() {
        let cases = [
            (
                RealtimeWebSocketTermination::Completed,
                false,
                StreamTerminationOutcome::Completed,
                StreamTerminationCause::None,
            ),
            (
                RealtimeWebSocketTermination::ProviderClosed,
                false,
                StreamTerminationOutcome::UpstreamError,
                StreamTerminationCause::ProviderError,
            ),
            (
                RealtimeWebSocketTermination::ProviderClosed,
                true,
                StreamTerminationOutcome::Completed,
                StreamTerminationCause::None,
            ),
            (
                RealtimeWebSocketTermination::ProxyRelayError,
                false,
                StreamTerminationOutcome::ProxyError,
                StreamTerminationCause::TransportError,
            ),
            (
                RealtimeWebSocketTermination::DownstreamCancelled,
                false,
                StreamTerminationOutcome::ClientCancelled,
                StreamTerminationCause::None,
            ),
        ];
        for (termination, complete, expected_outcome, expected_cause) in cases {
            assert_eq!(
                realtime_terminal_outcome(termination, complete),
                (expected_outcome, expected_cause)
            );
        }
    }

    #[test]
    fn realtime_completion_does_not_stick_to_later_failures() {
        assert!(realtime_stream_complete(
            RealtimeWebSocketTermination::ProviderClosed,
            true
        ));
        assert!(!realtime_stream_complete(
            RealtimeWebSocketTermination::ProxyRelayError,
            true
        ));
        assert!(!realtime_stream_complete(
            RealtimeWebSocketTermination::DownstreamCancelled,
            true
        ));
    }

    #[test]
    fn realtime_terminal_metric_is_bounded_and_emitted_once_per_outcome() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        for (outcome, cause) in [
            (
                StreamTerminationOutcome::Completed,
                StreamTerminationCause::None,
            ),
            (
                StreamTerminationOutcome::UpstreamError,
                StreamTerminationCause::ProviderError,
            ),
            (
                StreamTerminationOutcome::ProxyError,
                StreamTerminationCause::TransportError,
            ),
            (
                StreamTerminationOutcome::ClientCancelled,
                StreamTerminationCause::None,
            ),
        ] {
            record_stream_termination_metric(
                outcome,
                cause,
                "gemini-live-upstream",
                Some("gemini-live"),
            );
        }
        let samples = snapshotter.snapshot().into_vec();
        assert_eq!(samples.len(), 4);
        for (key, _, _, value) in samples {
            assert_eq!(key.key().name(), "cc_lb_stream_terminations_total");
            let labels = key.key().labels().collect::<Vec<_>>();
            assert_eq!(labels.len(), 4);
            assert!(labels.iter().all(|label| label.value().len() <= 128));
            assert!(matches!(value, DebugValue::Counter(1)));
        }
    }

    #[test]
    fn realtime_timing_keeps_native_live_markers_out_of_anthropic_counters() {
        let mut metrics = RealtimeStreamMetrics::new();
        metrics.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"sessionResumptionUpdate":{"newSessionId":"live-session"}}"#,
        );
        metrics.observe_frame(br#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]}}}"#);
        metrics.observe_frame(br#"{"serverContent":{"turnComplete":true}}"#);
        let latency = metrics.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.provider_session_id.as_deref(), Some("live-session"));
        assert_eq!(latency.stream_event_count, 2);
        assert!(latency.stream_first_output_ms.is_some());
        assert!(latency.stream_last_output_ms.is_some());
        assert_eq!(latency.sse_event_count, 0);
        assert_eq!(latency.content_delta_count, 0);
        assert_eq!(latency.ping_count, 0);
    }

    #[test]
    fn realtime_stream_metrics_separates_first_frame_wait_from_relay_duration() {
        let idle = RealtimeStreamMetrics::new();
        assert_eq!(idle.first_frame_at(), None);
        let idle_latency = idle.latency_at(
            StatusCode::SWITCHING_PROTOCOLS.as_u16(),
            idle.started + Duration::from_millis(120),
        );
        assert_eq!(idle_latency.stream_first_output_ms, None);
        assert_eq!(idle_latency.stream_total_ms, 0);

        let mut metrics = RealtimeStreamMetrics::new();
        let base = metrics.started;
        metrics.observe_frame_at(
            br#"{"type":"response.created"}"#,
            base + Duration::from_millis(45),
        );
        metrics.observe_frame_at(
            br#"{"type":"response.done"}"#,
            base + Duration::from_millis(95),
        );
        assert_eq!(
            metrics.first_frame_at(),
            Some(base + Duration::from_millis(45))
        );

        let latency = metrics.latency_at(
            StatusCode::SWITCHING_PROTOCOLS.as_u16(),
            base + Duration::from_millis(115),
        );
        assert_eq!(latency.stream_first_output_ms, Some(0));
        assert_eq!(latency.stream_last_output_ms, Some(50));
        assert_eq!(latency.stream_total_ms, 70);
        assert_eq!(latency.stream_inter_output_avg_ms, Some(50));
    }

    #[test]
    fn realtime_session_defers_upstream_ttfb_until_first_provider_frame() {
        use cc_lb_clock::{ClockHandle, SystemClock};
        use cc_lb_control::RequestEventBus;
        use cc_lb_control::event_bus::InMemoryBus;
        use cc_lb_lifecycle::LifecycleEvent;

        let bus = Arc::new(InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let clock: ClockHandle = Arc::new(SystemClock);
        let observer = crate::terminal_observer::LifecycleContext::new(
            "realtime-ttfb-defer".to_owned(),
            bus,
            &clock,
        );
        observer.mark_authn_reached();

        let mut session = timing_session(observer, 0);

        session.connected_with_timings(
            &http::HeaderMap::new(),
            super::RealtimeConnectionTimings {
                bulkhead_wait_ms: Some(5),
                dns_ms: Some(7),
                connect_ms: Some(19),
                connection_reused: Some(false),
            },
        );
        let connected_at = session.connected_at.expect("connected_at captured");
        let first_frame_at = connected_at + Duration::from_millis(85);
        assert_eq!(
            session.record_first_provider_frame_at(first_frame_at),
            Some(5 + 7 + 19 + 85)
        );
        assert_eq!(
            session.record_first_provider_frame_at(connected_at + Duration::from_millis(200)),
            None
        );

        let mut metrics = RealtimeStreamMetrics::new();
        metrics.observe_frame_at(br#"{"type":"response.done"}"#, first_frame_at);
        session.finish(
            RealtimeUsage::default(),
            metrics,
            RealtimeWebSocketTermination::ProviderClosed,
            super::RealtimeWebSocketDiagnostics::default(),
        );

        let mut started_ttfb = None;
        let mut terminated_ttfb = None;
        while let Ok(ev) = events.try_recv() {
            match ev {
                LifecycleEvent::UpstreamResponseStarted {
                    upstream_ttfb_ms, ..
                } => {
                    started_ttfb = Some(upstream_ttfb_ms);
                }
                LifecycleEvent::RequestTerminated {
                    attempt_timings, ..
                } => {
                    terminated_ttfb = Some(attempt_timings.upstream_ttfb_ms);
                }
                _ => {}
            }
        }
        assert_eq!(started_ttfb, Some(None));
        assert_eq!(terminated_ttfb, Some(Some(116)));
    }

    #[tokio::test]
    async fn refresh_adds_to_the_overhead_of_earlier_attempts() {
        struct Resigner;
        #[async_trait::async_trait]
        impl cc_lb_upstream::Signer for Resigner {
            async fn sign(
                &self,
                shaped: cc_lb_upstream::ShapedRequest,
                capability: &mut cc_lb_upstream::SigningCapability,
            ) -> Result<cc_lb_upstream::SignedRequest, cc_lb_upstream::SignerError> {
                Ok(cc_lb_upstream::SignedRequest::from_shaped(
                    shaped, capability,
                ))
            }
            async fn on_unauthorized(
                &self,
                _: &cc_lb_upstream::UpstreamError,
            ) -> cc_lb_upstream::RetryDecision {
                cc_lb_upstream::RetryDecision::Refresh {
                    new_signer: Arc::new(Self),
                }
            }
        }
        struct Handshake;
        impl cc_lb_upstream::UpstreamDialect for Handshake {
            fn shape(
                &self,
                _: &cc_lb_upstream::DialectShapeContext,
                _: &cc_lb_domain::Upstream,
                _: &cc_lb_domain::Principal,
                builder: &mut cc_lb_upstream::ShapedRequestBuilder,
            ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
                Ok(builder.shaped_request(
                    "https://provider.invalid/live".parse().unwrap(),
                    http::Method::GET,
                    http::HeaderMap::new(),
                    Bytes::new(),
                ))
            }
        }

        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = crate::terminal_observer::LifecycleContext::new(
            "realtime-overhead".to_owned(),
            Arc::new(cc_lb_control::event_bus::InMemoryBus::new()),
            &clock,
        );
        let mut session = timing_session(observer, 40);
        let shaped = cc_lb_upstream::shape_request(
            &Handshake,
            &cc_lb_upstream::DialectShapeContext {
                request_id: String::new(),
                downstream_headers: http::HeaderMap::new(),
                method: http::Method::GET,
                path: "/live".to_owned(),
                query: None,
                body_bytes: Bytes::new(),
            },
            &session.upstream,
            &session.principal,
        )
        .unwrap();
        // An earlier location cost a minute, the refused handshake 40 ms and
        // its signature 3 ms.
        session.retry_overhead = Some(Duration::from_secs(60));
        session.resign = Some(super::RealtimeResignContext {
            signer: Arc::new(Resigner),
            shaped,
            add_alpha_header: false,
            retried: false,
        });
        assert!(session.refresh_after_unauthorized().await.unwrap());
        assert!(session.retry_overhead.unwrap() >= Duration::from_millis(60_043));
    }

    fn timing_session(
        observer: crate::terminal_observer::LifecycleContext,
        attempt_age_ms: u64,
    ) -> super::RealtimeWebSocketSession {
        super::RealtimeWebSocketSession {
            locations: None,
            handshakes: 0,
            resumption_owner_epoch: None,
            kind: RealtimeWebSocketKind::Openai,
            muse_credential: None,
            muse_server_delegation: false,
            upstream_kind: cc_lb_storage_api::upstream::UpstreamKind::OpenaiApiKey,
            credential_revision: 1,
            candidate: crate::responses_websocket::WebSocketCandidate {
                upstream_id: uuid::Uuid::nil(),
                upstream_name: "realtime-ttfb".to_owned(),
                socket_per_lane: false,
                is_api_key: false,
            },
            url: "wss://provider.invalid/realtime".parse().unwrap(),
            headers: http::HeaderMap::new(),
            observer: Some(observer),
            completion_observer: Arc::new(crate::completion_observer::CompletionObserver::new()),
            stream_span: tracing::Span::none(),
            reservation: None,
            limit_engine: None,
            model: "gpt-realtime".to_owned(),
            principal: cc_lb_domain::Principal {
                id: DIRECT_PRINCIPAL.to_owned(),
                kind: cc_lb_domain::PrincipalKind::InternalKey,
            },
            vertex_config: None,
            upstream: cc_lb_domain::Upstream::OpenaiDirect { base_url: None },
            path: "/v1/realtime".to_owned(),
            dialect: Arc::new(UnusedRealtimeDialect),
            provider_request_id: None,
            proxy_setup_ms: Some(2),
            setup_timings: Default::default(),
            sign_ms: Some(3),
            oauth_token_generation: None,
            connection_timings: Default::default(),
            attempt_started: Instant::now()
                .checked_sub(Duration::from_millis(attempt_age_ms))
                .expect("attempt age must not underflow"),
            retry_overhead: None,
            connected_at: None,
            first_frame_observed: false,
            resign: None,
        }
    }

    fn terminal_timings(
        events: &mut tokio::sync::broadcast::Receiver<cc_lb_lifecycle::LifecycleEvent>,
    ) -> (
        Option<u64>,
        cc_lb_lifecycle::AttemptStageTimings,
        Option<u64>,
        Option<u64>,
    ) {
        while let Ok(event) = events.try_recv() {
            if let cc_lb_lifecycle::LifecycleEvent::RequestTerminated {
                proxy_setup_ms,
                attempt_timings,
                upstream_body_ms,
                request_body_read_ms,
                ..
            } = event
            {
                return (
                    proxy_setup_ms,
                    attempt_timings,
                    upstream_body_ms,
                    request_body_read_ms,
                );
            }
        }
        panic!("no terminal event");
    }

    fn timing_observer() -> (
        crate::terminal_observer::LifecycleContext,
        tokio::sync::broadcast::Receiver<cc_lb_lifecycle::LifecycleEvent>,
    ) {
        use cc_lb_control::RequestEventBus;
        let bus = Arc::new(cc_lb_control::event_bus::InMemoryBus::new());
        let events = bus.subscribe_lifecycle();
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let observer = crate::terminal_observer::LifecycleContext::new(
            "realtime-stages".to_owned(),
            bus,
            &clock,
        );
        observer.mark_authn_reached();
        (observer, events)
    }

    #[test]
    fn a_connection_without_a_provider_frame_keeps_its_wait() {
        let (observer, mut events) = timing_observer();
        timing_session(observer, 300).finish_handshake(http::StatusCode::BAD_GATEWAY);
        let (setup, attempt, body, _) = terminal_timings(&mut events);
        assert_eq!((setup, attempt.sign_ms, body), (Some(2), Some(3), None));
        assert!(attempt.upstream_ttfb_ms >= Some(300), "{attempt:?}");

        let (observer, mut events) = timing_observer();
        timing_session(observer, 300).finish(
            RealtimeUsage::default(),
            RealtimeStreamMetrics::new(),
            RealtimeWebSocketTermination::DownstreamCancelled,
            super::RealtimeWebSocketDiagnostics::default(),
        );
        let (setup, attempt, body, _) = terminal_timings(&mut events);
        assert_eq!((setup, attempt.sign_ms, body), (Some(2), Some(3), None));
        assert!(attempt.upstream_ttfb_ms >= Some(300), "{attempt:?}");
    }

    #[test]
    fn waiting_for_the_setup_frame_is_request_body_time() {
        let (observer, mut events) = timing_observer();
        let mut observation = super::RealtimeWebSocketObservation {
            observer: Some(observer),
            completion_observer: Arc::new(crate::completion_observer::CompletionObserver::new()),
            request_id: "realtime-stages".to_owned(),
            authenticated_at: Instant::now()
                .checked_sub(Duration::from_millis(300))
                .expect("300ms sub must not underflow"),
            setup_frame_wait_ms: None,
        };
        observation.record_setup_frame_wait(Some(64));
        observation.finish_draining();
        let (setup, _, _, request_body) = terminal_timings(&mut events);
        assert!(request_body >= Some(300), "{request_body:?}");
        assert!(setup < Some(300), "{setup:?}");
    }

    #[test]
    fn openai_response_done_completion_depends_on_response_status_and_preserves_usage() {
        use cc_lb_clock::{ClockHandle, SystemClock};
        use cc_lb_control::RequestEventBus;
        use cc_lb_control::event_bus::InMemoryBus;
        use cc_lb_lifecycle::LifecycleEvent;

        for (status_field, expected_complete) in [
            (None, true),
            (Some("completed"), true),
            (Some("failed"), false),
            (Some("cancelled"), false),
            (Some("incomplete"), false),
            (Some("in_progress"), false),
        ] {
            let mut metrics = RealtimeStreamMetrics::new();
            // Start from a prior completed turn to verify non-completed status
            // resets completion rather than leaving it sticky.
            metrics.observe_turn_boundary_at(
                RealtimeWebSocketKind::Openai,
                br#"{"type":"response.done","response":{"status":"completed"}}"#,
                Instant::now(),
            );
            assert_eq!(metrics.turn_complete(), Some(true));

            let frame_without_usage = match status_field {
                Some(status) => {
                    format!(r#"{{"type":"response.done","response":{{"status":"{status}"}}}}"#)
                }
                None => r#"{"type":"response.done","response":{}}"#.to_owned(),
            };
            metrics.observe_turn_boundary_at(
                RealtimeWebSocketKind::Openai,
                frame_without_usage.as_bytes(),
                Instant::now(),
            );
            assert_eq!(
                metrics.turn_complete(),
                Some(expected_complete),
                "status={status_field:?}"
            );

            let downstream_complete = realtime_stream_complete(
                RealtimeWebSocketTermination::DownstreamClosed,
                metrics.turn_complete().unwrap_or_default(),
            );
            assert_eq!(downstream_complete, expected_complete);
            assert_eq!(
                realtime_terminal_outcome(
                    RealtimeWebSocketTermination::DownstreamClosed,
                    downstream_complete,
                ),
                if expected_complete {
                    (
                        StreamTerminationOutcome::Completed,
                        StreamTerminationCause::None,
                    )
                } else {
                    (
                        StreamTerminationOutcome::ClientCancelled,
                        StreamTerminationCause::None,
                    )
                }
            );

            let provider_complete = realtime_stream_complete(
                RealtimeWebSocketTermination::ProviderClosed,
                metrics.turn_complete().unwrap_or_default(),
            );
            assert_eq!(provider_complete, expected_complete);
            assert_eq!(
                realtime_terminal_outcome(
                    RealtimeWebSocketTermination::ProviderClosed,
                    provider_complete,
                ),
                if expected_complete {
                    (
                        StreamTerminationOutcome::Completed,
                        StreamTerminationCause::None,
                    )
                } else {
                    (
                        StreamTerminationOutcome::UpstreamError,
                        StreamTerminationCause::ProviderError,
                    )
                }
            );

            // Usage accounting: first confirm status without usage updates `complete`,
            // then confirm usage tokens are still recorded when present.
            let bus = Arc::new(InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let clock: ClockHandle = Arc::new(SystemClock);
            let observer = crate::terminal_observer::LifecycleContext::new(
                "response-done-status".to_owned(),
                bus,
                &clock,
            );
            observer.mark_authn_reached();
            let mut usage = RealtimeUsage::with_observer(super::RealtimeUsageObserver {
                observer: Some(observer.clone()),
                muse_server_delegation: false,
            });
            usage.observe(
                RealtimeWebSocketKind::Openai,
                &Bytes::from_static(
                    br#"{"type":"response.done","response":{"status":"completed"}}"#,
                ),
            );
            assert!(usage.complete);
            usage.observe(
                RealtimeWebSocketKind::Openai,
                &Bytes::from(frame_without_usage.into_bytes()),
            );
            assert_eq!(usage.complete, expected_complete, "status={status_field:?}");

            let frame_with_usage = match status_field {
                Some(status) => format!(
                    r#"{{"type":"response.done","response":{{"status":"{status}","usage":{{"input_tokens":100,"output_tokens":15,"input_token_details":{{"cached_tokens":40}}}}}}}}"#
                ),
                None => {
                    r#"{"type":"response.done","response":{"usage":{"input_tokens":100,"output_tokens":15,"input_token_details":{"cached_tokens":40}}}}"#.to_owned()
                }
            };
            usage.observe(
                RealtimeWebSocketKind::Openai,
                &Bytes::from(frame_with_usage.into_bytes()),
            );
            assert_eq!(usage.complete, expected_complete, "status={status_field:?}");
            let counts = usage
                .counts
                .as_ref()
                .expect("usage tokens must still be recorded");
            assert_eq!(counts.input_tokens, 60);
            assert_eq!(counts.output_tokens, 15);
            assert_eq!(counts.cache_read_input_tokens, 40);
            let LifecycleEvent::UsageObserved {
                usage: snapshot, ..
            } = events.try_recv().expect("UsageObserved emitted")
            else {
                panic!("expected UsageObserved lifecycle event");
            };
            assert_eq!(snapshot.input_tokens, 60);
            assert_eq!(snapshot.output_tokens, 15);
            assert_eq!(snapshot.cache_read_input_tokens, 40);
        }
    }

    #[test]
    fn provider_metadata_prefilters_non_metadata_frames_and_extracts_valid_frames() {
        for (kind, frame) in [
            (
                RealtimeWebSocketKind::Openai,
                br#"{"type":"response.audio.delta","delta":"AAAA"}"#.as_slice(),
            ),
            (
                RealtimeWebSocketKind::Openai,
                br#"{"type":"response.done","response":{"id":"r1"}}"#.as_slice(),
            ),
            (
                RealtimeWebSocketKind::Openai,
                br#"{"setupComplete":{"sessionId":"wrong-provider"}}"#.as_slice(),
            ),
            (
                RealtimeWebSocketKind::Openai,
                br#"not-json-audio-bytes"#.as_slice(),
            ),
            (RealtimeWebSocketKind::Openai, b"".as_slice()),
            (
                RealtimeWebSocketKind::Gemini,
                br#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"data":"AAAA"}}]}}}"#
                    .as_slice(),
            ),
            (
                RealtimeWebSocketKind::Gemini,
                br#"{"type":"session.created","session":{"id":"wrong-provider"}}"#.as_slice(),
            ),
            (
                RealtimeWebSocketKind::Gemini,
                br#"{invalid-json-without-marker"#.as_slice(),
            ),
            (RealtimeWebSocketKind::Gemini, b"short".as_slice()),
        ] {
            assert!(
                !super::has_provider_metadata_marker(kind, frame),
                "frame must be skipped by marker check: {frame:?}"
            );
            let mut metrics = RealtimeStreamMetrics::new();
            metrics.observe_provider_metadata(kind, frame);
            let latency = metrics.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
            assert_eq!(latency.provider_session_id, None);
            assert_eq!(latency.provider_connection_id, None);
        }

        // Malformed JSON that contains a marker must still be handled safely without panic.
        let mut malformed_with_marker = RealtimeStreamMetrics::new();
        malformed_with_marker.observe_provider_metadata(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"session.created", broken"#,
        );
        malformed_with_marker.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"setupComplete": broken"#,
        );
        let latency = malformed_with_marker.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.provider_session_id, None);
        assert_eq!(latency.provider_connection_id, None);

        // Valid OpenAI session.created extracts both IDs and non-metadata frames do not clear them.
        assert!(super::has_provider_metadata_marker(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"session.created","session":{"id":"oa-s1","connection_id":"oa-c1"}}"#,
        ));
        let mut openai = RealtimeStreamMetrics::new();
        openai.observe_provider_metadata(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"session.created","session":{"id":"oa-s1","connection_id":"oa-c1"}}"#,
        );
        openai.observe_provider_metadata(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"response.audio.delta","delta":"AAAA"}"#,
        );
        let latency = openai.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.provider_session_id.as_deref(), Some("oa-s1"));
        assert_eq!(latency.provider_connection_id.as_deref(), Some("oa-c1"));

        // Valid Gemini setupComplete & sessionResumptionUpdate extract IDs cleanly.
        assert!(super::has_provider_metadata_marker(
            RealtimeWebSocketKind::Gemini,
            br#"{"setupComplete":{"session_id":"gm-s1","connection_id":"gm-c1"}}"#,
        ));
        assert!(super::has_provider_metadata_marker(
            RealtimeWebSocketKind::Gemini,
            br#"{"sessionResumptionUpdate":{"newSessionId":"gm-s2"}}"#,
        ));
        let mut gemini = RealtimeStreamMetrics::new();
        gemini.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"setupComplete":{"session_id":"gm-s1","connection_id":"gm-c1"}}"#,
        );
        gemini.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"serverContent":{"turnComplete":true}}"#,
        );
        gemini.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"sessionResumptionUpdate":{"newSessionId":"gm-s2"}}"#,
        );
        let latency = gemini.latency(StatusCode::SWITCHING_PROTOCOLS.as_u16());
        assert_eq!(latency.provider_session_id.as_deref(), Some("gm-s2"));
        assert_eq!(latency.provider_connection_id.as_deref(), Some("gm-c1"));
    }

    #[test]
    fn observe_provider_metadata_captures_and_updates_without_parsing_non_metadata_frames() {
        let mut openai = RealtimeStreamMetrics::new();
        // Raw PCM audio (non-`{`) and audio deltas must not set metadata.
        openai.observe_provider_metadata(RealtimeWebSocketKind::Openai, &[0x00, 0xff, 0x01]);
        openai.observe_provider_metadata(
            RealtimeWebSocketKind::Openai,
            br#"{"type":"response.audio.delta","delta":"AAAA"}"#,
        );
        assert_eq!(openai.provider_session_id, None);
        assert_eq!(openai.provider_connection_id, None);

        openai.observe_provider_metadata(
            RealtimeWebSocketKind::Openai,
            br#"  {"type":"session.created","session":{"id":"sess_oai","connection_id":"conn_oai"}}"#,
        );
        assert_eq!(openai.provider_session_id.as_deref(), Some("sess_oai"));
        assert_eq!(openai.provider_connection_id.as_deref(), Some("conn_oai"));

        let mut gemini = RealtimeStreamMetrics::new();
        gemini.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"data":"AAAA"}}]}}}"#,
        );
        assert_eq!(gemini.provider_session_id, None);

        gemini.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"  {"setupComplete":{"sessionId":"gem_s1","connectionId":"gem_c1"}}"#,
        );
        assert_eq!(gemini.provider_session_id.as_deref(), Some("gem_s1"));
        assert_eq!(gemini.provider_connection_id.as_deref(), Some("gem_c1"));

        // Subsequent sessionResumptionUpdate must overwrite provider_session_id while preserving connection_id.
        gemini.observe_provider_metadata(
            RealtimeWebSocketKind::Gemini,
            br#"{"sessionResumptionUpdate":{"newSessionId":"gem_s2"}}"#,
        );
        assert_eq!(gemini.provider_session_id.as_deref(), Some("gem_s2"));
        assert_eq!(gemini.provider_connection_id.as_deref(), Some("gem_c1"));
    }

    #[test]
    fn muse_asr_bills_last_cumulative_audio_and_waives_failures_without_transcript() {
        let kind = RealtimeWebSocketKind::MuseAsr;
        let observe = |frames: &[&'static str]| {
            let mut usage = RealtimeUsage::default();
            for frame in frames {
                assert!(kind.may_report_usage(frame.as_bytes()));
                usage.observe(kind, &Bytes::from_static(frame.as_bytes()));
            }
            usage
        };
        let audio_seconds =
            |usage: &RealtimeUsage| usage.snapshot().media_usage.unwrap().audio_seconds;
        let progress = r#"{"type":"audioProgress","audioProcessedMs":30400}"#;
        let transcript = r#"{"type":"transcript","transcript":"hi","audioProcessedMs":10000}"#;
        let metrics = RealtimeStreamMetrics::new();
        let now = std::time::Instant::now();

        let mut completed = observe(&[transcript, progress]);
        completed.settle_muse(&metrics, now, false);
        assert_eq!(audio_seconds(&completed), Some(30));

        let mut failed_late = observe(&[transcript, progress]);
        failed_late.settle_muse(&metrics, now, true);
        assert_eq!(audio_seconds(&failed_late), Some(30));

        let mut failed_early = observe(&[progress]);
        failed_early.settle_muse(&metrics, now, true);
        assert_eq!(audio_seconds(&failed_early), Some(0));

        let mut unreported = RealtimeUsage::default();
        unreported.settle_muse(&metrics, now, true);
        assert!(unreported.counts.is_none(), "unreported audio is not zero");
    }

    #[test]
    fn muse_voice_bills_accepted_session_time_and_flags_server_delegation() {
        let kind = RealtimeWebSocketKind::MuseVoice;
        let settle = |server_delegation: bool, event: &'static str| {
            let mut metrics = RealtimeStreamMetrics::new();
            metrics.observe_provider_metadata(
                kind,
                br#"{"type":"session.created","message":{"type":"session.created","session":{}}}"#,
            );
            let accepted_at = metrics.muse_voice_accepted_at.expect("handshake accepted");
            let mut usage = RealtimeUsage::with_observer(super::RealtimeUsageObserver {
                observer: None,
                muse_server_delegation: server_delegation,
            });
            usage.observe(kind, &Bytes::from_static(event.as_bytes()));
            usage.settle_muse(
                &metrics,
                accepted_at + std::time::Duration::from_millis(61_900),
                false,
            );
            usage.snapshot().media_usage.unwrap()
        };
        let created = r#"{"type":"conversation.delegation.created","message":{}}"#;
        let tool_call = r#"{"type":"delegation.tool_call","message":{}}"#;
        for (server_delegation, event, delegated) in [
            (false, created, None),
            (true, created, Some(true)),
            (false, tool_call, Some(true)),
        ] {
            let media = settle(server_delegation, event);
            assert_eq!(media.session_seconds, Some(61));
            assert_eq!(media.delegated, delegated, "{event}");
        }

        let mut rejected = RealtimeUsage::default();
        rejected.settle_muse(
            &RealtimeStreamMetrics::new(),
            std::time::Instant::now(),
            true,
        );
        assert!(
            rejected.counts.is_none(),
            "a rejected handshake opens no session"
        );
    }

    /// Replays `(ms, from_client, frame)` and returns the provider wait at `end`.
    fn provider_wait(
        kind: RealtimeWebSocketKind,
        frames: &[(u64, bool, &str)],
        end: u64,
    ) -> Option<f64> {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut metrics = RealtimeStreamMetrics::new();
        for (ms, from_client, frame) in frames {
            if *from_client {
                metrics.observe_client_frame_at(kind, frame.as_bytes(), at(*ms));
            } else {
                metrics.observe_frame_at(frame.as_bytes(), at(*ms));
                metrics.observe_turn_boundary_at(kind, frame.as_bytes(), at(*ms));
            }
        }
        metrics.provider_wait_ms_at(kind, at(end))
    }

    const G: RealtimeWebSocketKind = RealtimeWebSocketKind::Gemini;
    const O: RealtimeWebSocketKind = RealtimeWebSocketKind::Openai;
    const SETUP: (u64, bool, &str) = (0, false, r#"{"setupComplete":{}}"#);
    const SPEECH: &str = r#"{"voiceActivity":{"type":"ACTIVITY_START","audioOffset":"0s"}}"#;
    const SPEECH_END: &str = r#"{"voiceActivity":{"type":"ACTIVITY_END","audioOffset":"3s"}}"#;
    const DONE: &str = r#"{"serverContent":{"generationComplete":true}}"#;
    const AUDIO: &str = r#"{"realtimeInput":{"audio":{"data":"AAAA","mimeType":"audio/pcm"}}}"#;

    #[test]
    fn live_wait_runs_from_the_end_of_input_to_the_end_of_the_answer() {
        // Event order and gaps recorded from gemini-3.5-transcribe-live.
        for end_of_input in [
            r#"{"realtimeInput":{"activityEnd":{}}}"#,
            r#"{"realtime_input":{"activity_end":{}}}"#,
            r#"{"realtimeInput":{"audioStreamEnd":true}}"#,
        ] {
            let frames = [
                SETUP,
                (230, false, SPEECH),
                (1000, true, AUDIO),
                (
                    1100,
                    false,
                    r#"{"serverContent":{"interimInputTranscription":{"text":"Hi"}}}"#,
                ),
                (3800, true, end_of_input),
                (
                    4300,
                    false,
                    r#"{"serverContent":{"inputTranscription":{"text":"Hi."}}}"#,
                ),
                (4310, false, DONE),
                (4311, false, SPEECH_END),
            ];
            assert_eq!(
                provider_wait(G, &frames, 15_000),
                Some(510.0),
                "{end_of_input}"
            );
        }
    }

    #[test]
    fn muse_sockets_leave_the_provider_wait_unmeasured() {
        for kind in [
            RealtimeWebSocketKind::MuseAsr,
            RealtimeWebSocketKind::MuseVoice,
        ] {
            let frames = [(100, false, r#"{"type":"session.created"}"#)];
            assert_eq!(provider_wait(kind, &frames, 5_000), None);
        }
    }

    #[test]
    fn live_silence_is_not_a_provider_wait() {
        let stream_end = (1500, true, r#"{"realtimeInput":{"audioStreamEnd":true}}"#);
        assert_eq!(provider_wait(G, &[SETUP, stream_end], 9_000), Some(0.0));
        // Manual activity gets ACTIVITY_END and nothing else.
        let frames = [
            SETUP,
            (0, true, r#"{"realtimeInput":{"activityStart":{}}}"#),
            (200, false, SPEECH),
            (1500, true, r#"{"realtimeInput":{"activityEnd":{}}}"#),
            (1960, false, SPEECH_END),
        ];
        assert_eq!(provider_wait(G, &frames, 9_000), Some(460.0));
        let mut idle = frames.to_vec();
        idle.push((8000, false, r#"{"serverContent":{"waitingForInput":true}}"#));
        assert_eq!(provider_wait(G, &idle, 9_000), Some(460.0));
        let mut next = frames.to_vec();
        next.push((6000, true, r#"{"realtimeInput":{"activityStart":{}}}"#));
        assert_eq!(provider_wait(G, &next, 9_000), Some(460.0));
        // Speaking again does not end the wait for the previous answer.
        let overlapping = [
            SETUP,
            (1000, true, r#"{"realtimeInput":{"activityEnd":{}}}"#),
            (1100, true, r#"{"realtimeInput":{"activityStart":{}}}"#),
            (1500, false, DONE),
            (1501, false, SPEECH_END),
        ];
        assert_eq!(provider_wait(G, &overlapping, 9_000), Some(500.0));
    }

    #[test]
    fn live_agent_turns_exclude_client_tool_time() {
        let frames = [
            SETUP,
            (
                100,
                true,
                r#"{"clientContent":{"turns":[],"turnComplete":true}}"#,
            ),
            (150, false, SPEECH_END),
            (600, false, r#"{"toolCall":{"functionCalls":[]}}"#),
            (
                5600,
                true,
                r#"{"toolResponse":{"functionResponses":[{"name":"f","response":{"r":1}}]}}"#,
            ),
            (
                6000,
                false,
                r#"{"serverContent":{"modelTurn":{"parts":[]}}}"#,
            ),
            (6400, false, DONE),
            (9000, false, r#"{"serverContent":{"turnComplete":true}}"#),
        ];
        assert_eq!(provider_wait(G, &frames, 20_000), Some(1300.0));
        for silent in [
            r#"{"toolResponse":{"functionResponses":[{"scheduling":"SILENT","response":{"r":1}}]}}"#,
            r#"{"toolResponse":{"functionResponses":[{"response":{"scheduling":"SILENT"}}]}}"#,
            r#"{"toolResponse":{"functionResponses":[]}}"#,
        ] {
            assert_eq!(
                provider_wait(G, &[SETUP, (100, true, silent)], 9_000),
                Some(0.0)
            );
        }
        // Automatic detection sends no end of input, so the wait starts with output.
        let automatic = [
            SETUP,
            (
                600,
                false,
                r#"{"serverContent":{"modelTurn":{"parts":[]}}}"#,
            ),
            (900, false, r#"{"serverContent":{"interrupted":true}}"#),
        ];
        assert_eq!(provider_wait(G, &automatic, 5_000), Some(300.0));
    }

    #[test]
    fn openai_realtime_wait_covers_each_response() {
        let created = r#"{"type":"response.created","response":{}}"#;
        let done = r#"{"type":"response.done","response":{"status":"completed"}}"#;
        let stopped = r#"{"type":"input_audio_buffer.speech_stopped"}"#;
        let first = (0, false, r#"{"type":"session.created"}"#);
        let frames = [
            first,
            (1000, true, r#"{"type":"response.create"}"#),
            (1300, false, created),
            (1450, false, done),
            (5000, false, stopped),
            (5200, false, created),
            (5700, false, done),
        ];
        assert_eq!(provider_wait(O, &frames, 30_000), Some(1150.0));
        let cancelled = r#"{"type":"response.done","response":{"status":"cancelled"}}"#;
        let overlapping = [
            first,
            (1000, false, created),
            (1200, false, created),
            (1500, false, cancelled),
            (1600, false, r#"{"type":"error","error":{}}"#),
            (3000, false, done),
        ];
        assert_eq!(provider_wait(O, &overlapping, 9_000), Some(2000.0));
        let queued = [
            first,
            (1000, false, created),
            (1200, true, r#"{"type":"response.create"}"#),
            (1500, false, done),
            (1800, false, created),
            (2000, false, done),
        ];
        assert_eq!(provider_wait(O, &queued, 9_000), Some(1000.0));
        let error = r#"{"type":"error","error":{}}"#;
        let twice_rejected = [
            first,
            (1000, true, r#"{"type":"response.create"}"#),
            (1010, true, r#"{"type":"response.create"}"#),
            (1100, false, error),
            (1200, false, error),
        ];
        assert_eq!(provider_wait(O, &twice_rejected, 9_000), Some(200.0));
        // Later automatic responses do not revive an earlier wait.
        let timeout = r#"{"type":"input_audio_buffer.timeout_triggered"}"#;
        let late_error = [first, (1000, false, stopped), (60_000, false, error)];
        assert_eq!(provider_wait(O, &late_error, 61_000), Some(0.0));
        for (earlier, at_end) in [(error, Some(1100.0)), (stopped, Some(1000.0))] {
            let idle = [
                first,
                (
                    1000,
                    earlier == error,
                    if earlier == error {
                        r#"{"type":"response.create"}"#
                    } else {
                        stopped
                    },
                ),
                (1100, false, earlier),
                (10_000, false, timeout),
                (10_100, false, created),
                (11_000, false, done),
            ];
            assert_eq!(provider_wait(O, &idle, 20_000), at_end);
        }
        // A transcription session never answers with a response.
        let transcription = [first, (1000, false, stopped), (4000, false, stopped)];
        assert_eq!(provider_wait(O, &transcription, 9_000), Some(0.0));
        let rejected = [
            first,
            (1000, true, r#"{"type":"response.create"}"#),
            (1100, false, r#"{"type":"error","error":{}}"#),
        ];
        assert_eq!(provider_wait(O, &rejected, 9_000), Some(100.0));
    }

    #[test]
    fn provider_wait_never_exceeds_the_relay_interval() {
        let request = r#"{"type":"response.create"}"#;
        assert_eq!(provider_wait(O, &[(0, true, request)], 500), None);
        let frames = [
            (0, true, request),
            (400, false, r#"{"type":"session.created"}"#),
        ];
        assert_eq!(provider_wait(O, &frames, 1_000), Some(600.0));
    }
}
