//! Anthropic Messages API SSE usage parser, shared by the proxy lifecycle
//! and tests/fuzz/bench.
//!
//! Decodes streaming SSE events into [`UsageCounts`] with null-safe merge:
//! a field is overwritten only when the upstream event reports a present
//! AND non-null value. Absent or `null` fields preserve the prior cumulative
//! value, which matches Anthropic's contract that
//! `message_delta.usage.input_tokens` is optional.
//!
//! See `docs.anthropic.com/en/api/messages-streaming` for the event catalog
//! and `anthropic-sdk-typescript`/`MessageDeltaUsage` for the field schema.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::provider_capability::UsageShape;
pub(crate) use crate::sse_frame::ParsedSseFrame;
use crate::terminal_observer::UpstreamErrorCode;
use cc_lb_lifecycle::{MediaUsage, ModalityCounts, ModalityUsage};
use cc_lb_upstream::Signer;
use serde_json::Value;

const UPSTREAM_ERROR_MESSAGE_MAX_BYTES: usize = 1024;
/// Message bytes kept before the signer scrubs them: the store cap plus room
/// for the longest accepted credential (512 bytes), so a secret straddling
/// the cap is still whole when it is masked.
const UPSTREAM_ERROR_MESSAGE_COLLECT_BYTES: usize = UPSTREAM_ERROR_MESSAGE_MAX_BYTES + 512;
const UPSTREAM_ERROR_TYPE_MAX_BYTES: usize = 256;
/// Recorded for a failed interaction whose provider names no error.
const INTERACTION_FAILED: &str = "interaction_failed";
const TRUNCATION_MARKER: &str = "...";

/// Authority level for the currently recorded `service_tier`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ServiceTierSource {
    #[default]
    None,
    SentFallback,
    Envelope,
    Usage,
}

/// Merge policy controlling whether `"default"` behaves as a replaceable placeholder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ServiceTierMergePolicy {
    #[default]
    Standard,
    OpenaiOauth,
}

/// Cumulative token + extended usage state extracted from a single request's
/// SSE stream (or non-stream JSON body).
#[derive(Default, Debug, Clone, PartialEq)]
pub(crate) struct UsageCounts {
    /// Modality split of the counters below, when reported.
    pub(crate) modalities: Option<ModalityUsage>,
    /// Raw splits behind `modalities`, kept so counters that arrive in
    /// different frames can still be partitioned.
    pub(crate) reported_modalities: Option<ReportedModalities>,
    /// Progress-aware presence, including lossy thinking estimates.
    pub(crate) present: bool,
    /// Provider usage object presence, suitable for billing and reconciliation.
    pub(crate) billable_present: bool,
    // Internal parser marker: tracks a thinking progress frame even when its estimate is numerically zero.
    pub(crate) thinking_progress_present: bool,
    pub(crate) input_tokens: u64,
    pub(crate) gross_input_tokens: Option<u64>,
    /// A usage-only frame does not prove the generation finished.
    pub(crate) gemini_finished: bool,
    /// A complete native usage snapshot, distinct from a prompt-only frame.
    pub(crate) gemini_usage_reconciled: bool,
    pub(crate) gemini_partial_details: bool,
    pub(crate) input_includes_cached: bool,
    pub(crate) output_tokens: u64,
    pub(crate) cache_creation_input_tokens: u64,
    pub(crate) cache_creation_input_tokens_5m: u64,
    pub(crate) cache_creation_input_tokens_1h: u64,
    pub(crate) cache_creation_evidence: CacheTokenEvidence,
    pub(crate) cache_read_input_tokens: u64,
    /// Provider-native OpenAI cache writes, retained separately from
    /// Anthropic cache-creation buckets. `None` means the provider did not
    /// report the component; `Some(0)` is an explicit reported zero.
    pub(crate) cache_write_input_tokens: Option<u64>,
    pub(crate) cache_write_input_tokens_30m: Option<u64>,
    pub(crate) cache_write_input_tokens_12h: Option<u64>,
    pub(crate) cache_write_evidence: CacheTokenEvidence,
    /// Numeric input image-token details, when reported.
    pub(crate) input_image_tokens: Option<u64>,
    /// Numeric output image-token details, when reported.
    pub(crate) output_image_tokens: Option<u64>,
    pub(crate) cache_read_evidence: CacheTokenEvidence,
    pub(crate) thinking_tokens: u64,
    /// Gemini's cumulative prompt tokens attributed to tool use, when reported.
    ///
    /// This is disjoint from `input_tokens` and added for billing and rollups.
    pub(crate) tool_use_prompt_tokens: Option<u64>,
    /// Last Gemini candidates snapshot, kept separately from billable output
    /// so partial updates can retain it without adding cumulative counts.
    pub(crate) last_candidates_tokens: u64,
    pub(crate) service_tier: Option<String>,
    pub(crate) service_tier_source: ServiceTierSource,
    pub(crate) funding: Option<cc_lb_request_log::RequestFunding>,
    pub(crate) pricing_slices: Vec<cc_lb_lifecycle::UsagePricingSlice>,
    pub(crate) iterations: Option<Value>,
    /// Provider-reported total cost in 1e-10 USD ticks (xAI `usage.cost_in_usd_ticks`).
    pub(crate) provider_cost_usd_ticks: Option<u64>,
    /// Number of server-side tool invocations reported by xAI (`usage.num_server_side_tools_used`).
    pub(crate) num_server_side_tools_used: Option<u64>,
    /// Number of sources consulted by xAI server-side search (`usage.num_sources_used`).
    pub(crate) num_sources_used: Option<u64>,
    /// Per-tool server-side invocation counts (`server_side_tool_usage`).
    pub(crate) server_side_tool_usage: Option<BTreeMap<String, u64>>,
    /// A Gemini candidate carried audio bytes.
    pub(crate) gemini_audio_returned: bool,
    /// Usage billed in images, seconds, frames or queries (Muse).
    pub(crate) media_usage: Option<MediaUsage>,
    /// True when a Muse response continued stored history, whose tokens Meta
    /// leaves out of the reported input.
    pub(crate) input_history_unreported: bool,
    // Search metadata can repeat across candidates and SSE frames. Retain only
    // digests so query text is never exposed by usage observations or Debug.
    pub(crate) gemini_search_query_digests: BTreeSet<[u8; 32]>,
    /// True when usage came from an operation priced via provider ticks rather
    /// than catalog text token rates (such as xAI `/v1/images/generations`).
    pub(crate) prefer_provider_cost_when_zero_token: bool,
    /// Accumulator for the per-frame `delta.estimated_tokens` field surfaced by
    /// the beta `thinking-token-count-2026-05-13` header on
    /// `content_block_delta` events whose `delta.type == "thinking_delta"`.
    ///
    /// This is a delta (must be summed), and the value is documented as a
    /// **lossy estimate** — `message_delta.usage.output_tokens` /
    /// `usage.output_tokens_details.thinking_tokens` remain authoritative for
    /// billing. We track it purely to drive live-progress broadcasts; it does
    /// not make `billable_present` true.
    pub(crate) estimated_thinking_progress: u64,
}

/// One reported split and the aggregate it was reported against. A later frame
/// that moves the aggregate without a new split makes the old one unusable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ReportedSplit {
    total: u64,
    buckets: ModalityBuckets,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReportedModalities {
    /// Includes cached tokens, unlike `ModalityUsage::input`.
    prompt: ReportedSplit,
    cache: ReportedSplit,
    tool: ReportedSplit,
    output: ReportedSplit,
}

/// `ModalityCounts` in declaration order: text, audio, image, video, document.
type ModalityBuckets = [Option<u64>; 5];

/// Evidence from a complete cumulative cache-counter representation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CacheTokenEvidence {
    #[default]
    Unreported,
    Zero,
    Positive,
    Invalid,
}

impl CacheTokenEvidence {
    fn from_value(value: &Value) -> Self {
        match value.as_u64() {
            Some(0) => Self::Zero,
            Some(_) => Self::Positive,
            None => Self::Invalid,
        }
    }

    fn merge(&mut self, reported: Self) {
        // Missing/null SSE fields preserve earlier affirmative evidence.
        // A present malformed representation instead makes attribution unknown
        // until a later complete numeric snapshot replaces it.
        if reported != Self::Unreported {
            *self = reported;
        }
    }
}

impl UsageCounts {
    /// Whether authoritative provider usage is available for pricing and
    /// reconciliation. The fallback preserves existing internal constructors
    /// that predate `billable_present`; parser-created progress-only state
    /// carries `thinking_progress_present` and therefore remains non-billable.
    pub(crate) fn has_billable_usage(&self) -> bool {
        self.billable_present || (self.present && !self.thinking_progress_present)
    }

    /// Counts the request as one billed generation if it returned audio, for a
    /// model billed per request. The provider need not report token counts.
    pub(crate) fn bill_returned_audio(&mut self) {
        if self.gemini_audio_returned {
            self.media_usage.get_or_insert_default().audio_generations = Some(1);
            self.present = true;
            self.billable_present = true;
        }
    }

    pub(crate) fn has_affirmative_read_only_cache_usage(&self) -> bool {
        self.cache_read_evidence == CacheTokenEvidence::Positive
            && self.cache_creation_evidence == CacheTokenEvidence::Zero
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SseUsageUpdate {
    pub(crate) message_start_usage: bool,
    pub(crate) message_stop: bool,
}

/// Result of parsing an upstream-emitted `event: error` SSE frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UpstreamStreamError {
    pub(crate) error_type: Option<String>,
    pub(crate) error_message: Option<String>,
    pub(crate) upstream_error_code: Option<String>,
}

/// An upstream `stop_reason` that ends the response abnormally even though the
/// HTTP status is 200 (`refusal`, `model_context_window_exceeded`, or Gemini's
/// `SAFETY`). Normal reasons (`end_turn`, `max_tokens`, `stop_sequence`,
/// `tool_use`, `pause_turn`, `compaction`, and Gemini's `STOP` and
/// `MAX_TOKENS`) never produce this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AbnormalStop {
    pub(crate) stop_reason: String,
    pub(crate) category: Option<String>,
    pub(crate) explanation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BoundedErrorType(String);

impl BoundedErrorType {
    fn parse(value: &str) -> Option<Self> {
        (value.len() <= UPSTREAM_ERROR_TYPE_MAX_BYTES).then(|| Self(value.to_owned()))
    }

    fn into_string(self) -> String {
        self.0
    }
}

type BoundedErrorCode = BoundedErrorType;

/// Raw `error.message` text bounded to the collect window (not yet the store
/// cap); `.1` records that the source exceeded the window. The store cap is
/// applied only after the signer scrubbed the text, in [`Self::finish`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct BoundedErrorMessage(String, bool);

impl BoundedErrorMessage {
    fn parse(value: &str) -> Self {
        if value.len() <= UPSTREAM_ERROR_MESSAGE_COLLECT_BYTES {
            return Self(value.to_owned(), false);
        }
        let mut end = UPSTREAM_ERROR_MESSAGE_COLLECT_BYTES;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        Self(value.get(..end).unwrap_or(value).to_owned(), true)
    }

    /// Masks the signer's secret, then applies the store cap and marker.
    fn finish(self, signer: Option<&dyn Signer>) -> String {
        let Self(text, source_truncated) = self;
        let mut text = scrub_string(signer, text);
        if !source_truncated && text.len() <= UPSTREAM_ERROR_MESSAGE_MAX_BYTES {
            return text;
        }
        let mut end = text
            .len()
            .min(UPSTREAM_ERROR_MESSAGE_MAX_BYTES - TRUNCATION_MARKER.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str(TRUNCATION_MARKER);
        text
    }
}

/// Applies the signer's scrubber, reusing `text` when nothing matched.
fn scrub_string(signer: Option<&dyn Signer>, text: String) -> String {
    let Some(signer) = signer else {
        return text;
    };
    let scrubbed = match signer.scrub_secrets(&text) {
        Cow::Owned(scrubbed) => Some(scrubbed),
        Cow::Borrowed(_) => None,
    };
    scrubbed.unwrap_or(text)
}

/// A structured upstream error extracted from an HTTP error response body.
///
/// `error_type` is `error.type`, or `error.code` when the provider emits no
/// `type` (non-Anthropic gateways). `error_code` preserves the provider's
/// string `error.code` independently. `error_message` is `error.message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CanonicalUpstreamError {
    error_type: Option<BoundedErrorType>,
    error_code: Option<BoundedErrorCode>,
    error_message: Option<BoundedErrorMessage>,
    retry_after: Option<String>,
}

impl CanonicalUpstreamError {
    pub(crate) fn into_parts(
        self,
        signer: &dyn Signer,
    ) -> (Option<String>, Option<String>, Option<String>) {
        self.into_parts_with(Some(signer))
    }

    pub(crate) fn retry_after(&self) -> Option<&str> {
        self.retry_after.as_deref()
    }

    fn into_parts_with(
        self,
        signer: Option<&dyn Signer>,
    ) -> (Option<String>, Option<String>, Option<String>) {
        (
            self.error_type
                .map(|error_type| scrub_string(signer, error_type.into_string())),
            self.error_message.map(|message| message.finish(signer)),
            self.error_code
                .map(|error_code| scrub_string(signer, error_code.into_string())),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NonStreamObservation {
    pub(crate) usage: UsageCounts,
    pub(crate) canonical_error: Option<CanonicalUpstreamError>,
}

/// Merge usage carried by one parsed SSE event into `usage`. Returns flags
/// for which boundary events were observed (so callers can record timing).
#[cfg(test)]
pub(crate) fn accumulate_sse_usage(
    event: &ParsedSseFrame,
    usage: &mut UsageCounts,
) -> SseUsageUpdate {
    accumulate_sse_usage_inner(event, usage, None, ServiceTierMergePolicy::Standard)
}

#[cfg(test)]
pub(crate) fn accumulate_sse_usage_for_shape(
    event: &ParsedSseFrame,
    usage: &mut UsageCounts,
    shape: UsageShape,
) -> SseUsageUpdate {
    accumulate_sse_usage_for_shape_with_policy(
        event,
        usage,
        shape,
        ServiceTierMergePolicy::Standard,
    )
}

pub(crate) fn accumulate_sse_usage_for_shape_with_policy(
    event: &ParsedSseFrame,
    usage: &mut UsageCounts,
    shape: UsageShape,
    policy: ServiceTierMergePolicy,
) -> SseUsageUpdate {
    accumulate_sse_usage_inner(event, usage, Some(shape), policy)
}

pub(crate) fn accumulate_sse_usage_value_for_shape_with_policy(
    value: &Value,
    event_name: Option<&[u8]>,
    usage: &mut UsageCounts,
    shape: UsageShape,
    policy: ServiceTierMergePolicy,
) -> SseUsageUpdate {
    let mut update = SseUsageUpdate::default();
    accumulate_sse_usage_value(value, event_name, usage, &mut update, Some(shape), policy);
    update
}

fn accumulate_sse_usage_inner(
    event: &ParsedSseFrame,
    usage: &mut UsageCounts,
    shape: Option<UsageShape>,
    policy: ServiceTierMergePolicy,
) -> SseUsageUpdate {
    let mut update = SseUsageUpdate::default();
    if let Ok(Some(value)) = event.value() {
        accumulate_sse_usage_value(value, event.event_name(), usage, &mut update, shape, policy);
    }
    update
}

fn accumulate_sse_usage_value(
    value: &Value,
    event_name: Option<&[u8]>,
    usage: &mut UsageCounts,
    update: &mut SseUsageUpdate,
    shape: Option<UsageShape>,
    policy: ServiceTierMergePolicy,
) {
    let event_type = value
        .get("type")
        .and_then(Value::as_str)
        .or_else(|| event_name.and_then(|name| std::str::from_utf8(name).ok()));
    if event_type == Some("message_stop") {
        update.message_stop = true;
    }
    if event_type == Some("content_block_delta")
        && let Some(delta) = value.get("delta")
        && delta.get("type").and_then(Value::as_str) == Some("thinking_delta")
        && let Some(estimated) = delta.get("estimated_tokens").and_then(Value::as_u64)
    {
        usage.estimated_thinking_progress =
            usage.estimated_thinking_progress.saturating_add(estimated);
        usage.thinking_progress_present = true;
        usage.present = true;
    }
    if shape == Some(UsageShape::GeminiGenerateContent) {
        merge_gemini_candidates(usage, value);
    }
    if let Some(shape) = shape {
        merge_media_event(usage, value, event_type, shape);
    }
    let Some(reported) = usage_value_for_shape(value, shape).filter(|value| !value.is_null())
    else {
        if matches!(
            shape,
            Some(UsageShape::XaiResponses | UsageShape::XaiChatCompletions)
        ) && let Some(tool_usage) = xai_outer_server_side_tool_usage(value)
        {
            usage.server_side_tool_usage = Some(tool_usage);
        }
        // Capture explicit non-placeholder envelope tiers (e.g., usage-less `response.in_progress`
        // carrying `"priority"`) without marking `usage.present` or storing `"auto"`/`"default"`
        // placeholders ahead of real usage frames.
        if shape != Some(UsageShape::None)
            && let Some(tier) = service_tier_from_envelope_for_shape(value, shape)
            && !is_placeholder_service_tier_for_merge(tier, policy)
        {
            apply_service_tier_with_source(usage, tier, ServiceTierSource::Envelope, policy);
        }
        return;
    };
    if event_type == Some("message_start") {
        update.message_start_usage = true;
    }
    if is_measured_usage(reported, shape) {
        usage.present = true;
        usage.billable_present = true;
        usage.thinking_progress_present = false;
    }
    merge_usage_value_for_shape_with_policy(usage, reported, shape, policy);
    if matches!(
        shape,
        Some(UsageShape::XaiResponses | UsageShape::XaiChatCompletions | UsageShape::XaiImages)
    ) && reported.get("server_side_tool_usage").is_none()
        && let Some(tool_usage) = xai_outer_server_side_tool_usage(value)
    {
        usage.server_side_tool_usage = Some(tool_usage);
    }
    if let Some(tier) = service_tier_from_envelope_for_shape(value, shape) {
        apply_service_tier_with_source(usage, tier, ServiceTierSource::Envelope, policy);
    }
}

fn usage_value_for_shape(value: &Value, shape: Option<UsageShape>) -> Option<&Value> {
    match shape {
        Some(UsageShape::None) => None,
        Some(UsageShape::GeminiGenerateContent) => value
            .get("usageMetadata")
            .or_else(|| {
                value
                    .get("response")
                    .and_then(|response| response.get("usageMetadata"))
            })
            .or_else(|| value.get("usage")),
        Some(UsageShape::GeminiInteractions) => {
            value.get("interaction").unwrap_or(value).get("usage")
        }
        Some(UsageShape::GeminiEmbed) => value.get("usageMetadata").or_else(|| {
            value
                .get("response")
                .and_then(|response| response.get("usageMetadata"))
        }),
        Some(
            UsageShape::OpenaiResponses | UsageShape::XaiResponses | UsageShape::MuseResponses,
        ) => value.get("usage").or_else(|| {
            value
                .get("response")
                .and_then(|response| response.get("usage"))
        }),
        Some(UsageShape::OpenaiAudio) => value
            .get("usage")
            .filter(|usage| usage.get("type").and_then(Value::as_str) == Some("tokens")),
        Some(UsageShape::OpenaiImages | UsageShape::XaiImages | UsageShape::MuseImages) => {
            value.get("usage")
        }
        // Billed in seconds, which `merge_media_body` reads.
        Some(UsageShape::MuseVideo | UsageShape::MuseTranscribe) => None,
        Some(
            UsageShape::AnthropicMessages
            | UsageShape::MuseMessages
            | UsageShape::OpenaiChatCompletions
            | UsageShape::XaiChatCompletions
            | UsageShape::OpenaiCompletions
            | UsageShape::OpenaiEmbeddings,
        ) => value.get("usage").or_else(|| {
            value
                .get("message")
                .and_then(|message| message.get("usage"))
        }),
        None => value
            .get("usage")
            .or_else(|| value.get("usageMetadata"))
            .or_else(|| {
                value
                    .get("response")
                    .and_then(|response| response.get("usage"))
            })
            .or_else(|| {
                value
                    .get("response")
                    .and_then(|response| response.get("usageMetadata"))
            })
            .or_else(|| {
                value
                    .get("message")
                    .and_then(|message| message.get("usage"))
            }),
    }
}

#[cfg(test)]
pub(crate) fn observe_non_stream_json_body(body: &[u8]) -> NonStreamObservation {
    let Ok(value) = sonic_rs::from_slice::<Value>(body) else {
        return NonStreamObservation::default();
    };
    observe_non_stream_json_value(&value)
}

pub(crate) fn observe_non_stream_json_value(value: &Value) -> NonStreamObservation {
    NonStreamObservation {
        usage: usage_from_value(value),
        canonical_error: canonical_upstream_error_from_value(value),
    }
}

pub(crate) fn observe_xai_images_json_body(body: &[u8]) -> NonStreamObservation {
    let mut observation = NonStreamObservation::default();
    if let Ok(usage_slice) = sonic_rs::get_from_slice(body, &["usage"])
        && let Ok(usage_value) = sonic_rs::from_str::<Value>(usage_slice.as_raw_str())
        && usage_value.is_object()
    {
        let mut usage = UsageCounts {
            present: true,
            billable_present: true,
            prefer_provider_cost_when_zero_token: true,
            ..UsageCounts::default()
        };
        merge_usage_value_for_shape_with_policy(
            &mut usage,
            &usage_value,
            Some(UsageShape::XaiImages),
            ServiceTierMergePolicy::Standard,
        );
        observation.usage = usage;
    } else if let Ok(data_slice) = sonic_rs::get_from_slice(body, &["data"]) {
        // Successful image generation without `usage` must still mark billable
        // observation so LimitReconcileSubscriber retains the admitted reservation
        // instead of refunding it as unmeasured.
        let trimmed = data_slice.as_raw_str().trim_start();
        if let Some(rest) = trimmed.strip_prefix('[')
            && !rest.trim_start().starts_with(']')
        {
            observation.usage = UsageCounts {
                present: true,
                billable_present: true,
                prefer_provider_cost_when_zero_token: true,
                ..UsageCounts::default()
            };
        }
    }
    observation
}

/// Observes a Muse image response without decoding its base64 images.
pub(crate) fn observe_muse_images_json_body(body: &[u8]) -> NonStreamObservation {
    let mut usage = UsageCounts::default();
    if let Ok(reported) = sonic_rs::get_from_slice(body, &["usage"])
        && let Ok(reported) = sonic_rs::from_str::<Value>(reported.as_raw_str())
        && reported.is_object()
    {
        mark_billable(&mut usage);
        merge_usage_value_for_shape_with_policy(
            &mut usage,
            &reported,
            Some(UsageShape::MuseImages),
            ServiceTierMergePolicy::Standard,
        );
    }
    if let Ok(data) = sonic_rs::get_from_slice(body, &["data"])
        && let Some(images) = data.into_array_iter()
    {
        let returned = images
            .filter(|image| {
                image
                    .as_ref()
                    .is_ok_and(|image| image.as_raw_str().trim_start().starts_with('{'))
            })
            .count();
        record_muse_images(&mut usage, returned as u64);
    }
    NonStreamObservation {
        usage,
        ..NonStreamObservation::default()
    }
}

fn mark_billable(usage: &mut UsageCounts) {
    usage.present = true;
    usage.billable_present = true;
}

fn record_muse_images(usage: &mut UsageCounts, images: u64) {
    mark_billable(usage);
    usage.media_usage.get_or_insert_default().images = Some(images);
}

/// Reads usage billed in units other than tokens from one stream event.
fn merge_media_event(
    usage: &mut UsageCounts,
    value: &Value,
    event_type: Option<&str>,
    shape: UsageShape,
) {
    match shape {
        UsageShape::MuseMessages => {
            if event_type == Some("content_block_start")
                && let Some(block) = value.get("content_block")
            {
                merge_muse_server_tool(usage, block);
            }
        }
        UsageShape::MuseResponses => {
            // Terminal events repeat every output item, so earlier item events
            // must not be counted as well.
            if matches!(
                event_type,
                Some("response.completed" | "response.incomplete" | "response.failed")
            ) && let Some(response) = value.get("response")
            {
                merge_muse_response(usage, response);
            }
        }
        UsageShape::MuseImages => {
            // Partial previews are not billed.
            if matches!(
                event_type,
                Some("image_generation.completed" | "image_edit.completed")
            ) {
                let returned = usage
                    .media_usage
                    .as_ref()
                    .and_then(|media| media.images)
                    .unwrap_or_default();
                record_muse_images(usage, returned.saturating_add(1));
            }
        }
        UsageShape::MuseTranscribe => merge_muse_audio_ms(usage, value.get("audioProcessedMs")),
        UsageShape::MuseVideo
        | UsageShape::AnthropicMessages
        | UsageShape::OpenaiResponses
        | UsageShape::XaiResponses
        | UsageShape::OpenaiChatCompletions
        | UsageShape::XaiChatCompletions
        | UsageShape::OpenaiCompletions
        | UsageShape::OpenaiEmbeddings
        | UsageShape::OpenaiImages
        | UsageShape::XaiImages
        | UsageShape::GeminiGenerateContent
        | UsageShape::GeminiEmbed
        | UsageShape::None => {}
        UsageShape::GeminiInteractions => {
            usage.gemini_audio_returned |= interaction_returns_audio(value);
        }
        UsageShape::OpenaiAudio => merge_openai_audio_seconds(usage, value),
    }
}

/// Reads usage billed in units other than tokens from a complete response body.
fn merge_media_body(usage: &mut UsageCounts, value: &Value, shape: UsageShape) {
    match shape {
        UsageShape::MuseMessages => {
            for block in value
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                merge_muse_server_tool(usage, block);
            }
        }
        UsageShape::MuseResponses => merge_muse_response(usage, value),
        UsageShape::MuseImages => {
            if let Some(images) = value.get("data").and_then(Value::as_array) {
                let returned = images.iter().filter(|image| image.is_object()).count();
                record_muse_images(usage, returned as u64);
            }
        }
        UsageShape::MuseVideo => merge_muse_video(usage, value),
        UsageShape::MuseTranscribe => merge_muse_audio_ms(usage, value.get("audioDurationMs")),
        UsageShape::AnthropicMessages
        | UsageShape::OpenaiResponses
        | UsageShape::XaiResponses
        | UsageShape::OpenaiChatCompletions
        | UsageShape::XaiChatCompletions
        | UsageShape::OpenaiCompletions
        | UsageShape::OpenaiEmbeddings
        | UsageShape::OpenaiImages
        | UsageShape::XaiImages
        | UsageShape::GeminiGenerateContent
        | UsageShape::GeminiEmbed
        | UsageShape::None => {}
        UsageShape::GeminiInteractions => {
            usage.gemini_audio_returned |= interaction_returns_audio(value);
        }
        UsageShape::OpenaiAudio => merge_openai_audio_seconds(usage, value),
    }
}

/// Transcription models billed by duration report
/// `{"type": "duration", "seconds": 4}` instead of tokens.
fn merge_openai_audio_seconds(usage: &mut UsageCounts, value: &Value) {
    let Some(seconds) = value
        .get("usage")
        .filter(|usage| usage.get("type").and_then(Value::as_str) == Some("duration"))
        .and_then(|usage| usage.get("seconds")?.as_f64())
        .filter(|seconds| *seconds >= 0.0)
    else {
        return;
    };
    mark_billable(usage);
    usage.media_usage.get_or_insert_default().audio_seconds = Some(seconds);
}

fn merge_muse_server_tool(usage: &mut UsageCounts, block: &Value) {
    if block.get("type").and_then(Value::as_str) != Some("server_tool_use") {
        return;
    }
    match block.get("name").and_then(Value::as_str) {
        Some("web_search") => {
            // A streamed block starts with empty input. Input without a query
            // opens or searches a page, which is not a billed search.
            let searches = block
                .get("input")
                .and_then(Value::as_object)
                .is_none_or(|input| input.is_empty() || input.contains_key("query"));
            if searches {
                let media = usage.media_usage.get_or_insert_default();
                media.web_search_queries = Some(
                    media
                        .web_search_queries
                        .unwrap_or_default()
                        .saturating_add(1),
                );
            }
        }
        Some("code_execution") => {
            let runs = usage
                .server_side_tool_usage
                .get_or_insert_default()
                .entry("code_interpreter".to_owned())
                .or_default();
            *runs = runs.saturating_add(1);
        }
        _ => {}
    }
}

fn merge_muse_response(usage: &mut UsageCounts, response: &Value) {
    usage.input_history_unreported |= response
        .get("previous_response_id")
        .is_some_and(Value::is_string);
    let Some(output) = response.get("output").and_then(Value::as_array) else {
        return;
    };
    let (mut queries, mut code_runs, mut images) = (0_u64, 0_u64, 0_u64);
    for item in output {
        match item.get("type").and_then(Value::as_str) {
            Some("web_search_call") => {
                queries = queries.saturating_add(muse_search_queries(item));
            }
            Some("code_interpreter_call") => code_runs += 1,
            Some("image_generation_call")
                if item
                    .get("result")
                    .and_then(Value::as_str)
                    .is_some_and(|image| !image.is_empty()) =>
            {
                images += 1;
            }
            _ => {}
        }
    }
    if queries > 0 {
        usage.media_usage.get_or_insert_default().web_search_queries = Some(queries);
    }
    if code_runs > 0 {
        usage
            .server_side_tool_usage
            .get_or_insert_default()
            .insert("code_interpreter".to_owned(), code_runs);
    }
    if images > 0 {
        record_muse_images(usage, images);
    }
}

fn muse_search_queries(call: &Value) -> u64 {
    if call.get("status").and_then(Value::as_str) == Some("failed") {
        return 0;
    }
    // Meta may leave `action` out; the item still confirms that a search ran.
    let Some(action) = call.get("action").filter(|action| !action.is_null()) else {
        return 1;
    };
    if action.get("type").and_then(Value::as_str) != Some("search") {
        return 0;
    }
    action
        .get("queries")
        .and_then(Value::as_array)
        .map_or(1, |queries| (queries.len() as u64).max(1))
}

/// A video job is billed once it completes, from its reported usage only. Both
/// durations are billed, so usage that lacks one leaves the job for a later poll.
fn merge_muse_video(usage: &mut UsageCounts, video: &Value) {
    if video.get("status").and_then(Value::as_str) != Some("completed") {
        return;
    }
    let Some(reported) = video.get("usage") else {
        return;
    };
    let seconds = |field: &str| {
        let value = reported.get(field)?;
        value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .filter(|seconds: &f64| seconds.is_finite() && *seconds >= 0.0)
    };
    let (Some(output), Some(input)) = (
        seconds("output_video_seconds"),
        seconds("input_video_seconds"),
    ) else {
        return;
    };
    mark_billable(usage);
    let media = usage.media_usage.get_or_insert_default();
    media.output_video_seconds = Some(output);
    media.input_video_seconds = Some(input);
}

/// Audio progress is cumulative and billed in whole seconds, rounded down.
fn merge_muse_audio_ms(usage: &mut UsageCounts, processed_ms: Option<&Value>) {
    let Some(processed_ms) = processed_ms.and_then(Value::as_u64) else {
        return;
    };
    mark_billable(usage);
    let seconds = (processed_ms / 1_000) as f64;
    let media = usage.media_usage.get_or_insert_default();
    media.audio_seconds = Some(media.audio_seconds.map_or(seconds, |sum| sum.max(seconds)));
}

pub(crate) fn observe_non_stream_json_value_for_shape(
    value: &Value,
    shape: UsageShape,
) -> NonStreamObservation {
    observe_non_stream_json_value_for_shape_with_policy(
        value,
        shape,
        ServiceTierMergePolicy::Standard,
    )
}

pub(crate) fn observe_non_stream_json_value_for_shape_with_policy(
    value: &Value,
    shape: UsageShape,
    policy: ServiceTierMergePolicy,
) -> NonStreamObservation {
    let mut usage = usage_from_value_for_shape_with_policy(value, Some(shape), policy);
    merge_media_body(&mut usage, value, shape);
    NonStreamObservation {
        usage,
        canonical_error: canonical_upstream_error_from_value(value),
    }
}

fn usage_from_value(value: &Value) -> UsageCounts {
    usage_from_value_for_shape_with_policy(value, None, ServiceTierMergePolicy::Standard)
}

#[cfg(test)]
fn usage_from_value_for_shape(value: &Value, shape: Option<UsageShape>) -> UsageCounts {
    usage_from_value_for_shape_with_policy(value, shape, ServiceTierMergePolicy::Standard)
}

fn usage_from_value_for_shape_with_policy(
    value: &Value,
    shape: Option<UsageShape>,
    policy: ServiceTierMergePolicy,
) -> UsageCounts {
    if matches!(shape, Some(UsageShape::GeminiGenerateContent))
        && let Value::Array(elements) = value
    {
        let mut usage = UsageCounts::default();
        for element in elements {
            merge_gemini_candidates(&mut usage, element);
            let Some(usage_value) =
                usage_value_for_shape(element, shape).filter(|value| value.is_object())
            else {
                continue;
            };
            if is_measured_usage(usage_value, shape) {
                usage.present = true;
                usage.billable_present = true;
            }
            merge_usage_value_for_shape_with_policy(&mut usage, usage_value, shape, policy);
            if let Some(tier) = service_tier_from_envelope_for_shape(element, shape) {
                apply_service_tier_with_source(
                    &mut usage,
                    tier,
                    ServiceTierSource::Envelope,
                    policy,
                );
            }
        }
        return usage;
    }

    let Some(usage_value) = usage_value_for_shape(value, shape).filter(|value| value.is_object())
    else {
        if matches!(shape, Some(UsageShape::XaiImages))
            && value
                .get("data")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty())
        {
            return UsageCounts {
                present: true,
                billable_present: true,
                prefer_provider_cost_when_zero_token: true,
                ..UsageCounts::default()
            };
        }
        let mut usage = UsageCounts::default();
        if shape == Some(UsageShape::GeminiGenerateContent) {
            merge_gemini_candidates(&mut usage, value);
        }
        return usage;
    };
    let measured = is_measured_usage(usage_value, shape);
    let mut usage = UsageCounts {
        present: measured,
        billable_present: measured,
        ..UsageCounts::default()
    };
    merge_usage_value_for_shape_with_policy(&mut usage, usage_value, shape, policy);
    if shape == Some(UsageShape::GeminiGenerateContent) {
        merge_gemini_candidates(&mut usage, value);
    }
    if matches!(
        shape,
        Some(UsageShape::XaiResponses | UsageShape::XaiChatCompletions | UsageShape::XaiImages)
    ) && usage_value.get("server_side_tool_usage").is_none()
        && let Some(tool_usage) = xai_outer_server_side_tool_usage(value)
    {
        usage.server_side_tool_usage = Some(tool_usage);
    }
    if let Some(tier) = service_tier_from_envelope_for_shape(value, shape) {
        apply_service_tier_with_source(&mut usage, tier, ServiceTierSource::Envelope, policy);
    }
    usage
}

pub(crate) fn service_tier_from_object(value: &Value) -> Option<&str> {
    let snake = value.get("service_tier").and_then(Value::as_str);
    let camel = value.get("serviceTier").and_then(Value::as_str);
    match (snake, camel) {
        (Some(s), _) if !s.trim().is_empty() => Some(s),
        (_, Some(c)) if !c.trim().is_empty() => Some(c),
        (Some(s), _) => Some(s),
        (_, Some(c)) => Some(c),
        (None, None) => None,
    }
}

fn service_tier_for_shape(tier: &str, shape: Option<UsageShape>) -> &str {
    if matches!(
        shape,
        Some(
            UsageShape::GeminiGenerateContent
                | UsageShape::GeminiInteractions
                | UsageShape::GeminiEmbed
        )
    ) {
        for canonical in [
            "priority",
            "flex",
            "standard",
            "unspecified",
            "service_tier_unspecified",
        ] {
            if tier.trim().eq_ignore_ascii_case(canonical) {
                return canonical;
            }
        }
    }
    tier
}

fn vertex_traffic_type_service_tier(value: &Value) -> Option<&'static str> {
    // Vertex AI reports PayGo tier via `usageMetadata.trafficType` instead of
    // Gemini Developer API's `serviceTier`.
    let traffic = value
        .get("trafficType")
        .or_else(|| value.get("traffic_type"))
        .and_then(Value::as_str)?;
    let trimmed = traffic.trim();
    if trimmed.eq_ignore_ascii_case("ON_DEMAND_PRIORITY") {
        Some("priority")
    } else if trimmed.eq_ignore_ascii_case("ON_DEMAND_FLEX") {
        Some("flex")
    } else if trimmed.eq_ignore_ascii_case("ON_DEMAND") {
        Some("standard")
    } else if trimmed.eq_ignore_ascii_case("TRAFFIC_TYPE_UNSPECIFIED") {
        Some("unspecified")
    } else {
        None
    }
}

fn is_placeholder_service_tier_for_merge(tier: &str, policy: ServiceTierMergePolicy) -> bool {
    let trimmed = tier.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("unspecified")
        || trimmed.eq_ignore_ascii_case("service_tier_unspecified")
        || (policy == ServiceTierMergePolicy::OpenaiOauth
            && trimmed.eq_ignore_ascii_case("default"))
}

pub(crate) fn merge_service_tier_slot(
    slot: &mut Option<String>,
    source: &mut ServiceTierSource,
    tier: &str,
    incoming_source: ServiceTierSource,
    policy: ServiceTierMergePolicy,
) {
    let incoming_placeholder = is_placeholder_service_tier_for_merge(tier, policy);
    let current_placeholder = slot
        .as_deref()
        .is_none_or(|current| is_placeholder_service_tier_for_merge(current, policy));

    let accept = match *source {
        ServiceTierSource::None => true,
        ServiceTierSource::SentFallback | ServiceTierSource::Envelope => match incoming_source {
            ServiceTierSource::None | ServiceTierSource::SentFallback => false,
            ServiceTierSource::Envelope | ServiceTierSource::Usage => {
                !incoming_placeholder || current_placeholder
            }
        },
        ServiceTierSource::Usage => match incoming_source {
            ServiceTierSource::None | ServiceTierSource::SentFallback => false,
            // Lower-authority envelope fallbacks fill absent/placeholder usage tiers,
            // never overwriting an explicit tier from nested usage metadata.
            ServiceTierSource::Envelope => current_placeholder && !incoming_placeholder,
            ServiceTierSource::Usage => !incoming_placeholder || current_placeholder,
        },
    };
    if accept {
        *slot = Some(tier.to_owned());
        *source = incoming_source;
    }
}

fn apply_service_tier_with_source(
    usage: &mut UsageCounts,
    tier: &str,
    incoming_source: ServiceTierSource,
    policy: ServiceTierMergePolicy,
) {
    merge_service_tier_slot(
        &mut usage.service_tier,
        &mut usage.service_tier_source,
        tier,
        incoming_source,
        policy,
    );
}

fn is_openai_oauth_placeholder_service_tier(tier: &str) -> bool {
    let trimmed = tier.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("auto")
}

/// Resolve the effective `service_tier` for `openai_oauth` accounting without
/// modifying raw upstream response frames.
///
/// The ChatGPT Codex backend emits placeholder `"auto"` / `"default"` values in
/// responses regardless of the tier executed server-side. Preserve any explicit
/// non-placeholder upstream tier, and otherwise prefer the non-`"auto"` tier sent
/// to upstream.
#[cfg(test)]
pub(crate) fn resolve_openai_oauth_service_tier(
    observed: Option<&str>,
    sent: Option<&str>,
) -> Option<String> {
    let clean_sent = sent.map(str::trim).filter(|s| !s.is_empty());
    match observed.map(str::trim).filter(|s| !s.is_empty()) {
        Some(obs) if !is_openai_oauth_placeholder_service_tier(obs) => Some(obs.to_owned()),
        Some(obs) => match clean_sent {
            Some(req) if !req.eq_ignore_ascii_case("auto") => Some(req.to_owned()),
            _ => Some(obs.to_owned()),
        },
        None => clean_sent.map(str::to_owned),
    }
}

pub(crate) fn apply_openai_oauth_service_tier(usage: &mut UsageCounts, sent: Option<&str>) {
    if !usage.present {
        return;
    }
    let clean_sent = sent.map(str::trim).filter(|s| !s.is_empty());
    match usage
        .service_tier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(obs) if !is_openai_oauth_placeholder_service_tier(obs) => {}
        Some(_) => {
            if let Some(req) = clean_sent
                && !req.eq_ignore_ascii_case("auto")
            {
                usage.service_tier = Some(req.to_owned());
                usage.service_tier_source = ServiceTierSource::SentFallback;
            }
        }
        None => {
            if let Some(req) = clean_sent {
                usage.service_tier = Some(req.to_owned());
                usage.service_tier_source = ServiceTierSource::SentFallback;
            }
        }
    }
}

