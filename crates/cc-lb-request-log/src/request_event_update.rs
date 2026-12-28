use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{HarnessIdentity, MediaUsage, RequestEvent, RequestEventKind, RequestProtocol};

/// In-flight snapshot of an active request, emitted by the lifecycle event
/// assembler while the request is still executing (before finalization).
///
/// The dashboard uses partials to render live request rows that update as the
/// request progresses (streaming, incremental usage, live cost estimate).
/// Partials are **memory-only**: they are not persisted to storage. Only the
/// final [`RequestEvent`] row is durable.
///
/// Fields are a strict subset of [`RequestEvent`] limited to what is
/// meaningful before the request finalizes. Terminal-only fields (final
/// `status`, `duration_ms`, `error_code`, `routing_trace`, `internal_errors`,
/// `iterations`, `cache_breakpoints`, and detailed stream timing) are
/// intentionally excluded to keep partial payloads compact.
///
/// Include a field here only if it is knowable mid-flight and useful for the
/// live row; terminal-only data belongs on the final [`RequestEvent`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RequestEventPartial {
    pub event_id: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref_id: Option<String>,
    /// Endpoint classification captured at the earliest request boundary.
    /// Mirrors [`RequestEvent::event_kind`]; absent means unclassified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_kind: Option<RequestEventKind>,
    /// Mirrors [`RequestEvent::audio_activity`]; can appear once usage arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_activity: Option<crate::AudioActivity>,
    /// Mirrors [`RequestEvent::ingress_provider`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress_provider: Option<cc_lb_domain::Provider>,
    /// Transport/framing protocol known so far (`http`, `http_sse`,
    /// `http_stream`, or `websocket`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<RequestProtocol>,
    pub ts: u64,
    pub ts_ms: u64,
    /// Millisecond timestamp of the most recent lifecycle event merged into
    /// this snapshot. Client uses this for orphan-eviction and freshness UX.
    pub last_update_ms: u64,
    /// Milliseconds since `ts_ms`. Rendered as the running duration in the
    /// dashboard until finalization replaces it with the exact `duration_ms`.
    pub elapsed_ms: u64,
    pub stream: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Session identifier discovered during parsing. This non-terminal field is
    /// broadcast only in memory and is never persisted as a partial snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_identity: Option<HarnessIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_parent_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id_source: Option<String>,
    /// HTTP status observed from upstream response headers, if received.
    /// Distinct from final client-visible `status` on [`RequestEvent`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_response_status: Option<u16>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_prompt_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens_5m: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens_1h: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens_30m: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens_12h: Option<u64>,
    /// Audio subsets; see [`RequestEvent::input_audio_tokens`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_audio_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_audio_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_prompt_audio_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_audio_tokens: Option<u64>,
    /// Mirrors [`RequestEvent::first_meaningful_output_ms`]; appears with the
    /// first usage report after the model responds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_meaningful_output_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_tokens: Option<u64>,
    pub service_tier: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_input_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_output_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_creation_5m_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_creation_1h_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_read_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_write_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_write_30m_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_write_12h_micros: Option<i64>,
    /// Pricing source that produced `cost_*_micros` (`"catalog"` or `"provider_total"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<String>,
    /// Per-tool server-side invocation counts reported by the provider (e.g. xAI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_side_tool_usage: Option<BTreeMap<String, u64>>,
    /// Usage billed in images, seconds, frames or queries rather than tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_usage: Option<MediaUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_budget_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_read_ms: Option<u64>,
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
    /// Actual ingress request bytes collected before parsing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_body_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_reserve_ms: Option<u64>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulkhead_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_reused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_ttfb_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_body_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_wait_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_process_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_downstream_poll_gap_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_overhead_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalize_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FinalRequestEventUpdate {
    pub event: RequestEvent,
    pub cursor: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestEventPhase {
    Partial,
    Final,
}

impl RequestEventPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Partial => "partial",
            Self::Final => "final",
        }
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", content = "payload", rename_all = "snake_case")]
pub enum RequestEventUpdate {
    Partial(RequestEventPartial),
    Final(FinalRequestEventUpdate),
}

impl RequestEventUpdate {
    pub fn partial(snapshot: RequestEventPartial) -> Self {
        Self::Partial(snapshot)
    }

    pub fn final_(event: RequestEvent, cursor: u64) -> Self {
        Self::Final(FinalRequestEventUpdate { event, cursor })
    }

    pub fn phase(&self) -> RequestEventPhase {
        match self {
            Self::Partial(_) => RequestEventPhase::Partial,
            Self::Final(_) => RequestEventPhase::Final,
        }
    }

