use std::collections::BTreeMap;

use cc_lb_request_log::MediaUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

// ---------------------------------------------------------------------------
// Stage payloads: Usage
// ---------------------------------------------------------------------------

/// Token counts by modality. `None` means the provider did not report the
/// modality; `Some(0)` is a reported zero.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModalityCounts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<u64>,
}

/// Provider-reported modality split of the aggregate counters beside it.
/// Every bucket is a subset of its aggregate and never adds to it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModalityUsage {
    /// Uncached prompt tokens, a subset of `input_tokens`.
    #[serde(default)]
    pub input: ModalityCounts,
    /// Cached prompt tokens, a subset of `cache_read_input_tokens`.
    #[serde(default)]
    pub cache_read: ModalityCounts,
    /// Tool results fed back as input, a subset of `tool_use_prompt_tokens`.
    #[serde(default)]
    pub tool_input: ModalityCounts,
    /// Generated tokens without thinking, a subset of `output_tokens`.
    #[serde(default)]
    pub output: ModalityCounts,
}

/// Normalized billable counters and service tier for a single upstream call
/// when one proxy request aggregates multiple calls (such as OpenAI `n > 1`
/// chat fan-out).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UsagePricingSlice {
    /// Model that produced this usage, when it is not the request's own model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_image_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_image_tokens: Option<u64>,
    /// Modality split of the counters, when the provider reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modalities: Option<ModalityUsage>,
    /// Tool results fed back as input, not included in `input_tokens`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_prompt_tokens: Option<u64>,
    /// Thinking tokens, a subset of `output_tokens` outside `modalities.output`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_tokens: Option<u64>,
    /// Largest gross prompt of one call when the slice sums several calls of
    /// the same price band. `None` means the slice is a single call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_context_tokens: Option<u64>,
    pub cache_creation_input_tokens: u64,
    pub cache_creation_input_tokens_5m: u64,
    pub cache_creation_input_tokens_1h: u64,
    pub cache_read_input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_evidence: Option<cc_lb_request_log::RequestCacheEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens_30m: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens_12h: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// Per-call Codex funding mode for OpenAI OAuth multi-call fan-out slices
    /// when sequential or concurrent sub-calls straddle included vs credit quota.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding: Option<cc_lb_request_log::RequestFunding>,
    /// Provider-reported total cost in 1e-10 USD ticks (xAI `usage.cost_in_usd_ticks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_cost_usd_ticks: Option<u64>,
    /// Number of server-side tool invocations reported by xAI (`usage.num_server_side_tools_used`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_server_side_tools_used: Option<u64>,
    /// Number of sources consulted by xAI server-side search (`usage.num_sources_used`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_sources_used: Option<u64>,
    /// Per-tool server-side invocation counts (`server_side_tool_usage`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_side_tool_usage: Option<BTreeMap<String, u64>>,
    /// Usage billed in images, seconds, frames or queries rather than tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_usage: Option<MediaUsage>,
    /// True when the counters cover only the new turn of a response that
    /// continues stored history, so the full prompt size is unknown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input_history_unreported: bool,
    /// True when usage came from an operation priced via provider ticks rather
    /// than catalog text token rates (such as xAI `/v1/images/generations`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefer_provider_cost_when_zero_token: bool,
}

impl UsagePricingSlice {
    /// True when xAI reported any server-side tool execution for this slice.
    pub fn has_server_side_tool_usage(&self) -> bool {
        self.num_server_side_tools_used.is_some_and(|n| n > 0)
            || self
                .server_side_tool_usage
                .as_ref()
                .is_some_and(|counts| counts.values().any(|&count| count > 0))
    }
}