/// Preserve an already-measured non-placeholder OAuth `service_tier` across
/// subsequent WebSocket snapshots whose terminal carries only a placeholder.
pub(crate) fn preserve_prior_openai_oauth_service_tier(
    prior: Option<&UsageCounts>,
    current: &mut UsageCounts,
) {
    if !current.present {
        return;
    }
    let current_is_placeholder = current
        .service_tier
        .as_deref()
        .is_none_or(is_openai_oauth_placeholder_service_tier);
    if !current_is_placeholder {
        return;
    }
    if let Some(prior) = prior
        && prior.service_tier_source != ServiceTierSource::SentFallback
        && let Some(tier) = prior.service_tier.as_deref()
        && !is_openai_oauth_placeholder_service_tier(tier)
    {
        current.service_tier = Some(tier.to_owned());
        current.service_tier_source = prior.service_tier_source;
    }
}

pub(crate) fn service_tier_from_envelope(value: &Value) -> Option<&str> {
    service_tier_from_object(value)
        .or_else(|| value.get("response").and_then(service_tier_from_object))
}

fn service_tier_from_envelope_for_shape(value: &Value, shape: Option<UsageShape>) -> Option<&str> {
    let value = match shape {
        Some(UsageShape::GeminiInteractions) => value.get("interaction").unwrap_or(value),
        _ => value,
    };
    service_tier_from_envelope(value).map(|tier| service_tier_for_shape(tier, shape))
}

fn invalidate_native_cache_write(usage: &mut UsageCounts) {
    usage.cache_write_input_tokens = None;
    usage.cache_write_input_tokens_30m = None;
    usage.cache_write_input_tokens_12h = None;
    usage.cache_write_evidence = CacheTokenEvidence::Invalid;
}

fn merge_openai_responses_cache_write(
    usage: &mut UsageCounts,
    details: &serde_json::Map<String, Value>,
) {
    let aggregate = match details.get("cache_write_tokens") {
        None => None,
        Some(value) if value.is_null() => None,
        Some(value) => match value.as_u64() {
            Some(value) => Some(value),
            None => {
                invalidate_native_cache_write(usage);
                return;
            }
        },
    };
    let ttl_details = match details.get("cache_write_tokens_details") {
        None => None,
        Some(value) if value.is_null() => None,
        Some(value) => match value.as_object() {
            Some(value) => Some(value),
            None => {
                invalidate_native_cache_write(usage);
                return;
            }
        },
    };
    let parse_bucket = |key: &str| -> Result<Option<u64>, ()> {
        match ttl_details.and_then(|details| details.get(key)) {
            None => Ok(None),
            Some(value) if value.is_null() => Ok(None),
            Some(value) => value.as_u64().map(Some).ok_or(()),
        }
    };
    let ttl_30m = match parse_bucket("ttl_30m_tokens") {
        Ok(value) => value,
        Err(()) => {
            invalidate_native_cache_write(usage);
            return;
        }
    };
    let ttl_12h = match parse_bucket("ttl_12h_tokens") {
        Ok(value) => value,
        Err(()) => {
            invalidate_native_cache_write(usage);
            return;
        }
    };
    if aggregate.is_none() && ttl_30m.is_none() && ttl_12h.is_none() {
        return;
    }

    let candidate_aggregate = aggregate.or(usage.cache_write_input_tokens);
    let candidate_30m = ttl_30m.or(usage.cache_write_input_tokens_30m);
    let candidate_12h = ttl_12h.or(usage.cache_write_input_tokens_12h);
    let known_sum = match (candidate_30m, candidate_12h) {
        (Some(value), Some(other)) => match value.checked_add(other) {
            Some(sum) => Some(sum),
            None => {
                invalidate_native_cache_write(usage);
                return;
            }
        },
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    };
    if let Some(aggregate) = candidate_aggregate {
        let fresh_pair = ttl_30m.is_some() && ttl_12h.is_some();
        let valid = match known_sum {
            Some(sum) if fresh_pair => sum == aggregate,
            Some(sum) => sum <= aggregate,
            None => true,
        };
        if !valid {
            invalidate_native_cache_write(usage);
            return;
        }
        usage.cache_write_input_tokens = Some(aggregate);
        usage.cache_write_input_tokens_30m = candidate_30m;
        usage.cache_write_input_tokens_12h = candidate_12h;
        usage.cache_write_evidence = if aggregate == 0 {
            CacheTokenEvidence::Zero
        } else {
            CacheTokenEvidence::Positive
        };
        usage.input_includes_cached = true;
        usage.present = true;
    } else if usage.cache_write_evidence != CacheTokenEvidence::Invalid {
        // Bucket-only observations remain useful, but cannot manufacture an
        // aggregate or affirmative write evidence.
        usage.cache_write_input_tokens_30m = candidate_30m;
        usage.cache_write_input_tokens_12h = candidate_12h;
        usage.cache_write_evidence = CacheTokenEvidence::Unreported;
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn merge_usage_value_for_shape(
    usage: &mut UsageCounts,
    reported: &Value,
    shape: Option<UsageShape>,
) {
    merge_usage_value_for_shape_with_policy(
        usage,
        reported,
        shape,
        ServiceTierMergePolicy::Standard,
    );
}

pub(crate) fn merge_usage_value_for_shape_with_policy(
    usage: &mut UsageCounts,
    reported: &Value,
    shape: Option<UsageShape>,
    policy: ServiceTierMergePolicy,
) {
    if shape == Some(UsageShape::GeminiInteractions) {
        merge_interaction_usage(usage, reported);
        return;
    }
    let anthropic_cache_creation_evidence = cache_creation_evidence(reported);
    usage
        .cache_creation_evidence
        .merge(anthropic_cache_creation_evidence);
    usage.cache_read_evidence.merge(
        reported
            .get("cache_read_input_tokens")
            .filter(|value| !value.is_null())
            .map_or(
                CacheTokenEvidence::Unreported,
                CacheTokenEvidence::from_value,
            ),
    );
    let prompt_token_count = reported
        .get("promptTokenCount")
        .or_else(|| reported.get("prompt_tokens"))
        .and_then(Value::as_u64);
    if reported
        .get("promptTokenCount")
        .and_then(Value::as_u64)
        .is_some()
    {
        usage.input_includes_cached = true;
    }
    if let Some(input_tokens) = reported
        .get("input_tokens")
        .and_then(Value::as_u64)
        .or(prompt_token_count)
    {
        usage.gross_input_tokens = Some(input_tokens);
        usage.input_tokens = input_tokens;
    }
    let reasoning_tokens = reported
        .get("output_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .or_else(|| {
            reported
                .get("completion_tokens_details")
                .and_then(|details| details.get("reasoning_tokens"))
        })
        .or_else(|| reported.get("thoughtsTokenCount"))
        .and_then(Value::as_u64);
    if let Some(reasoning_tokens) = reasoning_tokens {
        usage.thinking_tokens = reasoning_tokens;
    }
    if let Some(output_tokens) = reported
        .get("output_tokens")
        .or_else(|| reported.get("completion_tokens"))
        .and_then(Value::as_u64)
    {
        usage.output_tokens = output_tokens;
        let xai_input_key = match shape {
            Some(UsageShape::XaiResponses) => Some("input_tokens"),
            Some(UsageShape::XaiChatCompletions) => Some("prompt_tokens"),
            _ => None,
        };
        if let (Some(input_key), Some(reasoning_tokens)) = (xai_input_key, reasoning_tokens)
            && reasoning_tokens > 0
            && let Some(gross_input) = reported.get(input_key).and_then(Value::as_u64)
            && let Some(total) = reported.get("total_tokens").and_then(Value::as_u64)
        {
            // xAI can report reasoning inside or outside output. Only add it
            // when the reported total accounts for it separately.
            let output_with_reasoning = output_tokens.saturating_add(reasoning_tokens);
            if total == gross_input.saturating_add(output_with_reasoning) {
                usage.output_tokens = output_with_reasoning;
            }
        }
    }
    if matches!(
        shape,
        Some(
            UsageShape::OpenaiResponses
                | UsageShape::XaiResponses
                | UsageShape::OpenaiChatCompletions
                | UsageShape::XaiChatCompletions
                | UsageShape::OpenaiCompletions
                | UsageShape::OpenaiImages
                | UsageShape::XaiImages
                | UsageShape::MuseImages
        )
    ) {
        let input_image_tokens = reported
            .get("input_tokens_details")
            .or_else(|| reported.get("input_token_details"))
            .or_else(|| reported.get("prompt_tokens_details"))
            .and_then(|details| details.get("image_tokens"))
            .and_then(Value::as_u64);
        if let Some(image_tokens) = input_image_tokens {
            usage.input_image_tokens = Some(image_tokens);
        }
        let output_image_tokens = reported
            .get("output_tokens_details")
            .or_else(|| reported.get("completion_tokens_details"))
            .and_then(|details| details.get("image_tokens"))
            .and_then(Value::as_u64);
        if let Some(image_tokens) = output_image_tokens {
            usage.output_image_tokens = Some(image_tokens);
        }
    }
    if shape == Some(UsageShape::OpenaiAudio)
        && let Some(details) = reported
            .get("input_token_details")
            .or_else(|| reported.get("input_tokens_details"))
    {
        let count = |name: &str| details.get(name).and_then(Value::as_u64);
        let input = &mut usage.modalities.get_or_insert_default().input;
        input.text = count("text_tokens");
        input.audio = count("audio_tokens");
    }
    if shape == Some(UsageShape::GeminiGenerateContent) {
        usage.gemini_partial_details |= reported.get("cacheTokensDetails").is_some()
            || reported.get("toolUsePromptTokenCount").is_some();
        usage.gemini_usage_reconciled = !usage.gemini_partial_details
            && usage.cache_read_evidence == CacheTokenEvidence::Unreported
            && reported.get("cachedContentTokenCount").is_none()
            && (usage.thinking_tokens == 0 || reported.get("thoughtsTokenCount").is_some())
            && reconciled_gemini_usage(reported);
        if let Some(tokens) = gemini_image_tokens(reported.get("promptTokensDetails")) {
            // Prompt modality counts include cached content; the regular image
            // input rate applies only to uncached image tokens.
            let cached =
                gemini_image_tokens(reported.get("cacheTokensDetails")).unwrap_or_default();
            usage.input_image_tokens = Some(tokens.saturating_sub(cached));
        }
        if let Some(tokens) = gemini_image_tokens(gemini_output_details(reported)) {
            usage.output_image_tokens = Some(tokens);
        }
    }
    let cached_tokens = reported
        .get("input_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .or_else(|| {
            reported
                .get("input_token_details")
                .and_then(|details| details.get("cached_tokens"))
        })
        .or_else(|| {
            reported
                .get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
        })
        .and_then(Value::as_u64);
    if let Some(cached_tokens) = cached_tokens {
        usage.input_includes_cached = true;
        usage.cache_read_input_tokens = cached_tokens;
        usage.cache_read_evidence.merge(if cached_tokens == 0 {
            CacheTokenEvidence::Zero
        } else {
            CacheTokenEvidence::Positive
        });
    } else if let Some(cached_tokens) = reported.get("cachedContentTokenCount") {
        usage
            .cache_read_evidence
            .merge(CacheTokenEvidence::from_value(cached_tokens));
        if let Some(cached_tokens) = cached_tokens.as_u64() {
            if usage.gross_input_tokens.is_some() {
                usage.input_includes_cached = true;
            }
            usage.cache_read_input_tokens = cached_tokens;
        }
    }
    let (cc_total, cc_5m, cc_1h) =
        parse_cache_creation_split(reported, usage.cache_creation_input_tokens_1h);
    if cc_total > 0
        || reported.get("cache_creation").is_some_and(|v| !v.is_null())
        || reported
            .get("cache_creation_input_tokens")
            .is_some_and(|v| !v.is_null())
    {
        usage.cache_creation_input_tokens = cc_total;
        usage.cache_creation_input_tokens_5m = cc_5m;
        usage.cache_creation_input_tokens_1h = cc_1h;
    }
    if matches!(
        shape,
        Some(UsageShape::OpenaiResponses | UsageShape::XaiResponses)
    ) {
        let details = reported
            .get("input_tokens_details")
            .or_else(|| reported.get("input_token_details"))
            .or_else(|| reported.get("prompt_tokens_details"));
        if let Some(details) = details {
            match details {
                Value::Null => {}
                Value::Object(details) => merge_openai_responses_cache_write(usage, details),
                _ => invalidate_native_cache_write(usage),
            }
        }
    } else if matches!(
        shape,
        Some(UsageShape::OpenaiChatCompletions | UsageShape::XaiChatCompletions)
    ) {
        let details = reported
            .get("input_tokens_details")
            .or_else(|| reported.get("input_token_details"))
            .or_else(|| reported.get("prompt_tokens_details"));
        if let Some(value) = details
            .and_then(|details| details.get("cache_write_tokens"))
            .filter(|value| !value.is_null())
        {
            usage.cache_write_evidence = CacheTokenEvidence::from_value(value);
            usage.cache_write_input_tokens = value.as_u64();
            if usage.cache_write_evidence != CacheTokenEvidence::Invalid {
                usage.input_includes_cached = true;
                usage.present = true;
            }
        }
    }
    if let Some(cache_read) = reported
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
    {
        usage.cache_read_input_tokens = cache_read;
    }
    if shape == Some(UsageShape::MuseMessages)
        && let Some(gross) = usage.gross_input_tokens
    {
        // Meta bills cached tokens as a discounted part of the input. Counts that
        // cannot fit inside the input follow Anthropic's separate counters.
        let cached = usage
            .cache_read_input_tokens
            .saturating_add(usage.cache_creation_input_tokens);
        usage.input_includes_cached = cached <= gross;
        usage.input_tokens = gross;
    }
    if usage.input_includes_cached
        && let Some(gross) = usage.gross_input_tokens
    {
        usage.input_tokens = gross
            .saturating_sub(usage.cache_read_input_tokens)
            .saturating_sub(usage.cache_creation_input_tokens)
            .saturating_sub(usage.cache_write_input_tokens.unwrap_or_default());
    }
    if let Some(tool_use_prompt_tokens) = reported
        .get("toolUsePromptTokenCount")
        .and_then(Value::as_u64)
    {
        usage.tool_use_prompt_tokens = Some(tool_use_prompt_tokens);
    }
    if reported.get("output_tokens").is_none() {
        let candidates_tokens = gemini_output_count(reported);
        if let Some(candidates_tokens) = candidates_tokens {
            usage.last_candidates_tokens = candidates_tokens;
        }
        if candidates_tokens.is_some()
            || reported
                .get("thoughtsTokenCount")
                .and_then(Value::as_u64)
                .is_some()
        {
            // Gemini candidates also exclude thoughts.
            usage.output_tokens = usage
                .last_candidates_tokens
                .saturating_add(usage.thinking_tokens);
        }
    }
    if let Some(thinking) = reported
        .get("output_tokens_details")
        .and_then(|v| v.get("thinking_tokens"))
        .and_then(Value::as_u64)
    {
        usage.thinking_tokens = thinking;
    }
    merge_modality_usage(usage, reported, shape);
    let usage_tier = service_tier_from_object(reported)
        .map(|tier| service_tier_for_shape(tier, shape))
        .or_else(|| {
            matches!(
                shape,
                None | Some(UsageShape::GeminiGenerateContent | UsageShape::GeminiEmbed)
            )
            .then(|| vertex_traffic_type_service_tier(reported))
            .flatten()
        });
    if let Some(tier) = usage_tier {
        apply_service_tier_with_source(usage, tier, ServiceTierSource::Usage, policy);
    }
    if shape == Some(UsageShape::MuseResponses) {
        let images = reported.get("images_processed").and_then(Value::as_u64);
        let frames = reported
            .get("video_frames_processed")
            .and_then(Value::as_u64);
        if images.is_some() || frames.is_some() {
            let media = usage.media_usage.get_or_insert_default();
            media.segmented_images = images.or(media.segmented_images);
            media.segmented_frames = frames.or(media.segmented_frames);
        }
    }
    if let Some(iterations) = reported.get("iterations").filter(|v| !v.is_null()) {
        usage.iterations = Some(iterations.clone());
    }
    if matches!(
        shape,
        Some(UsageShape::XaiResponses | UsageShape::XaiChatCompletions | UsageShape::XaiImages)
    ) {
        if shape == Some(UsageShape::XaiImages) {
            usage.prefer_provider_cost_when_zero_token = true;
        }
        if let Some(ticks) = reported.get("cost_in_usd_ticks").and_then(Value::as_u64) {
            usage.provider_cost_usd_ticks = Some(ticks);
        }
        if let Some(tools_used) = reported
            .get("num_server_side_tools_used")
            .and_then(Value::as_u64)
        {
            usage.num_server_side_tools_used = Some(tools_used);
        }
        if let Some(sources_used) = reported.get("num_sources_used").and_then(Value::as_u64) {
            usage.num_sources_used = Some(sources_used);
        }
        if let Some(tool_usage) = reported
            .get("server_side_tool_usage")
            .and_then(parse_server_side_tool_usage)
        {
            usage.server_side_tool_usage = Some(tool_usage);
        }
    }
}

/// Merges one cumulative Interactions API snapshot. Its input includes cached
/// tokens and its output excludes thoughts, like `generateContent` counts.
fn merge_interaction_usage(usage: &mut UsageCounts, reported: &Value) {
    let count = |name: &str| reported.get(name).and_then(Value::as_u64);
    if let Some(input) = count("total_input_tokens") {
        usage.gross_input_tokens = Some(input);
        usage.input_includes_cached = true;
    }
    if let Some(cached) = reported
        .get("total_cached_tokens")
        .filter(|cached| !cached.is_null())
    {
        usage
            .cache_read_evidence
            .merge(CacheTokenEvidence::from_value(cached));
        if let Some(cached) = cached.as_u64() {
            usage.cache_read_input_tokens = cached;
        }
    }
    if let Some(gross) = usage.gross_input_tokens {
        usage.input_tokens = gross.saturating_sub(usage.cache_read_input_tokens);
    }
    if let Some(tool_use) = count("total_tool_use_tokens") {
        usage.tool_use_prompt_tokens = Some(tool_use);
    }
    if let Some(thoughts) = count("total_thought_tokens") {
        usage.thinking_tokens = thoughts;
    }
    if let Some(output) = count("total_output_tokens") {
        usage.last_candidates_tokens = output;
    }
    usage.output_tokens = usage
        .last_candidates_tokens
        .saturating_add(usage.thinking_tokens);
    if let Some(tokens) = gemini_image_tokens(reported.get("output_tokens_by_modality")) {
        usage.output_image_tokens = Some(tokens);
    }
    merge_modality_usage(usage, reported, Some(UsageShape::GeminiInteractions));
    // Google also counts tools that are not priced as a web search.
    let searches = reported
        .get("grounding_tool_count")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| tool.get("type").and_then(Value::as_str) == Some("google_search"))
        .filter_map(|tool| tool.get("count").and_then(Value::as_u64))
        .fold(0_u64, u64::saturating_add);
    if searches > 0 {
        usage
            .server_side_tool_usage
            .get_or_insert_default()
            .insert("web_search".to_owned(), searches);
    }
}

/// Whether the model returned audio in this interaction or stream event.
fn interaction_returns_audio(value: &Value) -> bool {
    let is_audio = |content: &Value| {
        content.get("type").and_then(Value::as_str) == Some("audio")
            && ["data", "uri"].into_iter().any(|source| {
                content
                    .get(source)
                    .and_then(Value::as_str)
                    .is_some_and(|source| !source.is_empty())
            })
    };
    let steps = value.get("steps").and_then(Value::as_array);
    value.get("delta").is_some_and(is_audio)
        || steps
            .into_iter()
            .flatten()
            .chain(value.get("step"))
            .filter(|step| step.get("type").and_then(Value::as_str) == Some("model_output"))
            .filter_map(|step| step.get("content")?.as_array())
            .flatten()
            .any(is_audio)
}

