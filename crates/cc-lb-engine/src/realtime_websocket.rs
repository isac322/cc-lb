//! Connection-pinned OpenAI Realtime, Gemini Live, and Muse admission/accounting.
use crate::completion_observer::{CompletionObserver, StreamCompletionLog, StreamLatency};
use crate::downstream_stream_drop_guard::record_stream_termination_metric;
use crate::live_budget::{LiveBudget, LiveBudgetPlan, LiveOutput, LiveServerFrame, LiveSpeech};
use crate::provider_input_estimate::{LiveClientFrame, inline_audio_millis, offset_millis};
use crate::responses_websocket::{WebSocketCandidate, WebSocketError};
use crate::terminal_observer::{
    InternalFailure, LifecycleContext, StreamErrorClassification, StreamTerminationCause,
    StreamTerminationOutcome, UpstreamErrorCode, classify_stream_error,
    record_websocket_terminal_span,
};
use crate::usage_parser::{
    CacheTokenEvidence, UsageCounts, add_modality_usage, gemini_grounding_usage,
    gemini_message_usage, merge_usage_value_for_shape,
};
use bytes::Bytes;
use cc_lb_control::api_keys::limit_engine::{LimitEngine, Reservation};
use cc_lb_domain::{InternalError, InternalErrorKind, InternalErrorStage, Provider};
use cc_lb_lifecycle::{
    LifecycleEvent, StreamError, StreamSuccess, UsagePricingSlice, UsageSnapshot, UsageSource,
};
use cc_lb_observability::{RedactionPolicy, truncate_reason};
use cc_lb_upstream::{
    RealtimeFrameDirection, RealtimeFrameKind, TransformRealtimeFrameRequest,
    TransformRealtimeFrameResult,
};
use http::{HeaderMap, StatusCode};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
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
    /// A token or cost limit ended the session.
    LimitReached,
}

/// The address that a Live client connected to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveIngress {
    /// The Gemini Developer API.
    Developer,
    /// The Vertex AI API, whose setup may name a project and a location.
    Vertex,
}

impl LiveIngress {
    /// Reads a request path, with or without the `/gemini` prefix.
    pub fn from_path(path: &str) -> Option<Self> {
        match path.strip_prefix("/gemini").unwrap_or(path) {
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent" => {
                Some(Self::Developer)
            }
            "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent"
            | "/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent" => {
                Some(Self::Vertex)
            }
            _ => None,
        }
    }

    /// Whether `record` may serve a session that arrived here.
    pub fn serves(self, record: &cc_lb_storage_api::upstream::UpstreamRecord) -> bool {
        crate::lifecycle::live_eligible(record)
            && (self == Self::Developer
                || record.kind == cc_lb_storage_api::upstream::UpstreamKind::VertexCredential)
    }
}

/// Decides whether a frame may be sent, at the moment the connection takes it.
pub trait SendGate {
    /// Called when the connection is ready. `false` means that the frame must
    /// be dropped.
    fn approve(&mut self, now: Instant) -> bool;
    /// Called when the connection has taken the frame.
    fn commit(&mut self);
}

impl SendGate for () {
    fn approve(&mut self, _now: Instant) -> bool {
        true
    }

    fn commit(&mut self) {}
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

/// Explains a session that its client ended early. `None` when nothing shows
/// that the client ended it, as when the server shuts down.
fn client_left_message(
    termination: RealtimeWebSocketTermination,
    diagnostics: &RealtimeWebSocketDiagnostics,
    metrics: &RealtimeStreamMetrics,
) -> Option<String> {
    let when = match metrics.turn_complete() {
        Some(true) => "while it was idle",
        _ if metrics.live.transcribes => "before the last transcript was final",
        Some(false) => "before the last turn finished",
        None => "before the first turn finished",
    };
    let message = match (&diagnostics.close, &diagnostics.relay_error) {
        (Some((code, reason)), _) if reason.is_empty() => {
            format!("The client closed the session {when} (close code {code}).")
        }
        (Some((code, reason)), _) => {
            format!("The client closed the session {when} (close code {code}: {reason}).")
        }
        (None, Some(error)) => {
            format!("The client disconnected {when}: {}", error.redacted_chain)
        }
        (None, None) if termination == RealtimeWebSocketTermination::DownstreamClosed => {
            format!("The client closed the session {when}.")
        }
        (None, None) => return None,
    };
    Some(truncate_reason(&message))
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
        | RealtimeWebSocketTermination::DownstreamCancelled
        | RealtimeWebSocketTermination::LimitReached => false,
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
        RealtimeWebSocketTermination::LimitReached => (
            StreamTerminationOutcome::ProxyError,
            StreamTerminationCause::None,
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
    text: Option<TextLen>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiClientContent {
    #[serde(alias = "turn_complete")]
    turn_complete: Option<bool>,
}

/// What a Gemini Live client frame changes in the turn.
#[derive(Clone, Copy, Default)]
struct GeminiClientTurn {
    activity_start: bool,
    activity_end: bool,
    audio_stream_end: bool,
    /// `realtimeInput.text` that is not empty.
    text: bool,
    client_content: bool,
    turn_complete: bool,
    answers_tool: bool,
}

impl From<GeminiClientFrame> for GeminiClientTurn {
    fn from(frame: GeminiClientFrame) -> Self {
        let input = frame.realtime_input.as_ref();
        Self {
            activity_start: input.is_some_and(|input| input.activity_start.is_some()),
            activity_end: input.is_some_and(|input| input.activity_end.is_some()),
            audio_stream_end: input.is_some_and(|input| input.audio_stream_end == Some(true)),
            text: input
                .and_then(|input| input.text)
                .is_some_and(TextLen::is_present),
            client_content: frame.client_content.is_some(),
            turn_complete: frame
                .client_content
                .is_some_and(|content| content.turn_complete == Some(true)),
            answers_tool: frame
                .tool_response
                .is_some_and(|response| response.asks_for_an_answer()),
        }
    }
}

impl From<&LiveClientFrame> for GeminiClientTurn {
    fn from(frame: &LiveClientFrame) -> Self {
        Self {
            activity_start: frame.activity_start,
            activity_end: frame.activity_end,
            audio_stream_end: frame.audio_stream_end,
            text: frame.realtime_text,
            client_content: frame.client_content,
            turn_complete: frame.turn_complete,
            answers_tool: frame.answers_tool,
        }
    }
}

#[derive(serde::Deserialize)]
struct OpenaiClientFrame<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<std::borrow::Cow<'a, str>>,
}

/// The length of a string in bytes. Media payloads are never copied.
#[derive(Clone, Copy)]
struct TextLen(usize);

impl TextLen {
    fn is_present(self) -> bool {
        self.0 > 0
    }
}

impl<'de> serde::Deserialize<'de> for TextLen {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = TextLen;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<TextLen, E> {
                Ok(TextLen(value.len()))
            }
        }
        deserializer.deserialize_str(Visitor)
    }
}

/// A string that is copied only when it holds an escape sequence.
struct FrameText<'a>(std::borrow::Cow<'a, str>);

impl<'de: 'a, 'a> serde::Deserialize<'de> for FrameText<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = FrameText<'de>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a string")
            }

            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                value: &'de str,
            ) -> Result<FrameText<'de>, E> {
                Ok(FrameText(value.into()))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<FrameText<'de>, E> {
                Ok(FrameText(value.to_owned().into()))
            }
        }
        deserializer.deserialize_str(Visitor)
    }
}

/// The bytes of all strings and keys in a JSON value, which is not kept.
#[derive(Clone, Copy)]
struct JsonTextLen(usize);

impl<'de> serde::Deserialize<'de> for JsonTextLen {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = JsonTextLen;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON value")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<JsonTextLen, E> {
                Ok(JsonTextLen(value.len()))
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<JsonTextLen, E> {
                Ok(JsonTextLen(0))
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<JsonTextLen, E> {
                Ok(JsonTextLen(0))
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<JsonTextLen, E> {
                Ok(JsonTextLen(0))
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<JsonTextLen, E> {
                Ok(JsonTextLen(0))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<JsonTextLen, E> {
                Ok(JsonTextLen(0))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut items: A,
            ) -> Result<JsonTextLen, A::Error> {
                let mut bytes = 0_usize;
                while let Some(JsonTextLen(item)) = items.next_element()? {
                    bytes = bytes.saturating_add(item);
                }
                Ok(JsonTextLen(bytes))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut fields: A,
            ) -> Result<JsonTextLen, A::Error> {
                let mut bytes = 0_usize;
                while let Some((TextLen(key), JsonTextLen(value))) = fields.next_entry()? {
                    bytes = bytes.saturating_add(key).saturating_add(value);
                }
                Ok(JsonTextLen(bytes))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The fields of a Gemini Live server frame that turn state and accounting use.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiServerFrame<'a> {
    setup_complete: Option<Value>,
    session_resumption_update: Option<Value>,
    #[serde(borrow)]
    server_content: Option<GeminiServerContent<'a>>,
    tool_call: Option<JsonTextLen>,
    voice_activity: Option<GeminiVoiceActivity>,
    usage_metadata: Option<Value>,
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiServerContent<'a> {
    #[serde(borrow)]
    model_turn: Option<GeminiModelTurn<'a>>,
    generation_complete: Option<bool>,
    turn_complete: Option<bool>,
    interrupted: Option<bool>,
    waiting_for_input: Option<bool>,
    interaction_status: Option<String>,
    input_transcription: Option<GeminiTranscription>,
    interim_input_transcription: Option<GeminiTranscription>,
    output_transcription: Option<GeminiTranscription>,
    grounding_metadata: Option<Value>,
}

impl GeminiServerContent<'_> {
    /// Whether the frame says that the turn is over, or `None` if it does not
    /// say. An explicit status outranks `turnComplete`, as in Google's SDKs.
    fn idle(&self) -> Option<bool> {
        match self.interaction_status.as_deref() {
            Some("IN_PROGRESS") => Some(false),
            Some("IDLE") => Some(true),
            _ => (self.turn_complete == Some(true)).then_some(true),
        }
    }
}

#[derive(serde::Deserialize)]
struct GeminiModelTurn<'a> {
    #[serde(borrow)]
    parts: Option<Vec<GeminiPart<'a>>>,
}

impl GeminiModelTurn<'_> {
    /// Media or text for the user. Thought summaries are not an answer.
    fn has_output(&self) -> bool {
        self.parts.iter().flatten().any(|part| {
            part.thought != Some(true)
                && (part.text.is_some_and(TextLen::is_present)
                    || part
                        .inline_data
                        .as_ref()
                        .and_then(|media| media.data)
                        .is_some_and(TextLen::is_present))
        })
    }

    /// Generated text and audio, without thought summaries.
    fn size(&self) -> LiveOutput {
        let mut size = LiveOutput::default();
        for part in self.parts.iter().flatten() {
            if part.thought == Some(true) {
                continue;
            }
            size.text_bytes += part.text.map_or(0, |text| text.0 as u64);
            if let Some(media) = &part.inline_data
                && let Some(data) = media.data
            {
                let mime = media.mime_type.as_ref().map(|mime| mime.0.as_ref());
                size.audio_millis += inline_audio_millis(data.0, mime);
            }
        }
        size
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiPart<'a> {
    text: Option<TextLen>,
    #[serde(borrow)]
    inline_data: Option<GeminiInlineData<'a>>,
    thought: Option<bool>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiInlineData<'a> {
    #[serde(borrow)]
    mime_type: Option<FrameText<'a>>,
    data: Option<TextLen>,
}

#[derive(serde::Deserialize)]
struct GeminiTranscription {
    text: Option<TextLen>,
}

#[derive(serde::Deserialize)]
struct GeminiVoiceActivity {
    #[serde(rename = "type")]
    kind: Option<String>,
    /// Kept as a value: an unknown form must not hide the rest of the frame.
    #[serde(rename = "audioOffset")]
    audio_offset: Option<Value>,
}

impl GeminiServerFrame<'_> {
    fn starts_speech(&self) -> bool {
        self.speech() == Some(LiveSpeech::Started)
    }

    /// Whether speech started or ended.
    fn speech(&self) -> Option<LiveSpeech> {
        let activity = self.voice_activity.as_ref()?;
        match activity.kind.as_deref()? {
            "ACTIVITY_START" => Some(LiveSpeech::Started),
            "ACTIVITY_END" => Some(LiveSpeech::Ended {
                at_millis: activity.audio_offset.as_ref().and_then(offset_millis),
            }),
            _ => None,
        }
    }

    /// The part of this frame that turn state and limits use, without search.
    fn budget_facts(&self) -> LiveServerFrame<'_> {
        let content = self.server_content.as_ref();
        let answer = content.and_then(|content| content.model_turn.as_ref());
        let output = (answer.is_some() || self.tool_call.is_some()).then(|| {
            let mut output = answer.map(GeminiModelTurn::size).unwrap_or_default();
            output.text_bytes += self.tool_call.map_or(0, |call| call.0 as u64);
            output
        });
        let transcript = content
            .and_then(|content| content.output_transcription.as_ref()?.text)
            .map_or(0, |text| text.0 as u64);
        LiveServerFrame {
            output,
            transcript: LiveOutput {
                text_bytes: transcript,
                audio_millis: 0,
            },
            speech: self.speech(),
            turn_complete: content.is_some_and(|content| {
                content.turn_complete == Some(true) && content.idle() == Some(true)
            }),
            ..LiveServerFrame::default()
        }
    }
}

fn has_transcript(transcription: Option<&GeminiTranscription>) -> bool {
    transcription
        .and_then(|transcription| transcription.text)
        .is_some_and(TextLen::is_present)
}

/// What a Gemini Live session still owes its client.
///
/// Conversational models end a turn with `turnComplete`. Transcription models
/// never send it: a committed transcript plus `generationComplete`, in either
/// order, ends their turn.
#[derive(Debug, Default)]
struct LiveActivity {
    /// Input that the provider has not started to answer.
    input_pending: bool,
    /// The client explicitly asked for that answer. Detected speech does not
    /// count: a speaker may stop a continuous translation at any time.
    client_asked: bool,
    /// The open turn produced model output, so only its end completes it.
    answering: bool,
    /// The open turn was interrupted, so its end does not answer new input.
    interrupted: bool,
    transcript_committed: bool,
    generation_ended: bool,
    /// The session behaves like a transcription model.
    transcribes: bool,
    /// The last output was cut off and none followed.
    cut_off: bool,
    /// The provider's last status said that it still works.
    in_progress: bool,
}

impl LiveActivity {
    fn close_turn(&mut self) {
        self.answering = false;
        self.interrupted = false;
        self.transcript_committed = false;
        self.generation_ended = false;
    }