/// Compact snapshot of the Anthropic usage counters observed so far.
///
/// Mirrors the fields in `cc_lb_engine::usage_parser::UsageCounts` that are
/// safe to expose to subscribers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UsageSnapshot {
    /// See [`StreamSuccess::first_meaningful_output_ms`]. Active Gemini Live
    /// sessions carry it here because their stream has not completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_meaningful_output_ms: Option<u64>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Numeric OpenAI input image-token details, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_image_tokens: Option<u64>,
    /// Numeric OpenAI output image-token details, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_image_tokens: Option<u64>,
    /// Modality split of the counters, when the provider reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modalities: Option<ModalityUsage>,
    /// Gemini `usageMetadata.toolUsePromptTokenCount`, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_prompt_tokens: Option<u64>,
    pub cache_creation_input_tokens: u64,
    pub cache_creation_input_tokens_5m: u64,
    pub cache_creation_input_tokens_1h: u64,
    pub cache_read_input_tokens: u64,
    /// Provider-reported cache evidence. `None` means the provider omitted
    /// the counter; zero is represented explicitly by `Some(Zero)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_evidence: Option<cc_lb_request_log::RequestCacheEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_evidence: Option<cc_lb_request_log::RequestCacheEvidence>,
    pub thinking_tokens: u64,
    /// Provider-native cache writes. `None` means unavailable; `Some(0)` is
    /// an explicitly reported zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    /// Native write validity is independent of Anthropic creation evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_evidence: Option<cc_lb_request_log::RequestCacheEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens_30m: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens_12h: Option<u64>,
    pub service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<JsonValue>,
    /// Per-call usage slices used for order-independent fan-out pricing when
    /// one request dispatches multiple upstream calls that may settle on
    /// different tiers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pricing_slices: Vec<UsagePricingSlice>,
    /// Provider-reported total cost in 1e-10 USD ticks (xAI `usage.cost_in_usd_ticks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_cost_usd_ticks: Option<u64>,
    /// Number of server-side tool invocations reported by xAI (`usage.num_server_side_tools_used`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_server_side_tools_used: Option<u64>,
    /// Number of sources consulted by xAI server-side search (`usage.num_sources_used`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_sources_used: Option<u64>,
    /// Per-tool server-side invocation counts (`server_side_tool_usage`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_side_tool_usage: Option<BTreeMap<String, u64>>,
    /// Usage billed in images, seconds, frames or queries rather than tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_usage: Option<MediaUsage>,
    /// True when the counters cover only the new turn of a response that
    /// continues stored history, so the full prompt size is unknown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input_history_unreported: bool,
    /// True when usage came from an operation priced via provider ticks rather
    /// than catalog text token rates (such as xAI `/v1/images/generations`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefer_provider_cost_when_zero_token: bool,
}

impl UsageSnapshot {
    /// True when xAI reported any server-side tool execution for this request.
    pub fn has_server_side_tool_usage(&self) -> bool {
        self.num_server_side_tools_used.is_some_and(|n| n > 0)
            || self
                .server_side_tool_usage
                .as_ref()
                .is_some_and(|counts| counts.values().any(|&count| count > 0))
    }
}

/// Where a usage snapshot was observed or finalized.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum UsageSource {
    /// First-frame authoritative snapshot (`message_start`).
    MessageStart,
    /// Cumulative update (`message_delta.usage.*`).
    MessageDelta,
    /// Terminator (`message_stop`) boundary.
    MessageStop,
    /// Non-streaming JSON body top-level `usage.*`.
    NonStreamBody,
    /// Authoritative stream-end usage, retained like completion events at the
    /// durable assembler boundary rather than treated as droppable progress.
    Final,
}

// ---------------------------------------------------------------------------
// Stage payloads: StreamCompleted
// ---------------------------------------------------------------------------

/// Stream ended normally.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StreamSuccess {
    pub usage: UsageSnapshot,
    /// Whether `usage` contains measured counters, including explicit numeric zero.
    #[serde(default)]
    pub usage_present: bool,
    /// Number of SSE events observed on the tap.
    pub sse_event_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_chunk_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_body_chunk_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_message_start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_content_block_start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_first_content_delta_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_last_content_delta_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_message_stop_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_last_chunk_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_total_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_delta_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ping_count: Option<u64>,
    /// Provider-neutral average time between consecutive output frames.
    /// Anthropic SSE streams continue to use `inter_token_avg_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_inter_output_avg_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_connection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inter_token_avg_ms: Option<u64>,
    /// Time from the first client content to the first model text, speech or
    /// transcript. Unlike `first_body_chunk_ms`, control frames do not count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_meaningful_output_ms: Option<u64>,
}

/// Stream terminated on an error before completion (e.g. mid-stream
/// `event: error` payload from Anthropic).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StreamError {
    pub error_type: String,
    pub error_message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_error_code: Option<String>,
    /// Provider-neutral stream fields captured before an abnormal
    /// termination. These remain available to the lifecycle row even when
    /// the stream result is `Err`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_chunk_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_body_chunk_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_last_chunk_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_total_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ping_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_inter_output_avg_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_connection_id: Option<String>,
    /// See [`StreamSuccess::first_meaningful_output_ms`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_meaningful_output_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::{StreamSuccess, UsageSnapshot};

    #[test]
    fn stream_success_without_usage_presence_deserializes_as_unmeasured() {
        let success: StreamSuccess = serde_json::from_value(serde_json::json!({
            "usage": UsageSnapshot::default(),
            "sse_event_count": 0,
        }))
        .expect("legacy success payload deserializes");

        assert!(!success.usage_present);
        assert_eq!(success, StreamSuccess::default());
    }

    #[test]
    fn stream_success_roundtrip_preserves_measured_zero_usage() {
        let success = StreamSuccess {
            usage_present: true,
            ..Default::default()
        };

        let payload = serde_json::to_value(&success).expect("success payload serializes");
        let restored: StreamSuccess =
            serde_json::from_value(payload).expect("success payload deserializes");

        assert!(restored.usage_present);
        assert_eq!(restored.usage, UsageSnapshot::default());
        assert_eq!(restored, success);
    }
}