/// Whether a usage object measures its request. Gemini attaches
/// `usageMetadata` holding only `trafficType` to every streamed chunk; that is
/// not a measured zero. Neither is a zero for one part of the request: only
/// input and output, or input and the total, prove that nothing was used. A
/// positive total beside zero parts leaves tokens unexplained.
fn is_measured_usage(reported: &Value, shape: Option<UsageShape>) -> bool {
    const INPUT: [&str; 4] = [
        "promptTokenCount",
        "prompt_tokens",
        "input_tokens",
        "total_input_tokens",
    ];
    const OUTPUT: [&str; 5] = [
        "candidatesTokenCount",
        "responseTokenCount",
        "completion_tokens",
        "output_tokens",
        "total_output_tokens",
    ];
    const PARTS: [&str; 6] = [
        "thoughtsTokenCount",
        "cachedContentTokenCount",
        "toolUsePromptTokenCount",
        "total_thought_tokens",
        "total_cached_tokens",
        "total_tool_use_tokens",
    ];
    let count = |name: &&str| reported.get(*name).and_then(Value::as_u64);
    let embeds = match shape {
        Some(UsageShape::GeminiGenerateContent | UsageShape::GeminiInteractions) => false,
        Some(UsageShape::GeminiEmbed) => true,
        _ => return true,
    };
    let counted = INPUT
        .iter()
        .chain(&OUTPUT)
        .chain(&PARTS)
        .filter_map(count)
        .any(|tokens| tokens > 0);
    let total = count(&"totalTokenCount").or_else(|| count(&"total_tokens"));
    counted
        || (INPUT.iter().any(|name| count(name).is_some())
            && match total {
                Some(total) => total == 0,
                None => embeds || OUTPUT.iter().any(|name| count(name).is_some()),
            })
}

/// Normalize the `usageMetadata` of one Gemini message on its own.
///
/// `present` stays false when the object holds no token counter.
pub(crate) fn gemini_message_usage(usage_metadata: &Value) -> UsageCounts {
    let shape = Some(UsageShape::GeminiGenerateContent);
    let measured = is_measured_usage(usage_metadata, shape);
    let mut usage = UsageCounts {
        present: measured,
        billable_present: measured,
        ..UsageCounts::default()
    };
    merge_usage_value_for_shape_with_policy(
        &mut usage,
        usage_metadata,
        shape,
        ServiceTierMergePolicy::Standard,
    );
    usage
}

/// Add one message's split to a running total. A modality stays `None` until
/// some message reports it.
pub(crate) fn add_modality_usage(total: &mut Option<ModalityUsage>, add: Option<ModalityUsage>) {
    let Some(add) = add else {
        return;
    };
    let total = total.get_or_insert_with(ModalityUsage::default);
    for (total, add) in [
        (&mut total.input, add.input),
        (&mut total.cache_read, add.cache_read),
        (&mut total.tool_input, add.tool_input),
        (&mut total.output, add.output),
    ] {
        let mut sums = modality_buckets(*total);
        for (sum, add) in sums.iter_mut().zip(modality_buckets(add)) {
            if let Some(add) = add {
                *sum = Some(sum.unwrap_or_default().saturating_add(add));
            }
        }
        *total = modality_counts(sums);
    }
}

fn modality_buckets(counts: ModalityCounts) -> ModalityBuckets {
    [
        counts.text,
        counts.audio,
        counts.image,
        counts.video,
        counts.document,
    ]
}

fn modality_counts([text, audio, image, video, document]: ModalityBuckets) -> ModalityCounts {
    ModalityCounts {
        text,
        audio,
        image,
        video,
        document,
    }
}

fn bucket_sum(buckets: &ModalityBuckets) -> u64 {
    buckets
        .iter()
        .flatten()
        .fold(0, |sum, count| sum.saturating_add(*count))
}

/// Generated tokens without thinking. HTTP and Vertex Live name the counter
/// `candidatesTokenCount`, Developer Live `responseTokenCount`; a message
/// carrying both reports the same tokens twice.
fn gemini_output_count(reported: &Value) -> Option<u64> {
    ["candidatesTokenCount", "responseTokenCount"]
        .into_iter()
        .find_map(|name| reported.get(name).and_then(Value::as_u64))
}

fn gemini_output_details(reported: &Value) -> Option<&Value> {
    ["candidatesTokensDetails", "responseTokensDetails"]
        .into_iter()
        .find_map(|name| reported.get(name).filter(|details| details.is_array()))
}

/// `generateContent` and interactions spell the same breakdown differently.
fn gemini_modality_buckets(details: Option<&Value>) -> Option<ModalityBuckets> {
    let mut buckets = ModalityBuckets::default();
    for detail in details?.as_array()? {
        let index = match detail.get("modality").and_then(Value::as_str) {
            Some("TEXT" | "text") => 0,
            Some("AUDIO" | "audio") => 1,
            Some("IMAGE" | "image") => 2,
            Some("VIDEO" | "video") => 3,
            Some("DOCUMENT" | "document") => 4,
            _ => continue,
        };
        if let Some(count) = detail
            .get("tokenCount")
            .or_else(|| detail.get("tokens"))
            .and_then(Value::as_u64)
        {
            let bucket: &mut Option<u64> = &mut buckets[index];
            *bucket = Some(bucket.unwrap_or_default().saturating_add(count));
        }
    }
    buckets.iter().any(Option::is_some).then_some(buckets)
}

fn openai_modality_buckets(details: Option<&Value>) -> Option<ModalityBuckets> {
    let details = details?;
    let count = |name: &str| details.get(name).and_then(Value::as_u64);
    let buckets = [
        count("text_tokens"),
        count("audio_tokens"),
        count("image_tokens"),
        None,
        None,
    ];
    buckets.iter().any(Option::is_some).then_some(buckets)
}

/// Refresh `usage.modalities` from one reported usage object. Runs after the
/// aggregate counters are merged, because a split is only valid against them.
fn merge_modality_usage(usage: &mut UsageCounts, reported: &Value, shape: Option<UsageShape>) {
    let (prompt, cache, tool, output, output_total) = match shape {
        Some(UsageShape::GeminiGenerateContent) => (
            gemini_modality_buckets(reported.get("promptTokensDetails")),
            gemini_modality_buckets(reported.get("cacheTokensDetails")),
            gemini_modality_buckets(reported.get("toolUsePromptTokensDetails")),
            gemini_modality_buckets(gemini_output_details(reported)),
            usage.last_candidates_tokens,
        ),
        Some(UsageShape::GeminiInteractions) => (
            gemini_modality_buckets(reported.get("input_tokens_by_modality")),
            gemini_modality_buckets(reported.get("cached_tokens_by_modality")),
            gemini_modality_buckets(reported.get("tool_use_tokens_by_modality")),
            gemini_modality_buckets(reported.get("output_tokens_by_modality")),
            usage.last_candidates_tokens,
        ),
        // The Developer API spells the embedding breakdown `promptTokenDetails`.
        Some(UsageShape::GeminiEmbed) => (
            gemini_modality_buckets(
                reported
                    .get("promptTokenDetails")
                    .or_else(|| reported.get("promptTokensDetails")),
            ),
            None,
            None,
            None,
            0,
        ),
        Some(UsageShape::OpenaiChatCompletions) => {
            let prompt = openai_modality_buckets(reported.get("prompt_tokens_details"));
            let output = openai_modality_buckets(reported.get("completion_tokens_details"));
            // OpenAI sends `audio_tokens: 0` on every text request.
            if usage.reported_modalities.is_none()
                && ![prompt, output]
                    .into_iter()
                    .flatten()
                    .any(|buckets| buckets[1].is_some_and(|audio| audio > 0))
            {
                return;
            }
            (prompt, None, None, output, usage.output_tokens)
        }
        _ => return,
    };
    if usage.reported_modalities.is_none()
        && [prompt, cache, tool, output].iter().all(Option::is_none)
    {
        return;
    }

    let prompt_total = usage.gross_input_tokens.unwrap_or_default();
    let cache_total = usage.cache_read_input_tokens;
    let tool_total = usage.tool_use_prompt_tokens.unwrap_or_default();
    let splits = usage.reported_modalities.get_or_insert_default();
    let refresh = |split: &mut ReportedSplit, buckets: Option<ModalityBuckets>, total: u64| {
        if let Some(buckets) = buckets {
            *split = ReportedSplit { total, buckets };
        }
        if split.total == total {
            split.buckets
        } else {
            ModalityBuckets::default()
        }
    };
    let prompt = refresh(&mut splits.prompt, prompt, prompt_total);
    let cache = refresh(&mut splits.cache, cache, cache_total);
    let tool = refresh(&mut splits.tool, tool, tool_total);
    let output = refresh(&mut splits.output, output, output_total);

    let within = |buckets: ModalityBuckets, total: u64| {
        if bucket_sum(&buckets) <= total {
            buckets
        } else {
            ModalityBuckets::default()
        }
    };
    // Cache writes also leave `input_tokens`, and an unreadable cache counter
    // leaves the cached share unknown. Neither can be split by modality.
    let partitionable = usage.cache_read_evidence != CacheTokenEvidence::Invalid
        && prompt_total.checked_sub(cache_total) == Some(usage.input_tokens);
    let (input, cache_read) = partitionable
        .then(|| partition_prompt(prompt_total, prompt, cache_total, cache))
        .flatten()
        .unwrap_or_default();
    let modalities = ModalityUsage {
        input: modality_counts(input),
        cache_read: modality_counts(cache_read),
        tool_input: modality_counts(within(tool, tool_total)),
        output: modality_counts(within(output, output_total)),
    };
    if matches!(
        shape,
        Some(UsageShape::GeminiGenerateContent | UsageShape::GeminiInteractions)
    ) && modalities.input.image.is_some()
    {
        usage.input_image_tokens = modalities.input.image;
    }
    usage.modalities = Some(modalities);
}

/// Split a gross prompt into uncached and cached tokens per modality.
///
/// Returns `None` when the reported numbers contradict each other. When the
/// cached share could belong to more than one modality, the uncached split is
/// left empty instead of guessed.
fn partition_prompt(
    prompt_total: u64,
    prompt: ModalityBuckets,
    cache_total: u64,
    cache: ModalityBuckets,
) -> Option<(ModalityBuckets, ModalityBuckets)> {
    let prompt_sum = bucket_sum(&prompt);
    if prompt_sum > prompt_total {
        return None;
    }
    let complete = prompt_sum == prompt_total;
    // Cached tokens the provider did not attribute to a modality.
    let unattributed = cache_total.checked_sub(bucket_sum(&cache))?;

    let mut uncached = prompt;
    for (uncached, cached) in uncached.iter_mut().zip(cache) {
        let cached = cached.unwrap_or_default();
        match uncached {
            Some(count) => *count = count.checked_sub(cached)?,
            None if complete && cached > 0 => return None,
            None => {}
        }
    }
    if unattributed == 0 {
        return Some((uncached, cache));
    }

    let candidates = uncached
        .iter()
        .flatten()
        .filter(|count| **count > 0)
        .count();
    if !complete || (candidates != 1 && unattributed != bucket_sum(&uncached)) {
        return Some((ModalityBuckets::default(), cache));
    }
    let mut cached = cache;
    for (uncached, cached) in uncached.iter_mut().zip(cached.iter_mut()) {
        if let Some(count) = uncached.as_mut().filter(|count| **count > 0) {
            let moved = unattributed.min(*count);
            *count -= moved;
            *cached = Some(cached.unwrap_or_default().saturating_add(moved));
        }
    }
    Some((uncached, cached))
}

fn gemini_image_tokens(details: Option<&Value>) -> Option<u64> {
    let [_, _, image, _, _] = gemini_modality_buckets(details)?;
    image
}

fn gemini_candidates(value: &Value) -> Option<&[Value]> {
    value
        .get("candidates")
        .or_else(|| value.get("response")?.get("candidates"))?
        .as_array()
        .map(Vec::as_slice)
}

fn reconciled_gemini_usage(reported: &Value) -> bool {
    let count = |name: &str| reported.get(name).and_then(Value::as_u64);
    let (Some(prompt), Some(candidates), Some(total)) = (
        count("promptTokenCount"),
        count("candidatesTokenCount"),
        count("totalTokenCount"),
    ) else {
        return false;
    };
    if prompt == 0
        || candidates == 0
        || reported.get("cacheTokensDetails").is_some()
        || reported.get("toolUsePromptTokenCount").is_some()
    {
        return false;
    }
    let thoughts = reported
        .get("thoughtsTokenCount")
        .map_or(Some(0), Value::as_u64);
    prompt
        .checked_add(candidates)
        .and_then(|n| n.checked_add(thoughts?))
        == Some(total)
}

fn merge_gemini_candidates(usage: &mut UsageCounts, value: &Value) {
    let Some(candidates) = gemini_candidates(value) else {
        return;
    };
    usage.gemini_audio_returned = usage.gemini_audio_returned
        || candidates
            .iter()
            .filter_map(|candidate| candidate.get("content")?.get("parts")?.as_array())
            .flatten()
            .any(crate::lifecycle::gemini_part_has_audio);
    usage.gemini_finished |= candidates
        .iter()
        .any(|candidate| candidate.get("finishReason").and_then(Value::as_str) == Some("STOP"));
    gemini_grounding_usage(
        candidates
            .iter()
            .filter_map(|candidate| candidate.get("groundingMetadata")),
        usage,
    );
}

/// Record Google Search use from `groundingMetadata` objects. Repeated queries
/// count once per `usage`, so callers scope `usage` to one billed turn.
pub(crate) fn gemini_grounding_usage<'a>(
    metadata: impl Iterator<Item = &'a Value>,
    usage: &mut UsageCounts,
) {
    let prior_query_count = usage.gemini_search_query_digests.len();
    let mut query_list_present = false;
    let mut grounded = false;
    for metadata in metadata {
        if let Some(search_queries) = metadata.get("webSearchQueries").and_then(Value::as_array) {
            query_list_present = true;
            for query in search_queries
                .iter()
                .filter_map(Value::as_str)
                .filter(|q| !q.trim().is_empty())
            {
                usage
                    .gemini_search_query_digests
                    .insert(*blake3::hash(query.as_bytes()).as_bytes());
            }
        } else if let Some(chunks) = metadata.get("groundingChunks").and_then(Value::as_array) {
            // Sources show that a request was grounded, not how many searches
            // were executed. Other grounding providers do not bill Google Search.
            grounded |= chunks
                .iter()
                .any(|chunk| chunk.get("web").is_some_and(Value::is_object));
        }
    }
    let query_count = usage.gemini_search_query_digests.len();
    if query_count > prior_query_count {
        let tools = usage
            .server_side_tool_usage
            .get_or_insert_with(BTreeMap::new);
        tools.remove("google_search_grounded_request");
        // Response metadata gives an estimate; intermediates the model does not
        // cite can still be billed by Google.
        let observed = tools.entry("web_search".to_owned()).or_default();
        *observed = query_count as u64;
    } else if !query_list_present && grounded && usage.server_side_tool_usage.is_none() {
        usage.server_side_tool_usage = Some(BTreeMap::from([(
            "google_search_grounded_request".to_owned(),
            1,
        )]));
    }
}

fn parse_server_side_tool_usage(value: &Value) -> Option<BTreeMap<String, u64>> {
    let obj = value.as_object()?;
    let mut parsed = BTreeMap::new();
    for (tool, count) in obj {
        if let Some(count) = count.as_u64() {
            parsed.insert(tool.clone(), count);
        }
    }
    Some(parsed)
}

fn xai_outer_server_side_tool_usage(value: &Value) -> Option<BTreeMap<String, u64>> {
    value
        .get("server_side_tool_usage")
        .or_else(|| {
            value
                .get("response")
                .and_then(|response| response.get("server_side_tool_usage"))
        })
        .and_then(parse_server_side_tool_usage)
}

fn canonical_upstream_error_from_value(value: &Value) -> Option<CanonicalUpstreamError> {
    if value.get("object").and_then(Value::as_str) == Some("interaction")
        && value.get("status").and_then(Value::as_str) == Some("failed")
    {
        // The failure is certain even when the provider does not explain it.
        return Some(
            observe_http_error_value(value).unwrap_or_else(|| CanonicalUpstreamError {
                error_type: BoundedErrorType::parse(INTERACTION_FAILED),
                error_code: None,
                error_message: None,
                retry_after: None,
            }),
        );
    }
    let is_native_failed_response = value.get("object").and_then(Value::as_str) == Some("response")
        && value.get("status").and_then(Value::as_str) == Some("failed");
    if is_native_failed_response {
        return observe_http_error_value(value);
    }
    if value.get("type").and_then(Value::as_str) != Some("error") {
        return None;
    }
    let (error_type, error_message) = bounded_upstream_error(value);
    Some(CanonicalUpstreamError {
        error_type: Some(error_type?),
        error_code: None,
        error_message: Some(error_message?),
        retry_after: None,
    })
}

/// Extract a structured upstream error from an already-parsed HTTP error
/// response body.
///
/// Unlike [`canonical_upstream_error_from_value`], this does not require the
/// Anthropic `{"type":"error", ...}` envelope: any JSON object carrying an
/// `error` object qualifies, with `error.type` preferred over `error.code`.
///
/// Callers MUST only invoke this behind an upstream non-success status; the
/// extractor performs no status check, so the status gate is what prevents a
/// 200 body that merely contains error-shaped content from being
/// misclassified.
///
/// Type and message are independent: a type-only body still yields `Some` so
/// `upstream_error_type` stays groupable, and a message-only body preserves
/// the message. `None` is returned only when neither field is usable, so the
/// caller keeps its bounded raw-body fallback.
pub(crate) fn observe_http_error_value(value: &Value) -> Option<CanonicalUpstreamError> {
    let raw = crate::error_envelope::extract_raw_error_envelope(value);
    let error_obj = value.get("error").filter(|v| v.is_object());
    let error_code = raw
        .and_then(|envelope| envelope.error_code)
        .and_then(BoundedErrorCode::parse);
    let error_type = raw
        .into_iter()
        .flat_map(|envelope| {
            [
                envelope.error_type,
                envelope.error_code,
                envelope.error_status,
            ]
        })
        .flatten()
        .find_map(BoundedErrorType::parse)
        .or_else(|| {
            error_obj
                .and_then(|obj| obj.get("code"))
                .and_then(Value::as_u64)
                .and_then(|code| match code {
                    400 => Some("INVALID_ARGUMENT"),
                    401 => Some("UNAUTHENTICATED"),
                    403 => Some("PERMISSION_DENIED"),
                    404 => Some("NOT_FOUND"),
                    429 => Some("RESOURCE_EXHAUSTED"),
                    500 => Some("INTERNAL"),
                    503 => Some("UNAVAILABLE"),
                    _ => None,
                })
                .and_then(BoundedErrorType::parse)
        });
    let error_message = raw
        .and_then(|envelope| envelope.error_message)
        .map(BoundedErrorMessage::parse);
    let retry_after = error_obj
        .and_then(|obj| obj.get("details"))
        .and_then(Value::as_array)
        .and_then(|details| {
            details.iter().find_map(|detail| {
                (detail.get("@type").and_then(Value::as_str)
                    == Some("type.googleapis.com/google.rpc.RetryInfo"))
                .then(|| detail.get("retryDelay").and_then(Value::as_str))
                .flatten()
                .filter(|delay| valid_retry_delay(delay))
                .map(ToOwned::to_owned)
            })
        });
    if error_type.is_none()
        && error_message.is_none()
        && error_code.is_none()
        && retry_after.is_none()
    {
        return None;
    }
    Some(CanonicalUpstreamError {
        error_type,
        error_code,
        error_message,
        retry_after,
    })
}

fn valid_retry_delay(delay: &str) -> bool {
    if delay.is_empty() || delay.len() > 64 {
        return false;
    }
    let Some(number) = ["ms", "s", "m", "h"]
        .iter()
        .find_map(|unit| delay.strip_suffix(unit))
    else {
        return false;
    };
    !number.is_empty()
        && number.bytes().any(|byte| byte.is_ascii_digit())
        && number.bytes().filter(|&byte| byte == b'.').count() <= 1
        && number
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        && !number.starts_with('.')
        && !number.ends_with('.')
}

/// [`observe_http_error_value`] for a raw body buffer; parses once with
/// sonic-rs. Used by paths that never needed the body as JSON otherwise
/// (e.g. the streaming upstream-error fallback).
pub(crate) fn observe_http_error_body(body: &[u8]) -> Option<CanonicalUpstreamError> {
    let value = sonic_rs::from_slice::<Value>(body).ok()?;
    observe_http_error_value(&value)
}

/// Detect a mid-stream `event: error` (or `data: {"type":"error",...}`)
/// emission. Returns the upstream error's `type` and `message` if found, with
/// `signer`'s secret masked before the message cap is applied.
pub(crate) fn detect_mid_stream_error(
    event: &ParsedSseFrame,
    signer: &dyn Signer,
) -> Option<UpstreamStreamError> {
    detect_mid_stream_error_with(event, Some(signer))
}

fn detect_mid_stream_error_with(
    event: &ParsedSseFrame,
    signer: Option<&dyn Signer>,
) -> Option<UpstreamStreamError> {
    let value = event.value().ok().flatten()?;
    let type_str = value.get("type").and_then(Value::as_str);
    let top_level_error = value.get("error").filter(|error| !error.is_null());
    let interaction_failed = event.finished_interaction_failed() == Some(true);
    let interaction_error =
        interaction_failed || value.get("event_type").and_then(Value::as_str) == Some("error");
    let is_response_failed = type_str == Some("response.failed")
        || event.event_name() == Some(b"response.failed")
        || (value.get("object").and_then(Value::as_str) == Some("response")
            && value.get("status").and_then(Value::as_str) == Some("failed"));
    let nested_response_error = value
        .get("response")
        .and_then(|resp| resp.get("error"))
        .filter(|error| !error.is_null());
    if !event.is_named_error()
        && type_str != Some("error")
        && top_level_error.is_none()
        && !is_response_failed
        && nested_response_error.is_none()
        && !interaction_error
    {
        return None;
    }
    let error_source = if top_level_error.is_some() {
        value
    } else if let Some(response_obj) = value
        .get("response")
        .filter(|r| r.get("error").is_some_and(|error| !error.is_null()))
    {
        response_obj
    } else if let Some(interaction) = value.get("interaction").filter(|_| interaction_failed) {
        interaction
    } else {
        value
    };
    let (mut error_type, error_message) = bounded_upstream_error(error_source);
    let raw_envelope = crate::error_envelope::extract_raw_error_envelope(error_source);
    let error_obj = error_source.get("error").unwrap_or(error_source);
    let error_code = raw_envelope
        .and_then(|envelope| envelope.error_code)
        .or_else(|| {
            error_obj
                .get("code")
                .and_then(Value::as_str)
                .filter(|candidate| !candidate.is_empty())
        })
        .and_then(BoundedErrorCode::parse)
        .map(|code| scrub_string(signer, code.into_string()));
    if error_type.is_none() {
        let candidate_keys: &[&str] = if interaction_failed && error_source.get("error").is_none() {
            // The status of the interaction itself is no error name.
            &[]
        } else if is_response_failed || nested_response_error.is_some() || interaction_error {
            &["code", "status"]
        } else {
            &["status"]
        };
        error_type = candidate_keys
            .iter()
            .filter_map(|key| error_obj.get(*key).and_then(Value::as_str))
            .filter(|candidate| !candidate.is_empty())
            .find_map(BoundedErrorType::parse)
            .or_else(|| {
                raw_envelope
                    .filter(|envelope| envelope.is_flat)
                    .and_then(|envelope| envelope.error_type)
                    .and_then(BoundedErrorType::parse)
            });
    }
    if error_type.is_none() && is_response_failed {
        error_type = BoundedErrorType::parse("response_failed");
    }
    if error_type.is_none() && interaction_failed {
        error_type = BoundedErrorType::parse(INTERACTION_FAILED);
    }
    Some(UpstreamStreamError {
        error_type: error_type.map(|error_type| scrub_string(signer, error_type.into_string())),
        error_message: error_message.map(|message| message.finish(signer)),
        upstream_error_code: error_code,
    })
}

/// Detect an abnormal Anthropic message delta or Gemini candidate finish.
pub(crate) fn detect_abnormal_stop(event: &ParsedSseFrame) -> Option<AbnormalStop> {
    let value = event.value().ok().flatten()?;
    if value.get("type").and_then(Value::as_str) != Some("message_delta") {
        return gemini_abnormal_stop(value);
    }
    let delta = value.get("delta")?;
    abnormal_stop_from_fields(delta.get("stop_reason"), delta.get("stop_details"))
}

/// Detect a buffered Anthropic message stop or Gemini candidate finish.
pub(crate) fn detect_abnormal_stop_non_stream(value: &Value) -> Option<AbnormalStop> {
    if value.get("type").and_then(Value::as_str) != Some("message") {
        return gemini_abnormal_stop(value);
    }
    abnormal_stop_from_fields(value.get("stop_reason"), value.get("stop_details"))
}

fn gemini_abnormal_stop(value: &Value) -> Option<AbnormalStop> {
    if let Some(elements) = value.as_array() {
        return elements.iter().find_map(gemini_abnormal_stop);
    }
    gemini_candidates(value)?.iter().find_map(|candidate| {
        let reason = candidate.get("finishReason")?.as_str()?;
        if !matches!(
            reason,
            "SAFETY"
                | "RECITATION"
                | "LANGUAGE"
                | "OTHER"
                | "BLOCKLIST"
                | "PROHIBITED_CONTENT"
                | "SPII"
                | "MALFORMED_FUNCTION_CALL"
                | "IMAGE_SAFETY"
                | "IMAGE_PROHIBITED_CONTENT"
                | "IMAGE_RECITATION"
                | "IMAGE_OTHER"
                | "NO_IMAGE"
                | "UNEXPECTED_TOOL_CALL"
                | "TOO_MANY_TOOL_CALLS"
                | "MISSING_THOUGHT_SIGNATURE"
                | "MALFORMED_RESPONSE"
                | "ESCALATION"
                | "PUP_LIMITED_DISABLED"
        ) {
            return None;
        }
        Some(AbnormalStop {
            stop_reason: reason.to_owned(),
            category: None,
            explanation: None,
        })
    })
}

/// The recorded error code of an [`AbnormalStop`].
pub(crate) fn abnormal_stop_code(stop_reason: &str) -> UpstreamErrorCode {
    match stop_reason {
        // Gemini reports each safety and policy stop by its own name.
        "refusal"
        | "SAFETY"
        | "RECITATION"
        | "BLOCKLIST"
        | "PROHIBITED_CONTENT"
        | "SPII"
        | "IMAGE_SAFETY"
        | "IMAGE_PROHIBITED_CONTENT"
        | "IMAGE_RECITATION"
        | "ESCALATION"
        | "PUP_LIMITED_DISABLED" => UpstreamErrorCode::Refusal,
        "model_context_window_exceeded" => UpstreamErrorCode::ContextWindowExceeded,
        _ => UpstreamErrorCode::AbnormalStop,
    }
}