    pub fn event_id(&self) -> &str {
        match self {
            Self::Partial(snapshot) => &snapshot.event_id,
            Self::Final(FinalRequestEventUpdate { event, .. }) => {
                event.event_id.as_deref().unwrap_or("")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RequestEventPartial;

    #[test]
    fn request_event_partial_source_metadata_roundtrips() {
        let partial = RequestEventPartial {
            event_id: "event-req-source".to_owned(),
            request_id: "req-source".to_owned(),
            source_kind: Some("proxy".to_owned()),
            source_ref_id: Some("ingress-123".to_owned()),
            ..RequestEventPartial::default()
        };

        let json = serde_json::to_string(&partial).expect("serialize partial");
        let restored: RequestEventPartial =
            serde_json::from_str(&json).expect("deserialize partial");

        assert_eq!(partial, restored);
    }

    #[test]
    fn request_event_partial_roundtrips_request_latency_fields() {
        let partial = RequestEventPartial {
            event_id: "event-latency-fields".to_owned(),
            request_id: "req-latency-fields".to_owned(),
            request_body_read_ms: Some(0),
            request_body_first_chunk_ms: Some(0.0),
            request_body_receive_ms: Some(7.5),
            request_body_wait_ms: Some(6.75),
            request_body_process_ms: Some(0.75),
            request_body_chunk_count: Some(0),
            request_body_bytes: Some(917_567),
            json_parse_ms: Some(0.125),
            cache_structure_ms: Some(0.0),
            cache_token_key_ms: Some(0.25),
            cache_count_lookup_ms: Some(0.5),
            cache_tokenizer_queue_ms: Some(0.75),
            cache_serialize_ms: Some(1.0),
            cache_tokenize_ms: None,
            prepare_signer_ms: Some(2.0),
            upstream_body_ms: Some(11),
            response_body_wait_ms: Some(10.5),
            response_body_process_ms: Some(0.625),
            response_body_downstream_poll_gap_ms: Some(2.25),
            retry_overhead_ms: None,
            finalize_ms: Some(3),
            ..RequestEventPartial::default()
        };

        let json = serde_json::to_value(&partial).expect("serialize partial latency fields");
        assert_eq!(json["request_body_read_ms"], 0);
        assert_eq!(json["request_body_bytes"], 917_567);
        assert_eq!(json["request_body_first_chunk_ms"], 0.0);
        assert_eq!(json["request_body_chunk_count"], 0);
        assert_eq!(json["cache_structure_ms"], 0.0);
        assert_eq!(json["upstream_body_ms"], 11);
        assert_eq!(json["response_body_wait_ms"], 10.5);
        assert_eq!(json["response_body_process_ms"], 0.625);
        assert!(json.get("retry_overhead_ms").is_none());
        assert_eq!(json["finalize_ms"], 3);
        assert!(json.get("cache_tokenize_ms").is_none());
        let restored: RequestEventPartial =
            serde_json::from_value(json).expect("deserialize partial latency fields");
        assert_eq!(restored, partial);
    }
    #[test]
    fn request_event_partial_tool_use_prompt_tokens_roundtrip_and_legacy_default() {
        let partial = RequestEventPartial {
            tool_use_prompt_tokens: Some(0),
            ..RequestEventPartial::default()
        };
        let json = serde_json::to_value(&partial).expect("serialize tool usage");
        assert_eq!(json["tool_use_prompt_tokens"], 0);
        let restored: RequestEventPartial =
            serde_json::from_value(json).expect("deserialize tool usage");
        assert_eq!(restored.tool_use_prompt_tokens, Some(0));
        let mut legacy =
            serde_json::to_value(RequestEventPartial::default()).expect("serialize legacy partial");
        legacy
            .as_object_mut()
            .expect("request event partial serializes as an object")
            .remove("tool_use_prompt_tokens");
        let legacy: RequestEventPartial =
            serde_json::from_value(legacy).expect("deserialize legacy partial");
        assert_eq!(legacy.tool_use_prompt_tokens, None);
    }

    #[test]
    fn request_event_partial_thinking_tokens_roundtrip_and_legacy_default() {
        let partial = RequestEventPartial {
            thinking_tokens: Some(123),
            ..RequestEventPartial::default()
        };
        let json = serde_json::to_value(&partial).expect("serialize thinking usage");
        assert_eq!(json["thinking_tokens"], 123);
        let restored: RequestEventPartial =
            serde_json::from_value(json).expect("deserialize thinking usage");
        assert_eq!(restored.thinking_tokens, Some(123));

        let mut legacy =
            serde_json::to_value(RequestEventPartial::default()).expect("serialize legacy partial");
        legacy
            .as_object_mut()
            .expect("request event partial serializes as an object")
            .remove("thinking_tokens");
        let legacy: RequestEventPartial =
            serde_json::from_value(legacy).expect("deserialize legacy partial");
        assert_eq!(legacy.thinking_tokens, None);
    }

    #[test]
    fn request_event_partial_cost_source_and_tool_usage_roundtrip() {
        let partial = RequestEventPartial {
            cost_usd_micros: Some(2_036),
            cost_source: Some("provider_total".to_owned()),
            server_side_tool_usage: Some(std::collections::BTreeMap::from([(
                "SERVER_SIDE_TOOL_WEB_SEARCH".to_owned(),
                1,
            )])),
            ..RequestEventPartial::default()
        };
        let json = serde_json::to_value(&partial).expect("serialize partial cost metadata");
        assert_eq!(json["cost_source"], "provider_total");
        assert_eq!(
            json["server_side_tool_usage"]["SERVER_SIDE_TOOL_WEB_SEARCH"],
            1
        );
        let restored: RequestEventPartial =
            serde_json::from_value(json).expect("deserialize partial cost metadata");
        assert_eq!(restored, partial);
    }
}