    /// Returns the new completion state, or `None` when the frame changes
    /// nothing. An input or output transcript that arrives late, after its
    /// turn completed, is such a frame.
    fn observe(&mut self, event: &GeminiServerFrame) -> Option<bool> {
        let default = GeminiServerContent::default();
        let content = event.server_content.as_ref().unwrap_or(&default);
        self.cut_off =
            content.interrupted == Some(true) || (self.cut_off && content.model_turn.is_none());
        let mut complete = None;
        if content.model_turn.is_some() || event.tool_call.is_some() {
            self.answering = true;
            self.input_pending = false;
            self.transcript_committed = false;
            self.generation_ended = false;
            complete = Some(false);
        }
        let interim = has_transcript(content.interim_input_transcription.as_ref());
        let interrupted = content.interrupted == Some(true);
        self.transcribes |= interim;
        self.interrupted |= interrupted;
        if interim || interrupted || event.starts_speech() {
            self.input_pending = true;
            self.transcript_committed = false;
            self.generation_ended = false;
            complete = Some(false);
        }
        self.transcript_committed |= has_transcript(content.input_transcription.as_ref());
        self.generation_ended |= content.generation_complete == Some(true);
        if !self.answering && self.transcript_committed && self.generation_ended {
            self.close_turn();
            self.input_pending = false;
            self.transcribes = true;
            complete = Some(true);
        }
        let idle = content.idle();
        if let Some(idle) = idle {
            self.in_progress = !idle;
        }
        match idle {
            Some(true) => {
                // A turn may end without output, which still answers its input.
                if !self.answering && !self.interrupted {
                    self.input_pending = false;
                }
                self.close_turn();
                Some(!self.input_pending)
            }
            Some(false) => Some(false),
            None => complete,
        }
    }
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
    live: LiveActivity,
    /// When the first Gemini Live content went to the provider.
    first_client_content_at: Option<Instant>,
    /// First model output and first input transcript, measured from the first
    /// client content.
    first_model_output_ms: Option<u64>,
    first_transcript_ms: Option<u64>,
    provider_wait: ProviderWait,
    transcription: OpenaiTranscription,
}

/// Input transcription of an OpenAI Realtime connection.
#[derive(Debug, Default)]
struct OpenaiTranscription {
    /// The session only transcribes, so transcripts are its answers.
    dedicated: bool,
    /// Model the provider last confirmed. `None` while transcription is off.
    model: Option<String>,
    /// Committed audio without a transcript, with the model it was committed
    /// under. Transcripts may arrive in another order.
    pending: HashMap<String, Option<String>>,
    /// Further committed audio, once `pending` is full.
    untracked: u64,
}

/// Bounds the memory of a client that commits audio without waiting. An item
/// beyond it is billed to the model in effect when its transcript arrives.
const MAX_PENDING_TRANSCRIPTIONS: usize = 256;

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
            live: LiveActivity::default(),
            first_client_content_at: None,
            first_model_output_ms: None,
            first_transcript_ms: None,
            provider_wait: ProviderWait::default(),
            transcription: OpenaiTranscription::default(),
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
    /// ordinary audio frames from being parsed. A session with a budget has
    /// already read the frame in [`RealtimeUsage::stage_client_frame`].
    pub fn observe_client_frame_at(
        &mut self,
        kind: RealtimeWebSocketKind,
        frame: &[u8],
        now: Instant,
        usage: &RealtimeUsage,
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
                let content_markers: [&[u8]; 6] = [
                    b"realtimeInput",
                    b"clientContent",
                    b"toolResponse",
                    b"realtime_input",
                    b"client_content",
                    b"tool_response",
                ];
                if self.first_client_content_at.is_none()
                    && content_markers
                        .iter()
                        .any(|marker| contains_bytes(frame, marker))
                {
                    self.first_client_content_at = Some(now);
                }
                if let Some(budget) = &usage.budget {
                    if let Some(staged) = budget.pending() {
                        self.observe_gemini_client_turn(staged.into(), now);
                    }
                    return;
                }
                // Each marker matches the camelCase and snake_case spelling.
                let markers: [&[u8]; 6] = [
                    b"\"text\"",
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
                if let Ok(event) = sonic_rs::from_slice::<GeminiClientFrame>(frame) {
                    self.observe_gemini_client_turn(event.into(), now);
                }
            }
            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {}
        }
    }

    fn observe_gemini_client_turn(&mut self, turn: GeminiClientTurn, now: Instant) {
        let sends_input = turn.answers_tool
            || turn.turn_complete
            || turn.activity_start
            || turn.activity_end
            || turn.text;
        if sends_input {
            self.live.input_pending = true;
            self.live.client_asked |=
                turn.answers_tool || turn.client_content || turn.activity_start || turn.text;
            // The call ended the output; the result asks for more.
            self.live.answering &= !turn.answers_tool;
            self.turn_complete = Some(false);
        }
        // The provider may still be answering the previous input.
        if turn.activity_start && self.provider_wait.settled_at.is_some() {
            self.provider_wait.end(now);
        }
        // `audioStreamEnd` after silence gets no reply at all.
        if turn.activity_end
            || (turn.audio_stream_end && self.provider_wait.speech_open)
            || turn.answers_tool
            || turn.turn_complete
        {
            self.provider_wait.begin(now);
        }
    }

    /// Reads a provider frame once for turn state, identifiers and usage.
    /// Nothing is queued: `usage` keeps cumulative totals.
    pub fn observe_provider_frame_at(
        &mut self,
        kind: RealtimeWebSocketKind,
        frame: &[u8],
        now: Instant,
        usage: &mut RealtimeUsage,
    ) {
        if !is_json_object_frame(frame) {
            return;
        }
        match kind {
            RealtimeWebSocketKind::Openai => {
                // Audio deltas carry none of these and are never parsed.
                let markers: [&[u8]; 9] = [
                    b"response.created",
                    b"session.updated",
                    b"input_audio_buffer.committed",
                    b"input_audio_transcription.",
                    b"response.done",
                    b"speech_stopped",
                    b"timeout_triggered",
                    b"\"error\"",
                    b"session.created",
                ];
                if !markers.iter().any(|marker| contains_bytes(frame, marker)) {
                    return;
                }
                let Ok(value) = sonic_rs::from_slice::<Value>(frame) else {
                    return;
                };
                self.observe_openai_wait(&value, now);
                match value.get("type").and_then(Value::as_str) {
                    Some("response.created") => self.turn_complete = Some(false),
                    Some("response.done") => {
                        self.turn_complete = Some(openai_response_done_complete(&value));
                        usage.observe_openai(&value);
                    }
                    Some("session.created") => {
                        self.record_provider_ids(
                            value.pointer("/session/id"),
                            value.pointer("/session/connection_id"),
                        );
                        self.observe_transcription_session(&value, usage);
                    }
                    Some("session.updated") => self.observe_transcription_session(&value, usage),
                    Some("input_audio_buffer.committed") => {
                        self.observe_transcription_commit(&value, now);
                    }
                    Some("conversation.item.input_audio_transcription.completed") => {
                        self.observe_transcript(&value, true, now, usage);
                    }
                    Some("conversation.item.input_audio_transcription.failed") => {
                        self.observe_transcript(&value, false, now, usage);
                    }
                    _ => {}
                }
            }
            RealtimeWebSocketKind::Gemini => {
                let Ok(event) = sonic_rs::from_slice::<GeminiServerFrame>(frame) else {
                    return;
                };
                self.observe_gemini_wait(&event, now);
                self.observe_first_output(&event, now);
                // The frame that ends a turn also clears its pending input.
                let input_was_pending = self.live.input_pending;
                if let Some(complete) = self.live.observe(&event) {
                    self.turn_complete = Some(complete);
                }
                self.live.client_asked &= self.live.input_pending;
                let setup = |name: &str| event.setup_complete.as_ref()?.get(name);
                self.record_provider_ids(
                    setup("sessionId")
                        .or_else(|| setup("session_id"))
                        .or_else(|| {
                            event
                                .session_resumption_update
                                .as_ref()?
                                .get("newSessionId")
                        }),
                    setup("connectionId").or_else(|| setup("connection_id")),
                );
                usage.observe_gemini(
                    &event,
                    input_was_pending || self.live.input_pending,
                    self.first_meaningful_output_ms(),
                    now,
                );
            }
            // The close code, not a turn event, decides Muse completion.
            RealtimeWebSocketKind::MuseAsr => {
                let reports_audio = contains_bytes(frame, b"audioProcessedMs");
                if !reports_audio && !contains_bytes(frame, b"sessionId") {
                    return;
                }
                let Ok(value) = sonic_rs::from_slice::<Value>(frame) else {
                    return;
                };
                self.record_provider_ids(value.get("sessionId"), None);
                if reports_audio {
                    usage.observe_muse_transcription(&value);
                }
            }
            RealtimeWebSocketKind::MuseVoice => {
                if !contains_bytes(frame, b"session.created")
                    && !contains_bytes(frame, b"delegation.")
                {
                    return;
                }
                let Ok(value) = sonic_rs::from_slice::<Value>(frame) else {
                    return;
                };
                let event_type = value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if event_type == "session.created" {
                    self.muse_voice_accepted_at.get_or_insert(now);
                    self.record_provider_ids(value.pointer("/message/session/id"), None);
                }
                usage.observe_muse_voice(event_type);
            }
        }
    }

    fn observe_first_output(&mut self, event: &GeminiServerFrame, now: Instant) {
        let Some(content) = event.server_content.as_ref() else {
            return;
        };
        let origin = self.first_client_content_at.unwrap_or(self.started);
        let elapsed_ms = duration_to_ms(now.saturating_duration_since(origin));
        if content
            .model_turn
            .as_ref()
            .is_some_and(GeminiModelTurn::has_output)
            || has_transcript(content.output_transcription.as_ref())
        {
            self.first_model_output_ms.get_or_insert(elapsed_ms);
        }
        if has_transcript(content.interim_input_transcription.as_ref())
            || has_transcript(content.input_transcription.as_ref())
        {
            self.first_transcript_ms.get_or_insert(elapsed_ms);
        }
    }

    /// Time from the first client content to the first speech or text of the
    /// model. The transcript is the output of a transcription model only.
    fn first_meaningful_output_ms(&self) -> Option<u64> {
        self.first_model_output_ms
            .or(self.first_transcript_ms.filter(|_| self.live.transcribes))
    }

    fn observe_transcription_session(&mut self, value: &Value, usage: &mut RealtimeUsage) {
        let state = &mut self.transcription;
        state.dedicated =
            value.pointer("/session/type").and_then(Value::as_str) == Some("transcription");
        state.model = value
            .pointer("/session/audio/input/transcription/model")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if state.dedicated
            && let Some(model) = &state.model
        {
            usage.resolve_model(model);
        }
    }

    fn observe_transcription_commit(&mut self, value: &Value, now: Instant) {
        let state = &mut self.transcription;
        if !state.dedicated && state.model.is_none() {
            return;
        }
        if let Some(item) = value.get("item_id").and_then(Value::as_str) {
            if state.pending.len() < MAX_PENDING_TRANSCRIPTIONS {
                state.pending.insert(item.to_owned(), state.model.clone());
            } else {
                state.untracked = state.untracked.saturating_add(1);
            }
        }
        if state.dedicated {
            self.turn_complete = Some(false);
            self.provider_wait.begin(now);
        }
    }

    fn observe_transcript(
        &mut self,
        value: &Value,
        completed: bool,
        now: Instant,
        usage: &mut RealtimeUsage,
    ) {
        let state = &mut self.transcription;
        let model = value
            .get("item_id")
            .and_then(Value::as_str)
            .and_then(|item| state.pending.remove(item))
            .unwrap_or_else(|| {
                state.untracked = state.untracked.saturating_sub(1);
                state.model.clone()
            });
        if completed {
            usage.observe_openai_transcript(value, model);
        }
        if state.dedicated && state.pending.is_empty() && state.untracked == 0 {
            self.turn_complete = Some(completed);
            self.provider_wait.end(now);
        }
    }

    fn observe_openai_wait(&mut self, value: &Value, now: Instant) {
        let wait = &mut self.provider_wait;
        match value.get("type").and_then(Value::as_str) {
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
            Some("input_audio_buffer.speech_stopped" | "input_audio_buffer.timeout_triggered")
                if wait.owed_since.is_none() || wait.settled_at.is_some() =>
            {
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
        }
    }

    fn observe_gemini_wait(&mut self, event: &GeminiServerFrame, now: Instant) {
        let wait = &mut self.provider_wait;
        let default = GeminiServerContent::default();
        let content = event.server_content.as_ref().unwrap_or(&default);
        let generated = content.generation_complete == Some(true);
        if content.model_turn.is_some() || generated || event.tool_call.is_some() {
            wait.working(now);
        }
        // `toolCall` hands the turn to the client.
        if generated
            || content.turn_complete == Some(true)
            || content.interrupted == Some(true)
            || content.waiting_for_input == Some(true)
            || event.tool_call.is_some()
        {
            wait.end(now);
        }
        match event
            .voice_activity
            .as_ref()
            .and_then(|activity| activity.kind.as_deref())
        {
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

    /// Keep bounded provider-native identifiers. An absent one stays as it was.
    fn record_provider_ids(&mut self, session: Option<&Value>, connection: Option<&Value>) {
        let bounded = |value: Option<&Value>| {
            let value = value.and_then(Value::as_str)?;
            (!value.is_empty() && value.len() <= 512).then(|| value.to_owned())
        };
        self.provider_session_id = bounded(session).or(self.provider_session_id.take());
        self.provider_connection_id = bounded(connection).or(self.provider_connection_id.take());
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
        let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY);
        self.finish_setup_failure(status, error);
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

    /// Finish an authenticated connection that cc-lb ended before it could
    /// prepare a session. `status` is what the client received: `101` after
    /// the upgrade.
    pub fn finish_setup_failure(
        self,
        status: StatusCode,
        error: &crate::responses_websocket::WebSocketError,
    ) {
        self.record_setup_end();
        if let Some(observer) = &self.observer {
            observer.terminate_failure(InternalFailure {
                status,
                error_code: error.code,
                error: InternalError {
                    stage: InternalErrorStage::Router,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(error.message.clone()),
                },
            });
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
    /// Identity epoch of the credential that opened this connection.
    pub(crate) owner_epoch: u64,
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
    /// Limits that the relay enforces. Only Live sessions of keys with a token
    /// or cost limit have them, until the relay takes them.
    pub(crate) budget_plan: Option<LiveBudgetPlan>,
    /// Admits the session again when a plugin changes its setup.
    pub(crate) readmission: Option<Box<crate::lifecycle::LiveReadmission>>,
    pub(crate) limit_engine: Option<Arc<LimitEngine>>,
    pub(crate) model: String,
    pub(crate) principal: cc_lb_domain::Principal,
    pub(crate) vertex_config: Option<cc_lb_domain::VertexUpstreamConfig>,
    /// Whether the current location carries the regional price.
    pub(crate) vertex_regional_endpoint: bool,
    /// The model translates continuously and never marks the end of a turn.
    pub(crate) continuous_output: bool,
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

    /// The address that the Live client connected to.
    pub fn live_ingress(&self) -> Option<LiveIngress> {
        self.is_gemini()
            .then(|| LiveIngress::from_path(&self.path))
            .flatten()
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

    /// Starts the accounting of this connection. Must run inside the runtime.
    ///
    /// It takes the reservation of a session with a budget, which from here on
    /// settles by itself wherever the connection ends.
    pub fn start_usage(&mut self) -> RealtimeUsage {
        let budget = self.budget_plan.take().and_then(|mut plan| {
            plan.regional_endpoint = self.vertex_regional_endpoint;
            Some(LiveBudget::new(plan, self.reservation.take()?))
        });
        RealtimeUsage {
            totals: LiveTotals::new(self.model.clone(), self.pricing_context()),
            budget,
            publisher: self.observer.clone().map(UsagePublisher::spawn),
            muse_server_delegation: self.muse_server_delegation,
            ..RealtimeUsage::default()
        }
    }

    fn pricing_context(&self) -> cc_lb_pricing::PricingContext {
        cc_lb_pricing::PricingContext::from_upstream_kind(self.upstream_kind, None)
    }

    /// Gemini Live upgrades its client before it routes and dials, so no HTTP
    /// status can reach the client any more. OpenAI dials first.
    fn is_gemini(&self) -> bool {
        self.kind == RealtimeWebSocketKind::Gemini
    }

    fn recorded_status(&self, status: StatusCode) -> StatusCode {
        if self.is_gemini() {
            StatusCode::SWITCHING_PROTOCOLS
        } else {
            status
        }
    }

    pub fn emit_request_activity(&self) {
        if let Some(observer) = &self.observer {
            observer.emit_request_activity();
        }
    }

    /// Called after `RealtimeUsage::settle`; emits one terminal event per connection.
    pub fn finish(
        mut self,
        mut usage: RealtimeUsage,
        metrics: RealtimeStreamMetrics,
        termination: RealtimeWebSocketTermination,
        diagnostics: RealtimeWebSocketDiagnostics,
    ) {
        let status = StatusCode::SWITCHING_PROTOCOLS;
        if let Some(model) = usage.resolved_model.take() {
            self.stream_span.record("model", model.as_str());
            self.model = model;
        }
        let limit = usage
            .budget
            .as_ref()
            .and_then(|budget| Some((budget.end()?, budget.plan())))
            .map(|(end, plan)| crate::Lifecycle::live_limit_rejection(end, plan));
        // A budget settles before the terminal events, and only once. A session
        // that never reached its relay used nothing.
        drop(usage.budget.take());
        if self.budget_plan.is_some() {
            drop(self.reservation.take());
        }
        // A proxy relay error or downstream cancellation always wins over a
        // completion marker from an earlier turn on the same connection.
        // Completion is scoped to the terminal transport path, rather than
        // allowing sticky usage state to turn a later failure into success.
        let turn_complete = metrics.turn_complete().unwrap_or(false);
        let idle = turn_complete
            || (self.continuous_output
                && metrics.first_model_output_ms.is_some()
                && !metrics.live.client_asked
                && !metrics.live.cut_off
                && !metrics.live.in_progress);
        // Google reports failures through the close code, so an earlier
        // completed turn does not excuse them. A server going away (1001)
        // cuts a continuous stream but costs an idle session nothing.
        let failed_close = self.is_gemini()
            && termination == RealtimeWebSocketTermination::ProviderClosed
            && match diagnostics.close.as_ref().map(|(code, _)| *code) {
                Some(1000) => false,
                Some(1001) => !turn_complete,
                _ => true,
            };
        let protocol_complete = match self.kind {
            RealtimeWebSocketKind::Openai | RealtimeWebSocketKind::Gemini => idle && !failed_close,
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
        let limit_code = limit.as_ref().map_or(
            crate::terminal_observer::error_codes::LIMIT_REJECTED,
            |(error, _)| error.code,
        );
        let (error_type, error_message) = if complete {
            (None, None)
        } else {
            (
                Some(match termination {
                    RealtimeWebSocketTermination::DownstreamClosed
                    | RealtimeWebSocketTermination::DownstreamCancelled => "client_closed_request",
                    RealtimeWebSocketTermination::ProxyRelayError => "proxy_relay_error",
                    RealtimeWebSocketTermination::LimitReached => limit_code,
                    RealtimeWebSocketTermination::ProviderClosed
                    | RealtimeWebSocketTermination::Completed => "realtime_stream_incomplete",
                }),
                Some("realtime WebSocket stream ended before completion"),
            )
        };
        let diagnostic_message = diagnostics.message();
        let client_message = (matches!(
            termination,
            RealtimeWebSocketTermination::DownstreamClosed
                | RealtimeWebSocketTermination::DownstreamCancelled
        ) && matches!(
            self.kind,
            RealtimeWebSocketKind::Openai | RealtimeWebSocketKind::Gemini
        ))
        .then(|| client_left_message(termination, &diagnostics, &metrics))
        .flatten();
        let error_message = client_message
            .as_deref()
            .or(diagnostic_message.as_deref())
            .or(error_message);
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
            // The connection may end otherwise before the client learns of it.
            if let Some((_, decision)) = &limit {
                observer.emit_lifecycle(LifecycleEvent::LimitDecision {
                    event_id: observer.event_id().to_owned(),
                    decision: decision.clone(),
                });
            }
            if let Some(counts) = usage.totals.counts.as_ref() {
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
                        usage_present: usage.totals.counts.is_some(),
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
                        first_meaningful_output_ms: metrics.first_meaningful_output_ms(),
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
                            RealtimeWebSocketTermination::LimitReached => limit_code,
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
                        first_meaningful_output_ms: metrics.first_meaningful_output_ms(),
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
                RealtimeWebSocketTermination::LimitReached => {
                    observer.set_failure(InternalFailure {
                        status,
                        error_code: limit_code,
                        error: InternalError {
                            stage: InternalErrorStage::Relay,
                            kind: InternalErrorKind::Unavailable,
                            message: limit.map(|(error, _)| error.message),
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
            usage.totals.counts.as_ref(),
        ) {
            // The same snapshot, price and token rules as the subscribers.
            let cost = cc_lb_pricing::compute_usage_snapshot_cost_for_endpoint(
                &self.model,
                &usage_snapshot(counts),
                true,
                self.pricing_context(),
                self.vertex_regional_endpoint,
            );
            engine.reconcile(
                reservation,
                counts
                    .input_tokens
                    .saturating_add(counts.tool_use_prompt_tokens.unwrap_or(0)),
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
            let recorded = self.recorded_status(status);
            let rejected = status.is_client_error() || status.is_server_error();
            if self.is_gemini() && !rejected {
                // Any other answer, such as a redirect, also refused the upgrade.
                observer.set_failure(InternalFailure {
                    status: recorded,
                    error_code: crate::terminal_observer::error_codes::UPSTREAM_DISPATCH_FAILED,
                    error: InternalError {
                        stage: InternalErrorStage::Relay,
                        kind: InternalErrorKind::Unavailable,
                        message: Some(format!(
                            "provider answered the WebSocket handshake with HTTP {status}"
                        )),
                    },
                });
                observer.finish();
                return;
            }
            if recorded != status {
                observer.record_internal_error(InternalError {
                    stage: InternalErrorStage::Relay,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(format!("provider handshake failed with HTTP {status}")),
                });
            }
            if status.is_client_error() {
                observer.set_upstream_error(recorded, UpstreamErrorCode::Upstream4xx);
            } else if status.is_server_error() {
                observer.set_upstream_error(recorded, UpstreamErrorCode::Upstream5xx);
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
                status: self.recorded_status(
                    StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
                ),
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

/// Publishes active totals off the relay path. The channel holds only the
/// latest cumulative value, so a slow reader skips values but loses no tokens.
struct UsagePublisher {
    latest: tokio::sync::watch::Sender<Option<Arc<ActiveUsage>>>,
    worker: tokio::task::JoinHandle<()>,
    observer: LifecycleContext,
}

struct ActiveUsage {
    counts: UsageCounts,
    first_meaningful_output_ms: Option<u64>,
}

impl UsagePublisher {
    fn spawn(observer: LifecycleContext) -> Self {
        let (latest, mut updates) = tokio::sync::watch::channel(None::<Arc<ActiveUsage>>);
        let context = observer.clone();
        let worker = tokio::spawn(async move {
            let mut published = None;
            while updates.changed().await.is_ok() {
                let Some(active) = updates.borrow_and_update().clone() else {
                    continue;
                };
                let snapshot = UsageSnapshot {
                    first_meaningful_output_ms: active.first_meaningful_output_ms,
                    ..usage_snapshot(&active.counts)
                };
                if published.as_ref() == Some(&snapshot) {
                    continue;
                }
                // Active counters are cumulative replacements. Only finish can
                // declare completeness after the terminal relay path is known.
                context.set_usage_counts(&active.counts, false);
                context.emit_lifecycle(LifecycleEvent::UsageObserved {
                    event_id: context.event_id().to_owned(),
                    usage: snapshot.clone(),
                    source: UsageSource::NonStreamBody,
                });
                published = Some(snapshot);
            }
        });
        Self {
            latest,
            worker,
            observer,
        }
    }

    async fn stop(self) {
        drop(self.latest);
        if let Err(error) = self.worker.await {
            tracing::error!(error = %error, "realtime usage publisher failed");
            self.observer.record_internal_error(InternalError {
                stage: InternalErrorStage::Relay,
                kind: InternalErrorKind::Unavailable,
                message: Some(
                    "active usage updates stopped early; the final usage is complete".to_owned(),
                ),
            });
        }
    }
}

/// Running usage totals, with Gemini Live turns grouped by price band.
#[derive(Clone, Default)]
pub(crate) struct LiveTotals {
    pub(crate) counts: Option<UsageCounts>,
    /// Model and price list used to group the turns.
    tariff: Option<(String, cc_lb_pricing::PricingContext)>,
    /// Price band of each entry of `counts.pricing_slices`.
    slice_bands: Vec<u64>,
    /// The slice that holds the latest measured turn.
    current_slice: usize,
}

/// Cumulative usage of one connection. Its size does not grow with the session.
#[derive(Default)]
pub struct RealtimeUsage {
    totals: LiveTotals,
    /// Travels with the totals so that active sessions show it too.
    first_meaningful_output_ms: Option<u64>,
    search: LiveSearch,
    /// Limits of the session. `None` when its key has no token or cost limit.
    budget: Option<LiveBudget>,
    publisher: Option<UsagePublisher>,
    /// The Muse voice handshake asked Meta to run a separately billed model.
    muse_server_delegation: bool,
    muse_transcript_seen: bool,
    muse_delegated: bool,
    /// Model that the provider confirmed for a session opened without one.
    resolved_model: Option<String>,
}

/// Distinct search queries remembered for one turn.
const MAX_TURN_SEARCH_QUERIES: usize = 256;

/// Google Search evidence of the current Gemini Live turn.
#[derive(Default)]
struct LiveSearch {
    /// Repeated metadata counts once within a turn, never across turns.
    turn: UsageCounts,
    /// What the current turn already added to the totals.
    counted: BTreeMap<String, u64>,
    /// The slice of the turn's own usage report, which also holds `counted`.
    slice: Option<usize>,
    /// The turn searched too often to tell new queries from repeated ones.
    overflowed: bool,
    turn_ended: bool,
}

impl LiveSearch {
    fn observe(&mut self, metadata: &Value) {
        if self.overflowed {
            return;
        }
        gemini_grounding_usage(std::iter::once(metadata), &mut self.turn);
        if self.turn.gemini_search_query_digests.len() > MAX_TURN_SEARCH_QUERIES {
            self.overflowed = true;
            self.turn.gemini_search_query_digests.clear();
        }
    }

    fn turn_tools(&self) -> BTreeMap<String, u64> {
        let mut tools = self.turn.server_side_tool_usage.clone().unwrap_or_default();
        if !tools.is_empty() {
            tools.insert("google_search_grounded_turns".to_owned(), 1);
        }
        if self.overflowed {
            // The count so far is a lower bound, so a price per query is unknown.
            tools.insert("google_search_grounded_request".to_owned(), 1);
        }
        tools
    }
}

/// Replaces what one turn contributed to a running total.
fn replace_tools(
    total: &mut Option<BTreeMap<String, u64>>,
    previous: &BTreeMap<String, u64>,
    current: &BTreeMap<String, u64>,
) {
    let total = total.get_or_insert_default();
    for (name, count) in current {
        let sum = total.entry(name.clone()).or_default();
        *sum = sum.saturating_add(*count);
    }
    for (name, count) in previous {
        if let Some(sum) = total.get_mut(name) {
            *sum = sum.saturating_sub(*count);
        }
    }
    total.retain(|_, count| *count > 0);
}

fn add_audio_seconds(
    total: &mut Option<cc_lb_lifecycle::MediaUsage>,
    add: Option<&cc_lb_lifecycle::MediaUsage>,
) {
    if let Some(seconds) = add.and_then(|media| media.audio_seconds) {
        *total
            .get_or_insert_default()
            .audio_seconds
            .get_or_insert_default() += seconds;
    }
}

/// Sums OpenAI Realtime usage per model, so a session holds one slice for its
/// conversation and one for each transcription model.
fn add_openai_slice(slices: &mut Vec<UsagePricingSlice>, add: UsagePricingSlice) {
    let Some(slice) = slices.iter_mut().find(|slice| slice.model == add.model) else {
        slices.push(add);
        return;
    };
    slice.input_tokens = slice.input_tokens.saturating_add(add.input_tokens);
    slice.output_tokens = slice.output_tokens.saturating_add(add.output_tokens);
    slice.cache_read_input_tokens = slice
        .cache_read_input_tokens
        .saturating_add(add.cache_read_input_tokens);
    for (total, add) in [
        (&mut slice.input_image_tokens, add.input_image_tokens),
        (&mut slice.output_image_tokens, add.output_image_tokens),
        (
            &mut slice.cache_write_input_tokens,
            add.cache_write_input_tokens,
        ),
        (
            &mut slice.cache_write_input_tokens_30m,
            add.cache_write_input_tokens_30m,
        ),
        (
            &mut slice.cache_write_input_tokens_12h,
            add.cache_write_input_tokens_12h,
        ),
    ] {
        add_optional(total, add);
    }
    add_modality_usage(&mut slice.modalities, add.modalities);
    add_audio_seconds(&mut slice.media_usage, add.media_usage.as_ref());
}

fn add_optional(total: &mut Option<u64>, add: Option<u64>) {
    if let Some(add) = add {
        *total = Some(total.unwrap_or_default().saturating_add(add));
    }
}

#[cfg(test)]
impl RealtimeUsage {
    pub(crate) fn with_budget(budget: LiveBudget) -> Self {
        let plan = budget.plan();
        Self {
            totals: LiveTotals::new(plan.model.clone(), plan.pricing_context),
            budget: Some(budget),
            ..Self::default()
        }
    }

    pub(crate) fn budget(&self) -> &LiveBudget {
        self.budget.as_ref().expect("the session has a budget")
    }

    pub(crate) fn budget_mut(&mut self) -> &mut LiveBudget {
        self.budget.as_mut().expect("the session has a budget")
    }

    /// Totals once the socket has closed.
    pub(crate) fn closed(mut self) -> UsageSnapshot {
        self.close_search();
        drop(self.budget.take());
        self.snapshot()
    }
}

impl SendGate for RealtimeUsage {
    fn approve(&mut self, now: Instant) -> bool {
        self.budget
            .as_mut()
            .is_none_or(|budget| budget.approve(now))
    }

    fn commit(&mut self) {
        if let Some(budget) = &mut self.budget {
            budget.commit();
        }
    }
}

impl RealtimeUsage {
    /// Reads a client frame that is about to be sent, so that [`SendGate`] can
    /// decide on it. Sessions without a budget do nothing.
    pub fn stage_client_frame(&mut self, _auth: &crate::Authenticated, frame: &[u8]) {
        if let Some(budget) = &mut self.budget {
            budget.stage(frame);
        }
    }

    /// Why the limits end this session, once they do. No client frame may be
    /// sent after that.
    pub fn take_limit_rejection(&mut self) -> Option<WebSocketError> {
        let budget = self.budget.as_ref()?;
        budget
            .end()
            .map(|end| crate::Lifecycle::live_limit_rejection(end, budget.plan()).0)
    }

    // Muse reports media progress too often to publish each step, so `finish`
    // emits the settled units once.
    fn observe_muse_transcription(&mut self, value: &Value) {
        self.muse_transcript_seen |= matches!(
            value.get("type").and_then(Value::as_str),
            Some("transcript" | "speechComplete")
        );
        let _ = crate::usage_parser::accumulate_sse_usage_value_for_shape_with_policy(
            value,
            None,
            self.totals.counts.get_or_insert_with(UsageCounts::default),
            crate::provider_capability::UsageShape::MuseTranscribe,
            crate::usage_parser::ServiceTierMergePolicy::Standard,
        );
    }

    fn observe_muse_voice(&mut self, event_type: &str) {
        // `delegation.*` exists only when Meta runs the delegated model.
        // `conversation.delegation.created` also covers client delegation.
        self.muse_delegated |= event_type.starts_with("delegation.")
            || (event_type == "conversation.delegation.created" && self.muse_server_delegation);
    }

    /// Turns the Muse session facts into billed units once the socket ends.
    fn settle_muse(
        &mut self,
        metrics: &RealtimeStreamMetrics,
        ended_at: Instant,
        provider_failed: bool,
    ) {
        if let Some(accepted_at) = metrics.muse_voice_accepted_at {
            let counts = self.totals.counts.get_or_insert_with(UsageCounts::default);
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
                .totals
                .counts
                .as_mut()
                .and_then(|counts| counts.media_usage.as_mut())
                .and_then(|media| media.audio_seconds.as_mut())
        {
            *audio_seconds = 0.0;
        }
    }

    /// Waits for the last active update, so that none follows the terminal
    /// event. A failed publisher is recorded on the request and costs no usage.
    pub async fn settle(mut self) -> Self {
        self.close_search();
        if let Some(publisher) = self.publisher.take() {
            publisher.stop().await;
        }
        self
    }

    fn publish(&self) {
        if let (Some(publisher), Some(counts)) = (&self.publisher, &self.totals.counts) {
            publisher.latest.send_replace(Some(Arc::new(ActiveUsage {
                counts: counts.clone(),
                first_meaningful_output_ms: self.first_meaningful_output_ms,
            })));
        }
    }

    /// Every Live report is an increment: one second of a continuous stream, or
    /// everything billed for one turn. A turn's prompt includes the history.
    ///
    /// Google generates after a turn ends only in response to new input, so
    /// metadata that follows such input belongs to the next turn.
    fn observe_gemini(
        &mut self,
        event: &GeminiServerFrame,
        input_pending: bool,
        first_meaningful_output_ms: Option<u64>,
        now: Instant,
    ) {
        let first_output =
            self.first_meaningful_output_ms.is_none() && first_meaningful_output_ms.is_some();
        self.first_meaningful_output_ms = first_meaningful_output_ms;
        let content = event.server_content.as_ref();
        let search_closed = self.search.turn_ended
            && (input_pending
                || event.tool_call.is_some()
                || content.is_some_and(|content| content.model_turn.is_some()));
        if search_closed {
            self.close_search();
        }
        let grounding = content.and_then(|content| content.grounding_metadata.as_ref());
        if let Some(metadata) = grounding {
            self.search.observe(metadata);
        }
        let report = event
            .usage_metadata
            .as_ref()
            .filter(|usage| usage.is_object())
            .map(gemini_message_usage)
            .filter(|report| report.present);
        if let Some(budget) = &mut self.budget {
            let evidence = grounding
                .map(|_| self.search.turn_tools())
                .filter(|tools| !tools.is_empty());
            budget.observe(
                &LiveServerFrame {
                    evidence: evidence.as_ref(),
                    search_closed,
                    search_turn_ended: self.search.turn_ended,
                    report: report.as_ref(),
                    ..event.budget_facts()
                },
                now,
            );
        }
        // Nothing is published before the first usage report.
        let changed = report.is_some() || grounding.is_some() || first_output;
        if let Some(report) = report {
            self.totals.add_live_report(report);
            self.search.slice.get_or_insert(self.totals.current_slice);
        }
        if changed {
            self.count_search();
            self.publish();
        }
        self.search.turn_ended |= content.and_then(GeminiServerContent::idle) == Some(true);
    }

    /// Ends the search evidence of a turn. A turn that never reported its
    /// usage keeps its searches in the lowest band, beside no tokens.
    fn close_search(&mut self) {
        if self.search.slice.is_none() && !self.search.turn_tools().is_empty() {
            self.search.slice = Some(self.totals.slice_for(0, None));
            let counts = self.totals.counts.get_or_insert_default();
            counts.present = true;
            counts.billable_present = true;
            self.count_search();
        }
        self.search = LiveSearch::default();
    }
}

impl LiveTotals {
    pub(crate) fn new(model: String, context: cc_lb_pricing::PricingContext) -> Self {
        Self {
            tariff: Some((model, context)),
            ..Self::default()
        }
    }

    pub(crate) fn add_live_report(&mut self, report: UsageCounts) {
        let context_tokens = report
            .input_tokens
            .saturating_add(report.cache_read_input_tokens)
            .saturating_add(report.tool_use_prompt_tokens.unwrap_or(0));
        // A long prompt can cost more per token, so turns are summed per band.
        let band = self.tariff.as_ref().map_or(0, |(model, context)| {
            cc_lb_pricing::pricing_band_floor(model, *context, context_tokens)
        });
        self.current_slice = self.slice_for(band, report.service_tier.as_deref());
        let counts = self.counts.get_or_insert_default();
        let slice = &mut counts.pricing_slices[self.current_slice];
        slice.input_tokens = slice.input_tokens.saturating_add(report.input_tokens);
        slice.output_tokens = slice.output_tokens.saturating_add(report.output_tokens);
        slice.cache_read_input_tokens = slice
            .cache_read_input_tokens
            .saturating_add(report.cache_read_input_tokens);
        add_optional(&mut slice.thinking_tokens, Some(report.thinking_tokens));
        add_optional(
            &mut slice.tool_use_prompt_tokens,
            report.tool_use_prompt_tokens,
        );
        add_optional(&mut slice.input_image_tokens, report.input_image_tokens);
        add_optional(&mut slice.output_image_tokens, report.output_image_tokens);
        add_modality_usage(&mut slice.modalities, report.modalities);
        slice.pricing_context_tokens = slice.pricing_context_tokens.max(Some(context_tokens));

        counts.present = true;
        counts.billable_present = true;
        counts.input_tokens = counts.input_tokens.saturating_add(report.input_tokens);
        counts.output_tokens = counts.output_tokens.saturating_add(report.output_tokens);
        counts.thinking_tokens = counts
            .thinking_tokens
            .saturating_add(report.thinking_tokens);
        counts.cache_read_input_tokens = counts
            .cache_read_input_tokens
            .saturating_add(report.cache_read_input_tokens);
        add_optional(
            &mut counts.tool_use_prompt_tokens,
            report.tool_use_prompt_tokens,
        );
        add_optional(&mut counts.input_image_tokens, report.input_image_tokens);
        add_optional(&mut counts.output_image_tokens, report.output_image_tokens);
        add_modality_usage(&mut counts.modalities, report.modalities);
        // One invalid report leaves the sum unknown; one hit makes it positive.
        counts.cache_read_evidence = match (counts.cache_read_evidence, report.cache_read_evidence)
        {
            (CacheTokenEvidence::Invalid, _) | (_, CacheTokenEvidence::Invalid) => {
                CacheTokenEvidence::Invalid
            }
            (CacheTokenEvidence::Positive, _) | (_, CacheTokenEvidence::Positive) => {
                CacheTokenEvidence::Positive
            }
            (known, CacheTokenEvidence::Unreported) => known,
            (_, reported) => reported,
        };
        if report.service_tier.is_some() {
            counts.service_tier = report.service_tier;
        }
    }

    /// Finds or adds the slice of one price band and service tier.
    fn slice_for(&mut self, band: u64, service_tier: Option<&str>) -> usize {
        let slices = &mut self.counts.get_or_insert_default().pricing_slices;
        slices
            .iter()
            .zip(&self.slice_bands)
            .position(|(slice, slice_band)| {
                *slice_band == band && slice.service_tier.as_deref() == service_tier
            })
            .unwrap_or_else(|| {
                self.slice_bands.push(band);
                slices.push(UsagePricingSlice {
                    service_tier: service_tier.map(str::to_owned),
                    ..Default::default()
                });
                slices.len() - 1
            })
    }
}

impl RealtimeUsage {
    /// Search is billed beside tokens. Evidence that precedes the usage of its
    /// turn waits for it.
    fn count_search(&mut self) {
        let (Some(counts), Some(slice)) = (self.totals.counts.as_mut(), self.search.slice) else {
            return;
        };
        let tools = self.search.turn_tools();
        if tools == self.search.counted {
            return;
        }
        replace_tools(
            &mut counts.server_side_tool_usage,
            &self.search.counted,
            &tools,
        );
        replace_tools(
            &mut counts.pricing_slices[slice].server_side_tool_usage,
            &self.search.counted,
            &tools,
        );
        self.search.counted = tools;
    }

    /// Names the request after the provider's session when it had no model.
    fn resolve_model(&mut self, model: &str) {
        if self
            .totals
            .tariff
            .as_ref()
            .is_some_and(|(requested, _)| !requested.is_empty())
            || self.resolved_model.as_deref() == Some(model)
        {
            return;
        }
        self.resolved_model = Some(model.to_owned());
        if let Some(publisher) = &self.publisher {
            publisher
                .observer
                .emit_lifecycle(LifecycleEvent::ModelResolved {
                    event_id: publisher.observer.event_id().to_owned(),
                    model: model.to_owned(),
                });
        }
    }

    /// Adds one transcript, which is billed at the transcription model's rate
    /// whatever model the conversation uses.
    fn observe_openai_transcript(&mut self, value: &Value, model: Option<String>) {
        let report = crate::usage_parser::observe_non_stream_json_value_for_shape(
            value,
            crate::provider_capability::UsageShape::OpenaiAudio,
        )
        .usage;
        if !report.present {
            return;
        }
        // An unnamed model must stay unpriced instead of using the session's.
        let model = Some(model.unwrap_or_default());
        let mut slice = crate::lifecycle::usage_counts_to_pricing_slice(&report);
        slice.model = model;
        let counts = self.totals.counts.get_or_insert_default();
        if counts.present && counts.pricing_slices.is_empty() {
            let conversation = crate::lifecycle::usage_counts_to_pricing_slice(counts);
            counts.pricing_slices.push(conversation);
        }
        add_openai_slice(&mut counts.pricing_slices, slice);
        counts.present = true;
        counts.billable_present = true;
        counts.input_tokens = counts.input_tokens.saturating_add(report.input_tokens);
        counts.output_tokens = counts.output_tokens.saturating_add(report.output_tokens);
        add_modality_usage(&mut counts.modalities, report.modalities);
        add_audio_seconds(&mut counts.media_usage, report.media_usage.as_ref());
        self.publish();
    }

    fn observe_openai(&mut self, value: &Value) {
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
        let counts = self.totals.counts.get_or_insert_with(UsageCounts::default);
        if !counts.pricing_slices.is_empty() {
            add_openai_slice(
                &mut counts.pricing_slices,
                crate::lifecycle::usage_counts_to_pricing_slice(&normalized),
            );
        }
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
        self.publish();
    }

    fn snapshot(&self) -> UsageSnapshot {
        UsageSnapshot {
            first_meaningful_output_ms: self.first_meaningful_output_ms,
            ..self
                .totals
                .counts
                .as_ref()
                .map(usage_snapshot)
                .unwrap_or_default()
        }
    }
}

pub(crate) fn usage_snapshot(counts: &UsageCounts) -> UsageSnapshot {
    UsageSnapshot {
        first_meaningful_output_ms: None,
        modalities: counts.modalities,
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

pub(crate) fn either_case<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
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
    use cc_lb_lifecycle::TerminationReason;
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

    /// One-purpose views of `observe_provider_frame_at`.
    impl RealtimeStreamMetrics {
        fn observe_turn_boundary_at(
            &mut self,
            kind: RealtimeWebSocketKind,
            frame: &[u8],
            now: Instant,
        ) {
            self.observe_provider_frame_at(kind, frame, now, &mut RealtimeUsage::default());
        }

        fn observe_provider_metadata(&mut self, kind: RealtimeWebSocketKind, frame: &[u8]) {
            self.observe_turn_boundary_at(kind, frame, Instant::now());
        }
    }

    impl RealtimeUsage {
        fn observe(&mut self, kind: RealtimeWebSocketKind, frame: &Bytes) {
            RealtimeStreamMetrics::new().observe_provider_frame_at(
                kind,
                frame,
                Instant::now(),
                self,
            );
        }
    }

    #[tokio::test]
    async fn realtime_usage_publishes_changed_cumulative_snapshots_before_finish() {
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
            let mut usage = RealtimeUsage {
                publisher: Some(super::UsagePublisher::spawn(observer.clone())),
                ..Default::default()
            };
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
            // A Live prompt of 25 includes 5 cached tokens.
            let totals = match kind {
                RealtimeWebSocketKind::Openai => [(10, 3), (20, 7)],
                RealtimeWebSocketKind::Gemini => [(10, 3), (30, 10)],
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                    unreachable!("token-reporting kinds only")
                }
            };
            for (index, (frame, expected)) in frames.into_iter().zip(totals).enumerate() {
                usage.observe(kind, &Bytes::copy_from_slice(frame));
                let LifecycleEvent::UsageObserved {
                    usage: snapshot, ..
                } = events.recv().await.expect("active snapshot before close")
                else {
                    panic!("expected only a usage observation");
                };
                assert_eq!((snapshot.input_tokens, snapshot.output_tokens), expected);
                if kind == RealtimeWebSocketKind::Gemini {
                    assert_eq!(snapshot.tool_use_prompt_tokens, Some([0, 9][index]));
                    assert_eq!(snapshot.thinking_tokens, [1, 3][index]);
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
            usage.observe(kind, &Bytes::from_static(br#"{"ignored":true}"#));
            if kind == RealtimeWebSocketKind::Gemini {
                usage.observe(
                    kind,
                    &Bytes::from_static(br#"{"usageMetadata":{"trafficType":"ON_DEMAND"}}"#),
                );
            }
            let usage = usage.settle().await;
            assert!(events.try_recv().is_err(), "these frames report no usage");
            let snapshot = usage.snapshot();
            assert_eq!((snapshot.input_tokens, snapshot.output_tokens), totals[1]);
            observer.finish();
            assert!(matches!(
                events.try_recv(),
                Ok(LifecycleEvent::RequestTerminated { .. })
            ));
        }
    }

    #[tokio::test]
    async fn a_failed_usage_publisher_is_recorded_and_keeps_the_usage() {
        let (observer, mut events) = timing_observer();
        let publisher = super::UsagePublisher::spawn(observer.clone());
        publisher.worker.abort();
        let mut usage = RealtimeUsage {
            publisher: Some(publisher),
            ..Default::default()
        };
        usage.observe(
            G,
            &Bytes::from_static(
                br#"{"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#,
            ),
        );
        let usage = usage.settle().await;
        timing_session(observer, 0).finish(
            usage,
            RealtimeStreamMetrics::new(),
            RealtimeWebSocketTermination::Completed,
            super::RealtimeWebSocketDiagnostics::default(),
        );
        let mut measured = None;
        let mut failures = 0;
        while let Ok(event) = events.try_recv() {
            match event {
                cc_lb_lifecycle::LifecycleEvent::StreamCompleted { result, .. } => {
                    let success = result.expect("completed");
                    assert!(success.usage_present);
                    measured = Some((success.usage.input_tokens, success.usage.output_tokens));
                }
                cc_lb_lifecycle::LifecycleEvent::RequestTerminated {
                    internal_errors, ..
                } => failures = internal_errors.len(),
                _ => {}
            }
        }
        assert_eq!(measured, Some((10, 2)));
        assert_eq!(failures, 1);
    }

    /// Frames recorded from Vertex, one per line, with the media removed.
    macro_rules! recorded {
        ($name:literal) => {
            include_str!(concat!("../tests/fixtures/gemini_live/", $name, ".jsonl"))
        };
    }

    fn replay(frames: &str) -> (RealtimeUsage, RealtimeStreamMetrics) {
        let mut usage = RealtimeUsage::default();
        let mut metrics = RealtimeStreamMetrics::new();
        for frame in frames.lines() {
            let now = Instant::now();
            metrics.observe_frame_at(frame.as_bytes(), now);
            metrics.observe_provider_frame_at(G, frame.as_bytes(), now, &mut usage);
        }
        (usage, metrics)
    }

    #[test]
    fn recorded_live_sessions_add_up() {
        use cc_lb_lifecycle::ModalityCounts;
        let counts = |text, audio| ModalityCounts {
            text,
            audio,
            ..Default::default()
        };
        for (name, frames, totals, input, output) in [
            (
                "3.5 transcribe",
                recorded!("transcribe-3.5-2turn"),
                (298, 28, 0),
                counts(None, Some(298)),
                counts(Some(28), None),
            ),
            (
                "transcribe 1",
                recorded!("transcribe-1-2turn"),
                (280, 28, 0),
                counts(None, Some(280)),
                counts(Some(28), None),
            ),
            (
                "4 translate",
                recorded!("translate-4"),
                (150, 150, 0),
                counts(None, Some(150)),
                counts(None, Some(150)),
            ),
            (
                "3.8 text",
                recorded!("live-3.8-text-3turn"),
                (218, 288, 101),
                counts(Some(46), Some(172)),
                counts(Some(14), Some(173)),
            ),
            (
                "3.8 audio",
                recorded!("live-3.8-audio-2turn"),
                (431, 209, 79),
                counts(Some(49), Some(382)),
                counts(Some(38), Some(92)),
            ),
        ] {
            let usage = replay(frames).0.snapshot();
            assert_eq!(
                (
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.thinking_tokens
                ),
                totals,
                "{name}"
            );
            let modalities = usage.modalities.expect(name);
            assert_eq!(
                (modalities.input, modalities.output),
                (input, output),
                "{name}"
            );
            let [slice] = usage.pricing_slices.as_slice() else {
                panic!("{name}: one tier and band need one slice");
            };
            assert_eq!(
                (
                    slice.input_tokens,
                    slice.output_tokens,
                    slice.thinking_tokens
                ),
                (totals.0, totals.1, Some(totals.2)),
                "{name}"
            );
            assert_eq!(slice.modalities, usage.modalities, "{name}");
        }
    }

    #[test]
    fn a_live_report_counts_one_output_field_and_keeps_zero() {
        let mut usage = RealtimeUsage::default();
        for (frame, expected) in [
            (
                r#"{"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":3,"responseTokenCount":3,"thoughtsTokenCount":2}}"#,
                (10, 5),
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":1,"responseTokenCount":4}}"#,
                (11, 9),
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":1,"candidatesTokenCount":0}}"#,
                (12, 9),
            ),
        ] {
            usage.observe(G, &Bytes::from_static(frame.as_bytes()));
            let totals = usage.snapshot();
            assert_eq!((totals.input_tokens, totals.output_tokens), expected);
        }
    }

    #[test]
    fn recorded_transcription_ends_with_a_committed_transcript() {
        for frames in [
            recorded!("transcribe-3.5-2turn"),
            recorded!("transcribe-1-2turn"),
        ] {
            assert_eq!(replay(frames).1.turn_complete(), Some(true));
            // Cut before the second transcript is committed.
            let cut = frames
                .rfind(r#"{"serverContent":{"inputTranscription""#)
                .unwrap();
            assert_eq!(replay(&frames[..cut]).1.turn_complete(), Some(false));
        }
    }

    #[test]
    fn live_turn_state_follows_input_output_and_status() {
        const TURN_DONE: &str = r#"{"serverContent":{"turnComplete":true}}"#;
        const MODEL: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]}}}"#;
        const LATE: &str = r#"{"serverContent":{"inputTranscription":{"text":"hello"}}}"#;
        const INTERRUPTED: &str = r#"{"serverContent":{"interrupted":true}}"#;
        const GENERATED: &str = r#"{"serverContent":{"generationComplete":true}}"#;
        const CLIENT_TURN: &str = r#"{"clientContent":{"turns":[],"turnComplete":true}}"#;
        const CLIENT_TEXT: &str = r#"{"realtimeInput":{"text":"hi"}}"#;
        const TOOL_CALL: &str = r#"{"toolCall":{"functionCalls":[]}}"#;
        const TOOL_RESULT: &str =
            r#"{"toolResponse":{"functionResponses":[{"name":"f","response":{}}]}}"#;
        const BUSY: &str =
            r#"{"serverContent":{"turnComplete":true,"interactionStatus":"IN_PROGRESS"}}"#;
        const IDLE: &str = r#"{"serverContent":{"turnComplete":true,"interactionStatus":"IDLE"}}"#;
        for (frames, expected) in [
            (vec![MODEL, TURN_DONE], Some(true)),
            (vec![MODEL, GENERATED], Some(false)),
            (vec![MODEL, BUSY], Some(false)),
            (vec![MODEL, BUSY, MODEL, IDLE], Some(true)),
            // A late transcript is not a new turn.
            (vec![MODEL, TURN_DONE, LATE], Some(true)),
            // Transcripts and `generationComplete` have no fixed order.
            (vec![SPEECH, GENERATED, LATE], Some(true)),
            (vec![MODEL, TURN_DONE, SPEECH], Some(false)),
            (vec![MODEL, TURN_DONE, SPEECH, SPEECH_END], Some(false)),
            // The end of an interrupted turn does not answer the new input.
            (vec![MODEL, SPEECH, INTERRUPTED, TURN_DONE], Some(false)),
            (
                vec![MODEL, SPEECH, INTERRUPTED, TURN_DONE, MODEL, TURN_DONE],
                Some(true),
            ),
            (vec![MODEL, TURN_DONE, CLIENT_TURN], Some(false)),
            (vec![MODEL, TURN_DONE, CLIENT_TEXT], Some(false)),
            // A model may answer with an empty turn.
            (vec![CLIENT_TURN, TURN_DONE], Some(true)),
            (vec![TOOL_CALL], Some(false)),
            (vec![TOOL_CALL, TOOL_RESULT, TURN_DONE], Some(true)),
            (vec![SETUP.2, AUDIO], None),
        ] {
            let mut metrics = RealtimeStreamMetrics::new();
            for frame in &frames {
                let from_client = ["{\"client", "{\"realtime", "{\"toolResponse"]
                    .iter()
                    .any(|prefix| frame.starts_with(prefix));
                if from_client {
                    metrics.observe_client_frame_at(
                        G,
                        frame.as_bytes(),
                        Instant::now(),
                        &RealtimeUsage::default(),
                    );
                } else {
                    metrics.observe_turn_boundary_at(G, frame.as_bytes(), Instant::now());
                }
            }
            assert_eq!(metrics.turn_complete(), expected, "{frames:?}");
        }
    }

    fn live_session(
        observer: crate::terminal_observer::LifecycleContext,
    ) -> super::RealtimeWebSocketSession {
        super::RealtimeWebSocketSession {
            kind: RealtimeWebSocketKind::Gemini,
            upstream_kind: cc_lb_storage_api::upstream::UpstreamKind::VertexCredential,
            upstream: cc_lb_domain::Upstream::GeminiDirect { base_url: None },
            ..timing_session(observer, 0)
        }
    }

    /// The recorded result, status and end reason of a finished Live session.
    fn finish_live(
        frames: &str,
        continuous_output: bool,
        termination: RealtimeWebSocketTermination,
        close: Option<u16>,
    ) -> (bool, u16, TerminationReason) {
        let (observer, mut events) = timing_observer();
        let (usage, metrics) = replay(frames);
        let mut diagnostics = super::RealtimeWebSocketDiagnostics::default();
        if let Some(code) = close {
            diagnostics = diagnostics.with_close(code, "closed");
        }
        let mut session = live_session(observer);
        session.continuous_output = continuous_output;
        session.finish(usage, metrics, termination, diagnostics);
        let mut completed = None;
        while let Ok(event) = events.try_recv() {
            match event {
                cc_lb_lifecycle::LifecycleEvent::StreamCompleted { result, .. } => {
                    completed = Some(result.is_ok());
                }
                cc_lb_lifecycle::LifecycleEvent::RequestTerminated {
                    client_status,
                    reason,
                    ..
                } => {
                    return (completed.expect("stream result"), client_status, reason);
                }
                _ => {}
            }
        }
        panic!("no terminal event");
    }

    #[test]
    fn early_client_close_is_explained_without_blaming_the_provider() {
        use RealtimeWebSocketTermination::{DownstreamCancelled, DownstreamClosed, ProviderClosed};
        const INTERIM: &str = r#"{"serverContent":{"interimInputTranscription":{"text":"Hi"}}}"#;
        const SETUP: &str = r#"{"setupComplete":{}}"#;
        const NEXT: &str = concat!(
            r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]},"turnComplete":true}}"#,
            "\n",
            r#"{"serverContent":{"modelTurn":{"parts":[{"text":"more"}]}}}"#
        );
        let close = |code, reason: &str| {
            super::RealtimeWebSocketDiagnostics::default().with_close(code, reason)
        };
        let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        for (frames, termination, diagnostics, expected) in [
            (
                INTERIM,
                DownstreamClosed,
                close(1000, ""),
                "The client closed the session before the last transcript was final (close code 1000).",
            ),
            (
                NEXT,
                DownstreamCancelled,
                close(1001, "bye"),
                "The client closed the session before the last turn finished (close code 1001: bye).",
            ),
            (
                SETUP,
                DownstreamCancelled,
                super::RealtimeWebSocketDiagnostics::default().with_relay_error(&reset),
                "The client disconnected before the first turn finished: ",
            ),
            (
                r#"{"serverContent":{"turnComplete":true}}"#,
                DownstreamCancelled,
                close(1001, ""),
                "The client closed the session while it was idle (close code 1001).",
            ),
            // `session.close()` of the JavaScript Gemini SDK sends no code.
            (
                INTERIM,
                DownstreamClosed,
                super::RealtimeWebSocketDiagnostics::default(),
                "The client closed the session before the last transcript was final.",
            ),
            // A forced shutdown has no close from the client to explain.
            (
                INTERIM,
                DownstreamCancelled,
                super::RealtimeWebSocketDiagnostics::default(),
                "realtime WebSocket stream ended before completion",
            ),
            (
                INTERIM,
                ProviderClosed,
                close(1011, "internal"),
                "websocket close code=1011 reason=internal",
            ),
        ] {
            let (observer, mut events) = timing_observer();
            let (usage, metrics) = replay(frames);
            live_session(observer).finish(usage, metrics, termination, diagnostics);
            let message = std::iter::from_fn(|| events.try_recv().ok())
                .find_map(|event| match event {
                    cc_lb_lifecycle::LifecycleEvent::StreamCompleted { result, .. } => {
                        Some(result.expect_err("unfinished session").error_message)
                    }
                    _ => None,
                })
                .expect("stream result");
            assert!(message.starts_with(expected), "{message} != {expected}");
        }
    }

    #[test]
    fn live_sessions_end_by_state_and_close_code() {
        use RealtimeWebSocketTermination::{
            DownstreamCancelled, DownstreamClosed, ProviderClosed, ProxyRelayError,
        };
        let transcribe = recorded!("transcribe-3.5-2turn");
        let translate = recorded!("translate-4");
        let turns = recorded!("live-3.8-text-3turn");
        for (frames, continuous) in [(transcribe, false), (translate, true), (turns, false)] {
            for (termination, close) in [(DownstreamClosed, 1000), (ProviderClosed, 1000)] {
                assert_eq!(
                    finish_live(frames, continuous, termination, Some(close)),
                    (true, 101, TerminationReason::Success)
                );
            }
            assert_eq!(
                finish_live(frames, continuous, ProviderClosed, Some(1001)).0,
                !continuous
            );
            // An earlier completed turn does not hide a failed close.
            for close in [Some(1007), Some(1008), Some(1011), None] {
                let (completed, status, reason) =
                    finish_live(frames, continuous, ProviderClosed, close);
                assert_eq!((completed, status), (false, 101), "{close:?}");
                assert_eq!(
                    reason,
                    TerminationReason::ErrorCode(
                        crate::terminal_observer::error_codes::UPSTREAM_STREAM_ERROR.to_owned()
                    ),
                    "{close:?}"
                );
            }
            for termination in [DownstreamCancelled, ProxyRelayError] {
                assert!(!finish_live(frames, continuous, termination, None).0);
            }
        }
        // Translation has no turns, but an explicit unfinished state counts.
        const CUT: &str = r#"{"serverContent":{"interrupted":true}}"#;
        const BUSY: &str = r#"{"serverContent":{"interactionStatus":"IN_PROGRESS"}}"#;
        const IDLE: &str = r#"{"serverContent":{"interactionStatus":"IDLE"}}"#;
        const OUTPUT: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]}}}"#;
        for (tail, expected) in [
            (vec![CUT], false),
            (vec![CUT, OUTPUT], true),
            (vec![BUSY], false),
            (vec![BUSY, OUTPUT], false),
            (vec![BUSY, OUTPUT, IDLE], true),
        ] {
            let frames = format!("{}\n{}", translate.trim_end(), tail.join("\n"));
            assert_eq!(
                finish_live(&frames, true, DownstreamClosed, Some(1000)).0,
                expected,
                "{tail:?}"
            );
        }
        // So does a request that the client made and nothing answered.
        const TEXT: &str = r#"{"realtimeInput":{"text":"hi"}}"#;
        const START: &str = r#"{"realtimeInput":{"activityStart":{}}}"#;
        const END: &str = r#"{"realtimeInput":{"activityEnd":{}}}"#;
        for (tail, expected) in [
            (vec![(true, TEXT)], false),
            (vec![(true, START)], false),
            (vec![(true, START), (true, END)], false),
            (vec![(true, TEXT), (false, OUTPUT)], true),
            // The normal end of a manually marked speech.
            (vec![(true, START), (false, OUTPUT), (true, END)], true),
            // Streamed audio and detected speech need no answer.
            (vec![(true, AUDIO)], true),
            (vec![(false, SPEECH)], true),
        ] {
            let (observer, mut events) = timing_observer();
            let (mut usage, mut metrics) = replay(translate);
            for (from_client, frame) in &tail {
                let now = Instant::now();
                if *from_client {
                    metrics.observe_client_frame_at(G, frame.as_bytes(), now, &usage);
                } else {
                    metrics.observe_provider_frame_at(G, frame.as_bytes(), now, &mut usage);
                }
            }
            let mut session = live_session(observer);
            session.continuous_output = true;
            session.finish(
                usage,
                metrics,
                DownstreamClosed,
                super::RealtimeWebSocketDiagnostics::default().with_close(1000, "closed"),
            );
            let completed = std::iter::from_fn(|| events.try_recv().ok())
                .find_map(|event| match event {
                    cc_lb_lifecycle::LifecycleEvent::StreamCompleted { result, .. } => {
                        Some(result.is_ok())
                    }
                    _ => None,
                })
                .expect("stream result");
            assert_eq!(completed, expected, "{tail:?}");
        }
        // A translation session that produced nothing did no work.
        assert!(!finish_live(SETUP.2, true, DownstreamClosed, Some(1000)).0);
        // Conversational output without the end of its turn stays unfinished.
        assert!(!finish_live(translate, false, DownstreamClosed, Some(1000)).0);
    }

    #[test]
    fn a_failed_live_handshake_keeps_the_upgrade_status() {
        let (observer, mut events) = timing_observer();
        live_session(observer).finish_handshake(StatusCode::SERVICE_UNAVAILABLE);
        while let Ok(event) = events.try_recv() {
            if let cc_lb_lifecycle::LifecycleEvent::RequestTerminated {
                client_status,
                reason,
                internal_errors,
                ..
            } = event
            {
                assert_eq!(client_status, 101);
                assert_eq!(
                    reason,
                    TerminationReason::ErrorCode("upstream_5xx".to_owned())
                );
                assert!(
                    internal_errors[0]
                        .message
                        .as_deref()
                        .is_some_and(|message| message.contains("503"))
                );
                return;
            }
        }
        panic!("no terminal event");
    }

    #[test]
    fn any_refused_live_handshake_is_an_upstream_failure() {
        for status in [StatusCode::OK, StatusCode::FOUND] {
            let (observer, mut events) = timing_observer();
            live_session(observer).finish_handshake(status);
            let (client_status, reason, errors) = std::iter::from_fn(|| events.try_recv().ok())
                .find_map(|event| match event {
                    cc_lb_lifecycle::LifecycleEvent::RequestTerminated {
                        client_status,
                        reason,
                        internal_errors,
                        ..
                    } => Some((client_status, reason, internal_errors)),
                    _ => None,
                })
                .expect("terminal event");
            assert_eq!(client_status, 101, "{status}");
            assert_eq!(
                reason,
                TerminationReason::ErrorCode("upstream_dispatch_failed".to_owned())
            );
            let message = errors[0].message.as_deref().expect("provider status kept");
            assert!(message.contains(status.as_str()), "{message}");
        }
    }

    #[test]
    fn live_search_before_the_first_output_belongs_to_the_new_turn() {
        const USED: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]},"turnComplete":true},"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#;
        const QUERIES: &str =
            r#"{"serverContent":{"groundingMetadata":{"webSearchQueries":["a","b"]}}}"#;
        let frames = |middle: &str| [QUERIES, USED, middle, QUERIES, QUERIES, USED].join("\n");
        let searched = |usage: RealtimeUsage| {
            let tools = usage.snapshot().server_side_tool_usage.unwrap();
            (tools["web_search"], tools["google_search_grounded_turns"])
        };
        assert_eq!(searched(replay(&frames(SPEECH)).0), (4, 2));

        // The client's own turn marks the boundary as well.
        let (mut usage, mut metrics) = replay(&[QUERIES, USED].join("\n"));
        let now = Instant::now();
        metrics.observe_client_frame_at(
            G,
            br#"{"clientContent":{"turns":[],"turnComplete":true}}"#,
            now,
            &usage,
        );
        for frame in [QUERIES, USED] {
            metrics.observe_provider_frame_at(G, frame.as_bytes(), now, &mut usage);
        }
        assert_eq!(searched(usage), (4, 2));

        // Without new input, repeated metadata still describes the ended turn.
        assert_eq!(searched(replay(&frames(SPEECH_END)).0), (2, 1));
    }

    #[tokio::test]
    async fn live_search_joins_the_slice_of_its_own_turn() {
        // The tiers put the two turns into two slices.
        const FIRST: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]},"turnComplete":true},"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2,"serviceTier":"standard"}}"#;
        const SECOND: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]},"turnComplete":true},"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2,"serviceTier":"priority"}}"#;
        const QUERIES: &str =
            r#"{"serverContent":{"groundingMetadata":{"webSearchQueries":["a","b"]}}}"#;
        // Grounding, the end of the turn and its usage in one frame.
        const ALL: &str = r#"{"serverContent":{"groundingMetadata":{"webSearchQueries":["a","b"]},"turnComplete":true},"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2,"serviceTier":"priority"}}"#;
        let slices = |usage: &RealtimeUsage| {
            let snapshot = usage.snapshot();
            let searches: Vec<_> = snapshot
                .pricing_slices
                .iter()
                .map(|slice| {
                    let tools = slice.server_side_tool_usage.as_ref();
                    (
                        slice.input_tokens,
                        tools.map_or(0, |tools| tools["web_search"]),
                    )
                })
                .collect();
            let total = snapshot
                .server_side_tool_usage
                .map_or(0, |tools| tools["web_search"]);
            (total, searches)
        };
        let run = |frames: &[&str]| replay(&frames.join("\n")).0;

        let waiting = run(&[QUERIES, FIRST, SPEECH, QUERIES]);
        assert_eq!(slices(&waiting), (2, vec![(10, 2)]));
        let own = run(&[QUERIES, FIRST, SPEECH, QUERIES, SECOND]);
        assert_eq!(slices(&own), (4, vec![(10, 2), (10, 2)]));
        let combined = run(&[QUERIES, FIRST, SPEECH, ALL]);
        assert_eq!(slices(&combined), (4, vec![(10, 2), (10, 2)]));

        // The session, or the turn, ended without a usage report.
        let ended = waiting.settle().await;
        assert_eq!(slices(&ended), (4, vec![(10, 2), (0, 2)]));
        let turn_done = r#"{"serverContent":{"turnComplete":true}}"#;
        let skipped = run(&[QUERIES, FIRST, SPEECH, QUERIES, turn_done, SPEECH, SECOND]);
        assert_eq!(slices(&skipped), (4, vec![(10, 2), (0, 2), (10, 0)]));
        let only_search = run(&[QUERIES]).settle().await;
        assert_eq!(slices(&only_search), (2, vec![(0, 2)]));
    }

    #[test]
    fn live_search_evidence_is_bounded_and_marks_overflow() {
        let mut usage = RealtimeUsage::default();
        for query in 0..10_000 {
            let frame = format!(
                r#"{{"serverContent":{{"groundingMetadata":{{"webSearchQueries":["q{query}"]}}}}}}"#
            );
            usage.observe(G, &Bytes::from(frame.into_bytes()));
            assert!(
                usage.search.turn.gemini_search_query_digests.len()
                    <= super::MAX_TURN_SEARCH_QUERIES
            );
        }
        usage.observe(
            G,
            &Bytes::from_static(
                br#"{"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#,
            ),
        );
        let snapshot = usage.snapshot();
        let tools = snapshot.server_side_tool_usage.unwrap();
        assert!(tools["web_search"] > super::MAX_TURN_SEARCH_QUERIES as u64);
        assert_eq!(tools["google_search_grounded_request"], 1);
        assert_eq!(tools["google_search_grounded_turns"], 1);
        assert_eq!(
            snapshot.pricing_slices[0].server_side_tool_usage,
            Some(tools)
        );
    }

    #[tokio::test]
    async fn active_live_usage_carries_the_first_output_time() {
        // The session keeps its observer, so nothing ends the request here.
        let (observer, mut events) = timing_observer();
        let mut usage = RealtimeUsage {
            publisher: Some(super::UsagePublisher::spawn(observer.clone())),
            ..Default::default()
        };
        let mut metrics = RealtimeStreamMetrics::new();
        let at = |ms| metrics.started + Duration::from_millis(ms);
        let times = [at(50), at(200), at(300)];
        metrics.observe_client_frame_at(G, AUDIO.as_bytes(), times[0], &RealtimeUsage::default());
        for (now, frame) in [
            (
                times[1],
                r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]}}}"#,
            ),
            (
                times[2],
                r#"{"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#,
            ),
        ] {
            metrics.observe_provider_frame_at(G, frame.as_bytes(), now, &mut usage);
        }
        let _usage = usage.settle().await;
        // One event: output without a usage report must not look like zero usage.
        let cc_lb_lifecycle::LifecycleEvent::UsageObserved { usage, .. } =
            events.try_recv().expect("active usage")
        else {
            panic!("expected active usage first");
        };
        assert_eq!((usage.input_tokens, usage.output_tokens), (10, 2));
        assert_eq!(usage.first_meaningful_output_ms, Some(150));
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn first_output_after_a_usage_report_is_published_once() {
        const USED: &str = r#"{"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#;
        const OUTPUT: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]}}}"#;
        let (observer, mut events) = timing_observer();
        let mut usage = RealtimeUsage {
            publisher: Some(super::UsagePublisher::spawn(observer.clone())),
            ..Default::default()
        };
        let mut metrics = RealtimeStreamMetrics::new();
        let started = metrics.started;
        for (ms, frame) in [(100, USED), (200, OUTPUT), (300, OUTPUT)] {
            let now = started + Duration::from_millis(ms);
            metrics.observe_provider_frame_at(G, frame.as_bytes(), now, &mut usage);
            // Let the publisher handle each frame before the next one.
            tokio::task::yield_now().await;
        }
        let _usage = usage.settle().await;
        let published: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .map(|event| match event {
                cc_lb_lifecycle::LifecycleEvent::UsageObserved { usage, .. } => {
                    (usage.input_tokens, usage.first_meaningful_output_ms)
                }
                other => panic!("unexpected event {other:?}"),
            })
            .collect();
        assert_eq!(published, [(10, None), (10, Some(200))]);
    }

    #[test]
    fn live_search_turns_end_by_explicit_status() {
        const USED: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]}},"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#;
        const QUERIES: &str =
            r#"{"serverContent":{"groundingMetadata":{"webSearchQueries":["a","b"]}}}"#;
        for (end, expected) in [
            (r#"{"serverContent":{"interactionStatus":"IDLE"}}"#, 4),
            (r#"{"serverContent":{"turnComplete":true}}"#, 4),
            // The provider still works on the same turn.
            (
                r#"{"serverContent":{"turnComplete":true,"interactionStatus":"IN_PROGRESS"}}"#,
                2,
            ),
        ] {
            let frames = [QUERIES, USED, end, SPEECH, QUERIES, USED].join("\n");
            let tools = replay(&frames).0.snapshot().server_side_tool_usage.unwrap();
            assert_eq!(tools["web_search"], expected, "{end}");
        }
    }

    #[test]
    fn first_meaningful_output_is_separate_from_the_first_frame() {
        let measure = |frames: &[(u64, bool, &str)]| {
            let mut metrics = RealtimeStreamMetrics::new();
            let started = metrics.started;
            let at = |ms| started + Duration::from_millis(ms);
            for (ms, from_client, frame) in frames {
                if *from_client {
                    metrics.observe_client_frame_at(
                        G,
                        frame.as_bytes(),
                        at(*ms),
                        &RealtimeUsage::default(),
                    );
                } else {
                    metrics.observe_frame_at(frame.as_bytes(), at(*ms));
                    metrics.observe_turn_boundary_at(G, frame.as_bytes(), at(*ms));
                }
            }
            (
                metrics.latency_at(101, at(1_000)).stream_first_output_ms,
                metrics.first_meaningful_output_ms(),
            )
        };
        let setup = (20, false, SETUP.2);
        let audio_in = (50, true, AUDIO);
        let empty = (
            60,
            false,
            r#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"mimeType":"audio/pcm","data":""}}]}}}"#,
        );
        let thought = (
            70,
            false,
            r#"{"serverContent":{"modelTurn":{"parts":[{"text":"plan","thought":true}]}}}"#,
        );
        let heard = (
            100,
            false,
            r#"{"serverContent":{"inputTranscription":{"text":"hi"}}}"#,
        );
        let interim = (
            110,
            false,
            r#"{"serverContent":{"interimInputTranscription":{"text":"h"}}}"#,
        );
        let speech = (
            200,
            false,
            r#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"mimeType":"audio/pcm","data":"AAAA"}}]}}}"#,
        );
        assert_eq!(measure(&[setup, audio_in]), (Some(0), None));
        assert_eq!(
            measure(&[setup, audio_in, empty, thought, heard, speech]),
            (Some(0), Some(150))
        );
        // The user's own words are not output of a conversational model.
        assert_eq!(measure(&[setup, audio_in, heard]), (Some(0), None));
        assert_eq!(measure(&[setup, audio_in, interim]), (Some(0), Some(60)));
        assert_eq!(measure(&[setup, speech]), (Some(0), Some(200)));
    }

    #[test]
    fn live_search_counts_once_per_turn() {
        let mut usage = RealtimeUsage::default();
        let mut observe = |frame: &str| {
            usage.observe(G, &Bytes::copy_from_slice(frame.as_bytes()));
            usage.snapshot()
        };
        let tools = |entries: &[(&str, u64)]| {
            Some(
                entries
                    .iter()
                    .map(|(name, count)| ((*name).to_owned(), *count))
                    .collect::<std::collections::BTreeMap<_, _>>(),
            )
        };
        const MODEL: &str = r#"{"serverContent":{"modelTurn":{"parts":[{"text":"hi"}]}}}"#;
        const USED: &str = r#"{"serverContent":{"turnComplete":true},"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}"#;
        const QUERIES: &str =
            r#"{"serverContent":{"groundingMetadata":{"webSearchQueries":["a","b"]}}}"#;
        const SOURCES: &str =
            r#"{"serverContent":{"groundingMetadata":{"groundingChunks":[{"web":{"uri":"x"}}]}}}"#;

        observe(MODEL);
        assert_eq!(observe(QUERIES).server_side_tool_usage, None);
        observe(QUERIES);
        let first = observe(USED);
        assert_eq!(
            first.server_side_tool_usage,
            tools(&[("web_search", 2), ("google_search_grounded_turns", 1)])
        );
        assert_eq!(
            observe(QUERIES).server_side_tool_usage,
            first.server_side_tool_usage,
            "metadata repeated after the turn is not a new search"
        );
        // The same queries in a later turn are billed again.
        observe(MODEL);
        observe(USED);
        assert_eq!(
            observe(QUERIES).server_side_tool_usage,
            tools(&[("web_search", 4), ("google_search_grounded_turns", 2)])
        );
        observe(MODEL);
        observe(SOURCES);
        let last = observe(USED);
        let expected = tools(&[
            ("web_search", 4),
            ("google_search_grounded_turns", 3),
            ("google_search_grounded_request", 1),
        ]);
        assert_eq!(last.server_side_tool_usage, expected);
        assert_eq!(last.pricing_slices[0].server_side_tool_usage, expected);
    }

    #[test]
    fn live_slices_stay_bounded_and_price_each_turn_in_its_band() {
        use cc_lb_pricing::{
            CatalogSnapshot, CatalogStatus, PricingContext, PricingStatus, ThresholdBand,
            ThresholdRate, UsdPerMillion,
        };
        let _guard = DIRECT_PRICING_LOCK.blocking_lock();
        const MODEL: &str = "ws-gemini-banded";
        let mut catalog = CatalogSnapshot::empty_cost_disabled();
        catalog.status = CatalogStatus::Ok;
        catalog.models.insert(
            MODEL.to_owned(),
            cc_lb_pricing::Pricing {
                model: MODEL.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(1),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: Default::default(),
                native: None,
            },
        );
        let band = |input| ThresholdBand {
            default: ThresholdRate {
                input_per_million_usd: Some(UsdPerMillion::from_whole_usd(input)),
                ..Default::default()
            },
            ..Default::default()
        };
        catalog.above_tokens_rates.insert(
            MODEL.to_owned(),
            [(200_000, band(2)), (400_000, band(4))].into(),
        );
        cc_lb_pricing::global_catalog().install_snapshot(catalog);

        let context = PricingContext::Gemini;
        let price = |usage: &cc_lb_lifecycle::UsageSnapshot| {
            let cost = cc_lb_pricing::compute_usage_snapshot_cost_for_endpoint(
                MODEL, usage, true, context, false,
            );
            assert_eq!(cost.pricing_status, PricingStatus::Known);
            cost.total_micros
        };
        let mut usage = RealtimeUsage {
            totals: super::LiveTotals::new(MODEL.to_owned(), context),
            ..Default::default()
        };
        // One turn below, at and above each threshold, many times over.
        let turns = [
            (199_999, 199_999),
            (200_000, 200_000),
            (200_001, 400_002),
            (400_000, 800_000),
            (400_001, 1_600_004),
        ];
        let mut expected = 0;
        for round in 0..50 {
            for (prompt, micros) in turns {
                let frame = format!(
                    r#"{{"usageMetadata":{{"promptTokenCount":{prompt},"candidatesTokenCount":1}}}}"#
                );
                usage.observe(G, &Bytes::from(frame.into_bytes()));
                expected += micros + 10;
                assert_eq!(
                    price(&usage.snapshot()),
                    expected,
                    "round {round}, {prompt}"
                );
            }
        }
        let slices = usage.snapshot().pricing_slices;
        let mut contexts: Vec<_> = slices
            .iter()
            .map(|slice| slice.pricing_context_tokens.unwrap())
            .collect();
        contexts.sort_unstable();
        assert_eq!(contexts, [200_000, 400_000, 400_001]);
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
                // Gemini reports tool results beside the prompt, at its price.
                let tool = match kind {
                    RealtimeWebSocketKind::Gemini if !zero => 500,
                    _ => 0,
                };
                let expected = if model == known {
                    expected + 2 * tool
                } else {
                    expected
                };
                let tool = tool as u64;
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
                            "cachedContentTokenCount": if zero { 0 } else { 20_000 },
                            "toolUsePromptTokenCount": tool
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
                    .totals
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
                    owner_epoch: 0,
                    kind,
                    muse_credential: None,
                    muse_server_delegation: false,
                    upstream_kind: match kind {
                        RealtimeWebSocketKind::Openai => {
                            cc_lb_storage_api::upstream::UpstreamKind::OpenaiApiKey
                        }
                        RealtimeWebSocketKind::Gemini => {
                            cc_lb_storage_api::upstream::UpstreamKind::GeminiApiKey
                        }
                        RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                            unreachable!("token-reporting kinds only")
                        }
                    },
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
                    budget_plan: None,
                    readmission: None,
                    limit_engine: Some(fixture.engine.clone()),
                    model: model.to_owned(),
                    principal: cc_lb_domain::Principal {
                        id: DIRECT_PRINCIPAL.to_owned(),
                        kind: cc_lb_domain::PrincipalKind::InternalKey,
                    },
                    vertex_config: None,
                    vertex_regional_endpoint: false,
                    continuous_output: false,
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
                        if zero { 0 } else { 1_000 + tool },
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
        let counts = usage.totals.counts.unwrap();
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
        let counts = openai.totals.counts.unwrap();
        assert_eq!(counts.input_image_tokens, Some(12));
        assert_eq!(counts.output_image_tokens, Some(4));

        let mut gemini = RealtimeUsage::default();
        gemini.observe(
            RealtimeWebSocketKind::Gemini,
            &Bytes::from_static(
                br#"{"usageMetadata":{"promptTokenCount":100,"responseTokenCount":7,"modalityTokenCount":[{"modality":"IMAGE","tokenCount":12}]}}"#,
            ),
        );
        let counts = gemini.totals.counts.unwrap();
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
            .totals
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
        let counts = openai.totals.counts.unwrap();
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
        let counts = gemini.totals.counts.unwrap();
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
    fn realtime_usage_accounts_for_burst_beyond_relay_channel_capacity() {
        let mut usage = RealtimeUsage::default();
        let frame = Bytes::from_static(
            br#"{"type":"response.done","response":{"usage":{"input_tokens":1,"output_tokens":1}}}"#,
        );
        for _ in 0..64 {
            usage.observe(RealtimeWebSocketKind::Openai, &frame);
        }
        let counts = usage.totals.counts.expect("usage should be present");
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
            owner_epoch: 0,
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
            budget_plan: None,
            readmission: None,
            limit_engine: None,
            model: "gpt-realtime".to_owned(),
            principal: cc_lb_domain::Principal {
                id: DIRECT_PRINCIPAL.to_owned(),
                kind: cc_lb_domain::PrincipalKind::InternalKey,
            },
            vertex_config: None,
            vertex_regional_endpoint: false,
            continuous_output: false,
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

    #[tokio::test]
    async fn openai_response_done_completion_depends_on_response_status_and_preserves_usage() {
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

            // Usage tokens are still recorded when present.
            let bus = Arc::new(InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let clock: ClockHandle = Arc::new(SystemClock);
            let observer = crate::terminal_observer::LifecycleContext::new(
                "response-done-status".to_owned(),
                bus,
                &clock,
            );
            observer.mark_authn_reached();
            let mut usage = RealtimeUsage {
                publisher: Some(super::UsagePublisher::spawn(observer)),
                ..Default::default()
            };
            usage.observe(
                RealtimeWebSocketKind::Openai,
                &Bytes::from(frame_without_usage.into_bytes()),
            );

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
            let usage = usage.settle().await;
            let counts = usage
                .totals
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
        assert_eq!(audio_seconds(&completed), Some(30.0));

        let mut failed_late = observe(&[transcript, progress]);
        failed_late.settle_muse(&metrics, now, true);
        assert_eq!(audio_seconds(&failed_late), Some(30.0));

        let mut failed_early = observe(&[progress]);
        failed_early.settle_muse(&metrics, now, true);
        assert_eq!(audio_seconds(&failed_early), Some(0.0));

        let mut unreported = RealtimeUsage::default();
        unreported.settle_muse(&metrics, now, true);
        assert!(
            unreported.totals.counts.is_none(),
            "unreported audio is not zero"
        );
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
            let mut usage = RealtimeUsage {
                muse_server_delegation: server_delegation,
                ..Default::default()
            };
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
            rejected.totals.counts.is_none(),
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
                metrics.observe_client_frame_at(
                    kind,
                    frame.as_bytes(),
                    at(*ms),
                    &RealtimeUsage::default(),
                );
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

    /// Provider frames of a transcription session, as captured from OpenAI.
    const STT_CREATED: &str = r#"{"type":"session.created","session":{"type":"transcription","id":"sess_1","audio":{"input":{"transcription":null}}}}"#;

    fn stt_model(kind: &str, model: &str) -> String {
        format!(
            r#"{{"type":"session.updated","session":{{"type":"{kind}","audio":{{"input":{{"transcription":{{"model":"{model}"}}}}}}}}}}"#
        )
    }

    fn stt_commit(item: &str) -> String {
        format!(r#"{{"type":"input_audio_buffer.committed","item_id":"{item}"}}"#)
    }

    fn stt_done(item: &str, seconds: f64) -> String {
        format!(
            r#"{{"type":"conversation.item.input_audio_transcription.completed","item_id":"{item}","transcript":"hi","usage":{{"type":"duration","seconds":{seconds}}}}}"#
        )
    }

    fn stt_failed(item: &str) -> String {
        format!(
            r#"{{"type":"conversation.item.input_audio_transcription.failed","item_id":"{item}","error":{{}}}}"#
        )
    }

    fn observe_openai_frames(frames: &[String]) -> (RealtimeStreamMetrics, RealtimeUsage) {
        let mut metrics = RealtimeStreamMetrics::new();
        let mut usage = RealtimeUsage::default();
        for frame in frames {
            metrics.observe_provider_frame_at(O, frame.as_bytes(), Instant::now(), &mut usage);
        }
        (metrics, usage)
    }

    fn slice_seconds(usage: &RealtimeUsage) -> Vec<(Option<String>, Option<f64>)> {
        usage
            .snapshot()
            .pricing_slices
            .into_iter()
            .map(|slice| {
                let seconds = slice.media_usage.and_then(|media| media.audio_seconds);
                (slice.model, seconds)
            })
            .collect()
    }

    #[test]
    fn transcription_turns_add_up_and_complete_the_session() {
        let mut frames = vec![
            STT_CREATED.to_owned(),
            stt_model("transcription", "gpt-live-transcribe"),
        ];
        let (metrics, usage) = observe_openai_frames(&frames);
        assert_eq!(metrics.turn_complete(), None);
        assert!(!usage.snapshot().media_usage.is_some());

        frames.extend([stt_commit("a"), stt_done("a", 4.0), stt_commit("b")]);
        let (metrics, _) = observe_openai_frames(&frames);
        assert_eq!(metrics.turn_complete(), Some(false), "b is still owed");

        frames.push(stt_done("b", 3.5));
        let (metrics, usage) = observe_openai_frames(&frames);
        assert_eq!(metrics.turn_complete(), Some(true));
        assert_eq!(usage.resolved_model.as_deref(), Some("gpt-live-transcribe"));
        assert_eq!(
            usage.snapshot().media_usage.unwrap().audio_seconds,
            Some(7.5)
        );
        assert_eq!(
            slice_seconds(&usage),
            [(Some("gpt-live-transcribe".to_owned()), Some(7.5))]
        );

        frames.extend([stt_commit("c"), stt_failed("c")]);
        let (metrics, usage) = observe_openai_frames(&frames);
        assert_eq!(metrics.turn_complete(), Some(false), "c has no transcript");
        assert_eq!(
            usage.snapshot().media_usage.unwrap().audio_seconds,
            Some(7.5)
        );
    }

    #[test]
    fn a_transcript_is_billed_to_the_model_its_audio_was_committed_under() {
        let (metrics, usage) = observe_openai_frames(&[
            STT_CREATED.to_owned(),
            stt_model("transcription", "x"),
            stt_commit("a"),
            stt_model("transcription", "y"),
            stt_commit("b"),
            stt_done("b", 2.0),
            stt_done("a", 5.0),
        ]);
        assert_eq!(metrics.turn_complete(), Some(true));
        assert_eq!(
            slice_seconds(&usage),
            [
                (Some("y".to_owned()), Some(2.0)),
                (Some("x".to_owned()), Some(5.0))
            ]
        );
    }

    #[test]
    fn audio_beyond_the_tracked_items_still_keeps_the_session_open() {
        let items: Vec<String> = (0..=super::MAX_PENDING_TRANSCRIPTIONS)
            .map(|item| item.to_string())
            .collect();
        let mut frames = vec![STT_CREATED.to_owned(), stt_model("transcription", "x")];
        frames.extend(items.iter().map(|item| stt_commit(item)));
        let (last, first) = items.split_last().unwrap();
        frames.extend(first.iter().map(|item| stt_done(item, 1.0)));
        assert_eq!(
            observe_openai_frames(&frames).0.turn_complete(),
            Some(false)
        );
        frames.push(stt_done(last, 1.0));
        let (metrics, usage) = observe_openai_frames(&frames);
        assert_eq!(metrics.turn_complete(), Some(true));
        assert_eq!(slice_seconds(&usage), [(Some("x".to_owned()), Some(257.0))]);
    }

    #[test]
    fn a_conversation_keeps_its_own_usage_beside_its_transcripts() {
        const DONE: &str = r#"{"type":"response.done","response":{"status":"completed","usage":{"input_tokens":10,"output_tokens":3}}}"#;
        let transcript = [stt_commit("a"), stt_done("a", 4.0)];
        let session = stt_model("realtime", "gpt-transcribe");
        for frames in [
            [
                vec![session.clone(), DONE.to_owned()],
                transcript.to_vec(),
                vec![DONE.to_owned()],
            ]
            .concat(),
            [
                vec![session.clone()],
                transcript.to_vec(),
                vec![DONE.to_owned(), DONE.to_owned()],
            ]
            .concat(),
        ] {
            let (metrics, usage) = observe_openai_frames(&frames);
            assert_eq!(metrics.turn_complete(), Some(true));
            assert_eq!(usage.resolved_model, None, "the conversation names the row");
            let snapshot = usage.snapshot();
            assert_eq!((snapshot.input_tokens, snapshot.output_tokens), (20, 6));
            assert_eq!(snapshot.pricing_slices.len(), 2);
            for slice in &snapshot.pricing_slices {
                let expected = if slice.model.is_none() {
                    (20, 6)
                } else {
                    (0, 0)
                };
                assert_eq!((slice.input_tokens, slice.output_tokens), expected);
            }
        }
        let (_, plain) = observe_openai_frames(&[DONE.to_owned()]);
        assert!(plain.snapshot().pricing_slices.is_empty());
    }

    #[test]
    fn token_billed_transcripts_keep_their_audio_split() {
        let (_, usage) = observe_openai_frames(&[
            stt_model("transcription", "gpt-4o-mini-transcribe"),
            stt_commit("a"),
            r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"a","transcript":"hi","usage":{"type":"tokens","total_tokens":58,"input_tokens":38,"input_token_details":{"text_tokens":1,"audio_tokens":37},"output_tokens":20}}"#.to_owned(),
        ]);
        let snapshot = usage.snapshot();
        assert_eq!((snapshot.input_tokens, snapshot.output_tokens), (38, 20));
        assert_eq!(snapshot.modalities.unwrap().input.audio, Some(37));
        assert_eq!(snapshot.media_usage, None);
        assert_eq!(
            snapshot.pricing_slices[0].modalities.unwrap().input.audio,
            Some(37)
        );
    }

    #[test]
    fn transcription_wait_runs_from_commit_to_transcript() {
        let updated = stt_model("transcription", "gpt-live-transcribe");
        let (commit, done) = (stt_commit("a"), stt_done("a", 4.0));
        let frames = [
            (0, false, STT_CREATED),
            (100, false, updated.as_str()),
            (4_000, false, commit.as_str()),
            (4_600, false, done.as_str()),
        ];
        assert_eq!(provider_wait(O, &frames, 9_000), Some(600.0));
    }
}