fn abnormal_stop_from_fields(
    stop_reason: Option<&Value>,
    stop_details: Option<&Value>,
) -> Option<AbnormalStop> {
    let stop_reason = stop_reason.and_then(Value::as_str)?;
    if !matches!(stop_reason, "refusal" | "model_context_window_exceeded") {
        return None;
    }
    Some(AbnormalStop {
        stop_reason: stop_reason.to_owned(),
        category: stop_details
            .and_then(|details| details.get("category"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        explanation: stop_details
            .and_then(|details| details.get("explanation"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn bounded_upstream_error(
    value: &Value,
) -> (Option<BoundedErrorType>, Option<BoundedErrorMessage>) {
    if let Some(raw) = crate::error_envelope::extract_raw_error_envelope(value) {
        return (
            raw.error_type.and_then(BoundedErrorType::parse),
            raw.error_message.map(BoundedErrorMessage::parse),
        );
    }
    let error_obj = value.get("error").unwrap_or(value);
    (
        error_obj
            .get("type")
            .and_then(Value::as_str)
            .and_then(BoundedErrorType::parse),
        error_obj
            .get("message")
            .and_then(Value::as_str)
            .map(BoundedErrorMessage::parse),
    )
}

/// Parse Anthropic's cache-creation fields into `(total, 5m, 1h)`.
///
/// A nested `cache_creation` object is authoritative. Anthropic's streaming
/// `message_delta` restates the flat cumulative total without that object, so
/// a flat-only update keeps the 1h tokens already reported for this response
/// (`prior_1h`). The rest is 5m: Anthropic caches server-tool results mid-response
/// with the 5-minute TTL, whatever TTL the request uses.
///
/// `usage.iterations` is not a substitute for the split. It also lists
/// compaction, advisor and declined-fallback calls, which the flat total omits.
fn parse_cache_creation_split(usage: &Value, prior_1h: u64) -> (u64, u64, u64) {
    let flat = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let nested = usage.get("cache_creation");
    if nested.is_some_and(Value::is_object) {
        return cache_creation_split(flat, nested);
    }
    let one_hour = prior_1h.min(flat);
    (flat, flat - one_hour, one_hour)
}

/// Unlike the accounting split, inference requires complete numeric evidence.
/// Never fill missing split buckets with zero or prefer a contradictory total.
fn cache_creation_evidence(usage: &Value) -> CacheTokenEvidence {
    let flat = usage.get("cache_creation_input_tokens");
    let nested = usage.get("cache_creation");
    let suffix_5m = usage.get("cache_creation_input_tokens_5m");
    let suffix_1h = usage.get("cache_creation_input_tokens_1h");
    if flat.is_none_or(Value::is_null)
        && nested.is_none_or(Value::is_null)
        && suffix_5m.is_none()
        && suffix_1h.is_none()
    {
        return CacheTokenEvidence::Unreported;
    }
    let flat_total = match flat {
        Some(value) => match value.as_u64() {
            Some(total) => Some(total),
            None => return CacheTokenEvidence::Invalid,
        },
        None => None,
    };
    let nested_total = match nested {
        Some(value) => {
            let Some(total) = value
                .get("ephemeral_5m_input_tokens")
                .and_then(Value::as_u64)
                .zip(
                    value
                        .get("ephemeral_1h_input_tokens")
                        .and_then(Value::as_u64),
                )
                .and_then(|(five_minute, one_hour)| five_minute.checked_add(one_hour))
            else {
                return CacheTokenEvidence::Invalid;
            };
            Some(total)
        }
        None => None,
    };
    let suffix_total = match (suffix_5m, suffix_1h) {
        (None, None) => None,
        (Some(five_minute), Some(one_hour)) => {
            let Some(total) = five_minute
                .as_u64()
                .zip(one_hour.as_u64())
                .and_then(|(five_minute, one_hour)| five_minute.checked_add(one_hour))
            else {
                return CacheTokenEvidence::Invalid;
            };
            Some(total)
        }
        _ => return CacheTokenEvidence::Invalid,
    };
    let total = flat_total.or(nested_total).or(suffix_total);
    if nested_total.is_some_and(|nested| Some(nested) != total)
        || suffix_total.is_some_and(|suffix| Some(suffix) != total)
    {
        return CacheTokenEvidence::Invalid;
    }
    match total {
        Some(0) => CacheTokenEvidence::Zero,
        Some(_) => CacheTokenEvidence::Positive,
        None => CacheTokenEvidence::Unreported,
    }
}

/// Splits `cache_creation` into `(total, 5m, 1h)`.
///
/// The nested `cache_creation` object is authoritative when it carries numbers. The
/// `m5 == 0 && m1 == 0` branch is defensive hardening, not a documented provider shape: it keeps a
/// positive flat `cache_creation_input_tokens` from being dropped if the nested object ever
/// arrives present-but-empty. That path has to guess a bucket and picks 5m, the provider default
/// and the TTL Anthropic uses for its own server-tool breakpoints. If a 1h write ever reached us
/// this way it would be priced at 1.25x base input instead of 2.0x.
pub(crate) fn cache_creation_split(flat: u64, nested: Option<&Value>) -> (u64, u64, u64) {
    if let Some(cc) = nested.and_then(Value::as_object) {
        let m5 = cc
            .get("ephemeral_5m_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let m1 = cc
            .get("ephemeral_1h_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if m5 == 0 && m1 == 0 && flat > 0 {
            return (flat, flat, 0);
        }
        return (m5.saturating_add(m1), m5, m1);
    }
    (flat, flat, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse_frame::SseEventParseError;
    use serde_json::json;

    fn parse_sse_event(raw: &[u8]) -> ParsedSseFrame {
        ParsedSseFrame::parse_raw_event(raw)
            .or_else(|| ParsedSseFrame::parse_raw_event(&[raw, b"\n\n".as_slice()].concat()))
            .expect("one dispatched SSE event")
    }

    fn raw_event(payload: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"event: message_delta\ndata: ");
        out.extend_from_slice(payload.as_bytes());
        out.extend_from_slice(b"\n\n");
        out
    }

    fn accumulate_raw_sse_usage(raw: &[u8], usage: &mut UsageCounts) -> SseUsageUpdate {
        let event = parse_sse_event(raw);
        accumulate_sse_usage(&event, usage)
    }

    fn detect_raw_mid_stream_error(raw: &[u8]) -> Option<UpstreamStreamError> {
        let event = parse_sse_event(raw);
        detect_mid_stream_error_with(&event, None)
    }

    #[test]
    fn gemini_total_requires_a_complete_consistent_snapshot() {
        use serde_json::json;
        let mut usage =
            json!({"promptTokenCount":100,"candidatesTokenCount":7,"totalTokenCount":107});
        assert!(reconciled_gemini_usage(&usage));
        for (field, value) in [
            ("thoughtsTokenCount", json!("bad")),
            ("cacheTokensDetails", json!([{"tokenCount":40}])),
            ("toolUsePromptTokenCount", json!(2)),
            ("totalTokenCount", json!(109)),
            ("candidatesTokenCount", json!(null)),
            ("promptTokenCount", json!(u64::MAX)),
        ] {
            let mut bad = usage.clone();
            bad[field] = value;
            assert!(!reconciled_gemini_usage(&bad));
        }
        usage["thoughtsTokenCount"] = json!(2);
        usage["totalTokenCount"] = json!(109);
        assert!(reconciled_gemini_usage(&usage));
    }

    #[test]
    fn gemini_split_snapshots_do_not_imply_full_price_from_inconsistent_totals() {
        for (prior, expected) in [
            (r#"{"thoughtsTokenCount":5}"#, false),
            (r#"{"cacheTokensDetails":[{"tokenCount":50}]}"#, false),
            (r#"{"toolUsePromptTokenCount":10}"#, false),
            (r#"{"promptTokenCount":10000}"#, true),
        ] {
            let mut usage = UsageCounts::default();
            for reported in [
                prior,
                r#"{"promptTokenCount":10000,"candidatesTokenCount":7,"totalTokenCount":10007}"#,
            ] {
                let data = format!("data: {{\"usageMetadata\":{reported}}}\n\n");
                accumulate_sse_usage_for_shape(
                    &parse_sse_event(data.as_bytes()),
                    &mut usage,
                    UsageShape::GeminiGenerateContent,
                );
            }
            assert_eq!(usage.gemini_usage_reconciled, expected, "{prior}");
        }
    }

    #[test]
    fn gemini_cached_content_evidence_distinguishes_positive_zero_and_absent() {
        for (payload, expected) in [
            (serde_json::json!({}), CacheTokenEvidence::Unreported),
            (
                serde_json::json!({"cachedContentTokenCount": 0}),
                CacheTokenEvidence::Zero,
            ),
            (
                serde_json::json!({"cachedContentTokenCount": 17}),
                CacheTokenEvidence::Positive,
            ),
        ] {
            let usage = observe_non_stream_json_value_for_shape(
                &serde_json::json!({"usageMetadata": payload}),
                UsageShape::GeminiGenerateContent,
            )
            .usage;
            assert_eq!(usage.cache_read_evidence, expected);
        }
    }

    #[test]
    fn cache_creation_evidence_requires_complete_numeric_zero() {
        for (reported, expected_evidence, expected_counts) in [
            (r#"{}"#, CacheTokenEvidence::Unreported, (0, 0, 0)),
            (
                r#"{"cache_creation_input_tokens":null}"#,
                CacheTokenEvidence::Unreported,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":null}"#,
                CacheTokenEvidence::Unreported,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0}"#,
                CacheTokenEvidence::Zero,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}"#,
                CacheTokenEvidence::Zero,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}"#,
                CacheTokenEvidence::Zero,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":7}"#,
                CacheTokenEvidence::Positive,
                (7, 7, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":3}}"#,
                CacheTokenEvidence::Positive,
                (5, 2, 3),
            ),
            (
                r#"{"cache_creation_input_tokens":null,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation":null}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":{}}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":0}}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_1h_input_tokens":0}}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":null}}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation":{}}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":0}}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":3}}"#,
                CacheTokenEvidence::Invalid,
                (5, 2, 3),
            ),
            (
                r#"{"cache_creation_input_tokens":7,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}"#,
                CacheTokenEvidence::Invalid,
                (7, 7, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":9,"cache_creation":{"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":3}}"#,
                CacheTokenEvidence::Invalid,
                (5, 2, 3),
            ),
            (
                r#"{"cache_creation_input_tokens":"0"}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":false}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":-1}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0.5}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":[]}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":18446744073709551615,"ephemeral_1h_input_tokens":1}}"#,
                CacheTokenEvidence::Invalid,
                (u64::MAX, u64::MAX, 1),
            ),
        ] {
            let body = format!(r#"{{"usage":{reported}}}"#);
            let observation = observe_non_stream_json_body(body.as_bytes());
            let usage = observation.usage;
            assert_eq!(
                usage.cache_creation_evidence, expected_evidence,
                "{reported}"
            );
            assert_eq!(
                (
                    usage.cache_creation_input_tokens,
                    usage.cache_creation_input_tokens_5m,
                    usage.cache_creation_input_tokens_1h,
                ),
                expected_counts,
                "numeric accounting must remain unchanged: {reported}",
            );
        }
    }

    #[test]
    fn cache_creation_suffix_evidence_requires_complete_consistent_numeric_pair() {
        for (reported, expected_evidence, expected_counts) in [
            (
                r#"{"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Zero,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0},"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Zero,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":2,"cache_creation_input_tokens_1h":3}"#,
                CacheTokenEvidence::Positive,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":3},"cache_creation_input_tokens_5m":2,"cache_creation_input_tokens_1h":3}"#,
                CacheTokenEvidence::Positive,
                (5, 2, 3),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":null,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":null}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":"0","cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":"0"}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":-1,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":0.5}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":false,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens_5m":18446744073709551615,"cache_creation_input_tokens_1h":1}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation_input_tokens_5m":1,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":1,"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (1, 1, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0},"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":1}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":3},"cache_creation_input_tokens_5m":0,"cache_creation_input_tokens_1h":0}"#,
                CacheTokenEvidence::Invalid,
                (5, 2, 3),
            ),
            (
                r#"{"cache_creation_input_tokens":5,"cache_creation_input_tokens_5m":2,"cache_creation_input_tokens_1h":4}"#,
                CacheTokenEvidence::Invalid,
                (5, 5, 0),
            ),
            (
                r#"{"cache_creation_input_tokens":0,"cache_creation_input_tokens_5m":0}"#,
                CacheTokenEvidence::Invalid,
                (0, 0, 0),
            ),
        ] {
            let body = format!(r#"{{"usage":{reported}}}"#);
            let mut usage = observe_non_stream_json_body(body.as_bytes()).usage;
            merge_usage_value_for_shape(
                &mut usage,
                &serde_json::json!({"cache_read_input_tokens": 2400}),
                None,
            );
            assert_eq!(
                usage.cache_creation_evidence, expected_evidence,
                "{reported}"
            );
            assert_eq!(
                usage.has_affirmative_read_only_cache_usage(),
                expected_evidence == CacheTokenEvidence::Zero,
                "{reported}"
            );
            assert_eq!(
                (
                    usage.cache_creation_input_tokens,
                    usage.cache_creation_input_tokens_5m,
                    usage.cache_creation_input_tokens_1h,
                ),
                expected_counts,
                "numeric accounting must remain unchanged: {reported}",
            );
        }
    }

    #[test]
    fn cache_creation_evidence_survives_missing_and_null_sse_updates() {
        for initial in [
            r#"{"cache_read_input_tokens":2400,"cache_creation_input_tokens":0}"#,
            r#"{"cache_read_input_tokens":2400,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}"#,
        ] {
            let mut usage = UsageCounts::default();
            let start = format!(
                "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"usage\":{initial}}}}}\n\n"
            );
            assert!(accumulate_raw_sse_usage(start.as_bytes(), &mut usage).message_start_usage);
            assert!(usage.has_affirmative_read_only_cache_usage());
            for reported in [
                r#"{"output_tokens":17}"#,
                r#"{"cache_creation_input_tokens":null,"cache_read_input_tokens":null}"#,
                r#"{"cache_creation":null}"#,
            ] {
                let frame = raw_event(&format!(r#"{{"type":"message_delta","usage":{reported}}}"#));
                accumulate_raw_sse_usage(&frame, &mut usage);
                assert!(usage.has_affirmative_read_only_cache_usage(), "{reported}");
                assert_eq!(usage.cache_read_input_tokens, 2_400);
                assert_eq!(usage.cache_creation_input_tokens, 0);
                assert_eq!(usage.output_tokens, 17);
            }
        }
    }

    #[test]
    fn partial_nested_sse_snapshots_do_not_combine_into_zero_evidence() {
        let mut usage = UsageCounts::default();
        for reported in [
            r#"{"cache_read_input_tokens":2400,"cache_creation":{"ephemeral_5m_input_tokens":0}}"#,
            r#"{"cache_creation":{"ephemeral_1h_input_tokens":0}}"#,
            r#"{"cache_creation_input_tokens":null}"#,
        ] {
            let frame = raw_event(&format!(r#"{{"type":"message_delta","usage":{reported}}}"#));
            accumulate_raw_sse_usage(&frame, &mut usage);
            assert_eq!(usage.cache_creation_input_tokens, 0);
            assert_eq!(usage.cache_creation_evidence, CacheTokenEvidence::Invalid);
            assert!(!usage.has_affirmative_read_only_cache_usage());
        }
    }

    #[test]
    fn complete_sse_cache_evidence_replaces_previous_cumulative_snapshot() {
        let mut usage = UsageCounts::default();
        for (reported, expected_creation, read_only) in [
            (
                r#"{"cache_read_input_tokens":2400,"cache_creation_input_tokens":9}"#,
                9,
                false,
            ),
            (r#"{"cache_creation_input_tokens":0}"#, 0, true),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":0}}"#,
                0,
                false,
            ),
            (
                r#"{"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}"#,
                0,
                true,
            ),
            (r#"{"cache_read_input_tokens":"2400"}"#, 0, false),
            (r#"{"cache_read_input_tokens":2400}"#, 0, true),
            (r#"{"cache_read_input_tokens":0}"#, 0, false),
        ] {
            let frame = raw_event(&format!(r#"{{"type":"message_delta","usage":{reported}}}"#));
            accumulate_raw_sse_usage(&frame, &mut usage);
            assert_eq!(
                usage.cache_creation_input_tokens, expected_creation,
                "{reported}"
            );
            assert_eq!(
                usage.has_affirmative_read_only_cache_usage(),
                read_only,
                "{reported}"
            );
        }
    }

    #[test]
    fn parsed_event_joins_multiline_data_for_all_observers() {
        let raw = b"event: message_delta\r\ndata: {\"type\":\"message_delta\",\r\ndata: \"usage\":{\"output_tokens\":17}}\r\n\r\n";
        let event = parse_sse_event(raw);
        let mut usage = UsageCounts::default();

        let update = accumulate_sse_usage(&event, &mut usage);

        assert_eq!(event.event_name(), Some(b"message_delta".as_slice()));
        assert!(!update.message_stop);
        assert_eq!(usage.output_tokens, 17);
    }

    #[test]
    fn json_type_takes_precedence_over_sse_event_name() {
        let raw = b"event: message_stop\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":19}}\n\n";
        let event = parse_sse_event(raw);
        let mut usage = UsageCounts::default();

        let update = accumulate_sse_usage(&event, &mut usage);

        assert_eq!(event.event_type(), Some("message_delta"));
        assert!(!update.message_stop);
        assert_eq!(usage.output_tokens, 19);
    }

    #[test]
    fn malformed_payload_is_available_to_fail_closed_observers() {
        let event = parse_sse_event(b"event: content_block_start\ndata: {not-json}\n\n");

        assert_eq!(event.value(), Err(SseEventParseError::InvalidData));
    }

    #[test]
    fn later_error_event_name_classifies_mid_stream_error() {
        let raw = "event: message_delta\nevent:\u{a0}error\u{a0}\ndata: {\"type\":\"message_delta\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"later named error\"}}\n\n";
        let event = parse_sse_event(raw.as_bytes());

        let error = detect_mid_stream_error_with(&event, None).expect("later event:error detected");

        assert_eq!(event.event_name(), Some("\u{a0}error\u{a0}".as_bytes()));
        assert_eq!(error.error_type.as_deref(), Some("overloaded_error"));
        assert_eq!(error.error_message.as_deref(), Some("later named error"));
    }
    #[test]
    fn response_completed_null_error_is_not_mid_stream_error() {
        let raw = b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"error\":null}}\n\n";
        assert!(detect_raw_mid_stream_error(raw).is_none());
        let top_level = b"data: {\"type\":\"response.completed\",\"error\":null}\n\n";
        assert!(detect_raw_mid_stream_error(top_level).is_none());
    }

    #[test]
    fn merges_full_anthropic_usage_object() {
        let mut usage = UsageCounts::default();
        let raw = raw_event(
            r#"{"type":"message_delta","usage":{"input_tokens":120,"output_tokens":48,"cache_creation_input_tokens":40,"cache_creation":{"ephemeral_5m_input_tokens":25,"ephemeral_1h_input_tokens":15},"cache_read_input_tokens":10,"output_tokens_details":{"thinking_tokens":12},"server_tool_use":{"web_search_requests":3,"web_fetch_requests":1},"service_tier":"priority","inference_geo":"us-east"}}"#,
        );
        accumulate_raw_sse_usage(&raw, &mut usage);
        assert!(usage.present);
        assert_eq!(usage.input_tokens, 120);
        assert_eq!(usage.output_tokens, 48);
        assert_eq!(usage.cache_creation_input_tokens, 40);
        assert_eq!(usage.cache_creation_input_tokens_5m, 25);
        assert_eq!(usage.cache_creation_input_tokens_1h, 15);
        assert_eq!(usage.cache_read_input_tokens, 10);
        assert_eq!(usage.thinking_tokens, 12);
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));
    }

    #[test]
    fn anthropic_sse_flat_cache_creation_update_keeps_ttl_split() {
        let start_1h = r#"{"type":"message_start","message":{"usage":{"input_tokens":3,"cache_creation_input_tokens":86638,"cache_read_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":86638},"output_tokens":1}}}"#;
        let start_small = r#"{"type":"message_start","message":{"usage":{"input_tokens":3,"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":1000},"output_tokens":1}}}"#;
        for (frames, expected) in [
            (
                vec![
                    start_1h,
                    r#"{"type":"message_delta","usage":{"input_tokens":3,"cache_creation_input_tokens":86638,"cache_read_input_tokens":0,"output_tokens":512,"iterations":[{"type":"message","input_tokens":3,"output_tokens":512,"cache_creation_input_tokens":86638,"cache_read_input_tokens":0,"cache_creation":{"ephemeral_1h_input_tokens":86638,"ephemeral_5m_input_tokens":0}}]}}"#,
                ],
                (86638, 0, 86638),
            ),
            (
                vec![
                    start_1h,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":86638,"output_tokens":512}}"#,
                ],
                (86638, 0, 86638),
            ),
            // Totals are cumulative, so a repeated one must not add 5m again.
            (
                vec![
                    start_small,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":1500,"output_tokens":9}}"#,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":1500,"output_tokens":12}}"#,
                ],
                (1500, 500, 1000),
            ),
            // The 1h bucket never exceeds the latest total.
            (
                vec![
                    start_small,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":400,"output_tokens":9}}"#,
                ],
                (400, 0, 400),
            ),
            (
                vec![
                    start_small,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":0,"output_tokens":9}}"#,
                ],
                (0, 0, 0),
            ),
            // An explicit nested split on message_delta stays authoritative.
            (
                vec![
                    start_small,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_5m_input_tokens":1000,"ephemeral_1h_input_tokens":0}}}"#,
                ],
                (1000, 1000, 0),
            ),
            // Explicit nulls on a later frame preserve the recorded split.
            (
                vec![
                    start_1h,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":null,"cache_creation":null,"output_tokens":42}}"#,
                ],
                (86638, 0, 86638),
            ),
            // With no split ever reported, the flat total defaults to 5m.
            (
                vec![
                    r#"{"type":"message_start","message":{"usage":{"cache_creation_input_tokens":700}}}"#,
                    r#"{"type":"message_delta","usage":{"cache_creation_input_tokens":700}}"#,
                ],
                (700, 700, 0),
            ),
        ] {
            let mut usage = UsageCounts::default();
            for frame in &frames {
                accumulate_raw_sse_usage(&raw_event(frame), &mut usage);
            }
            assert_eq!(
                (
                    usage.cache_creation_input_tokens,
                    usage.cache_creation_input_tokens_5m,
                    usage.cache_creation_input_tokens_1h,
                ),
                expected,
                "{frames:?}"
            );
        }
    }

    #[test]
    fn openai_cache_write_tokens_are_subtracted_from_gross_input() {
        let mut usage = UsageCounts::default();
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens": 100,
                "input_tokens_details": {
                    "cached_tokens": 20,
                    "cache_write_tokens": 30,
                },
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_eq!(usage.cache_creation_input_tokens, 0);
        assert_eq!(usage.cache_write_input_tokens, Some(30));
        assert_eq!(usage.input_tokens, 50);
    }
    #[test]
    fn openai_responses_preserve_provider_write_lifetimes_and_zeroes() {
        let mut usage = UsageCounts::default();
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens": 100,
                "input_tokens_details": {
                    "cached_tokens": 20,
                    "cache_write_tokens": 30,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": 0,
                        "ttl_12h_tokens": 30
                    }
                },
                "service_tier": "priority"
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_eq!(usage.cache_read_input_tokens, 20);
        assert_eq!(usage.cache_write_input_tokens, Some(30));
        assert_eq!(usage.cache_write_input_tokens_30m, Some(0));
        assert_eq!(usage.cache_write_input_tokens_12h, Some(30));
        assert_eq!(usage.input_tokens, 50);
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));
    }

    #[test]
    fn native_cache_write_is_independent_of_anthropic_creation() {
        for (write, expected_write, evidence, expected_input) in [
            (
                serde_json::json!(300),
                Some(300),
                CacheTokenEvidence::Positive,
                450,
            ),
            (
                serde_json::json!("bad"),
                None,
                CacheTokenEvidence::Invalid,
                750,
            ),
        ] {
            let mut usage = UsageCounts::default();
            merge_usage_value_for_shape(
                &mut usage,
                &serde_json::json!({
                    "input_tokens": 1000,
                    "cache_creation_input_tokens": 50,
                    "input_tokens_details": {
                        "cached_tokens": 200,
                        "cache_write_tokens": write
                    }
                }),
                Some(UsageShape::OpenaiResponses),
            );
            assert_eq!(usage.cache_creation_input_tokens, 50);
            assert_eq!(usage.cache_creation_evidence, CacheTokenEvidence::Positive);
            assert_eq!(usage.cache_write_input_tokens, expected_write);
            assert_eq!(usage.cache_write_evidence, evidence);
            assert_eq!(usage.input_tokens, expected_input);
        }
    }

    #[test]
    fn native_cache_write_official_aggregate_and_ttl_shapes_subtract_once() {
        for (name, details, expected_write, expected_30m, expected_12h, expected_input) in [
            (
                "absent",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {"cached_tokens": 20}
                }),
                None,
                None,
                None,
                80,
            ),
            (
                "aggregate with absent ttl",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 30
                    }
                }),
                Some(30),
                None,
                None,
                50,
            ),
            (
                "zero",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 0,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 0,
                            "ttl_12h_tokens": 0
                        }
                    }
                }),
                Some(0),
                Some(0),
                Some(0),
                80,
            ),
            (
                "positive",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 30,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 0,
                            "ttl_12h_tokens": 30
                        }
                    }
                }),
                Some(30),
                Some(0),
                Some(30),
                50,
            ),
            (
                "mixed",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 30,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 10,
                            "ttl_12h_tokens": 20
                        }
                    }
                }),
                Some(30),
                Some(10),
                Some(20),
                50,
            ),
            (
                "ttl buckets do not synthesize aggregate",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 10,
                            "ttl_12h_tokens": 20
                        }
                    }
                }),
                None,
                Some(10),
                Some(20),
                80,
            ),
        ] {
            let mut usage = UsageCounts::default();
            merge_usage_value_for_shape(&mut usage, &details, Some(UsageShape::OpenaiResponses));
            assert_eq!(usage.cache_write_input_tokens, expected_write, "{name}");
            assert_eq!(usage.cache_write_input_tokens_30m, expected_30m, "{name}");
            assert_eq!(usage.cache_write_input_tokens_12h, expected_12h, "{name}");
            assert_eq!(usage.input_tokens, expected_input, "{name}");
        }
    }

    #[test]
    fn native_cache_write_sse_preserves_absent_and_null_but_clears_invalid_then_recovers() {
        let mut usage = UsageCounts::default();
        for (payload, expected_write, expected_read) in [
            (
                r#"{"type":"message_delta","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":20,"cache_write_tokens":30}}}"#,
                Some(30),
                20,
            ),
            (
                r#"{"type":"message_delta","usage":{"input_tokens_details":{"cache_write_tokens":null}}}"#,
                Some(30),
                20,
            ),
            (
                r#"{"type":"message_delta","usage":{"input_tokens_details":{}}}"#,
                Some(30),
                20,
            ),
            (
                r#"{"type":"message_delta","usage":{"input_tokens_details":{"cached_tokens":2400,"cache_write_tokens":"bad"}}}"#,
                None,
                2400,
            ),
            (
                r#"{"type":"message_delta","usage":{"input_tokens_details":{"cache_write_tokens":7}}}"#,
                Some(7),
                2400,
            ),
        ] {
            let frame = format!("event: message_delta\ndata: {payload}\n\n");
            let event = parse_sse_event(frame.as_bytes());
            accumulate_sse_usage_for_shape(&event, &mut usage, UsageShape::OpenaiResponses);
            assert_eq!(usage.cache_write_input_tokens, expected_write, "{payload}");
            assert_eq!(usage.cache_read_input_tokens, expected_read, "{payload}");
            assert_eq!(
                usage.cache_write_evidence,
                if expected_write.is_none() {
                    CacheTokenEvidence::Invalid
                } else {
                    CacheTokenEvidence::Positive
                },
                "{payload}"
            );
        }
    }

    #[test]
    fn native_cache_write_malformed_with_positive_read_keeps_read_and_unknown_write() {
        let mut usage = UsageCounts::default();
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens": 100,
                "input_tokens_details": {
                    "cached_tokens": 64,
                    "cache_write_tokens": "not-a-number"
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_eq!(usage.cache_read_input_tokens, 64);
        assert_eq!(usage.cache_write_input_tokens, None);
        assert_eq!(usage.cache_write_evidence, CacheTokenEvidence::Invalid);
    }

    #[test]
    fn native_cache_write_bucket_only_overflow_is_invalid() {
        let mut usage = UsageCounts::default();
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens": 100,
                "input_tokens_details": {
                    "cached_tokens": 0,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": u64::MAX,
                        "ttl_12h_tokens": 1
                    }
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_eq!(usage.cache_write_input_tokens, None);
        assert_eq!(usage.cache_write_input_tokens_30m, None);
        assert_eq!(usage.cache_write_input_tokens_12h, None);
        assert_eq!(usage.cache_write_evidence, CacheTokenEvidence::Invalid);
        assert_eq!(usage.input_tokens, 100);
        assert_eq!(usage.cache_creation_input_tokens, 0);
    }

    #[test]
    fn native_cache_write_evidence_distinguishes_zero_positive_and_invalid() {
        for (reported, expected) in [
            (
                serde_json::json!({"input_tokens_details": {"cache_write_tokens": 0}}),
                CacheTokenEvidence::Zero,
            ),
            (
                serde_json::json!({"input_token_details": {"cache_write_tokens": 7}}),
                CacheTokenEvidence::Positive,
            ),
            (
                serde_json::json!({"input_tokens_details": {"cache_write_tokens": "7"}}),
                CacheTokenEvidence::Invalid,
            ),
            (serde_json::json!({}), CacheTokenEvidence::Unreported),
        ] {
            let mut usage = UsageCounts::default();
            merge_usage_value_for_shape(&mut usage, &reported, Some(UsageShape::OpenaiResponses));
            assert_eq!(usage.cache_write_evidence, expected, "{reported}");
            assert_eq!(
                usage.cache_creation_evidence,
                CacheTokenEvidence::Unreported
            );
        }
    }
    #[test]
    fn native_cache_write_invalid_ttl_shapes_fail_closed() {
        for (name, ttl_details) in [
            (
                "string bucket",
                serde_json::json!({"ttl_30m_tokens": "bad", "ttl_12h_tokens": 0}),
            ),
            (
                "negative bucket",
                serde_json::json!({"ttl_30m_tokens": -1, "ttl_12h_tokens": 0}),
            ),
            (
                "fractional bucket",
                serde_json::json!({"ttl_30m_tokens": 1.5, "ttl_12h_tokens": 0}),
            ),
            ("non-object details", serde_json::json!("bad")),
            (
                "fresh bucket sum differs from aggregate",
                serde_json::json!({"ttl_30m_tokens": 200, "ttl_12h_tokens": 50}),
            ),
            (
                "bucket exceeds aggregate",
                serde_json::json!({"ttl_30m_tokens": 301, "ttl_12h_tokens": 0}),
            ),
            (
                "bucket sum overflows",
                serde_json::json!({
                    "ttl_30m_tokens": u64::MAX,
                    "ttl_12h_tokens": 1
                }),
            ),
        ] {
            let mut usage = UsageCounts::default();
            merge_usage_value_for_shape(
                &mut usage,
                &serde_json::json!({
                    "input_tokens": 100,
                    "cache_creation_input_tokens": 7,
                    "input_tokens_details": {
                        "cache_write_tokens": 300,
                        "cache_write_tokens_details": ttl_details
                    }
                }),
                Some(UsageShape::OpenaiResponses),
            );

            assert_eq!(
                usage.cache_write_input_tokens, None,
                "{name}: aggregate must be unknown"
            );
            assert_eq!(
                usage.cache_write_input_tokens_30m, None,
                "{name}: 30m bucket must be unknown"
            );
            assert_eq!(
                usage.cache_write_input_tokens_12h, None,
                "{name}: 12h bucket must be unknown"
            );
            assert_eq!(
                usage.cache_write_evidence,
                CacheTokenEvidence::Invalid,
                "{name}: malformed native write must be fail-closed"
            );
            assert_eq!(
                usage.cache_creation_input_tokens, 7,
                "{name}: Anthropic creation must remain independent"
            );
            assert_eq!(
                usage.cache_creation_evidence,
                CacheTokenEvidence::Positive,
                "{name}: Anthropic creation evidence must remain independent"
            );
        }
    }

    #[test]
    fn native_cache_write_healthy_optional_shapes_preserve_unknowns_and_subtract_once() {
        for (
            name,
            reported,
            expected_write,
            expected_30m,
            expected_12h,
            expected_input,
            expected_evidence,
        ) in [
            (
                "zero buckets",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 0,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 0,
                            "ttl_12h_tokens": 0
                        }
                    }
                }),
                Some(0),
                Some(0),
                Some(0),
                80,
                CacheTokenEvidence::Zero,
            ),
            (
                "aggregate only",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 30
                    }
                }),
                Some(30),
                None,
                None,
                50,
                CacheTokenEvidence::Positive,
            ),
            (
                "one partial bucket",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 30,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 10
                        }
                    }
                }),
                Some(30),
                Some(10),
                None,
                50,
                CacheTokenEvidence::Positive,
            ),
            (
                "null buckets",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 30,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": null,
                            "ttl_12h_tokens": null
                        }
                    }
                }),
                Some(30),
                None,
                None,
                50,
                CacheTokenEvidence::Positive,
            ),
            (
                "null detail container",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens": 30,
                        "cache_write_tokens_details": null
                    }
                }),
                Some(30),
                None,
                None,
                50,
                CacheTokenEvidence::Positive,
            ),
            (
                "bucket-only does not infer aggregate",
                serde_json::json!({
                    "input_tokens": 100,
                    "input_tokens_details": {
                        "cached_tokens": 20,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 10,
                            "ttl_12h_tokens": 20
                        }
                    }
                }),
                None,
                Some(10),
                Some(20),
                80,
                CacheTokenEvidence::Unreported,
            ),
        ] {
            let mut usage = UsageCounts::default();
            merge_usage_value_for_shape(&mut usage, &reported, Some(UsageShape::OpenaiResponses));
            assert_eq!(usage.cache_write_input_tokens, expected_write, "{name}");
            assert_eq!(usage.cache_write_input_tokens_30m, expected_30m, "{name}");
            assert_eq!(usage.cache_write_input_tokens_12h, expected_12h, "{name}");
            assert_eq!(usage.cache_write_evidence, expected_evidence, "{name}");
            assert_eq!(
                usage.input_tokens, expected_input,
                "{name}: valid aggregate is deducted exactly once"
            );
        }
    }

    #[test]
    fn native_cache_write_cumulative_partial_invalid_recovery_contract() {
        let mut usage = UsageCounts::default();
        let assert_state =
            |usage: &UsageCounts, expected_write, expected_30m, expected_12h, expected_evidence| {
                assert_eq!(usage.cache_write_input_tokens, expected_write);
                assert_eq!(usage.cache_write_input_tokens_30m, expected_30m);
                assert_eq!(usage.cache_write_input_tokens_12h, expected_12h);
                assert_eq!(usage.cache_write_evidence, expected_evidence);
            };

        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens_details": {
                    "cache_write_tokens": 300,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": 200,
                        "ttl_12h_tokens": 100
                    }
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_state(
            &usage,
            Some(300),
            Some(200),
            Some(100),
            CacheTokenEvidence::Positive,
        );

        // A sparse cumulative update retains the missing bucket. Its known
        // sum only needs to stay within the newer aggregate.
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens_details": {
                    "cache_write_tokens": 500
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_state(
            &usage,
            Some(500),
            Some(200),
            Some(100),
            CacheTokenEvidence::Positive,
        );

        // The retained pair now exceeds the aggregate, so all native write
        // facts become unknown instead of leaving a mixed stale snapshot.
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens_details": {
                    "cache_write_tokens": 250
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_state(&usage, None, None, None, CacheTokenEvidence::Invalid);
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens_details": {
                    "cache_write_tokens": 300,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": 200,
                        "ttl_12h_tokens": 100
                    }
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_state(
            &usage,
            Some(300),
            Some(200),
            Some(100),
            CacheTokenEvidence::Positive,
        );

        // A malformed TTL update invalidates the whole native write snapshot.
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens_details": {
                    "cache_write_tokens": 300,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": "bad"
                    }
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_state(&usage, None, None, None, CacheTokenEvidence::Invalid);

        for reported in [
            serde_json::json!({
                "input_tokens_details": {
                    "cache_write_tokens": null,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": null
                    }
                }
            }),
            serde_json::json!({"input_tokens_details": {}}),
            serde_json::json!({
                "input_tokens_details": {
                    "cache_write_tokens_details": {"ttl_30m_tokens": 10}
                }
            }),
        ] {
            merge_usage_value_for_shape(&mut usage, &reported, Some(UsageShape::OpenaiResponses));
            assert_state(&usage, None, None, None, CacheTokenEvidence::Invalid);
        }

        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "input_tokens": 100,
                "input_tokens_details": {
                    "cached_tokens": 20,
                    "cache_write_tokens": 30,
                    "cache_write_tokens_details": {
                        "ttl_30m_tokens": 10,
                        "ttl_12h_tokens": 20
                    }
                }
            }),
            Some(UsageShape::OpenaiResponses),
        );
        assert_state(
            &usage,
            Some(30),
            Some(10),
            Some(20),
            CacheTokenEvidence::Positive,
        );
        assert_eq!(usage.input_tokens, 50);
    }

    #[test]
    fn gemini_service_tier_uses_camel_case_without_write_evidence() {
        let mut usage = UsageCounts::default();
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "promptTokenCount": 100,
                "cachedContentTokenCount": 20,
                "thoughtsTokenCount": 4,
                "candidatesTokenCount": 6,
                "toolUsePromptTokenCount": 3,
                "serviceTier": "flex"
            }),
            Some(UsageShape::GeminiGenerateContent),
        );
        assert_eq!(usage.cache_read_input_tokens, 20);
        assert_eq!(usage.cache_write_input_tokens, None);
        assert_eq!(usage.service_tier.as_deref(), Some("flex"));
    }

    #[test]
    fn gemini_observed_tiers_survive_buffered_streaming_and_wrapped_usage() {
        for alias in ["serviceTier", "service_tier"] {
            for (reported_tier, tier) in [
                ("FLEX", "flex"),
                ("PRIORITY", "priority"),
                ("STANDARD", "standard"),
            ] {
                for wrapped in [false, true] {
                    let reported = serde_json::json!({
                        "promptTokenCount": 100,
                        "cachedContentTokenCount": 20,
                        "candidatesTokenCount": 6,
                        "thoughtsTokenCount": 4,
                        (alias): reported_tier
                    });
                    let payload = if wrapped {
                        serde_json::json!({"response": {"usageMetadata": reported}})
                    } else {
                        serde_json::json!({"usageMetadata": reported})
                    };
                    let buffered = observe_non_stream_json_value_for_shape(
                        &payload,
                        UsageShape::GeminiGenerateContent,
                    )
                    .usage;
                    assert_eq!(buffered.service_tier.as_deref(), Some(tier));
                    assert_eq!(buffered.input_tokens, 80);
                    assert_eq!(buffered.output_tokens, 10);
                    assert_eq!(buffered.thinking_tokens, 4);

                    let raw = format!("data: {payload}\n\n");
                    let event = parse_sse_event(raw.as_bytes());
                    let mut streamed = UsageCounts::default();
                    accumulate_sse_usage_for_shape(
                        &event,
                        &mut streamed,
                        UsageShape::GeminiGenerateContent,
                    );
                    assert_eq!(streamed.service_tier.as_deref(), Some(tier));
                    for invalid in [serde_json::json!(null), serde_json::json!(7)] {
                        let payload = serde_json::json!({
                            "usageMetadata": {"promptTokenCount": 100, (alias): invalid}
                        });
                        let raw = format!("data: {payload}\n\n");
                        let event = parse_sse_event(raw.as_bytes());
                        accumulate_sse_usage_for_shape(
                            &event,
                            &mut streamed,
                            UsageShape::GeminiGenerateContent,
                        );
                        assert_eq!(streamed.service_tier.as_deref(), Some(tier));
                    }
                }
            }
        }
    }

    #[test]
    fn gemini_multimodal_usage_prunes_cached_images_and_preserves_stream_totals() {
        let body = serde_json::json!({
            "usageMetadata": {
                "promptTokenCount": 100,
                "cachedContentTokenCount": 20,
                "candidatesTokenCount": 15,
                "thoughtsTokenCount": 5,
                "promptTokensDetails": [
                    {"modality": "IMAGE", "tokenCount": 14},
                    {"modality": "IMAGE", "tokenCount": 6},
                    {"modality": "AUDIO", "tokenCount": 7}
                ],
                "cacheTokensDetails": [{"modality": "IMAGE", "tokenCount": 4}],
                "candidatesTokensDetails": [
                    {"modality": "TEXT", "tokenCount": 6},
                    {"modality": "IMAGE", "tokenCount": 9}
                ]
            }
        });
        let buffered =
            observe_non_stream_json_value_for_shape(&body, UsageShape::GeminiGenerateContent).usage;
        let mut streamed = UsageCounts::default();
        let raw = format!("data: {body}\n\n");
        accumulate_sse_usage_for_shape(
            &parse_sse_event(raw.as_bytes()),
            &mut streamed,
            UsageShape::GeminiGenerateContent,
        );
        accumulate_sse_usage_for_shape(
            &parse_sse_event(b"data: {\"usageMetadata\":{\"candidatesTokenCount\":15}}\n\n"),
            &mut streamed,
            UsageShape::GeminiGenerateContent,
        );
        for usage in [buffered, streamed] {
            assert_eq!(usage.input_tokens, 80);
            assert_eq!(usage.input_image_tokens, Some(16));
            assert_eq!(usage.output_tokens, 20);
            assert_eq!(usage.output_image_tokens, Some(9));
        }
    }

    #[test]
    fn gemini_usage_only_and_blocked_streams_do_not_establish_completion() {
        let mut usage = UsageCounts::default();
        for (data, finished) in [
            (
                b"data: {\"usageMetadata\":{\"promptTokenCount\":8192}}\n\n".as_slice(),
                false,
            ),
            (
                b"data: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\n".as_slice(),
                false,
            ),
            (
                b"data: {\"response\":{\"candidates\":[{\"finishReason\":\"STOP\"}]}}\n\n"
                    .as_slice(),
                true,
            ),
        ] {
            accumulate_sse_usage_for_shape(
                &parse_sse_event(data),
                &mut usage,
                UsageShape::GeminiGenerateContent,
            );
            assert_eq!(usage.gemini_finished, finished);
        }
    }

    #[test]
    fn gemini_grounding_counts_queries_once_across_stream_frames_and_buffered_arrays() {
        let chunks_only = serde_json::json!({"candidates":[{"groundingMetadata":{
            "groundingChunks":[{"web":{}},{"web":{}}]
        }}]});
        let search_partial = serde_json::json!({"candidates":[{"groundingMetadata":{
            "webSearchQueries":["one","one"," ",null]
        }}]});
        let terminal = serde_json::json!({"response":{
            "candidates":[{"groundingMetadata":{
                "webSearchQueries":["two","three","two"],
                "groundingChunks":[{"web":{}}]
            }}],
            "usageMetadata":{"promptTokenCount":50}
        }});
        let mut streamed = UsageCounts::default();
        for body in [&chunks_only, &search_partial, &terminal, &terminal] {
            let raw = format!("data: {body}\n\n");
            accumulate_sse_usage_for_shape(
                &parse_sse_event(raw.as_bytes()),
                &mut streamed,
                UsageShape::GeminiGenerateContent,
            );
        }
        let buffered = observe_non_stream_json_value_for_shape(
            &serde_json::json!([chunks_only, search_partial, terminal, terminal]),
            UsageShape::GeminiGenerateContent,
        )
        .usage;
        for usage in [streamed, buffered] {
            assert!(usage.billable_present);
            assert_eq!(
                usage.server_side_tool_usage,
                Some(BTreeMap::from([("web_search".to_owned(), 3)]))
            );
        }

        for (metadata, expected) in [
            (
                serde_json::json!({"groundingChunks":[{"web":{}},{"web":{}}]}),
                Some(1),
            ),
            (
                serde_json::json!({"webSearchQueries":[],"groundingChunks":[{"web":{}}]}),
                None,
            ),
            (
                serde_json::json!({"groundingChunks":[{"retrievedContext":{}}]}),
                None,
            ),
        ] {
            let usage = observe_non_stream_json_value_for_shape(
                &serde_json::json!({"usageMetadata":{},"candidates":[{"groundingMetadata":metadata}]}),
                UsageShape::GeminiGenerateContent,
            ).usage;
            assert_eq!(
                usage.server_side_tool_usage,
                expected.map(|count| BTreeMap::from([(
                    "google_search_grounded_request".to_owned(),
                    count
                )])),
            );
        }
    }

    #[test]
    fn gemini_candidate_finishes_classify_buffered_and_streamed_abnormal_stops() {
        for (reason, abnormal) in [
            ("STOP", false),
            ("FINISH_REASON_UNSPECIFIED", false),
            ("CONTINUATION", false),
            ("MAX_TOKENS", false),
            ("SAFETY", true),
            ("RECITATION", true),
            ("IMAGE_PROHIBITED_CONTENT", true),
            ("UNEXPECTED_TOOL_CALL", true),
            ("MALFORMED_RESPONSE", true),
        ] {
            let body = serde_json::json!({"response":{"candidates":[{},{"finishReason":reason}]}});
            let raw = format!("data: {body}\n\n");
            let expected = abnormal.then_some(reason);
            let stream_stop = detect_abnormal_stop(&parse_sse_event(raw.as_bytes()));
            assert_eq!(
                stream_stop.as_ref().map(|s| s.stop_reason.as_str()),
                expected
            );
            let buffered_stop = detect_abnormal_stop_non_stream(&serde_json::json!([body]));
            assert_eq!(
                buffered_stop.as_ref().map(|s| s.stop_reason.as_str()),
                expected
            );
        }
    }

    #[test]
    fn gemini_cache_creation_tokens_are_not_synthesized_as_writes() {
        let mut usage = UsageCounts::default();
        merge_usage_value_for_shape(
            &mut usage,
            &serde_json::json!({
                "promptTokenCount": 100,
                "cachedContentTokenCount": 20,
                "cacheCreationTokenCount": 30,
            }),
            Some(UsageShape::GeminiGenerateContent),
        );
        assert_eq!(usage.cache_creation_input_tokens, 0);
        assert_eq!(usage.cache_write_input_tokens, None);
        assert_eq!(usage.input_tokens, 80);
    }

    #[test]
    fn empty_nested_cache_creation_falls_back_to_positive_flat_total() {
        let usage = serde_json::json!({
            "cache_creation": {},
            "cache_creation_input_tokens": 5_000,
        });

        assert_eq!(parse_cache_creation_split(&usage, 0), (5_000, 5_000, 0));
    }

    #[test]
    fn populated_nested_cache_creation_takes_precedence_over_flat_total() {
        let usage = serde_json::json!({
            "cache_creation": {
                "ephemeral_5m_input_tokens": 500,
                "ephemeral_1h_input_tokens": 500,
            },
            "cache_creation_input_tokens": 9_999,
        });

        assert_eq!(parse_cache_creation_split(&usage, 0), (1_000, 500, 500));
    }

    #[test]
    fn null_safe_merge_preserves_message_start_input_tokens() {
        let mut usage = UsageCounts::default();
        let start = raw_event(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":99,"output_tokens":1}}}"#,
        );
        accumulate_raw_sse_usage(&start, &mut usage);
        assert_eq!(usage.input_tokens, 99);

        // message_delta without input_tokens (null/absent). Must NOT zero out the 99.
        let delta = raw_event(r#"{"type":"message_delta","usage":{"output_tokens":50}}"#);
        accumulate_raw_sse_usage(&delta, &mut usage);
        assert_eq!(usage.input_tokens, 99);
        assert_eq!(usage.output_tokens, 50);
    }

    #[test]
    fn preserves_iterations_opaque() {
        let mut usage = UsageCounts::default();
        let raw = raw_event(
            r#"{"type":"message_delta","usage":{"output_tokens":10,"iterations":[{"type":"message","model":"claude-x","input_tokens":5,"output_tokens":10}]}}"#,
        );
        accumulate_raw_sse_usage(&raw, &mut usage);
        let preserved = usage.iterations.expect("iterations preserved");
        let arr = preserved.as_array().expect("iterations is array");
        assert_eq!(arr.len(), 1);
        assert_eq!(
            arr[0].get("model").and_then(Value::as_str),
            Some("claude-x")
        );
    }

    #[test]
    fn detect_mid_stream_error_from_named_event() {
        let raw = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"upstream overloaded\"}}\n\n";
        let err = detect_raw_mid_stream_error(raw).expect("detected");
        assert_eq!(err.error_type.as_deref(), Some("overloaded_error"));
        assert_eq!(err.error_message.as_deref(), Some("upstream overloaded"));
    }

    #[test]
    fn detect_mid_stream_error_from_data_type_only() {
        let raw = b"data: {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"too many\"}}\n\n";
        let err = detect_raw_mid_stream_error(raw).expect("detected");
        assert_eq!(err.error_type.as_deref(), Some("rate_limit_error"));
    }

    #[test]
    fn detect_mid_stream_error_ignores_normal_events() {
        let raw = raw_event(r#"{"type":"message_delta","usage":{"output_tokens":1}}"#);
        assert!(detect_raw_mid_stream_error(&raw).is_none());
    }

    #[test]
    fn detect_abnormal_stop_extracts_refusal_details() {
        let raw = raw_event(
            r#"{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"type":"refusal","category":"cyber","explanation":"declined","fallback_credit_token":null}},"usage":{"output_tokens":0}}"#,
        );
        let event = parse_sse_event(&raw);
        let stop = detect_abnormal_stop(&event).expect("abnormal stop");
        assert_eq!(stop.stop_reason, "refusal");
        assert_eq!(stop.category.as_deref(), Some("cyber"));
        assert_eq!(stop.explanation.as_deref(), Some("declined"));
    }

    #[test]
    fn detect_abnormal_stop_extracts_context_window_exceeded() {
        let raw = raw_event(
            r#"{"type":"message_delta","delta":{"stop_reason":"model_context_window_exceeded"},"usage":{"output_tokens":0}}"#,
        );
        let event = parse_sse_event(&raw);
        let stop = detect_abnormal_stop(&event).expect("abnormal stop");
        assert_eq!(stop.stop_reason, "model_context_window_exceeded");
        assert!(stop.category.is_none());
        assert!(stop.explanation.is_none());
    }

    #[test]
    fn detect_abnormal_stop_ignores_end_turn() {
        let raw = raw_event(
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}"#,
        );
        let event = parse_sse_event(&raw);
        assert!(detect_abnormal_stop(&event).is_none());
    }

    #[test]
    fn detect_abnormal_stop_ignores_missing_stop_reason() {
        let raw = raw_event(r#"{"type":"message_delta","usage":{"output_tokens":1}}"#);
        let event = parse_sse_event(&raw);
        assert!(detect_abnormal_stop(&event).is_none());
    }

    #[test]
    fn detect_abnormal_stop_non_stream_extracts_refusal_details() {
        let value = serde_json::json!({
            "type": "message",
            "stop_reason": "refusal",
            "stop_details": {
                "type": "refusal",
                "category": "reasoning_extraction",
                "explanation": "declined",
                "fallback_credit_token": null
            }
        });
        let stop = detect_abnormal_stop_non_stream(&value).expect("abnormal stop");
        assert_eq!(stop.stop_reason, "refusal");
        assert_eq!(stop.category.as_deref(), Some("reasoning_extraction"));
        assert_eq!(stop.explanation.as_deref(), Some("declined"));
    }

    #[test]
    fn detect_abnormal_stop_non_stream_ignores_non_message_bodies() {
        // Passthrough routes (count_tokens, models, catch-alls) can carry a
        // top-level `stop_reason` that is not a Messages stop reason.
        let value = serde_json::json!({
            "stop_reason": "refusal",
            "stop_details": {"category": "cyber", "explanation": "declined"}
        });
        assert!(detect_abnormal_stop_non_stream(&value).is_none());

        let value = serde_json::json!({
            "type": "error",
            "stop_reason": "refusal"
        });
        assert!(detect_abnormal_stop_non_stream(&value).is_none());

        let value = serde_json::json!({
            "type": "message",
            "stop_reason": "refusal"
        });
        let stop = detect_abnormal_stop_non_stream(&value).expect("abnormal stop");
        assert_eq!(stop.stop_reason, "refusal");
    }

    #[test]
    fn stream_error_message_cap_includes_truncation_marker() {
        let long_msg = "x".repeat(UPSTREAM_ERROR_MESSAGE_MAX_BYTES + 200);
        let raw = format!(
            "event: error\ndata: {{\"type\":\"error\",\"error\":{{\"type\":\"e\",\"message\":\"{long_msg}\"}}}}\n\n"
        );
        let err = detect_raw_mid_stream_error(raw.as_bytes()).expect("detected");
        let msg = err.error_message.expect("message present");
        assert!(msg.len() <= UPSTREAM_ERROR_MESSAGE_MAX_BYTES);
        assert!(msg.ends_with("..."));
    }

    #[test]
    fn canonical_error_body_extracts_structured_fields() {
        // Given
        let body = br#"{"type":"error","error":{"type":"rate_limit_error","message":"forced fake rate limit response"}}"#;

        // When
        let error = observe_non_stream_json_body(body)
            .canonical_error
            .expect("canonical error");

        // Then
        assert_eq!(error.error_type.expect("type").0, "rate_limit_error");
        assert_eq!(
            error.error_message.expect("message").0,
            "forced fake rate limit response"
        );
    }

    #[test]
    fn canonical_error_message_cap_includes_marker_on_utf8_boundary() {
        // Given
        let long_message = format!("{}🙂tail", "a".repeat(1023));
        let body = serde_json::json!({
            "type": "error",
            "error": {
                "type": "api_error",
                "message": long_message,
            }
        })
        .to_string();

        // When
        let error = observe_non_stream_json_body(body.as_bytes())
            .canonical_error
            .expect("canonical error with long message");

        // Then
        let message = error.error_message.expect("message").finish(None);
        assert_eq!(message.len(), UPSTREAM_ERROR_MESSAGE_MAX_BYTES);
        assert!(message.is_char_boundary(1021));
        assert_eq!(message, format!("{}...", "a".repeat(1021)));
    }

    #[test]
    fn canonical_error_message_preserves_exact_cap_and_bounds_ascii_and_emoji_excess() {
        // Given
        let cases = [
            ("a".repeat(1024), false),
            ("a".repeat(1025), true),
            ("🙂".repeat(256), false),
            ("🙂".repeat(257), true),
        ];

        // When / Then
        for (message, truncated) in cases {
            let body = serde_json::json!({
                "type": "error",
                "error": { "type": "api_error", "message": message },
            })
            .to_string();
            let error = observe_non_stream_json_body(body.as_bytes())
                .canonical_error
                .expect("canonical error");
            let extracted = error.error_message.expect("message").finish(None);
            assert!(extracted.len() <= UPSTREAM_ERROR_MESSAGE_MAX_BYTES);
            assert_eq!(extracted.ends_with("..."), truncated);
            if !truncated {
                assert_eq!(extracted, message);
            }
        }
    }

    #[test]
    fn canonical_error_type_accepts_256_bytes_and_rejects_oversized_values() {
        // Given
        let cases = [
            ("a".repeat(256), true),
            ("a".repeat(257), false),
            ("🙂".repeat(64), true),
            ("🙂".repeat(65), false),
        ];

        // When / Then
        for (error_type, accepted) in cases {
            let body = serde_json::json!({
                "type": "error",
                "error": { "type": error_type, "message": "bounded" },
            })
            .to_string();
            let error = observe_non_stream_json_body(body.as_bytes()).canonical_error;
            assert_eq!(error.is_some(), accepted, "type bytes={}", error_type.len());
        }
    }

    #[test]
    fn canonical_error_body_rejects_malformed_or_wrong_shapes() {
        // Given
        let controls: &[&[u8]] = &[
            b"",
            b"not-json",
            br#"{"type":"message","error":{"type":"rate_limit_error","message":"no"}}"#,
            br#"{"type":"error","error":{"message":"missing type"}}"#,
            br#"{"type":"error","error":{"type":"rate_limit_error"}}"#,
        ];

        // When / Then
        for body in controls {
            assert!(observe_non_stream_json_body(body).canonical_error.is_none());
        }
    }

    #[test]
    fn non_stream_observation_combines_usage_and_canonical_error() {
        // Given
        let body = br#"{"type":"error","error":{"type":"rate_limit_error","message":"bounded"},"usage":{"input_tokens":12,"output_tokens":3}}"#;

        // When
        let observation = observe_non_stream_json_body(body);

        // Then
        assert_eq!(observation.usage.input_tokens, 12);
        assert_eq!(observation.usage.output_tokens, 3);
        let error = observation.canonical_error.expect("canonical error");
        assert_eq!(error.error_type.expect("type").0, "rate_limit_error");
        assert_eq!(error.error_message.expect("message").0, "bounded");
    }

    #[test]
    fn http_error_body_does_not_require_outer_error_envelope() {
        // Given: non-Anthropic error bodies without `{"type":"error", ...}`.
        let bodies: &[&[u8]] = &[
            br#"{"error":{"code":"rate_limit_exceeded","message":"isolated upstream rejection"}}"#,
            br#"{"error":{"type":"rate_limit_error","message":"no envelope"}}"#,
            br#"{"type":"message","error":{"type":"api_error","message":"wrong outer type"}}"#,
        ];
        let expected = [
            ("rate_limit_exceeded", "isolated upstream rejection"),
            ("rate_limit_error", "no envelope"),
            ("api_error", "wrong outer type"),
        ];

        // When / Then
        for (body, (error_type, message)) in bodies.iter().zip(expected) {
            let error = observe_http_error_body(body).expect("upstream error extracted");
            assert_eq!(error.error_type.expect("type").0, error_type);
            assert_eq!(error.error_message.expect("message").0, message);
        }
    }

    #[test]
    fn http_error_body_prefers_type_over_code() {
        // Given
        let body =
            br#"{"error":{"type":"rate_limit_error","code":"rate_limit_exceeded","message":"m"}}"#;

        // When
        let error = observe_http_error_body(body).expect("upstream error extracted");

        // Then
        assert_eq!(error.error_type.expect("type").0, "rate_limit_error");
    }

    #[test]
    fn http_error_body_falls_back_to_code_when_type_unusable() {
        // Given: `type` present but non-string or over the 256-byte bound.
        let long_type = "a".repeat(UPSTREAM_ERROR_TYPE_MAX_BYTES + 1);
        let bodies = [
            br#"{"error":{"type":429,"code":"rate_limit_exceeded","message":"m"}}"#.to_vec(),
            serde_json::json!({
                "error": {
                    "type": long_type,
                    "code": "rate_limit_exceeded",
                    "message": "m",
                }
            })
            .to_string()
            .into_bytes(),
        ];

        // When / Then
        for body in &bodies {
            let error = observe_http_error_body(body).expect("code fallback extracted");
            assert_eq!(error.error_type.expect("type").0, "rate_limit_exceeded");
        }
    }

    #[test]
    fn http_error_body_preserves_message_without_type_or_code() {
        // Given
        let body = br#"{"error":{"message":"bare upstream message"}}"#;

        // When
        let error = observe_http_error_body(body).expect("message preserved");

        // Then
        assert_eq!(
            error.into_parts_with(None),
            (None, Some("bare upstream message".to_owned()), None)
        );
    }

    #[test]
    fn http_error_body_preserves_type_without_message() {
        // Given: a type-only body still yields Some so `upstream_error_type`
        // stays groupable; the caller supplies its bounded raw body as the
        // message instead of a fabricated one.
        let bodies: &[&[u8]] = &[
            br#"{"error":{"type":"rate_limit_error"}}"#,
            br#"{"error":{"type":"rate_limit_error","message":""}}"#,
            br#"{"error":{"code":"rate_limit_exceeded","message":null}}"#,
        ];
        let expected = [
            "rate_limit_error",
            "rate_limit_error",
            "rate_limit_exceeded",
        ];

        // When / Then
        for (body, error_type) in bodies.iter().zip(expected) {
            let error = observe_http_error_body(body).expect("type preserved");
            assert_eq!(
                error.into_parts_with(None),
                (
                    Some(error_type.to_owned()),
                    None,
                    (error_type == "rate_limit_exceeded").then(|| error_type.to_owned()),
                ),
            );
        }
    }

    #[test]
    fn http_error_body_preserves_provider_code_alongside_type() {
        let body = br#"{"error":{"type":"insufficient_quota","code":"credit_balance_exhausted","message":"quota exhausted"}}"#;
        let error = observe_http_error_body(body).expect("structured provider error");
        assert_eq!(
            error.into_parts_with(None),
            (
                Some("insufficient_quota".to_owned()),
                Some("quota exhausted".to_owned()),
                Some("credit_balance_exhausted".to_owned()),
            )
        );
    }

    #[test]
    fn http_error_body_preserves_top_level_code_only_xai_spending_limit() {
        let body = br#"{"code":"personal-team-blocked:spending-limit"}"#;
        let error = observe_http_error_body(body).expect("code-only flat error extracted");
        assert_eq!(
            error.into_parts_with(None),
            (
                Some("personal-team-blocked:spending-limit".to_owned()),
                None,
                Some("personal-team-blocked:spending-limit".to_owned()),
            )
        );
    }

    #[test]
    fn http_error_body_returns_none_without_usable_fields() {
        // Given: callers keep the bounded raw-body fallback for these.
        let bodies: &[&[u8]] = &[
            b"",
            b"not-json",
            br#"{"error":{"message":null}}"#,
            br#"{"error":{"type":"","message":""}}"#,
            br#"{"error":"rate limited"}"#,
            br#"{"message":"top-level only"}"#,
        ];

        // When / Then
        for body in bodies {
            assert!(observe_http_error_body(body).is_none());
        }
    }

    #[test]
    fn strict_non_stream_observer_still_requires_canonical_envelope() {
        // Given: the relaxed code fallback must not leak into the canonical
        // observer used for success-path usage extraction.
        let body = br#"{"error":{"code":"rate_limit_exceeded","message":"m"}}"#;

        // When / Then
        assert!(observe_non_stream_json_body(body).canonical_error.is_none());
        assert!(observe_http_error_body(body).is_some());
    }

    #[test]
    fn mid_stream_error_ignores_code_fallback() {
        // Given: SSE native semantics unchanged — `error.code` is not a
        // mid-stream error type.
        let raw = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"m\"}}\n\n";

        // When
        let err = detect_raw_mid_stream_error(raw).expect("named error event");

        // Then
        assert!(err.error_type.is_none());
        assert_eq!(err.error_message.as_deref(), Some("m"));
    }

    #[test]
    fn non_stream_value_observation_matches_body_observation() {
        let body = br#"{"type":"error","error":{"type":"rate_limit_error","message":"bounded"},"usage":{"input_tokens":12,"output_tokens":3}}"#;
        let value = sonic_rs::from_slice::<Value>(body).expect("valid response JSON");

        assert_eq!(
            observe_non_stream_json_value(&value),
            observe_non_stream_json_body(body)
        );
    }

    #[test]
    fn non_stream_observation_rejects_malformed_error_shapes() {
        // Given
        let controls: &[&[u8]] = &[
            b"",
            b"not-json",
            br#"{"type":"message","error":{"type":"rate_limit_error","message":"no"}}"#,
            br#"{"type":"error","error":{"message":"missing type"}}"#,
            br#"{"type":"error","error":{"type":"rate_limit_error"}}"#,
        ];

        // When / Then
        for body in controls {
            let observation = observe_non_stream_json_body(body);
            assert_eq!(observation.usage, UsageCounts::default());
            assert!(observation.canonical_error.is_none());
        }
    }

    #[test]
    fn content_block_delta_thinking_delta_accumulates_estimated_tokens() {
        let mut usage = UsageCounts::default();
        let frame1 = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"estimated_tokens\":12}}\n\n".to_vec();
        let frame2 = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"estimated_tokens\":34}}\n\n".to_vec();
        let update1 = accumulate_raw_sse_usage(&frame1, &mut usage);
        let update2 = accumulate_raw_sse_usage(&frame2, &mut usage);
        assert!(!update1.message_start_usage && !update1.message_stop);
        assert!(!update2.message_start_usage && !update2.message_stop);
        assert!(usage.present);
        assert!(
            !usage.billable_present,
            "thinking estimates are progress-only until provider usage arrives"
        );
        assert_eq!(usage.estimated_thinking_progress, 46);
        assert_eq!(
            usage.thinking_tokens, 0,
            "authoritative field must remain 0"
        );
        assert_eq!(usage.input_tokens, 0);
        assert_eq!(usage.output_tokens, 0);
    }

    #[test]
    fn content_block_delta_text_delta_does_not_touch_thinking_progress() {
        let mut usage = UsageCounts::default();
        let frame = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n".to_vec();
        accumulate_raw_sse_usage(&frame, &mut usage);
        assert!(!usage.present);
        assert_eq!(usage.estimated_thinking_progress, 0);
    }

    #[test]
    fn content_block_delta_null_estimated_tokens_is_noop() {
        let mut usage = UsageCounts::default();
        let frame = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"estimated_tokens\":null}}\n\n".to_vec();
        accumulate_raw_sse_usage(&frame, &mut usage);
        assert!(!usage.present);
        assert_eq!(usage.estimated_thinking_progress, 0);
    }

    #[test]
    fn thinking_delta_progress_does_not_overwrite_authoritative_thinking_tokens() {
        let mut usage = UsageCounts::default();
        let prog = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"estimated_tokens\":7}}\n\n".to_vec();
        accumulate_raw_sse_usage(&prog, &mut usage);
        let delta = raw_event(
            r#"{"type":"message_delta","usage":{"output_tokens":50,"output_tokens_details":{"thinking_tokens":42}}}"#,
        );
        accumulate_raw_sse_usage(&delta, &mut usage);
        assert_eq!(usage.estimated_thinking_progress, 7);
        assert_eq!(usage.thinking_tokens, 42);
        assert_eq!(usage.output_tokens, 50);
    }

    #[test]
    fn usage_from_json_body_extracts_all_fields() {
        let body = serde_json::json!({
            "id": "msg_x",
            "usage": {
                "input_tokens": 50,
                "output_tokens": 100,
                "cache_creation_input_tokens": 10,
                "cache_read_input_tokens": 5,
                "output_tokens_details": { "thinking_tokens": 8 },
                "server_tool_use": { "web_search_requests": 2 },
                "service_tier": "standard"
            }
        })
        .to_string();
        let usage = observe_non_stream_json_body(body.as_bytes()).usage;
        assert!(usage.present);
        assert!(usage.billable_present);
        assert_eq!(usage.input_tokens, 50);
        assert_eq!(usage.output_tokens, 100);
        assert_eq!(usage.thinking_tokens, 8);
        assert_eq!(usage.service_tier.as_deref(), Some("standard"));
    }
    #[test]
    fn oa_use_01_responses_usage_maps_nested_details() {
        let body = serde_json::json!({
            "usage": {
                "input_tokens": 120,
                "output_tokens": 48,
                "input_tokens_details": { "cached_tokens": 17 },
                "output_tokens_details": { "reasoning_tokens": 12 }
            }
        });

        let usage = observe_non_stream_json_value(&body).usage;

        assert!(usage.present);
        assert_eq!(usage.input_tokens, 103);
        assert_eq!(usage.output_tokens, 48);
        assert_eq!(usage.cache_read_input_tokens, 17);
        assert_eq!(usage.thinking_tokens, 12);
        assert!(usage.thinking_tokens <= usage.output_tokens);
    }
    #[test]
    fn service_tier_falls_back_to_response_envelope() {
        let value = serde_json::json!({
            "service_tier": "priority",
            "usage": {"input_tokens": 3, "output_tokens": 5}
        });
        let usage = observe_non_stream_json_value(&value).usage;
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));

        let nested = serde_json::json!({
            "response": {
                "service_tier": "scale",
                "usage": {"input_tokens": 7, "output_tokens": 11}
            }
        });
        let usage = observe_non_stream_json_value(&nested).usage;
        assert_eq!(usage.service_tier.as_deref(), Some("scale"));
    }

    #[test]
    fn gm_use_01_generate_content_usage_metadata_maps_usage() {
        let body = serde_json::json!({
            "usageMetadata": {
                "promptTokenCount": 120,
                "candidatesTokenCount": 48,
                "cachedContentTokenCount": 17,
                "thoughtsTokenCount": 12,
                "toolUsePromptTokenCount": 9
            }
        });

        let usage = observe_non_stream_json_value(&body).usage;

        assert!(usage.present);
        assert_eq!(usage.input_tokens, 103);
        assert_eq!(usage.output_tokens, 60);
        assert_eq!(usage.cache_read_input_tokens, 17);
        assert_eq!(usage.thinking_tokens, 12);
        assert_eq!(usage.tool_use_prompt_tokens, Some(9));
    }

    #[test]
    fn gm_use_02_code_assist_response_envelope_usage_metadata_maps_usage() {
        let body = serde_json::json!({
            "response": {
                "candidates": [{
                    "content": {
                        "parts": [{"text": "hello"}]
                    }
                }],
                "usageMetadata": {
                    "promptTokenCount": 120,
                    "candidatesTokenCount": 48,
                    "cachedContentTokenCount": 17,
                    "thoughtsTokenCount": 12,
                    "toolUsePromptTokenCount": 9
                }
            }
        });

        let usage = observe_non_stream_json_value(&body).usage;

        assert!(usage.present);
        assert_eq!(usage.input_tokens, 103);
        assert_eq!(usage.output_tokens, 60);
        assert_eq!(usage.cache_read_input_tokens, 17);
        assert_eq!(usage.thinking_tokens, 12);
        assert_eq!(usage.tool_use_prompt_tokens, Some(9));
    }
    #[test]
    fn gm_use_05_tool_use_prompt_tokens_non_stream_presence_states() {
        for (tool_use_prompt_tokens, expected) in
            [(Some(37), Some(37)), (None, None), (Some(0), Some(0))]
        {
            let usage_metadata = match tool_use_prompt_tokens {
                Some(value) => serde_json::json!({
                    "promptTokenCount": 120,
                    "candidatesTokenCount": 48,
                    "toolUsePromptTokenCount": value
                }),
                None => serde_json::json!({
                    "promptTokenCount": 120,
                    "candidatesTokenCount": 48
                }),
            };
            let usage = observe_non_stream_json_value(&serde_json::json!({
                "usageMetadata": usage_metadata
            }))
            .usage;
            assert_eq!(usage.tool_use_prompt_tokens, expected);
            assert_eq!(usage.input_tokens, 120);
            assert_eq!(usage.output_tokens, 48);
        }

        let null = observe_non_stream_json_value(&serde_json::json!({
            "usageMetadata": {
                "promptTokenCount": 120,
                "candidatesTokenCount": 48,
                "toolUsePromptTokenCount": null
            }
        }))
        .usage;
        assert_eq!(null.tool_use_prompt_tokens, None);
    }

    #[test]
    fn gm_sse_06_tool_use_prompt_tokens_replace_and_retain_cumulative_snapshots() {
        let mut usage = UsageCounts::default();
        for (payload, expected) in [
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":48,"toolUsePromptTokenCount":37}}"#,
                Some(37),
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":49}}"#,
                Some(37),
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":50,"toolUsePromptTokenCount":null}}"#,
                Some(37),
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":51,"toolUsePromptTokenCount":0}}"#,
                Some(0),
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":52,"toolUsePromptTokenCount":11}}"#,
                Some(11),
            ),
        ] {
            let frame = format!("data: {payload}\n\n");
            accumulate_raw_sse_usage(frame.as_bytes(), &mut usage);
            assert_eq!(usage.tool_use_prompt_tokens, expected, "{payload}");
        }
    }

    #[test]
    fn gm_use_03_raw_usage_metadata_oracle_includes_thoughts() {
        let body = br#"{"usageMetadata":{"promptTokenCount":20384,"candidatesTokenCount":387,"thoughtsTokenCount":1046,"totalTokenCount":21817}}"#;

        let usage = observe_non_stream_json_body(body).usage;

        assert!(usage.present);
        assert_eq!(usage.input_tokens, 20_384);
        assert_eq!(usage.output_tokens, 1_433);
        assert_eq!(usage.thinking_tokens, 1_046);
        assert_eq!(usage.cache_read_input_tokens, 0);
        assert_eq!(usage.estimated_thinking_progress, 0);
    }

    #[test]
    fn gm_use_04_output_sum_saturates_without_losing_components() {
        let body = br#"{"usageMetadata":{"candidatesTokenCount":18446744073709551610,"thoughtsTokenCount":12}}"#;

        let usage = observe_non_stream_json_body(body).usage;

        assert!(usage.present);
        assert_eq!(usage.output_tokens, u64::MAX);
        assert_eq!(usage.thinking_tokens, 12);
        assert_eq!(usage.input_tokens, 0);

        let mut streamed = UsageCounts::default();
        accumulate_raw_sse_usage(
            b"data: {\"usageMetadata\":{\"candidatesTokenCount\":18446744073709551610,\"thoughtsTokenCount\":12}}\n\n",
            &mut streamed,
        );
        assert_eq!(streamed.output_tokens, u64::MAX);
        assert_eq!(streamed.thinking_tokens, 12);

        accumulate_raw_sse_usage(
            b"data: {\"usageMetadata\":{\"thoughtsTokenCount\":0}}\n\n",
            &mut streamed,
        );
        assert_eq!(streamed.output_tokens, u64::MAX - 5);
        assert_eq!(streamed.thinking_tokens, 0);
    }

    #[test]
    fn gm_use_05_generate_content_array_usage_metadata_maps_last_element() {
        let body = serde_json::json!([
            {
                "candidates": [{
                    "content": {"parts": [{"text": "partial"}]}
                }]
            },
            {
                "candidates": [{
                    "content": {"parts": [{"text": "complete"}]}
                }],
                "usageMetadata": {
                    "promptTokenCount": 110,
                    "candidatesTokenCount": 4,
                    "cachedContentTokenCount": 17,
                    "thoughtsTokenCount": 12
                }
            }
        ]);

        let usage =
            observe_non_stream_json_value_for_shape(&body, UsageShape::GeminiGenerateContent).usage;

        assert!(usage.present);
        assert_eq!(usage.input_tokens, 93);
        assert_eq!(usage.gross_input_tokens, Some(110));
        assert_eq!(usage.output_tokens, 16);
        assert_eq!(usage.cache_read_input_tokens, 17);
        assert_eq!(usage.thinking_tokens, 12);
    }

    #[test]
    fn gm_use_06_code_assist_array_response_usage_metadata_maps_usage() {
        let body = serde_json::json!([
            {
                "response": {
                    "candidates": [{
                        "content": {"parts": [{"text": "partial"}]}
                    }]
                }
            },
            {
                "response": {
                    "candidates": [{
                        "content": {"parts": [{"text": "complete"}]}
                    }],
                    "usageMetadata": {
                        "promptTokenCount": 110,
                        "candidatesTokenCount": 4,
                        "cachedContentTokenCount": 17,
                        "thoughtsTokenCount": 12
                    }
                }
            }
        ]);

        let usage =
            observe_non_stream_json_value_for_shape(&body, UsageShape::GeminiGenerateContent).usage;

        assert!(usage.present);
        assert_eq!(usage.input_tokens, 93);
        assert_eq!(usage.gross_input_tokens, Some(110));
        assert_eq!(usage.output_tokens, 16);
        assert_eq!(usage.cache_read_input_tokens, 17);
        assert_eq!(usage.thinking_tokens, 12);
    }

    #[test]
    fn gm_use_07_array_usage_merges_cumulative_snapshots_without_summing() {
        let body = serde_json::json!([
            {
                "usageMetadata": {
                    "promptTokenCount": 120,
                    "cachedContentTokenCount": 17,
                    "candidatesTokenCount": 10,
                    "thoughtsTokenCount": 2
                }
            },
            {
                "usageMetadata": {
                    "promptTokenCount": 120,
                    "candidatesTokenCount": 15
                }
            },
            {
                "usageMetadata": {
                    "thoughtsTokenCount": 4
                }
            }
        ]);

        let usage =
            observe_non_stream_json_value_for_shape(&body, UsageShape::GeminiGenerateContent).usage;

        assert!(usage.present);
        assert_eq!(usage.input_tokens, 103);
        assert_eq!(usage.gross_input_tokens, Some(120));
        assert_eq!(usage.cache_read_input_tokens, 17);
        assert_eq!(usage.thinking_tokens, 4);
        assert_eq!(usage.output_tokens, 19);
    }

    #[test]
    fn gm_use_08_empty_and_non_object_arrays_have_no_usage() {
        for body in [
            serde_json::json!([]),
            serde_json::json!([null]),
            serde_json::json!([{"candidates": []}]),
        ] {
            assert!(
                !observe_non_stream_json_value_for_shape(&body, UsageShape::GeminiGenerateContent,)
                    .usage
                    .present,
                "array without usage metadata must remain absent: {body}"
            );
        }

        let non_gemini = serde_json::json!([
            {"usage": {"input_tokens": 9, "output_tokens": 4}}
        ]);
        assert!(
            !observe_non_stream_json_value_for_shape(
                &non_gemini,
                UsageShape::OpenaiChatCompletions,
            )
            .usage
            .present,
            "top-level arrays must not change non-Gemini usage shapes"
        );
    }

    #[test]
    fn non_object_usage_is_not_billable_or_present() {
        for value in [
            serde_json::json!(null),
            serde_json::json!(true),
            serde_json::json!("invalid"),
            serde_json::json!(123),
            serde_json::json!([]),
        ] {
            let body = serde_json::json!({ "usage": value });
            for shape in [None, Some(UsageShape::OpenaiResponses)] {
                let usage = usage_from_value_for_shape(&body, shape);
                assert!(!usage.present, "{body}: {shape:?}");
                assert!(!usage.billable_present, "{body}: {shape:?}");
            }
            let array = serde_json::json!([{ "usageMetadata": value }]);
            let usage = usage_from_value_for_shape(&array, Some(UsageShape::GeminiGenerateContent));
            assert!(!usage.present, "{array}");
            assert!(!usage.billable_present, "{array}");
        }
    }

    #[test]
    fn oa_err_01_openai_error_type_precedes_code() {
        let body =
            br#"{"error":{"type":"invalid_request_error","code":"invalid_prompt","message":"bad request"}}"#;

        let error = observe_http_error_body(body).expect("upstream error extracted");

        assert_eq!(
            error.into_parts_with(None),
            (
                Some("invalid_request_error".to_owned()),
                Some("bad request".to_owned()),
                Some("invalid_prompt".to_owned())
            )
        );
    }

    #[test]
    fn oa_err_02_native_failed_response_maps_error_type_and_message() {
        let body = serde_json::json!({
            "id": "resp_failed",
            "object": "response",
            "status": "failed",
            "error": {
                "code": "server_error",
                "message": "the model failed before completion"
            }
        });

        let error = observe_non_stream_json_value(&body)
            .canonical_error
            .expect("native failed response error extracted");

        assert_eq!(
            error.into_parts_with(None),
            (
                Some("server_error".to_owned()),
                Some("the model failed before completion".to_owned()),
                Some("server_error".to_owned())
            )
        );
    }

    #[test]
    fn gm_err_01_numeric_code_uses_status_and_keeps_message() {
        let body =
            br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"quota exceeded"}}"#;

        let error = observe_http_error_body(body).expect("upstream error extracted");

        assert_eq!(
            error.into_parts_with(None),
            (
                Some("RESOURCE_EXHAUSTED".to_owned()),
                Some("quota exceeded".to_owned()),
                None
            )
        );
    }

    #[test]
    fn gm_sse_01_stream_generate_content_reports_terminal_usage() {
        let first =
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\n";
        let terminal = b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"done\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":120,\"candidatesTokenCount\":48,\"cachedContentTokenCount\":17,\"thoughtsTokenCount\":12,\"toolUsePromptTokenCount\":9}}\n\n";
        let mut usage = UsageCounts::default();

        let first_update = accumulate_raw_sse_usage(first, &mut usage);

        assert!(!first_update.message_stop);
        assert!(!usage.present);
        assert_eq!(usage, UsageCounts::default());

        let terminal_update = accumulate_raw_sse_usage(terminal, &mut usage);

        assert!(!terminal_update.message_stop);
        assert!(usage.present);
        assert_eq!(usage.input_tokens, 103);
        assert_eq!(usage.output_tokens, 60);
        assert_eq!(usage.cache_read_input_tokens, 17);
        assert_eq!(usage.thinking_tokens, 12);
        assert_eq!(usage.tool_use_prompt_tokens, Some(9));
        assert!(usage.thinking_tokens < usage.output_tokens);
    }

    #[test]
    fn gm_sse_02_error_only_chunk_observes_status_and_message() {
        let raw =
            b"event: error\ndata: {\"error\":{\"status\":\"RESOURCE_EXHAUSTED\",\"message\":\"quota exceeded\"}}\n\n";

        let error = detect_raw_mid_stream_error(raw).expect("Gemini SSE error detected");

        assert_eq!(error.error_type.as_deref(), Some("RESOURCE_EXHAUSTED"));
        assert_eq!(error.error_message.as_deref(), Some("quota exceeded"));
    }

    #[test]
    fn gm_sse_03_cumulative_snapshots_replace_instead_of_accumulating() {
        let mut usage = UsageCounts::default();
        let snapshots = [
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"cachedContentTokenCount":17,"candidatesTokenCount":5,"thoughtsTokenCount":7}}"#,
                12,
                7,
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"cachedContentTokenCount":17,"candidatesTokenCount":5,"thoughtsTokenCount":7}}"#,
                12,
                7,
            ),
            (
                r#"{"response":{"usageMetadata":{"promptTokenCount":120,"cachedContentTokenCount":17,"candidatesTokenCount":9,"thoughtsTokenCount":11}}}"#,
                20,
                11,
            ),
            (
                r#"{"usageMetadata":{"promptTokenCount":120,"cachedContentTokenCount":17,"candidatesTokenCount":3,"thoughtsTokenCount":4}}"#,
                7,
                4,
            ),
        ];

        for (payload, expected_output, expected_thinking) in snapshots {
            let frame = format!("data: {payload}\n\n");
            let update = accumulate_raw_sse_usage(frame.as_bytes(), &mut usage);

            assert!(usage.present);
            assert!(!update.message_start_usage);
            assert!(!update.message_stop);
            assert_eq!(usage.input_tokens, 103);
            assert_eq!(usage.cache_read_input_tokens, 17);
            assert_eq!(usage.output_tokens, expected_output, "{payload}");
            assert_eq!(usage.thinking_tokens, expected_thinking, "{payload}");
        }
    }

    #[test]
    fn gm_sse_04_partial_snapshots_preserve_missing_and_null_components() {
        let mut usage = UsageCounts::default();
        let snapshots = [
            (
                r#"{"usageMetadata":{"thoughtsTokenCount":1046}}"#,
                1_046,
                1_046,
            ),
            (
                r#"{"usageMetadata":{"candidatesTokenCount":null,"thoughtsTokenCount":null}}"#,
                1_046,
                1_046,
            ),
            (
                r#"{"usageMetadata":{"candidatesTokenCount":387}}"#,
                1_433,
                1_046,
            ),
            (r#"{"usageMetadata":{"thoughtsTokenCount":500}}"#, 887, 500),
            (r#"{"usageMetadata":{"candidatesTokenCount":0}}"#, 500, 500),
            (r#"{"usageMetadata":{"thoughtsTokenCount":0}}"#, 0, 0),
            (
                r#"{"usageMetadata":{"candidatesTokenCount":10,"thoughtsTokenCount":12}}"#,
                22,
                12,
            ),
            (r#"{"usageMetadata":{"promptTokenCount":50}}"#, 22, 12),
            (
                r#"{"usageMetadata":{"candidatesTokenCount":null,"thoughtsTokenCount":null}}"#,
                22,
                12,
            ),
            (r#"{"usageMetadata":{"candidatesTokenCount":5}}"#, 17, 12),
            (
                r#"{"usageMetadata":{"candidatesTokenCount":3,"thoughtsTokenCount":null}}"#,
                15,
                12,
            ),
            (r#"{"usageMetadata":{"thoughtsTokenCount":0}}"#, 3, 0),
        ];

        for (payload, expected_output, expected_thinking) in snapshots {
            let frame = format!("data: {payload}\n\n");
            accumulate_raw_sse_usage(frame.as_bytes(), &mut usage);

            assert!(usage.present);
            assert_eq!(usage.output_tokens, expected_output, "{payload}");
            assert_eq!(usage.thinking_tokens, expected_thinking, "{payload}");
        }

        let mut next_turn = UsageCounts::default();
        accumulate_raw_sse_usage(
            b"data: {\"usageMetadata\":{\"candidatesTokenCount\":3}}\n\n",
            &mut next_turn,
        );
        assert_eq!(next_turn.output_tokens, 3);
        assert_eq!(next_turn.thinking_tokens, 0);
    }

    #[test]
    fn gm_sse_05_other_provider_thinking_remains_an_output_subset() {
        for payload in [
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":120,"output_tokens":48,"output_tokens_details":{"reasoning_tokens":12}}}}"#,
            r#"{"type":"message_delta","usage":{"input_tokens":120,"output_tokens":48,"output_tokens_details":{"thinking_tokens":12}}}"#,
        ] {
            let mut usage = UsageCounts::default();
            let frame = format!("data: {payload}\n\n");

            accumulate_raw_sse_usage(frame.as_bytes(), &mut usage);

            assert!(usage.present);
            assert_eq!(usage.input_tokens, 120);
            assert_eq!(usage.output_tokens, 48, "{payload}");
            assert_eq!(usage.thinking_tokens, 12, "{payload}");
            assert_eq!(usage.estimated_thinking_progress, 0);
        }
    }

    #[test]
    fn partial_cumulative_snapshots_retain_cached_subtraction() {
        let mut gemini = UsageCounts::default();
        accumulate_raw_sse_usage(
            b"data: {\"usageMetadata\":{\"promptTokenCount\":120,\"cachedContentTokenCount\":17}}\n\n",
            &mut gemini,
        );
        assert_eq!(gemini.input_tokens, 103);
        assert_eq!(gemini.cache_read_input_tokens, 17);

        accumulate_raw_sse_usage(
            b"data: {\"usageMetadata\":{\"promptTokenCount\":120,\"candidatesTokenCount\":10}}\n\n",
            &mut gemini,
        );
        assert_eq!(gemini.input_tokens, 103);
        assert_eq!(gemini.cache_read_input_tokens, 17);
        assert_eq!(gemini.output_tokens, 10);

        let mut openai = UsageCounts::default();
        accumulate_raw_sse_usage(
            b"data: {\"type\":\"response.in_progress\",\"response\":{\"usage\":{\"input_tokens\":120,\"input_tokens_details\":{\"cached_tokens\":17}}}}\n\n",
            &mut openai,
        );
        assert_eq!(openai.input_tokens, 103);
        assert_eq!(openai.cache_read_input_tokens, 17);

        accumulate_raw_sse_usage(
            b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":120,\"output_tokens\":15}}}\n\n",
            &mut openai,
        );
        assert_eq!(openai.input_tokens, 103);
        assert_eq!(openai.cache_read_input_tokens, 17);
        assert_eq!(openai.output_tokens, 15);
    }

    #[test]
    fn extracts_bounded_gemini_retry_info_delay() {
        let body = br#"{"error":{"code":429,"details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"1.5s"}]}}"#;
        let error = observe_http_error_body(body).expect("retry info extracted");
        assert_eq!(error.retry_after(), Some("1.5s"));
    }

    #[test]
    fn qa_err_3_vertex_hintless_429_has_no_retry_after() {
        let error = observe_http_error_body(
            br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"quota exceeded"}}"#,
        )
        .expect("Vertex error extracted");
        assert_eq!(error.retry_after(), None);
        assert_eq!(
            error.into_parts_with(None).0.as_deref(),
            Some("RESOURCE_EXHAUSTED")
        );
    }
    #[test]
    fn qa_err_1_vertex_client_errors_preserve_status_tokens() {
        for (code, status) in [(400, "INVALID_ARGUMENT"), (403, "PERMISSION_DENIED")] {
            let body = format!(r#"{{"error":{{"code":{code}}}}}"#);
            let error = observe_http_error_body(body.as_bytes()).expect("error extracted");
            let (kind, _, _) = error.into_parts_with(None);
            assert_eq!(kind.as_deref(), Some(status));
        }
    }

    #[test]
    fn qa_err_2_vertex_unauthenticated_error_is_distinct_from_quota() {
        let error = observe_http_error_body(br#"{"error":{"code":401}}"#).expect("error extracted");
        let (kind, _, retry_after) = error.into_parts_with(None);
        assert_eq!(kind.as_deref(), Some("UNAUTHENTICATED"));
        assert!(retry_after.is_none());
    }

    #[test]
    fn usage_shapes_decode_openai_chat_and_completion_payloads() {
        for shape in [
            UsageShape::OpenaiChatCompletions,
            UsageShape::OpenaiCompletions,
        ] {
            let value = serde_json::json!({
                "usage": {
                    "prompt_tokens": 120,
                    "completion_tokens": 48,
                    "prompt_tokens_details": {"cached_tokens": 17},
                    "completion_tokens_details": {"reasoning_tokens": 12}
                }
            });
            let usage = observe_non_stream_json_value_for_shape(&value, shape).usage;
            assert!(usage.present);
            assert_eq!(usage.input_tokens, 103);
            assert_eq!(usage.gross_input_tokens, Some(120));
            assert_eq!(usage.output_tokens, 48);
            assert_eq!(usage.cache_read_input_tokens, 17);
            assert_eq!(usage.thinking_tokens, 12);

            let mut streamed = UsageCounts::default();
            let event = parse_sse_event(
                br#"data: {"choices":[],"usage":{"prompt_tokens":120,"completion_tokens":48,"prompt_tokens_details":{"cached_tokens":17},"completion_tokens_details":{"reasoning_tokens":12}}}

"#,
            );
            accumulate_sse_usage_for_shape(&event, &mut streamed, shape);
            assert_eq!(streamed, usage);
            assert!(
                !observe_non_stream_json_value_for_shape(
                    &serde_json::json!({"choices":[{"message":{"content":"ok"}}]}),
                    shape,
                )
                .usage
                .present
            );
        }
    }

    #[test]
    fn xai_responses_and_compaction_normalize_reasoning_from_total() {
        use crate::provider_capability::ProviderCapability;

        for (input, output, reasoning, total, expected) in [
            (199, 90, 89, Some(289), 90),
            (32, 9, 110, Some(151), 119),
            (32, 9, 110, None, 9),
            (32, 9, 110, Some(152), 9),
        ] {
            let mut reported = serde_json::json!({
                "input_tokens": input,
                "input_tokens_details": {"cached_tokens": 8},
                "output_tokens": output,
                "output_tokens_details": {"reasoning_tokens": reasoning},
            });
            if let Some(total) = total {
                reported["total_tokens"] = serde_json::json!(total);
            }
            let body = serde_json::json!({"usage": reported});
            for (capability, expected) in [
                (ProviderCapability::OpenaiResponses, output),
                (ProviderCapability::XaiResponses, expected),
                (ProviderCapability::XaiResponsesCompact, expected),
            ] {
                let shape = capability.usage_shape();
                let usage = observe_non_stream_json_value_for_shape(&body, shape).usage;
                assert_eq!(usage.input_tokens, input - 8);
                assert_eq!(usage.output_tokens, expected, "{capability:?}: {body}");
                assert_eq!(usage.thinking_tokens, reasoning);
                if capability == ProviderCapability::XaiResponses {
                    let mut streamed = UsageCounts::default();
                    let event = serde_json::json!({"type": "response.completed", "response": body});
                    accumulate_sse_usage_value_for_shape_with_policy(
                        &event,
                        None,
                        &mut streamed,
                        shape,
                        ServiceTierMergePolicy::Standard,
                    );
                    assert_eq!(streamed, usage);
                }
            }
        }
    }

    #[test]
    fn xai_chat_normalizes_reasoning_from_total() {
        use crate::provider_capability::ProviderCapability;

        for (reasoning, total, expected) in
            [(571, Some(785), 589), (12, Some(214), 18), (571, None, 18)]
        {
            let mut reported = serde_json::json!({
                "prompt_tokens": 196,
                "prompt_tokens_details": {"cached_tokens": 8},
                "completion_tokens": 18,
                "completion_tokens_details": {"reasoning_tokens": reasoning},
            });
            if let Some(total) = total {
                reported["total_tokens"] = serde_json::json!(total);
            }
            let body = serde_json::json!({"choices": [], "usage": reported});
            for (capability, expected) in [
                (ProviderCapability::OpenaiChatCompletions, 18),
                (ProviderCapability::XaiChatCompletions, expected),
            ] {
                let shape = capability.usage_shape();
                let usage = observe_non_stream_json_value_for_shape(&body, shape).usage;
                assert_eq!(usage.input_tokens, 188);
                assert_eq!(usage.output_tokens, expected, "{capability:?}: {body}");
                assert_eq!(usage.thinking_tokens, reasoning);
                let mut streamed = UsageCounts::default();
                accumulate_sse_usage_value_for_shape_with_policy(
                    &body,
                    None,
                    &mut streamed,
                    shape,
                    ServiceTierMergePolicy::Standard,
                );
                assert_eq!(streamed, usage);
            }
        }
    }

    #[test]
    fn usage_shapes_decode_openai_embeddings_and_gemini_embed() {
        let embeddings = serde_json::json!({
            "object": "list",
            "usage": {"prompt_tokens": 23, "total_tokens": 23}
        });
        let usage =
            observe_non_stream_json_value_for_shape(&embeddings, UsageShape::OpenaiEmbeddings)
                .usage;
        assert!(usage.present);
        assert_eq!(usage.input_tokens, 23);
        assert_eq!(usage.output_tokens, 0);

        let gemini = serde_json::json!({
            "embeddings": [{"values": [0.1, 0.2]}],
            "usageMetadata": {"promptTokenCount": 9, "totalTokenCount": 9}
        });
        let usage = observe_non_stream_json_value_for_shape(&gemini, UsageShape::GeminiEmbed).usage;
        assert!(usage.present);
        assert_eq!(usage.input_tokens, 9);
        assert_eq!(usage.output_tokens, 0);

        let embeddings_event = parse_sse_event(
            br#"data: {"usage":{"prompt_tokens":23,"total_tokens":23}}

"#,
        );
        let mut streamed = UsageCounts::default();
        accumulate_sse_usage_for_shape(
            &embeddings_event,
            &mut streamed,
            UsageShape::OpenaiEmbeddings,
        );
        assert_eq!(streamed.input_tokens, 23);

        let gemini_event = parse_sse_event(
            br#"data: {"usageMetadata":{"promptTokenCount":9,"totalTokenCount":9}}

"#,
        );
        let mut streamed = UsageCounts::default();
        accumulate_sse_usage_for_shape(&gemini_event, &mut streamed, UsageShape::GeminiEmbed);
        assert_eq!(streamed.input_tokens, 9);

        let missing = serde_json::json!({"embeddings": [{"values": [0.1]}]});
        assert!(
            !observe_non_stream_json_value_for_shape(&missing, UsageShape::GeminiEmbed)
                .usage
                .present
        );
    }

    #[test]
    fn usage_shapes_decode_openai_image_and_token_audio_responses() {
        let image = serde_json::json!({
            "created": 1,
            "data": [{"b64_json": "encoded"}],
            "usage": {
                "input_tokens": 11,
                "output_tokens": 3,
                "total_tokens": 14,
                "input_tokens_details": {"image_tokens": 7},
                "output_tokens_details": {"image_tokens": 2}
            }
        });
        let image_usage =
            observe_non_stream_json_value_for_shape(&image, UsageShape::OpenaiImages).usage;
        assert!(image_usage.present);
        assert_eq!(image_usage.input_tokens, 11);
        assert_eq!(image_usage.output_tokens, 3);
        assert_eq!(image_usage.input_image_tokens, Some(7));
        assert_eq!(image_usage.output_image_tokens, Some(2));

        let audio = serde_json::json!({
            "text": "transcribed",
            "usage": {
                "type": "tokens",
                "input_tokens": 11,
                "output_tokens": 3,
                "total_tokens": 14
            }
        });
        let audio_usage =
            observe_non_stream_json_value_for_shape(&audio, UsageShape::OpenaiAudio).usage;
        assert!(audio_usage.present);
        assert_eq!(audio_usage.input_tokens, 11);
        assert_eq!(audio_usage.output_tokens, 3);

        let duration_audio = serde_json::json!({
            "text": "transcribed",
            "usage": {"type": "duration", "seconds": 12.5}
        });
        let duration_usage =
            observe_non_stream_json_value_for_shape(&duration_audio, UsageShape::OpenaiAudio).usage;
        assert!(duration_usage.present && duration_usage.billable_present);
        assert_eq!(
            duration_usage.media_usage.unwrap().audio_seconds,
            Some(12.5)
        );
        for seconds in [serde_json::json!(-1), serde_json::json!("4"), Value::Null] {
            let malformed = serde_json::json!({"usage": {"type": "duration", "seconds": seconds}});
            assert!(
                !observe_non_stream_json_value_for_shape(&malformed, UsageShape::OpenaiAudio)
                    .usage
                    .present
            );
        }
        let split_audio = serde_json::json!({
            "text": "transcribed",
            "usage": {"type": "tokens", "input_tokens": 38, "output_tokens": 20,
                "input_token_details": {"text_tokens": 1, "audio_tokens": 37}}
        });
        let split = observe_non_stream_json_value_for_shape(&split_audio, UsageShape::OpenaiAudio)
            .usage
            .modalities
            .unwrap()
            .input;
        assert_eq!((split.text, split.audio), (Some(1), Some(37)));
        let mut streamed = UsageCounts::default();
        for event in [
            serde_json::json!({"type": "transcript.text.delta", "delta": "hi"}),
            serde_json::json!({"type": "transcript.text.done", "text": "hi",
                "usage": {"type": "duration", "seconds": 4}}),
        ] {
            let _ = accumulate_sse_usage_value_for_shape_with_policy(
                &event,
                None,
                &mut streamed,
                UsageShape::OpenaiAudio,
                ServiceTierMergePolicy::Standard,
            );
        }
        assert_eq!(streamed.media_usage.unwrap().audio_seconds, Some(4.0));
        let non_image = serde_json::json!({
            "usage": {
                "input_tokens": 11,
                "output_tokens": 3,
                "input_tokens_details": {"image_tokens": 7},
                "output_tokens_details": {"image_tokens": 2}
            }
        });
        let non_image_usage =
            observe_non_stream_json_value_for_shape(&non_image, UsageShape::OpenaiEmbeddings).usage;
        assert_eq!(non_image_usage.input_image_tokens, None);
        assert_eq!(non_image_usage.output_image_tokens, None);
    }
    #[test]
    fn openai_image_details_retain_only_numeric_cumulative_values() {
        let first = serde_json::json!({
            "usage": {
                "input_tokens": 20,
                "output_tokens": 8,
                "input_tokens_details": {"image_tokens": 6},
                "output_tokens_details": {"image_tokens": 3}
            }
        });
        let mut usage =
            observe_non_stream_json_value_for_shape(&first, UsageShape::OpenaiImages).usage;
        assert_eq!(usage.input_image_tokens, Some(6));
        assert_eq!(usage.output_image_tokens, Some(3));

        let second = serde_json::json!({
            "usage": {
                "input_tokens": 20,
                "output_tokens": 8,
                "input_tokens_details": null,
                "output_tokens_details": {"image_tokens": "3"}
            }
        });
        let second_value = second.get("usage").expect("usage object");
        merge_usage_value_for_shape(&mut usage, second_value, Some(UsageShape::OpenaiImages));
        assert_eq!(usage.input_image_tokens, Some(6));
        assert_eq!(usage.output_image_tokens, Some(3));

        let omitted = serde_json::json!({
            "usage": {"input_tokens": 20, "output_tokens": 8}
        });
        let omitted_value = omitted.get("usage").expect("usage object");
        merge_usage_value_for_shape(&mut usage, omitted_value, Some(UsageShape::OpenaiImages));
        assert_eq!(usage.input_image_tokens, Some(6));
        assert_eq!(usage.output_image_tokens, Some(3));
    }
    #[test]
    fn streamed_openai_image_details_retain_when_cumulative_frame_omits_them() {
        let first = parse_sse_event(
            br#"data: {"usage":{"input_tokens":20,"output_tokens":8,"input_tokens_details":{"image_tokens":6},"output_tokens_details":{"image_tokens":3}}}

"#,
        );
        let second = parse_sse_event(
            br#"data: {"usage":{"input_tokens":20,"output_tokens":8}}

"#,
        );
        let mut usage = UsageCounts::default();
        accumulate_sse_usage_for_shape(&first, &mut usage, UsageShape::OpenaiImages);
        accumulate_sse_usage_for_shape(&second, &mut usage, UsageShape::OpenaiImages);
        assert_eq!(usage.input_image_tokens, Some(6));
        assert_eq!(usage.output_image_tokens, Some(3));
    }

    #[test]
    fn image_and_audio_usage_shapes_decode_streamed_usage() {
        for (shape, usage_json) in [
            (
                UsageShape::OpenaiImages,
                r#"{"input_tokens":11,"output_tokens":3,"total_tokens":14}"#,
            ),
            (
                UsageShape::OpenaiAudio,
                r#"{"type":"tokens","input_tokens":11,"output_tokens":3,"total_tokens":14}"#,
            ),
        ] {
            let raw = format!("data: {{\"usage\":{usage_json}}}\n\n");
            let event = parse_sse_event(raw.as_bytes());
            let mut usage = UsageCounts::default();
            accumulate_sse_usage_for_shape(&event, &mut usage, shape);
            assert!(usage.present);
            assert_eq!(usage.input_tokens, 11);
            assert_eq!(usage.output_tokens, 3);
        }
    }

    #[test]
    fn openai_chat_sse_done_and_finished_choice_are_detectable() {
        let done = parse_sse_event(b"data: [DONE]\n\n");
        assert!(done.is_done());
        assert!(!done.has_finished_choices());

        let finished = parse_sse_event(
            br#"data: {"choices":[{"index":0,"finish_reason":"stop","delta":{}}]}

"#,
        );
        assert!(!finished.is_done());
        assert!(finished.has_finished_choices());
    }

    #[test]
    fn resolve_openai_oauth_service_tier_follows_truth_table() {
        for (observed, sent, expected) in [
            (Some("priority"), Some("default"), Some("priority")),
            (Some("ultrafast"), Some("priority"), Some("ultrafast")),
            (Some("default"), Some("priority"), Some("priority")),
            (Some("default"), Some("ultrafast"), Some("ultrafast")),
            (Some("auto"), Some("priority"), Some("priority")),
            (Some("auto"), Some("default"), Some("default")),
            (Some("default"), Some("default"), Some("default")),
            (Some("default"), Some("auto"), Some("default")),
            (Some("default"), None, Some("default")),
            (Some("auto"), None, Some("auto")),
            (None, Some("priority"), Some("priority")),
            (None, Some("default"), Some("default")),
            (None, None, None),
        ] {
            assert_eq!(
                resolve_openai_oauth_service_tier(observed, sent).as_deref(),
                expected,
                "observed={observed:?}, sent={sent:?}"
            );
        }

        let mut absent = UsageCounts::default();
        apply_openai_oauth_service_tier(&mut absent, Some("priority"));
        assert_eq!(absent.service_tier, None);
    }

    #[test]
    fn sse_envelope_service_tier_updates_across_events_until_terminal_and_ignores_null() {
        let mut usage = UsageCounts::default();
        let early = parse_sse_event(
            br#"data: {"type":"response.in_progress","response":{"service_tier":"auto","usage":{"input_tokens":5,"output_tokens":0}}}

"#,
        );
        let terminal = parse_sse_event(
            br#"data: {"type":"response.completed","response":{"service_tier":"priority","usage":{"input_tokens":5,"output_tokens":3}}}

"#,
        );
        let trailing_null = parse_sse_event(
            br#"data: {"type":"response.completed","response":{"service_tier":null,"usage":{"input_tokens":5,"output_tokens":3}}}

"#,
        );
        accumulate_sse_usage_for_shape(&early, &mut usage, UsageShape::OpenaiResponses);
        assert_eq!(usage.service_tier.as_deref(), Some("auto"));
        accumulate_sse_usage_for_shape(&terminal, &mut usage, UsageShape::OpenaiResponses);
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));
        accumulate_sse_usage_for_shape(&trailing_null, &mut usage, UsageShape::OpenaiResponses);
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));
    }

    #[test]
    fn gemini_nested_service_tier_survives_later_envelope_unspecified_fallback() {
        let mut sse_usage = UsageCounts::default();
        let chunk1 = parse_sse_event(
            br#"data: {"usageMetadata":{"promptTokenCount":100,"candidatesTokenCount":5,"serviceTier":"FLEX"}}

"#,
        );
        let chunk2 = parse_sse_event(
            br#"data: {"serviceTier":"UNSPECIFIED","usageMetadata":{"promptTokenCount":100,"candidatesTokenCount":10}}

"#,
        );
        accumulate_sse_usage_for_shape(&chunk1, &mut sse_usage, UsageShape::GeminiGenerateContent);
        assert_eq!(sse_usage.service_tier.as_deref(), Some("flex"));
        accumulate_sse_usage_for_shape(&chunk2, &mut sse_usage, UsageShape::GeminiGenerateContent);
        assert_eq!(
            sse_usage.service_tier.as_deref(),
            Some("flex"),
            "later envelope fallback UNSPECIFIED must not clobber explicit nested FLEX tier"
        );

        let array_payload = serde_json::json!([
            {"usageMetadata": {"promptTokenCount": 50, "candidatesTokenCount": 2, "serviceTier": "FLEX"}},
            {"serviceTier": "UNSPECIFIED", "usageMetadata": {"promptTokenCount": 50, "candidatesTokenCount": 4}}
        ]);
        let array_usage = observe_non_stream_json_value_for_shape(
            &array_payload,
            UsageShape::GeminiGenerateContent,
        )
        .usage;
        assert_eq!(array_usage.service_tier.as_deref(), Some("flex"));

        let mut upgrade_usage = UsageCounts::default();
        let placeholder_chunk = parse_sse_event(
            br#"data: {"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":1,"serviceTier":"UNSPECIFIED"}}

"#,
        );
        let upgrade_chunk = parse_sse_event(
            br#"data: {"serviceTier":"FLEX","usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2}}

"#,
        );
        accumulate_sse_usage_for_shape(
            &placeholder_chunk,
            &mut upgrade_usage,
            UsageShape::GeminiGenerateContent,
        );
        accumulate_sse_usage_for_shape(
            &upgrade_chunk,
            &mut upgrade_usage,
            UsageShape::GeminiGenerateContent,
        );
        assert_eq!(upgrade_usage.service_tier.as_deref(), Some("flex"));
    }

    #[test]
    fn null_snake_case_service_tier_falls_back_to_camel_case_alias() {
        let nonstream_nested = serde_json::json!({
            "serviceTier": "FLEX",
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 5,
                "service_tier": null,
                "serviceTier": "FLEX"
            }
        });
        assert_eq!(
            observe_non_stream_json_value_for_shape(
                &nonstream_nested,
                UsageShape::GeminiGenerateContent
            )
            .usage
            .service_tier
            .as_deref(),
            Some("flex")
        );

        let nonstream_envelope = serde_json::json!({
            "service_tier": null,
            "serviceTier": "FLEX",
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 5
            }
        });
        assert_eq!(
            observe_non_stream_json_value_for_shape(
                &nonstream_envelope,
                UsageShape::GeminiGenerateContent
            )
            .usage
            .service_tier
            .as_deref(),
            Some("flex")
        );

        let same_chunk_placeholder_nested = serde_json::json!({
            "serviceTier": "FLEX",
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 5,
                "service_tier": "",
                "serviceTier": "UNSPECIFIED"
            }
        });
        assert_eq!(
            observe_non_stream_json_value_for_shape(
                &same_chunk_placeholder_nested,
                UsageShape::GeminiGenerateContent
            )
            .usage
            .service_tier
            .as_deref(),
            Some("flex")
        );

        let mut sse_usage = UsageCounts::default();
        let sse_nested_null = parse_sse_event(
            br#"data: {"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":5,"service_tier":null,"serviceTier":"FLEX"}}

"#,
        );
        let sse_envelope_unspecified = parse_sse_event(
            br#"data: {"service_tier":null,"serviceTier":"UNSPECIFIED","usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":7}}

"#,
        );
        accumulate_sse_usage_for_shape(
            &sse_nested_null,
            &mut sse_usage,
            UsageShape::GeminiGenerateContent,
        );
        accumulate_sse_usage_for_shape(
            &sse_envelope_unspecified,
            &mut sse_usage,
            UsageShape::GeminiGenerateContent,
        );
        assert_eq!(sse_usage.service_tier.as_deref(), Some("flex"));
    }

    #[test]
    fn openai_oauth_sse_preserves_measured_priority_across_later_default_placeholder() {
        let in_progress = parse_sse_event(
            br#"data: {"type":"response.in_progress","response":{"service_tier":"priority","usage":{"input_tokens":10,"output_tokens":0}}}

"#,
        );
        let completed = parse_sse_event(
            br#"data: {"type":"response.completed","response":{"service_tier":"default","usage":{"input_tokens":10,"output_tokens":20}}}

"#,
        );

        let mut oauth_usage = UsageCounts::default();
        accumulate_sse_usage_for_shape_with_policy(
            &in_progress,
            &mut oauth_usage,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::OpenaiOauth,
        );
        accumulate_sse_usage_for_shape_with_policy(
            &completed,
            &mut oauth_usage,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::OpenaiOauth,
        );
        apply_openai_oauth_service_tier(&mut oauth_usage, Some("default"));
        assert_eq!(oauth_usage.service_tier.as_deref(), Some("priority"));

        // Non-OAuth (Standard) continues to let explicit terminal `default` replace `priority`.
        let mut standard_usage = UsageCounts::default();
        accumulate_sse_usage_for_shape_with_policy(
            &in_progress,
            &mut standard_usage,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::Standard,
        );
        accumulate_sse_usage_for_shape_with_policy(
            &completed,
            &mut standard_usage,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::Standard,
        );
        assert_eq!(standard_usage.service_tier.as_deref(), Some("default"));

        // SentFallback keeps `priority` over placeholder `default`, while upgrading on explicit `ultrafast`.
        let mut fallback_usage = UsageCounts::default();
        let initial_auto = parse_sse_event(
            br#"data: {"type":"response.in_progress","response":{"service_tier":"auto","usage":{"input_tokens":5,"output_tokens":0}}}

"#,
        );
        let upgraded = parse_sse_event(
            br#"data: {"type":"response.completed","response":{"service_tier":"ultrafast","usage":{"input_tokens":5,"output_tokens":4}}}

"#,
        );
        accumulate_sse_usage_for_shape_with_policy(
            &initial_auto,
            &mut fallback_usage,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::OpenaiOauth,
        );
        apply_openai_oauth_service_tier(&mut fallback_usage, Some("priority"));
        assert_eq!(fallback_usage.service_tier.as_deref(), Some("priority"));
        assert_eq!(
            fallback_usage.service_tier_source,
            ServiceTierSource::SentFallback
        );

        accumulate_sse_usage_for_shape_with_policy(
            &completed,
            &mut fallback_usage,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::OpenaiOauth,
        );
        assert_eq!(fallback_usage.service_tier.as_deref(), Some("priority"));

        accumulate_sse_usage_for_shape_with_policy(
            &upgraded,
            &mut fallback_usage,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::OpenaiOauth,
        );
        assert_eq!(fallback_usage.service_tier.as_deref(), Some("ultrafast"));
    }

    #[test]
    fn observe_non_stream_oauth_envelope_priority_overrides_nested_default_placeholder() {
        let value = serde_json::json!({
            "response": {
                "service_tier": "priority",
                "usage": {
                    "input_tokens": 12,
                    "output_tokens": 6,
                    "service_tier": "default"
                }
            }
        });
        let oauth = observe_non_stream_json_value_for_shape_with_policy(
            &value,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::OpenaiOauth,
        );
        assert_eq!(oauth.usage.service_tier.as_deref(), Some("priority"));

        let standard = observe_non_stream_json_value_for_shape_with_policy(
            &value,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::Standard,
        );
        assert_eq!(standard.usage.service_tier.as_deref(), Some("default"));
    }

    #[test]
    fn xai_responses_and_chat_completions_extract_cost_in_usd_ticks() {
        let responses = serde_json::json!({
            "object": "response",
            "status": "completed",
            "model": "grok-4.7",
            "usage": {
                "input_tokens": 1217,
                "input_tokens_details": {"cached_tokens": 1152},
                "output_tokens": 32,
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": 1249,
                "cost_in_usd_ticks": 8_980_000u64
            },
            "service_tier": "default"
        });
        let resp_obs = observe_non_stream_json_value_for_shape_with_policy(
            &responses,
            UsageShape::XaiResponses,
            ServiceTierMergePolicy::Standard,
        );
        assert_eq!(resp_obs.usage.input_tokens, 65);
        assert_eq!(resp_obs.usage.cache_read_input_tokens, 1152);
        assert_eq!(resp_obs.usage.output_tokens, 32);
        assert_eq!(resp_obs.usage.provider_cost_usd_ticks, Some(8_980_000));

        let chat = serde_json::json!({
            "id": "chatcmpl-xai",
            "object": "chat.completion",
            "model": "grok-4.5",
            "usage": {
                "prompt_tokens": 200,
                "prompt_tokens_details": {"cached_tokens": 50},
                "completion_tokens": 10,
                "total_tokens": 210,
                "cost_in_usd_ticks": 33_256_000u64
            }
        });
        let chat_obs = observe_non_stream_json_value_for_shape_with_policy(
            &chat,
            UsageShape::XaiChatCompletions,
            ServiceTierMergePolicy::Standard,
        );
        assert_eq!(chat_obs.usage.input_tokens, 150);
        assert_eq!(chat_obs.usage.cache_read_input_tokens, 50);
        assert_eq!(chat_obs.usage.output_tokens, 10);
        assert_eq!(chat_obs.usage.provider_cost_usd_ticks, Some(33_256_000));

        let openai = serde_json::json!({
            "object": "response",
            "status": "completed",
            "model": "gpt-6.1-sol",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 5,
                "cost_in_usd_ticks": 999u64
            }
        });
        let openai_obs = observe_non_stream_json_value_for_shape_with_policy(
            &openai,
            UsageShape::OpenaiResponses,
            ServiceTierMergePolicy::Standard,
        );
        assert_eq!(openai_obs.usage.provider_cost_usd_ticks, None);

        let mut sse_responses = UsageCounts::default();
        let sse_resp_event = parse_sse_event(
            br#"data: {"type":"response.completed","response":{"model":"grok-4.6","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":20},"output_tokens":10,"total_tokens":110,"cost_in_usd_ticks":1230000}}}

"#,
        );
        accumulate_sse_usage_for_shape_with_policy(
            &sse_resp_event,
            &mut sse_responses,
            UsageShape::XaiResponses,
            ServiceTierMergePolicy::Standard,
        );
        assert_eq!(sse_responses.input_tokens, 80);
        assert_eq!(sse_responses.cache_read_input_tokens, 20);
        assert_eq!(sse_responses.output_tokens, 10);
        assert_eq!(sse_responses.provider_cost_usd_ticks, Some(1_230_000));

        let mut sse_chat = UsageCounts::default();
        let sse_chat_event = parse_sse_event(
            br#"data: {"id":"chatcmpl-xai-sse","choices":[],"usage":{"prompt_tokens":50,"completion_tokens":5,"total_tokens":55,"cost_in_usd_ticks":450000}}

"#,
        );
        accumulate_sse_usage_for_shape_with_policy(
            &sse_chat_event,
            &mut sse_chat,
            UsageShape::XaiChatCompletions,
            ServiceTierMergePolicy::Standard,
        );
        assert_eq!(sse_chat.input_tokens, 50);
        assert_eq!(sse_chat.output_tokens, 5);
        assert_eq!(sse_chat.provider_cost_usd_ticks, Some(450_000));
    }

    #[test]
    fn extracts_xai_server_side_tool_usage_and_image_usage_without_b64_ast_inflation() {
        let non_stream_outer = serde_json::json!({
            "object": "response",
            "status": "completed",
            "model": "grok-4.7",
            "server_side_tool_usage": {
                "SERVER_SIDE_TOOL_WEB_SEARCH": 2,
                "SERVER_SIDE_TOOL_X_SEARCH": 1
            },
            "usage": {
                "input_tokens": 120,
                "output_tokens": 40,
                "num_server_side_tools_used": 3,
                "num_sources_used": 5,
                "cost_in_usd_ticks": 15_000_000u64
            }
        });
        let obs =
            observe_non_stream_json_value_for_shape(&non_stream_outer, UsageShape::XaiResponses);
        assert_eq!(obs.usage.num_server_side_tools_used, Some(3));
        assert_eq!(obs.usage.num_sources_used, Some(5));
        assert_eq!(
            obs.usage
                .server_side_tool_usage
                .as_ref()
                .and_then(|m| m.get("SERVER_SIDE_TOOL_WEB_SEARCH")),
            Some(&2)
        );
        assert_eq!(obs.usage.provider_cost_usd_ticks, Some(15_000_000));

        // Nested usage.server_side_tool_usage + cumulative SSE replacement
        let mut sse_usage = UsageCounts::default();
        let frame1 = parse_sse_event(
            br#"data: {"type":"response.in_progress","response":{"usage":{"input_tokens":10,"output_tokens":0,"num_server_side_tools_used":1,"num_sources_used":2,"server_side_tool_usage":{"SERVER_SIDE_TOOL_WEB_SEARCH":1}}}}

"#,
        );
        let frame2 = parse_sse_event(
            br#"data: {"type":"response.completed","response":{"usage":{"input_tokens":10,"output_tokens":20,"num_server_side_tools_used":2,"num_sources_used":4,"server_side_tool_usage":{"SERVER_SIDE_TOOL_WEB_SEARCH":2},"cost_in_usd_ticks":9000000}}}

"#,
        );
        accumulate_sse_usage_for_shape(&frame1, &mut sse_usage, UsageShape::XaiResponses);
        accumulate_sse_usage_for_shape(&frame2, &mut sse_usage, UsageShape::XaiResponses);
        assert_eq!(sse_usage.num_server_side_tools_used, Some(2));
        assert_eq!(sse_usage.num_sources_used, Some(4));
        assert_eq!(
            sse_usage
                .server_side_tool_usage
                .as_ref()
                .and_then(|m| m.get("SERVER_SIDE_TOOL_WEB_SEARCH")),
            Some(&2)
        );
        assert_eq!(sse_usage.provider_cost_usd_ticks, Some(9_000_000));

        // Large b64_json image response parsed via sonic_rs::get_from_slice on "usage"
        let large_b64 = "A".repeat(256 * 1024);
        let img_body = format!(
            r#"{{"data":[{{"b64_json":"{large_b64}","revised_prompt":"ok"}}],"usage":{{"cost_in_usd_ticks":200000000}}}}"#
        );
        let img_obs = observe_xai_images_json_body(img_body.as_bytes());
        assert!(img_obs.usage.present);
        assert!(img_obs.usage.billable_present);
        assert!(img_obs.usage.prefer_provider_cost_when_zero_token);
        assert_eq!(img_obs.usage.provider_cost_usd_ticks, Some(200_000_000));

        // Image response containing image data without `usage` still marks billable_present
        // so LimitEngine retains the admitted cost reservation.
        let no_usage_body =
            format!(r#"{{"data":[{{"b64_json":"{large_b64}","revised_prompt":"ok"}}]}}"#);
        let no_usage_obs = observe_xai_images_json_body(no_usage_body.as_bytes());
        assert!(no_usage_obs.usage.present);
        assert!(no_usage_obs.usage.billable_present);
        assert!(no_usage_obs.usage.prefer_provider_cost_when_zero_token);
        assert_eq!(no_usage_obs.usage.provider_cost_usd_ticks, None);

        let empty_data_obs = observe_xai_images_json_body(br#"{"data":[]}"#);
        assert!(!empty_data_obs.usage.present);
        assert!(!empty_data_obs.usage.billable_present);

        let ast_no_usage_obs = observe_non_stream_json_value_for_shape(
            &serde_json::json!({"data":[{"url":"https://img.x.ai/1.png"}]}),
            UsageShape::XaiImages,
        );
        assert!(ast_no_usage_obs.usage.present);
        assert!(ast_no_usage_obs.usage.billable_present);
        assert!(ast_no_usage_obs.usage.prefer_provider_cost_when_zero_token);
        assert_eq!(ast_no_usage_obs.usage.provider_cost_usd_ticks, None);
    }

    #[test]
    fn vertex_traffic_type_maps_to_canonical_service_tier_non_stream_and_sse() {
        for (traffic_type, expected) in [
            ("ON_DEMAND_PRIORITY", Some("priority")),
            ("ON_DEMAND_FLEX", Some("flex")),
            ("ON_DEMAND", Some("standard")),
            ("TRAFFIC_TYPE_UNSPECIFIED", Some("unspecified")),
            ("PROVISIONED_THROUGHPUT", None),
        ] {
            let obs = observe_non_stream_json_value_for_shape(
                &serde_json::json!({
                    "usageMetadata": {
                        "promptTokenCount": 36,
                        "candidatesTokenCount": 10,
                        "thoughtsTokenCount": 8,
                        "trafficType": traffic_type
                    }
                }),
                UsageShape::GeminiGenerateContent,
            );
            assert!(obs.usage.present);
            assert_eq!(
                obs.usage.service_tier.as_deref(),
                expected,
                "trafficType={traffic_type}"
            );
        }

        // Explicit serviceTier takes precedence over trafficType when both are present.
        let both = observe_non_stream_json_value_for_shape(
            &serde_json::json!({
                "usageMetadata": {
                    "promptTokenCount": 10,
                    "serviceTier": "flex",
                    "trafficType": "ON_DEMAND_PRIORITY"
                }
            }),
            UsageShape::GeminiGenerateContent,
        );
        assert_eq!(both.usage.service_tier.as_deref(), Some("flex"));

        // Vertex SSE streams emit early frames with trafficType only and a final frame with tokens + trafficType.
        let mut usage = UsageCounts::default();
        let early = parse_sse_event(
            b"data: {\"usageMetadata\":{\"trafficType\":\"ON_DEMAND_PRIORITY\"}}\n\n",
        );
        let terminal = parse_sse_event(
            b"data: {\"usageMetadata\":{\"promptTokenCount\":36,\"candidatesTokenCount\":10,\"thoughtsTokenCount\":16,\"trafficType\":\"ON_DEMAND_PRIORITY\"}}\n\n",
        );
        accumulate_sse_usage_for_shape(&early, &mut usage, UsageShape::GeminiGenerateContent);
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));
        accumulate_sse_usage_for_shape(&terminal, &mut usage, UsageShape::GeminiGenerateContent);
        assert!(usage.present);
        assert_eq!(usage.input_tokens, 36);
        assert_eq!(usage.output_tokens, 26);
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));

        // Non-Gemini shapes must NOT treat trafficType as service_tier.
        let openai_obs = observe_non_stream_json_value_for_shape(
            &serde_json::json!({
                "service_tier": "priority",
                "usage": {
                    "prompt_tokens": 10,
                    "completion_tokens": 5,
                    "trafficType": "ON_DEMAND"
                }
            }),
            UsageShape::OpenaiChatCompletions,
        );
        assert_eq!(openai_obs.usage.service_tier.as_deref(), Some("priority"));
    }

    fn split(
        input: [Option<u64>; 5],
        cache_read: [Option<u64>; 5],
        output: [Option<u64>; 5],
    ) -> Option<ModalityUsage> {
        Some(ModalityUsage {
            input: modality_counts(input),
            cache_read: modality_counts(cache_read),
            tool_input: ModalityCounts::default(),
            output: modality_counts(output),
        })
    }

    const NO_BUCKETS: [Option<u64>; 5] = [None; 5];

    fn text(count: u64) -> [Option<u64>; 5] {
        [Some(count), None, None, None, None]
    }

    fn audio(count: u64) -> [Option<u64>; 5] {
        [None, Some(count), None, None, None]
    }

    #[test]
    fn captured_gemini_audio_responses_keep_totals_and_modality_splits() {
        for (name, body, totals, modalities) in [
            (
                "3.5 transcribe",
                include_str!("../tests/fixtures/gemini_audio/transcribe.json"),
                (107, 14, 0),
                split(audio(107), NO_BUCKETS, text(14)),
            ),
            (
                "3.8 flash audio input",
                include_str!("../tests/fixtures/gemini_audio/audio-input.json"),
                (110, 39, 25),
                split([Some(3), Some(107), None, None, None], NO_BUCKETS, text(14)),
            ),
            (
                "3.8 flash TTS",
                include_str!("../tests/fixtures/gemini_audio/tts.json"),
                (3, 27, 0),
                split(text(3), NO_BUCKETS, audio(27)),
            ),
        ] {
            let plain: Value = serde_json::from_str(body).expect("captured response is JSON");
            let wrapped = serde_json::json!({"response": plain});
            let array = serde_json::json!([plain]);
            for value in [&plain, &wrapped, &array] {
                let usage =
                    usage_from_value_for_shape(value, Some(UsageShape::GeminiGenerateContent));
                assert_eq!(
                    (
                        usage.input_tokens,
                        usage.output_tokens,
                        usage.thinking_tokens
                    ),
                    totals,
                    "{name}"
                );
                assert_eq!(usage.modalities, modalities, "{name}");
                assert!(usage.has_billable_usage(), "{name}");
            }
        }
    }

    #[test]
    fn returned_audio_is_one_billed_generation_even_without_token_counts() {
        let part =
            |part: Value| serde_json::json!({"candidates": [{"content": {"parts": [part]}}]});
        let song =
            part(serde_json::json!({"inlineData": {"mimeType": "audio/mpeg", "data": "SUQz"}}));
        let snake =
            part(serde_json::json!({"inline_data": {"mime_type": "audio/wav", "data": "UklG"}}));
        for (value, billed) in [
            (song.clone(), true),
            (snake, true),
            (serde_json::json!({"response": song}), true),
            (serde_json::json!([song, song]), true),
            (part(serde_json::json!({"text": "[Verse]"})), false),
            (
                part(serde_json::json!({"inlineData": {"mimeType": "audio/mpeg", "data": ""}})),
                false,
            ),
            (
                part(serde_json::json!({"inlineData": {"mimeType": "image/png", "data": "iVBO"}})),
                false,
            ),
        ] {
            let mut usage =
                usage_from_value_for_shape(&value, Some(UsageShape::GeminiGenerateContent));
            assert!(!usage.has_billable_usage(), "{value}");
            usage.bill_returned_audio();
            assert_eq!(usage.has_billable_usage(), billed, "{value}");
            assert_eq!(
                usage.media_usage.and_then(|media| media.audio_generations),
                billed.then_some(1),
                "{value}"
            );
        }
    }

    #[test]
    fn captured_tts_stream_is_measured_only_by_its_final_frame() {
        let stream = include_str!("../tests/fixtures/gemini_audio/tts-stream.sse");
        let mut usage = UsageCounts::default();
        let frames = stream.split_inclusive("\n\n").collect::<Vec<_>>();
        assert_eq!(frames.len(), 16);
        for (index, frame) in frames.iter().enumerate() {
            accumulate_sse_usage_for_shape(
                &parse_sse_event(frame.as_bytes()),
                &mut usage,
                UsageShape::GeminiGenerateContent,
            );
            assert_eq!(usage.has_billable_usage(), index == 15, "frame {index}");
            assert_eq!(usage.present, index == 15, "frame {index}");
            assert_eq!(usage.service_tier.as_deref(), Some("standard"));
        }
        assert_eq!((usage.input_tokens, usage.output_tokens), (3, 29));
        assert_eq!(usage.modalities, split(text(3), NO_BUCKETS, audio(29)));
    }

    #[test]
    fn gemini_metadata_must_prove_a_measured_zero() {
        for metadata in [
            serde_json::json!({}),
            serde_json::json!({"trafficType": "ON_DEMAND"}),
            serde_json::json!({"promptTokenCount": null, "candidatesTokenCount": "4"}),
            serde_json::json!({"cachedContentTokenCount": 0}),
            serde_json::json!({"candidatesTokenCount": 0, "thoughtsTokenCount": 0}),
            serde_json::json!({"totalTokenCount": 0}),
            serde_json::json!({"promptTokenCount": 0, "totalTokenCount": 9}),
            serde_json::json!({"promptTokenCount": 0, "candidatesTokenCount": 0, "totalTokenCount": 9}),
        ] {
            for shape in [UsageShape::GeminiGenerateContent, UsageShape::GeminiEmbed] {
                let usage = usage_from_value_for_shape(
                    &serde_json::json!({"usageMetadata": metadata}),
                    Some(shape),
                );
                assert!(!usage.present && !usage.has_billable_usage(), "{metadata}");
            }
            assert!(!gemini_message_usage(&metadata).has_billable_usage());
        }
        for metadata in [
            serde_json::json!({"promptTokenCount": 0, "candidatesTokenCount": 0}),
            serde_json::json!({"promptTokenCount": 0, "totalTokenCount": 0}),
            serde_json::json!({"promptTokenCount": 7}),
            serde_json::json!({"cachedContentTokenCount": 0, "responseTokenCount": 2}),
        ] {
            assert!(
                gemini_message_usage(&metadata).has_billable_usage(),
                "{metadata}"
            );
        }
        // An embedding has no output to report.
        let zero = usage_from_value_for_shape(
            &serde_json::json!({"usageMetadata": {"promptTokenCount": 0}}),
            Some(UsageShape::GeminiEmbed),
        );
        assert!(zero.has_billable_usage());

        // A later metadata-only frame does not erase what was measured.
        let mut usage = UsageCounts::default();
        for payload in [
            r#"{"usageMetadata":{"promptTokenCount":5,"promptTokensDetails":[{"modality":"AUDIO","tokenCount":5}]}}"#,
            r#"{"usageMetadata":{"trafficType":"ON_DEMAND"}}"#,
        ] {
            accumulate_sse_usage_for_shape(
                &parse_sse_event(&raw_event(payload)),
                &mut usage,
                UsageShape::GeminiGenerateContent,
            );
        }
        assert!(usage.has_billable_usage());
        assert_eq!(usage.modalities, split(audio(5), NO_BUCKETS, NO_BUCKETS));
    }

    #[test]
    fn gemini_live_message_counts_either_output_field_once() {
        let details = serde_json::json!([
            {"modality": "TEXT", "tokenCount": 2},
            {"modality": "AUDIO", "tokenCount": 5}
        ]);
        for metadata in [
            serde_json::json!({"promptTokenCount": 9, "candidatesTokenCount": 7,
                "candidatesTokensDetails": details, "thoughtsTokenCount": 3}),
            serde_json::json!({"promptTokenCount": 9, "responseTokenCount": 7,
                "responseTokensDetails": details, "thoughtsTokenCount": 3}),
            serde_json::json!({"promptTokenCount": 9, "candidatesTokenCount": 7,
                "responseTokenCount": 7, "candidatesTokensDetails": details,
                "responseTokensDetails": details, "thoughtsTokenCount": 3}),
        ] {
            let usage = gemini_message_usage(&metadata);
            assert_eq!(
                (
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.thinking_tokens
                ),
                (9, 10, 3)
            );
            assert_eq!(
                usage.modalities.expect("split reported").output,
                modality_counts([Some(2), Some(5), None, None, None])
            );
        }
        let zero = gemini_message_usage(&serde_json::json!({
            "candidatesTokenCount": 0, "responseTokenCount": 8
        }));
        assert_eq!(zero.output_tokens, 0);
    }

    #[test]
    fn gemini_cache_is_partitioned_by_modality_or_left_unknown() {
        let usage = |prompt: Value, cached: u64, cache: Value| {
            let total: u64 = prompt
                .as_array()
                .expect("prompt details")
                .iter()
                .filter_map(|detail| detail["tokenCount"].as_u64())
                .sum();
            let mut metadata = serde_json::json!({
                "promptTokenCount": total,
                "promptTokensDetails": prompt,
                "cachedContentTokenCount": cached,
            });
            if !cache.is_null() {
                metadata["cacheTokensDetails"] = cache;
            }
            gemini_message_usage(&metadata).modalities
        };
        let audio_100 = serde_json::json!([{"modality": "AUDIO", "tokenCount": 100}]);
        let mixed = serde_json::json!([
            {"modality": "TEXT", "tokenCount": 10},
            {"modality": "AUDIO", "tokenCount": 90}
        ]);

        // Reported split, and the same split implied by a single modality.
        let cached = serde_json::json!([{"modality": "AUDIO", "tokenCount": 40}]);
        for cache in [cached, Value::Null] {
            assert_eq!(
                usage(audio_100.clone(), 40, cache),
                split(audio(60), audio(40), NO_BUCKETS)
            );
        }
        assert_eq!(
            usage(
                mixed.clone(),
                40,
                serde_json::json!([
                    {"modality": "TEXT", "tokenCount": 4},
                    {"modality": "AUDIO", "tokenCount": 36}
                ])
            ),
            split(
                [Some(6), Some(54), None, None, None],
                [Some(4), Some(36), None, None, None],
                NO_BUCKETS
            )
        );
        // The whole prompt was cached, so no choice is left.
        assert_eq!(
            usage(mixed.clone(), 100, Value::Null),
            split(
                [Some(0), Some(0), None, None, None],
                [Some(10), Some(90), None, None, None],
                NO_BUCKETS
            )
        );
        // Either modality could hold the cached tokens.
        assert_eq!(
            usage(mixed.clone(), 5, Value::Null),
            split(NO_BUCKETS, NO_BUCKETS, NO_BUCKETS)
        );
        // More cached audio than audio, and more cached detail than cache.
        for (cached, detail) in [(95, 95), (20, 30)] {
            assert_eq!(
                usage(
                    mixed.clone(),
                    cached,
                    serde_json::json!([
                        {"modality": "AUDIO", "tokenCount": detail}
                    ])
                ),
                split(NO_BUCKETS, NO_BUCKETS, NO_BUCKETS)
            );
        }
    }

    #[test]
    fn single_modality_cache_keeps_image_tokens_within_uncached_input() {
        let usage = gemini_message_usage(&serde_json::json!({
            "promptTokenCount": 100,
            "promptTokensDetails": [{"modality": "IMAGE", "tokenCount": 100}],
            "cachedContentTokenCount": 40
        }));
        assert_eq!(usage.input_tokens, 60);
        assert_eq!(usage.input_image_tokens, Some(60));
    }

    #[test]
    fn gemini_stream_splits_follow_the_counter_they_describe() {
        let mut usage = UsageCounts::default();
        let mut observe = |payload: &str| {
            accumulate_sse_usage_for_shape(
                &parse_sse_event(&raw_event(payload)),
                &mut usage,
                UsageShape::GeminiGenerateContent,
            );
            usage.modalities
        };
        assert_eq!(
            observe(
                r#"{"usageMetadata":{"promptTokenCount":100,"promptTokensDetails":[{"modality":"AUDIO","tokenCount":100}],"candidatesTokenCount":4,"candidatesTokensDetails":[{"modality":"AUDIO","tokenCount":4}]}}"#
            ),
            split(audio(100), NO_BUCKETS, audio(4))
        );
        // Cumulative replacement, with the cache counter arriving late.
        assert_eq!(
            observe(
                r#"{"usageMetadata":{"cachedContentTokenCount":30,"candidatesTokenCount":9,"candidatesTokensDetails":[{"modality":"AUDIO","tokenCount":9}]}}"#
            ),
            split(audio(70), audio(30), audio(9))
        );
        // The total moved without a split, so the old split no longer describes it.
        assert_eq!(
            observe(r#"{"usageMetadata":{"candidatesTokenCount":12}}"#),
            split(audio(70), audio(30), NO_BUCKETS)
        );
    }

    #[test]
    fn gemini_tool_input_split_stays_apart_from_the_prompt() {
        let usage = gemini_message_usage(&serde_json::json!({
            "promptTokenCount": 10,
            "promptTokensDetails": [{"modality": "TEXT", "tokenCount": 10}],
            "toolUsePromptTokenCount": 25,
            "toolUsePromptTokensDetails": [{"modality": "AUDIO", "tokenCount": 25}]
        }));
        let modalities = usage.modalities.expect("split reported");
        assert_eq!(usage.tool_use_prompt_tokens, Some(25));
        assert_eq!(modalities.input, modality_counts(text(10)));
        assert_eq!(modalities.tool_input, modality_counts(audio(25)));
    }

    #[test]
    fn gemini_embedding_audio_is_input_only() {
        for field in ["promptTokenDetails", "promptTokensDetails"] {
            let usage = usage_from_value_for_shape(
                &serde_json::json!({
                    "embedding": {"values": [0.1]},
                    "usageMetadata": {
                        "promptTokenCount": 35,
                        field: [
                            {"modality": "TEXT", "tokenCount": 3},
                            {"modality": "AUDIO", "tokenCount": 32}
                        ]
                    }
                }),
                Some(UsageShape::GeminiEmbed),
            );
            assert_eq!((usage.input_tokens, usage.output_tokens), (35, 0));
            assert_eq!(
                usage.modalities,
                split(
                    [Some(3), Some(32), None, None, None],
                    NO_BUCKETS,
                    NO_BUCKETS
                )
            );
        }
    }

    #[test]
    fn openai_shaped_audio_details_are_kept_only_for_audio_requests() {
        let observe = |usage: Value| {
            usage_from_value_for_shape(
                &serde_json::json!({"usage": usage}),
                Some(UsageShape::OpenaiChatCompletions),
            )
            .modalities
        };
        assert_eq!(
            observe(serde_json::json!({
                "prompt_tokens": 110, "completion_tokens": 14,
                "prompt_tokens_details": {"audio_tokens": 107},
                "completion_tokens_details": {"audio_tokens": 0}
            })),
            split(audio(107), NO_BUCKETS, audio(0))
        );
        for usage in [
            serde_json::json!({"prompt_tokens": 110, "completion_tokens": 14}),
            serde_json::json!({
                "prompt_tokens": 110, "completion_tokens": 14,
                "prompt_tokens_details": {"audio_tokens": 0, "cached_tokens": 64},
                "completion_tokens_details": {"audio_tokens": 0, "reasoning_tokens": 3}
            }),
        ] {
            assert_eq!(observe(usage), None);
        }
    }

    #[test]
    fn modality_totals_add_without_turning_absent_into_zero() {
        let mut total = None;
        add_modality_usage(&mut total, None);
        assert_eq!(total, None);
        add_modality_usage(&mut total, split(audio(132), NO_BUCKETS, text(14)));
        add_modality_usage(&mut total, split(audio(166), NO_BUCKETS, text(14)));
        assert_eq!(total, split(audio(298), NO_BUCKETS, text(28)));
    }

    #[test]
    fn grounding_queries_count_once_per_usage() {
        let metadata = serde_json::json!({"webSearchQueries": ["a", "b", "a"]});
        let mut usage = UsageCounts::default();
        gemini_grounding_usage([&metadata, &metadata].into_iter(), &mut usage);
        assert_eq!(
            usage.server_side_tool_usage,
            Some(BTreeMap::from([("web_search".to_owned(), 2)]))
        );
    }

    #[test]
    fn interaction_usage_distinguishes_missing_zero_and_invalid_cache_counts() {
        for (cached, evidence, input) in [
            (None, CacheTokenEvidence::Unreported, 100),
            (Some(json!(null)), CacheTokenEvidence::Unreported, 100),
            (Some(json!(0)), CacheTokenEvidence::Zero, 100),
            (Some(json!(40)), CacheTokenEvidence::Positive, 60),
            (Some(json!("40")), CacheTokenEvidence::Invalid, 100),
        ] {
            let mut body = json!({"usage": {"total_input_tokens": 100, "total_output_tokens": 1}});
            if let Some(cached) = &cached {
                body["usage"]["total_cached_tokens"] = cached.clone();
            }
            let usage =
                observe_non_stream_json_value_for_shape(&body, UsageShape::GeminiInteractions)
                    .usage;
            assert_eq!(usage.cache_read_evidence, evidence, "{cached:?}");
            assert_eq!(usage.input_tokens, input, "{cached:?}");
            assert_eq!(usage.gross_input_tokens, Some(100), "{cached:?}");
        }
    }

    #[test]
    fn interaction_usage_splits_modalities_and_tool_input() {
        let usage = observe_non_stream_json_value_for_shape(
            &json!({"usage": {
                "total_input_tokens": 100,
                "input_tokens_by_modality": [
                    {"modality": "text", "tokens": 60}, {"modality": "image", "tokens": 40}],
                "total_cached_tokens": 10,
                "cached_tokens_by_modality": [{"modality": "image", "tokens": 10}],
                "total_output_tokens": 25,
                "output_tokens_by_modality": [
                    {"modality": "text", "tokens": 5}, {"modality": "audio", "tokens": 20}],
                "total_thought_tokens": 7,
                "total_tool_use_tokens": 9,
                // Google bills neither of these as a web search.
                "grounding_tool_count": [
                    {"type": "google_maps", "count": 3}, {"type": "google_search", "count": 0}],
            }}),
            UsageShape::GeminiInteractions,
        )
        .usage;
        let modalities = usage.modalities.expect("split");
        assert_eq!(modalities.input.text, Some(60));
        assert_eq!(modalities.input.image, Some(30));
        assert_eq!(modalities.cache_read.image, Some(10));
        assert_eq!(modalities.output.audio, Some(20));
        assert_eq!(usage.input_image_tokens, Some(30));
        assert_eq!(usage.output_tokens, 32);
        assert_eq!(usage.tool_use_prompt_tokens, Some(9));
        assert_eq!(usage.server_side_tool_usage, None);
    }

    #[test]
    fn only_audio_the_model_returned_is_billed_as_a_generation() {
        let audio = json!({"type": "audio", "data": "SUQz"});
        let empty = json!({"type": "audio", "data": ""});
        for (body, returned) in [
            (
                json!({"steps": [{"type": "model_output", "content": [audio]}]}),
                true,
            ),
            (
                json!({"steps": [{"type": "model_output", "content": [empty]}]}),
                false,
            ),
            (
                json!({"steps": [{"type": "user_input", "content": [audio]}]}),
                false,
            ),
            (
                json!({"steps": [{"type": "function_call", "arguments": audio}]}),
                false,
            ),
        ] {
            // Audio counts even when the provider reports no usage.
            let mut usage =
                observe_non_stream_json_value_for_shape(&body, UsageShape::GeminiInteractions)
                    .usage;
            usage.bill_returned_audio();
            assert_eq!(usage.has_billable_usage(), returned, "{body}");
        }
        for (event, returned) in [
            (json!({"event_type": "step.delta", "delta": audio}), true),
            (json!({"event_type": "step.delta", "delta": empty}), false),
            (
                json!({"event_type": "step.start",
                       "step": {"type": "model_output", "content": [audio]}}),
                true,
            ),
            (
                json!({"event_type": "step.start", "step": {"type": "model_output"}}),
                false,
            ),
            (
                json!({"event_type": "step.delta",
                       "delta": {"type": "thought_signature", "signature": "SUQz"}}),
                false,
            ),
        ] {
            let usage = stream_muse(std::slice::from_ref(&event), UsageShape::GeminiInteractions);
            assert_eq!(usage.gemini_audio_returned, returned, "{event}");
        }
    }

    fn observe_muse(value: &Value, shape: UsageShape) -> UsageCounts {
        observe_non_stream_json_value_for_shape(value, shape).usage
    }

    fn stream_muse(events: &[Value], shape: UsageShape) -> UsageCounts {
        let mut usage = UsageCounts::default();
        for event in events {
            accumulate_sse_usage_value_for_shape_with_policy(
                event,
                None,
                &mut usage,
                shape,
                ServiceTierMergePolicy::Standard,
            );
        }
        usage
    }

    #[test]
    fn muse_token_usage_counts_cached_input_once_in_every_wire_format() {
        let responses_usage = serde_json::json!({
            "input_tokens": 1847, "output_tokens": 98, "total_tokens": 1945,
            "input_tokens_details": {"cached_tokens": 1792},
            "output_tokens_details": {"reasoning_tokens": 40}
        });
        let chat = serde_json::json!({"usage": {
            "prompt_tokens": 1847, "completion_tokens": 98, "total_tokens": 1945,
            "prompt_tokens_details": {"cached_tokens": 1792},
            "completion_tokens_details": {"reasoning_tokens": 40}
        }});
        let messages_usage = serde_json::json!({
            "input_tokens": 1847, "output_tokens": 98, "cache_read_input_tokens": 1792,
            "output_tokens_details": {"thinking_tokens": 40}
        });
        for (name, usage) in [
            (
                "responses body",
                observe_muse(
                    &serde_json::json!({"status": "completed", "usage": responses_usage}),
                    UsageShape::MuseResponses,
                ),
            ),
            (
                "responses stream",
                stream_muse(
                    &[
                        serde_json::json!({"type": "response.created", "response": {"usage": null}}),
                        serde_json::json!({
                            "type": "response.completed",
                            "response": {"usage": responses_usage}
                        }),
                    ],
                    UsageShape::MuseResponses,
                ),
            ),
            (
                "chat body",
                observe_muse(&chat, UsageShape::OpenaiChatCompletions),
            ),
            (
                "chat stream",
                stream_muse(
                    std::slice::from_ref(&chat),
                    UsageShape::OpenaiChatCompletions,
                ),
            ),
            (
                "messages body",
                observe_muse(
                    &serde_json::json!({"content": [], "usage": messages_usage}),
                    UsageShape::MuseMessages,
                ),
            ),
            (
                "messages stream",
                stream_muse(
                    &[
                        serde_json::json!({
                            "type": "message_start",
                            "message": {"usage": {"input_tokens": 0, "output_tokens": 0}}
                        }),
                        serde_json::json!({"type": "message_delta", "usage": messages_usage}),
                    ],
                    UsageShape::MuseMessages,
                ),
            ),
        ] {
            assert!(usage.has_billable_usage(), "{name}");
            assert_eq!(usage.input_tokens, 55, "{name}");
            assert_eq!(usage.cache_read_input_tokens, 1792, "{name}");
            assert_eq!(usage.output_tokens, 98, "{name}");
            assert_eq!(usage.thinking_tokens, 40, "{name}");
            assert_eq!(usage.cache_read_evidence, CacheTokenEvidence::Positive);
            assert_eq!(usage.media_usage, None, "{name}");
        }
    }

    #[test]
    fn muse_messages_cached_counts_larger_than_input_are_separate_counters() {
        for (input, read, creation, expected_input) in [
            (100, 100, 0, 0),
            (100, 101, 0, 100),
            (100, 60, 30, 10),
            (100, 60, 50, 100),
            (100, 0, 0, 100),
        ] {
            let usage = observe_muse(
                &serde_json::json!({"usage": {
                    "input_tokens": input, "output_tokens": 1,
                    "cache_read_input_tokens": read, "cache_creation_input_tokens": creation
                }}),
                UsageShape::MuseMessages,
            );
            assert_eq!(
                usage.input_tokens, expected_input,
                "{input}/{read}/{creation}"
            );
            assert_eq!(usage.cache_read_input_tokens, read);
            assert_eq!(usage.cache_creation_input_tokens, creation);
        }
    }

    #[test]
    fn muse_responses_report_searches_code_runs_history_and_segmentation() {
        let response = serde_json::json!({
            "status": "completed",
            "previous_response_id": "resp_prior",
            "output": [
                {"type": "web_search_call", "status": "completed"},
                {"type": "web_search_call", "status": "completed",
                 "action": {"type": "search", "query": "a", "queries": ["a", "b"]}},
                {"type": "web_search_call", "status": "completed",
                 "action": {"type": "open_page", "url": "https://example.com"}},
                {"type": "web_search_call", "status": "failed",
                 "action": {"type": "search", "query": "c"}},
                {"type": "code_interpreter_call", "status": "completed"},
                {"type": "message", "content": []}
            ],
            "usage": {"input_tokens": 10, "output_tokens": 5}
        });
        let body = observe_muse(&response, UsageShape::MuseResponses);
        let streamed = stream_muse(
            &[
                serde_json::json!({
                    "type": "response.output_item.done",
                    "item": {"type": "web_search_call", "status": "completed"}
                }),
                serde_json::json!({"type": "response.completed", "response": response}),
            ],
            UsageShape::MuseResponses,
        );
        for usage in [body, streamed] {
            assert_eq!(
                usage.media_usage,
                Some(MediaUsage {
                    web_search_queries: Some(3),
                    ..MediaUsage::default()
                })
            );
            assert_eq!(
                usage.server_side_tool_usage,
                Some(BTreeMap::from([("code_interpreter".to_owned(), 1)]))
            );
            assert!(usage.input_history_unreported);
        }

        for (field, expected) in [
            (
                "images_processed",
                MediaUsage {
                    segmented_images: Some(1),
                    ..MediaUsage::default()
                },
            ),
            (
                "video_frames_processed",
                MediaUsage {
                    segmented_frames: Some(50),
                    ..MediaUsage::default()
                },
            ),
        ] {
            let count = expected
                .segmented_images
                .or(expected.segmented_frames)
                .unwrap();
            let mut reported = serde_json::json!({"input_tokens": 1, "output_tokens": 1});
            reported[field] = count.into();
            let usage = observe_muse(
                &serde_json::json!({"previous_response_id": null, "usage": reported}),
                UsageShape::MuseResponses,
            );
            assert_eq!(usage.media_usage, Some(expected), "{field}");
            assert!(!usage.input_history_unreported);
        }
    }

    #[test]
    fn muse_queued_background_response_has_no_billable_usage() {
        let usage = observe_muse(
            &serde_json::json!({"status": "queued", "background": true, "output": [], "usage": null}),
            UsageShape::MuseResponses,
        );
        assert!(!usage.has_billable_usage());
        assert_eq!(usage.media_usage, None);
    }

    #[test]
    fn muse_messages_count_server_tools_once() {
        let search = serde_json::json!({
            "type": "server_tool_use", "name": "web_search", "input": {"query": "q"}
        });
        let open = serde_json::json!({
            "type": "server_tool_use", "name": "web_search", "input": {"url": "https://example.com"}
        });
        let run = serde_json::json!({
            "type": "server_tool_use", "name": "code_execution", "input": {"code": "1"}
        });
        let body = observe_muse(
            &serde_json::json!({
                "content": [search, open, run, {"type": "tool_use", "name": "web_search"}],
                "usage": {"input_tokens": 1, "output_tokens": 1}
            }),
            UsageShape::MuseMessages,
        );
        let streamed = stream_muse(
            &[
                serde_json::json!({"type": "content_block_start", "content_block": {
                    "type": "server_tool_use", "name": "web_search", "input": {}
                }}),
                serde_json::json!({"type": "content_block_delta", "delta": {
                    "type": "input_json_delta", "partial_json": "{\"query\":\"q\"}"
                }}),
                serde_json::json!({"type": "content_block_start", "content_block": run}),
                serde_json::json!({"type": "message_delta", "usage": {"output_tokens": 1}}),
            ],
            UsageShape::MuseMessages,
        );
        for usage in [body, streamed] {
            assert_eq!(
                usage.media_usage.and_then(|media| media.web_search_queries),
                Some(1)
            );
            assert_eq!(
                usage.server_side_tool_usage,
                Some(BTreeMap::from([("code_interpreter".to_owned(), 1)]))
            );
        }
    }

    #[test]
    fn muse_images_count_final_images_and_keep_zero_apart_from_unreported() {
        for (body, expected) in [
            (
                r#"{"data":[{"b64_json":"QUJD"},{"url":"https://example.com/1"}],"usage":{"input_tokens":7,"output_tokens":9}}"#,
                Some(2),
            ),
            (r#"{"data":[]}"#, Some(0)),
            (r#"{"created":1}"#, None),
        ] {
            let value: Value = serde_json::from_str(body).unwrap();
            for usage in [
                observe_muse_images_json_body(body.as_bytes()).usage,
                observe_muse(&value, UsageShape::MuseImages),
            ] {
                assert_eq!(
                    usage.media_usage.as_ref().and_then(|media| media.images),
                    expected,
                    "{body}"
                );
                assert_eq!(usage.has_billable_usage(), expected.is_some(), "{body}");
            }
        }

        let streamed = stream_muse(
            &[
                serde_json::json!({"type": "image_generation.partial_image", "b64_json": "QQ=="}),
                serde_json::json!({"type": "image_generation.completed", "b64_json": "QQ=="}),
                serde_json::json!({
                    "type": "image_generation.completed", "b64_json": "QQ==",
                    "usage": {"input_tokens": 7, "output_tokens": 9}
                }),
            ],
            UsageShape::MuseImages,
        );
        assert_eq!(streamed.media_usage.and_then(|media| media.images), Some(2));
        assert_eq!(streamed.output_tokens, 9);

        let in_response = observe_muse(
            &serde_json::json!({
                "output": [
                    {"type": "image_generation_call", "result": "QQ=="},
                    {"type": "image_generation_call", "result": null}
                ],
                "usage": {"input_tokens": 1, "output_tokens": 1}
            }),
            UsageShape::MuseResponses,
        );
        assert_eq!(
            in_response.media_usage.and_then(|media| media.images),
            Some(1)
        );
    }

    #[test]
    fn muse_video_is_billable_only_when_completed_with_reported_seconds() {
        let reported = serde_json::json!({
            "output_video_seconds": 10, "input_video_seconds": 0, "input_images": 2
        });
        for (video, billable, media) in [
            (
                serde_json::json!({"status": "queued", "seconds": "10"}),
                false,
                None,
            ),
            (
                serde_json::json!({"status": "failed", "seconds": "10", "usage": reported}),
                false,
                None,
            ),
            (
                serde_json::json!({"object": "list", "data": [
                    {"status": "completed", "usage": reported}
                ]}),
                false,
                None,
            ),
            // `seconds` alone does not say whether input video was billed.
            (
                serde_json::json!({"status": "completed", "seconds": "10"}),
                false,
                None,
            ),
            (
                serde_json::json!({"status": "completed", "usage": null}),
                false,
                None,
            ),
            (
                serde_json::json!({"status": "completed", "seconds": "10", "usage": reported}),
                true,
                Some(MediaUsage {
                    output_video_seconds: Some(10.0),
                    input_video_seconds: Some(0.0),
                    ..MediaUsage::default()
                }),
            ),
            (
                serde_json::json!({"status": "completed", "usage": {
                    "output_video_seconds": "4.5", "input_video_seconds": -1
                }}),
                false,
                None,
            ),
            (
                serde_json::json!({"status": "completed", "usage": {
                    "output_video_seconds": "4.5", "input_video_seconds": 0
                }}),
                true,
                Some(MediaUsage {
                    output_video_seconds: Some(4.5),
                    input_video_seconds: Some(0.0),
                    ..MediaUsage::default()
                }),
            ),
        ] {
            let usage = observe_muse(&video, UsageShape::MuseVideo);
            assert_eq!(usage.has_billable_usage(), billable, "{video}");
            assert_eq!(usage.media_usage, media, "{video}");
        }
    }

    #[test]
    fn muse_transcription_uses_the_last_cumulative_audio_time_in_whole_seconds() {
        let seconds = |usage: &UsageCounts| {
            usage
                .media_usage
                .as_ref()
                .and_then(|media| media.audio_seconds)
        };
        for (ms, expected) in [(8_240, Some(8.0)), (999, Some(0.0)), (1_000, Some(1.0))] {
            let usage = observe_muse(
                &serde_json::json!({"transcript": "hi", "audioDurationMs": ms}),
                UsageShape::MuseTranscribe,
            );
            assert_eq!(seconds(&usage), expected, "{ms}");
        }
        let streamed = stream_muse(
            &[
                serde_json::json!({"type": "transcript", "audioProcessedMs": 2_400}),
                serde_json::json!({"type": "audioProgress", "audioProcessedMs": 4_640}),
                serde_json::json!({"type": "speechComplete", "audioProcessedMs": 3_600}),
            ],
            UsageShape::MuseTranscribe,
        );
        assert_eq!(seconds(&streamed), Some(4.0));

        let unreported = stream_muse(
            &[serde_json::json!({"type": "transcript", "transcript": "hi"})],
            UsageShape::MuseTranscribe,
        );
        assert_eq!(seconds(&unreported), None);
        assert!(!unreported.has_billable_usage());
    }
}
