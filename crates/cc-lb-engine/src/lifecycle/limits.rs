use std::borrow::Cow;

use super::cache::{gemini_generation_config, request_service_tier};
use super::*;
use crate::provider_input_estimate::{
    gemini_search_requested, interaction_search_requested, wrapped_gemini_request,
};

pub(super) fn use_image_rates_for_admission(
    capability: Option<ProviderCapability>,
    path: &str,
) -> bool {
    matches!(
        capability,
        Some(
            ProviderCapability::OpenaiResponses
                | ProviderCapability::OpenaiChatCompletions
                | ProviderCapability::XaiResponses
                | ProviderCapability::XaiChatCompletions
                | ProviderCapability::XaiImages
        )
    ) || (capability == Some(ProviderCapability::OpenaiImages)
        && matches!(path, "/v1/images/edits" | "/v1/images/variations"))
}
pub(super) fn admission_fanout_multiplier(
    upstream_kind: StorageUpstreamKind,
    capability: Option<ProviderCapability>,
    requested: i64,
) -> i64 {
    if upstream_kind == StorageUpstreamKind::OpenaiOauth
        && capability == Some(ProviderCapability::OpenaiChatCompletions)
    {
        requested
    } else {
        1
    }
}

fn admission_model_is_optional(capability: Option<ProviderCapability>) -> bool {
    matches!(
        capability,
        Some(
            ProviderCapability::AnthropicModels
                | ProviderCapability::OpenaiModels
                | ProviderCapability::GeminiModels
                | ProviderCapability::GeminiOpenaiModels
                | ProviderCapability::XaiModels
                | ProviderCapability::XaiImageModels
                | ProviderCapability::XaiVideoPoll
                | ProviderCapability::GeminiInteractionResource
                | ProviderCapability::XaiTts
                | ProviderCapability::MuseStoredResponse
                | ProviderCapability::MuseVideoResource
                | ProviderCapability::MuseFiles
                | ProviderCapability::MuseContainers
                | ProviderCapability::MuseModels
                | ProviderCapability::MuseStatus
                | ProviderCapability::MuseTranscribe
                | ProviderCapability::MuseClientModels
                | ProviderCapability::MuseClientTools
                | ProviderCapability::Muse3dJob
                | ProviderCapability::OpenaiModerations
                | ProviderCapability::OpenaiCodexAuxiliary
                | ProviderCapability::OpenaiRealtimeHangup
        )
    )
}

/// Native Gemini operations prefer the canonical fallback; other operations
/// prefer the body model.
pub(super) fn admission_model_for_request<'a>(
    value: Option<&'a Value>,
    fallback_model: &'a str,
    capability: Option<ProviderCapability>,
) -> Cow<'a, str> {
    let body_model = value
        .and_then(|v| v.get("model"))
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty());
    let fallback = (!fallback_model.is_empty()).then_some(fallback_model);
    let native_gemini = matches!(
        capability,
        Some(
            ProviderCapability::GeminiGenerateContent
                | ProviderCapability::GeminiCountTokens
                | ProviderCapability::GeminiCachedContentsCreate
                | ProviderCapability::GeminiEmbedContent
                | ProviderCapability::GeminiPredict
        )
    );
    let model = if native_gemini {
        fallback.or(body_model)
    } else {
        body_model.or(fallback)
    }
    .unwrap_or_else(|| {
        if admission_model_is_optional(capability) {
            ""
        } else {
            "unknown"
        }
    });
    let model = if capability.is_some_and(|capability| capability.provider() == Provider::Gemini) {
        canonical_gemini_model_id(model)
    } else {
        model
    };
    Cow::Borrowed(model)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LimitRequest {
    pub(super) model: String,
    pub(super) max_tokens: Option<i64>,
    pub(super) input_tokens_estimate: i64,
    /// Set when a Gemini request carries audio or may return it, so that the cost
    /// reservation can price each modality.
    pub(super) modality_estimate: Option<cc_lb_pricing::ModalityAdmissionEstimate>,
    /// A Gemini request that may run a billed Google Search reserves one.
    pub(super) may_search: bool,
    pub(super) local_cache_input: Option<cc_lb_pricing::LocalCacheInputEstimate>,
    pub(super) estimated_cache_tokens: u64,
    pub(super) can_cross_cache_cliff: bool,
    /// The request carries a request-level prompt-cache hint whose cached
    /// prefix is part of this request's own input, so cache pricing is
    /// bounded by the body estimate instead of the opaque worst case.
    pub(super) body_bounded_cache_hint: bool,
    pub(super) use_image_rates: bool,
    pub(super) stream: bool,
    pub(super) service_tier: Option<String>,
    pub(super) fanout_multiplier: i64,
    pub(super) xai_image_count: Option<u64>,
    pub(super) xai_image_quality: Option<String>,
    pub(super) xai_image_resolution: Option<String>,
    pub(super) xai_image_size: Option<String>,
    pub(super) xai_unbounded_server_side_tools: bool,
    /// Set for a Muse background Response, whose estimate is its charge. The
    /// body view fills it in, because the bound depends on the body size.
    pub(super) muse_background: Option<JobInput>,
    /// A Muse background Response that the request does not bound. Its creation
    /// is charged by estimate alone, so none is possible.
    pub(super) muse_unbounded_background: bool,
    /// Largest media quantity a Muse request can be billed for.
    pub(super) muse_media: Option<crate::muse::admission::MediaAdmission>,
}
pub(super) fn extract_requested_max_tokens(
    value: Option<&Value>,
    capability: Option<ProviderCapability>,
) -> Option<i64> {
    match capability {
        Some(
            ProviderCapability::OpenaiResponses
            | ProviderCapability::XaiResponses
            | ProviderCapability::MuseResponses,
        ) => value
            .and_then(|v| v.get("max_output_tokens"))
            .and_then(Value::as_i64),
        Some(ProviderCapability::AnthropicMessages | ProviderCapability::MuseMessages) => value
            .and_then(|v| v.get("max_tokens"))
            .and_then(Value::as_i64),
        Some(ProviderCapability::AnthropicComplete) => value
            .and_then(|v| v.get("max_tokens_to_sample"))
            .and_then(Value::as_i64),
        Some(
            ProviderCapability::OpenaiChatCompletions
            | ProviderCapability::GeminiOpenaiChatCompletions
            | ProviderCapability::XaiChatCompletions
            | ProviderCapability::MuseChatCompletions,
        ) => value.and_then(|v| {
            ["max_completion_tokens", "max_tokens"]
                .into_iter()
                .filter_map(|key| v.get(key).and_then(Value::as_i64))
                .max()
        }),
        Some(ProviderCapability::OpenaiCompletions) => value
            .and_then(|v| v.get("max_tokens"))
            .and_then(Value::as_i64),
        Some(
            ProviderCapability::GeminiGenerateContent | ProviderCapability::GeminiInteractions,
        ) => value
            .and_then(gemini_generation_config)
            .and_then(|config| {
                config
                    .get("maxOutputTokens")
                    .or_else(|| config.get("max_output_tokens"))
            })
            .and_then(Value::as_i64),
        // xAI compaction generates output and has no request field to bound it.
        Some(ProviderCapability::XaiResponsesCompact) => None,
        _ => Some(0),
    }
}

/// The output formats an interaction asks for. `response_format` holds one
/// format or a list of them.
fn interaction_output_formats(value: &Value) -> impl Iterator<Item = &str> {
    let formats = value.get("response_format").map_or(&[][..], |formats| {
        formats
            .as_array()
            .map_or(std::slice::from_ref(formats), Vec::as_slice)
    });
    let modalities = value
        .get("response_modalities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    formats
        .iter()
        .filter_map(|format| format.get("type"))
        .chain(modalities)
        .filter_map(Value::as_str)
}

/// Whether the response may contain audio, by request or by the model's default.
/// Live models speak by default unless they only transcribe.
fn gemini_output_may_be_audio(
    value: &Value,
    model: &str,
    capability: Option<ProviderCapability>,
    live: bool,
) -> bool {
    let modalities = match capability {
        Some(ProviderCapability::GeminiGenerateContent) => gemini_generation_config(value)
            .and_then(|config| {
                config
                    .get("responseModalities")
                    .or_else(|| config.get("response_modalities"))
            }),
        Some(ProviderCapability::GeminiOpenaiChatCompletions) => value.get("modalities"),
        Some(ProviderCapability::GeminiInteractions) => {
            if interaction_output_formats(value).any(|kind| kind.eq_ignore_ascii_case("audio")) {
                return true;
            }
            None
        }
        _ => return false,
    };
    match modalities.and_then(Value::as_array) {
        Some(modalities) if !modalities.is_empty() => modalities
            .iter()
            .filter_map(Value::as_str)
            .any(|modality| modality.eq_ignore_ascii_case("audio")),
        _ => {
            let named = |name| {
                crate::provider_capability::gemini_model_family(model)
                    .split('-')
                    .any(|word| word == name)
            };
            named("tts") || (live && named("live") && !named("transcribe"))
        }
    }
}

impl LimitRequest {
    /// Estimates a request before its upstream is known.
    pub(super) fn from_value(
        value: Option<&Value>,
        fallback_model: &str,
        capability: Option<ProviderCapability>,
        breakpoints: &[CacheBreakpoint],
        use_image_rates: bool,
    ) -> Self {
        Self::for_upstream(
            value,
            fallback_model,
            capability,
            breakpoints,
            use_image_rates,
            None,
        )
    }

    /// Estimates a Gemini Live session from its `setup`. The session budget
    /// follows the output, so an unbounded setup reserves one output token: a
    /// full window rejects it, and a small limit does not.
    pub(super) fn for_live_setup(
        setup: Option<&Value>,
        model: &str,
        upstream: StorageUpstreamKind,
    ) -> Self {
        Self::build(
            // Without a readable setup, the model's defaults apply.
            Some(setup.unwrap_or(&Value::Null)),
            model,
            Some(ProviderCapability::GeminiGenerateContent),
            &[],
            false,
            Some(upstream),
            true,
        )
    }

    /// The Developer API and Vertex count audio at different rates.
    pub(super) fn for_upstream(
        value: Option<&Value>,
        fallback_model: &str,
        capability: Option<ProviderCapability>,
        breakpoints: &[CacheBreakpoint],
        use_image_rates: bool,
        upstream: Option<StorageUpstreamKind>,
    ) -> Self {
        Self::build(
            value,
            fallback_model,
            capability,
            breakpoints,
            use_image_rates,
            upstream,
            false,
        )
    }

    fn build(
        value: Option<&Value>,
        fallback_model: &str,
        capability: Option<ProviderCapability>,
        breakpoints: &[CacheBreakpoint],
        use_image_rates: bool,
        upstream: Option<StorageUpstreamKind>,
        live: bool,
    ) -> Self {
        let anthropic_input = value
            .filter(|_| capability == Some(ProviderCapability::AnthropicMessages))
            .map(|value| estimate_anthropic_input(value, breakpoints));
        let model = admission_model_for_request(value, fallback_model, capability);
        let max_tokens =
            extract_requested_max_tokens(value, capability).or_else(|| live.then_some(1));
        let fanout_multiplier = match capability {
            // Google bounds output per candidate and bills the input once.
            Some(ProviderCapability::GeminiGenerateContent) => value
                .and_then(gemini_generation_config)
                .and_then(|config| {
                    config
                        .get("candidateCount")
                        .or_else(|| config.get("candidate_count"))
                })
                .and_then(Value::as_u64)
                .map_or(1, |count| i64::try_from(count).unwrap_or(i64::MAX).max(1)),
            Some(capability)
                if capability.is_chat_completions_wire()
                    || capability == ProviderCapability::GeminiOpenaiChatCompletions =>
            {
                // xAI receives `n` unchanged and is not subject to Codex fanout limits.
                let max_fanout = if capability == ProviderCapability::OpenaiChatCompletions {
                    8
                } else {
                    i64::MAX
                };
                value
                    .and_then(|value| value.get("n"))
                    .and_then(Value::as_u64)
                    .map_or(1, |n| {
                        i64::try_from(n).unwrap_or(i64::MAX).clamp(1, max_fanout)
                    })
            }
            _ => 1,
        };
        let max_tokens = max_tokens.map(|tokens| tokens.saturating_mul(fanout_multiplier));
        let provider_input = value
            .filter(|_| anthropic_input.is_none())
            .and_then(|value| estimate_provider_input(value, model.as_ref(), capability, upstream));
        let input_tokens_estimate = anthropic_input
            .map(|input| {
                let whole = input
                    .uncached_input_tokens
                    .saturating_add(input.cache_prefix_5m_tokens)
                    .saturating_add(input.cache_prefix_1h_tokens);
                i64::try_from(whole).unwrap_or(i64::MAX)
            })
            .or(provider_input.map(|input| input.tokens))
            .or_else(|| value.map(estimate_input_tokens))
            .unwrap_or_else(|| {
                if admission_model_is_optional(capability) {
                    0
                } else {
                    DEFAULT_MAX_INPUT_ESTIMATE
                }
            });
        let local_cache_input = anthropic_input.filter(|_| !breakpoints.is_empty());
        let xai_image_facts = (capability == Some(ProviderCapability::XaiImages))
            .then(|| crate::xai::request::inspect_xai_image_request(value));
        let muse_media = capability.and_then(|capability| {
            crate::muse::admission::MediaAdmission::from_request(capability, model.as_ref(), value)
        });
        let muse_unbounded_background = capability == Some(ProviderCapability::MuseResponses)
            && value.is_some_and(crate::muse::admission::is_unbounded_background);
        let xai_unbounded_server_side_tools = capability.is_some_and(|cap| {
            crate::xai::request::requests_unbounded_server_side_tools(cap, value)
        });
        let can_cross_cache_cliff =
            breakpoints.is_empty() && value.is_some_and(request_can_cross_cache_cliff);
        let body_bounded_cache_hint = breakpoints.is_empty()
            && !can_cross_cache_cliff
            && value.is_some_and(request_has_body_bounded_cache_hint);
        let estimated_cache_tokens = breakpoints
            .iter()
            .map(|bp| bp.prefix_bytes.as_token_estimate())
            .max()
            .unwrap_or(0);
        let output_may_be_audio =
            value.is_some_and(|value| gemini_output_may_be_audio(value, &model, capability, live));
        let may_search = value.is_some_and(|value| match capability {
            Some(ProviderCapability::GeminiGenerateContent) => gemini_search_requested(value),
            Some(ProviderCapability::GeminiInteractions) => interaction_search_requested(value),
            _ => false,
        });
        let media = provider_input.unwrap_or_default();
        let modality_estimate = (media.audio > 0 || output_may_be_audio).then(|| {
            // The request floor's surplus counts as text.
            let text = (input_tokens_estimate.max(0) as u64)
                .saturating_sub(media.audio)
                .saturating_sub(media.images);
            cc_lb_pricing::ModalityAdmissionEstimate {
                input: cc_lb_lifecycle::ModalityCounts {
                    text: Some(text),
                    audio: Some(media.audio),
                    image: Some(media.images),
                    ..Default::default()
                },
                unattributed_input_tokens: 0,
                estimated_cache_tokens,
                can_cross_cache_cliff,
                max_output_tokens: max_tokens.unwrap_or(0).max(0) as u64,
                output_may_be_audio,
                use_image_rates,
            }
        });
        Self {
            model: model.into_owned(),
            max_tokens,
            input_tokens_estimate,
            modality_estimate,
            may_search,
            local_cache_input,
            estimated_cache_tokens,
            can_cross_cache_cliff,
            body_bounded_cache_hint,
            use_image_rates,
            stream: value
                .and_then(|v| v.get("stream"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            service_tier: value
                .and_then(|value| request_service_tier(value, capability))
                .map(str::to_owned),
            fanout_multiplier,
            xai_image_count: xai_image_facts.as_ref().map(|facts| facts.image_count),
            xai_image_quality: xai_image_facts
                .as_ref()
                .and_then(|facts| facts.quality.clone()),
            xai_image_resolution: xai_image_facts
                .as_ref()
                .and_then(|facts| facts.resolution.clone()),
            xai_image_size: xai_image_facts
                .as_ref()
                .and_then(|facts| facts.size.clone()),
            xai_unbounded_server_side_tools,
            muse_background: None,
            muse_unbounded_background,
            muse_media,
        }
    }
}

/// Estimates gross prompt tokens (uncached input + cached prefix) from the
/// already-parsed request JSON and cache breakpoints so routing pricing can
/// resolve prompt-length threshold bands without re-parsing the body.
pub(super) fn estimate_routing_gross_prompt_tokens(
    value: Option<&Value>,
    model: &str,
    capability: Option<ProviderCapability>,
    breakpoints: &[CacheBreakpoint],
) -> Option<u64> {
    let value = value?;
    if capability == Some(ProviderCapability::AnthropicMessages) {
        let input = estimate_anthropic_input(value, breakpoints);
        return Some(
            input
                .uncached_input_tokens
                .saturating_add(input.cache_prefix_5m_tokens)
                .saturating_add(input.cache_prefix_1h_tokens),
        );
    }
    let estimated = estimate_provider_input(value, model, capability, None)
        .map_or_else(|| estimate_input_tokens(value), |input| input.tokens)
        .max(0) as u64;
    Some(estimated)
}

pub(crate) const INPUT_ESTIMATE_MAX_NODES: usize = 16_384;
pub(crate) const INPUT_ESTIMATE_MAX_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn estimate_input_tokens(value: &Value) -> i64 {
    let mut nodes = 0;
    let mut bytes = 0;
    for key in [
        "tools",
        "system",
        "messages",
        "instructions",
        "input",
        "systemInstruction",
        "contents",
    ] {
        let selected = if key == "systemInstruction" {
            value.get(key).or_else(|| value.get("system_instruction"))
        } else {
            value.get(key)
        };
        if let Some(selected) = selected {
            collect_input_bytes(selected, &mut nodes, &mut bytes);
        }
    }
    if let Some(request) = wrapped_gemini_request(value) {
        for key in ["tools", "contents"] {
            if let Some(selected) = request.get(key) {
                collect_input_bytes(selected, &mut nodes, &mut bytes);
            }
        }
        if let Some(system) = request
            .get("systemInstruction")
            .or_else(|| request.get("system_instruction"))
        {
            collect_input_bytes(system, &mut nodes, &mut bytes);
        }
    }
    i64::try_from(bytes / 4)
        .unwrap_or(i64::MAX)
        .max(DEFAULT_MAX_INPUT_ESTIMATE)
}

#[cfg(test)]
#[test]
fn gemini_snake_case_admission_limits_match_camel_case() {
    use serde_json::json;

    let text = "abcd".repeat(DEFAULT_MAX_INPUT_ESTIMATE as usize + 32);
    let camel = json!({
        "systemInstruction": {"parts": [{"text": &text}]},
        "generationConfig": {"maxOutputTokens": 512}
    });
    let snake = json!({
        "system_instruction": {"parts": [{"text": &text}]},
        "generation_config": {"max_output_tokens": 512}
    });
    let capability = Some(ProviderCapability::GeminiGenerateContent);
    assert_eq!(
        extract_requested_max_tokens(Some(&snake), capability),
        Some(512)
    );
    assert_eq!(
        estimate_input_tokens(&snake),
        DEFAULT_MAX_INPUT_ESTIMATE + 32
    );
    assert_eq!(estimate_input_tokens(&snake), estimate_input_tokens(&camel));
    let estimate = |body| {
        LimitRequest::from_value(Some(body), "gemini-4", capability, &[], false)
            .input_tokens_estimate
    };
    assert_eq!(estimate(&snake), estimate(&camel));
    assert!(estimate(&snake) > DEFAULT_MAX_INPUT_ESTIMATE);
}

/// Request fields that reference provider-held content outside the request
/// body, so the billed prompt cannot be bounded from the body alone.
const OPAQUE_CACHE_REFERENCE_FIELDS: [&str; 6] = [
    "previous_response_id",
    "previous_interaction_id",
    "conversation",
    "cachedContent",
    "cached_content",
    "container",
];

/// Request-level prompt-cache hints. They select or retain a cached prefix of
/// this request's own input and never add provider-held content to the prompt.
const BODY_BOUNDED_CACHE_HINT_FIELDS: [&str; 3] = [
    "prompt_cache_key",
    "prompt_cache_options",
    "prompt_cache_retention",
];

fn has_non_null_field(value: &Value, fields: &[&str]) -> bool {
    fields
        .iter()
        .any(|key| value.get(*key).is_some_and(|v| !v.is_null()))
}

pub(super) fn request_has_body_bounded_cache_hint(value: &Value) -> bool {
    has_non_null_field(value, &BODY_BOUNDED_CACHE_HINT_FIELDS)
}

pub(super) fn request_can_cross_cache_cliff(value: &Value) -> bool {
    if has_non_null_field(value, &OPAQUE_CACHE_REFERENCE_FIELDS) {
        return true;
    }
    // A hint bounds the prompt by the body only when no typed position pulls in
    // provider-held input (stored prompts, `item_reference`, `file_id`,
    // `comparison_response_id`, container or vector-store references); the
    // body cannot size those, so the hint keeps the opaque bound.
    if request_has_body_bounded_cache_hint(value)
        && crate::upstream_affinity::openai_responses_has_account_owned_reference(value)
    {
        return true;
    }
    if wrapped_gemini_request(value)
        .is_some_and(|request| has_non_null_field(request, &["cachedContent", "cached_content"]))
    {
        return true;
    }
    let mut nodes = 0;
    value_contains_cache_marker(value, &mut nodes)
}

pub(super) fn value_contains_cache_marker(value: &Value, nodes: &mut usize) -> bool {
    if *nodes >= INPUT_ESTIMATE_MAX_NODES {
        return false;
    }
    *nodes += 1;
    match value {
        Value::Object(map) => {
            if map.contains_key("cache_control") || map.contains_key("prompt_cache_breakpoint") {
                return true;
            }
            map.values()
                .any(|child| value_contains_cache_marker(child, nodes))
        }
        Value::Array(items) => items
            .iter()
            .any(|child| value_contains_cache_marker(child, nodes)),
        _ => false,
    }
}

pub(super) fn collect_input_bytes(value: &Value, nodes: &mut usize, bytes: &mut usize) {
    if *nodes >= INPUT_ESTIMATE_MAX_NODES || *bytes >= INPUT_ESTIMATE_MAX_BYTES {
        return;
    }
    *nodes = (*nodes).saturating_add(1);
    match value {
        Value::String(text) => {
            *bytes = bytes
                .saturating_add(text.len())
                .min(INPUT_ESTIMATE_MAX_BYTES);
        }
        Value::Array(values) => {
            for value in values {
                collect_input_bytes(value, nodes, bytes);
                if *nodes >= INPUT_ESTIMATE_MAX_NODES || *bytes >= INPUT_ESTIMATE_MAX_BYTES {
                    break;
                }
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                collect_input_bytes(value, nodes, bytes);
                if *nodes >= INPUT_ESTIMATE_MAX_NODES || *bytes >= INPUT_ESTIMATE_MAX_BYTES {
                    break;
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

pub(super) struct ActiveLimit {
    pub(super) subject: AuthLimitSubject,
    pub(super) request: LimitRequest,
    pub(super) fanout_multiplier: i64,
    pub(super) service_tier: Option<String>,
    pub(super) pricing_context: cc_lb_pricing::PricingContext,
    /// Whether the estimate includes the Vertex regional-endpoint uplift.
    pub(super) regional_price: bool,
    pub(super) reservation: Option<LimitReservation>,
}
pub(super) fn attach_limit_headers_from_engine(
    headers: &mut HeaderMap,
    limit_engine: &LimitEngine,
    provider: Provider,
    key_id: &str,
    principal_id: &str,
) {
    for (name, value) in limit_engine.headers_for_provider(provider, key_id, principal_id) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
}

pub(super) fn attach_limit_headers_from_record(
    headers: &mut HeaderMap,
    limit_engine: &LimitEngine,
    provider: Provider,
    key_id: &str,
    record: &StoredApiKeyRecord,
    default_limits: &[Limit],
) {
    for (name, value) in
        limit_engine.headers_for_provider_record(provider, key_id, record, default_limits)
    {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
}

pub(super) struct AdmissionRejectionDescriptor {
    pub(super) status: StatusCode,
    pub(super) client_error_type: &'static str,
    pub(super) client_message: String,
    pub(super) error_code: &'static str,
    pub(super) limit_kind: Option<&'static str>,
    pub(super) should_retry: Option<&'static str>,
    pub(super) retry_after_seconds: Option<u64>,
    pub(super) limit_violation: Option<&'static str>,
    pub(super) terminal_classification: Option<TerminalClassification>,
    pub(super) ws_origin: WebSocketErrorOrigin,
}

impl AdmissionRejectionDescriptor {
    fn local(
        classification: TerminalClassification,
        error_code: &'static str,
        client_error_type: &'static str,
        client_message: impl Into<String>,
        ws_origin: WebSocketErrorOrigin,
    ) -> Self {
        Self {
            status: classification.status,
            client_error_type,
            client_message: client_message.into(),
            error_code,
            limit_kind: None,
            should_retry: None,
            retry_after_seconds: None,
            limit_violation: None,
            terminal_classification: Some(classification),
            ws_origin,
        }
    }

    fn unavailable(client_message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            client_error_type: "server_error",
            client_message: client_message.into(),
            error_code: error_codes::LIMIT_UNAVAILABLE,
            limit_kind: None,
            should_retry: None,
            retry_after_seconds: None,
            limit_violation: None,
            terminal_classification: None,
            ws_origin: WebSocketErrorOrigin::LocalLimitUnavailable,
        }
    }

    fn with_limit(
        mut self,
        kind: LimitKind,
        should_retry: &'static str,
        retry_after_seconds: Option<u64>,
    ) -> Self {
        self.limit_kind = Some(limit_kind_name(kind));
        self.should_retry = Some(should_retry);
        self.retry_after_seconds = retry_after_seconds;
        self.limit_violation = Some(audit_limit_kind_name(kind));
        self
    }
}

pub(super) fn classify_limit_rejection(
    reason: &RejectReason,
    model: &str,
    principal_id: &str,
) -> AdmissionRejectionDescriptor {
    use RejectReason::*;
    use WebSocketErrorOrigin::{LocalAuth, LocalPolicyOrValidation, LocalQuotaLimit};

    let quota = |message, kind, retry_after_seconds| {
        AdmissionRejectionDescriptor::local(
            TerminalClassification::LIMIT_REJECTED,
            error_codes::LIMIT_REJECTED,
            "rate_limit_error",
            message,
            LocalQuotaLimit,
        )
        .with_limit(kind, "true", Some(retry_after_seconds))
    };
    let output_cap = |message| {
        AdmissionRejectionDescriptor::local(
            TerminalClassification::OUTPUT_CAP_EXCEEDED,
            error_codes::OUTPUT_CAP_EXCEEDED,
            "invalid_request_error",
            message,
            LocalPolicyOrValidation,
        )
    };

    match reason {
        ModelNotAllowed => AdmissionRejectionDescriptor::local(
            TerminalClassification::MODEL_NOT_ALLOWED,
            error_codes::MODEL_NOT_ALLOWED,
            "forbidden",
            format!("model {model} not allowed for principal {principal_id}"),
            LocalPolicyOrValidation,
        ),
        PrincipalDisabled => AdmissionRejectionDescriptor::local(
            TerminalClassification::PRINCIPAL_DISABLED,
            error_codes::PRINCIPAL_DISABLED,
            "forbidden",
            "principal disabled",
            LocalAuth,
        ),
        PrincipalMissing => AdmissionRejectionDescriptor::local(
            TerminalClassification::PRINCIPAL_MISSING_FORBIDDEN,
            error_codes::PRINCIPAL_MISSING,
            "forbidden",
            "principal missing",
            LocalAuth,
        ),
        KeyRevoked => AdmissionRejectionDescriptor::local(
            TerminalClassification::KEY_REVOKED,
            error_codes::KEY_REVOKED,
            "authentication_error",
            "api key revoked",
            LocalAuth,
        ),
        Expired => AdmissionRejectionDescriptor::local(
            TerminalClassification::KEY_EXPIRED,
            error_codes::KEY_EXPIRED,
            "authentication_error",
            "api key expired",
            LocalAuth,
        ),
        InvalidOutputCap { requested } => output_cap(format!(
            "requested output token bound {requested} must be zero or greater"
        )),
        OutputCapExceeded { cap, requested } => output_cap(format!(
            "max_tokens {requested} exceeds key output limit {cap}"
        )),
        OutputCapRequired { cap } => output_cap(format!(
            "provider output limit is required for configured cap {cap}"
        )),
        ToolCallCapRequired => output_cap(
            "a valid max_tool_calls is required to bound input tokens for this key".to_owned(),
        ),
        RequestsRateLimit => quota("requests/window cap exceeded", LimitKind::Requests, 60),
        TokenRateLimit { kind } => quota("token/window cap exceeded", *kind, 60),
        CostRateLimit => quota("cost/window cap exceeded", LimitKind::CostUsd, 60),
        ConcurrentRateLimit => quota("concurrent request cap exceeded", LimitKind::Concurrent, 1),
        Unsatisfiable {
            kind,
            cap,
            requested,
        } => AdmissionRejectionDescriptor::local(
            TerminalClassification::LIMIT_UNSATISFIABLE,
            error_codes::LIMIT_UNSATISFIABLE,
            "rate_limit_error",
            format!(
                "requested {} reservation {requested} cannot fit configured cap {cap}",
                limit_kind_name(*kind)
            ),
            LocalPolicyOrValidation,
        )
        .with_limit(*kind, "false", None),
        ConcurrentLimitUnavailable => AdmissionRejectionDescriptor::unavailable(
            "concurrent request limit backend unavailable",
        )
        .with_limit(LimitKind::Concurrent, "true", Some(1)),
        CostUnavailable => AdmissionRejectionDescriptor::unavailable(format!(
            "cost limits unavailable for model {model}"
        )),
        UnsupportedLimitWindow { window_secs } => AdmissionRejectionDescriptor::unavailable(
            format!("API key limit window {window_secs}s is unsupported"),
        ),
    }
}

pub(super) fn limit_rejection_response(
    capability: ProviderCapability,
    reason: RejectReason,
    model: &str,
    principal_id: &str,
) -> (Response<Body>, AdmissionRejectionDescriptor) {
    let rejection = classify_limit_rejection(&reason, model, principal_id);
    let mut response = Response::new(Body::from(provider_error_body_with_retry_after(
        capability,
        rejection.status,
        rejection.client_error_type,
        &rejection.client_message,
        rejection.limit_kind,
        rejection.retry_after_seconds,
    )));
    *response.status_mut() = rejection.status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if let Some(value) = rejection.should_retry {
        response
            .headers_mut()
            .insert("x-should-retry", HeaderValue::from_static(value));
    }
    if let Some(value) = rejection
        .retry_after_seconds
        .and_then(|sec| HeaderValue::from_str(&sec.to_string()).ok())
    {
        response.headers_mut().insert(RETRY_AFTER, value);
    }
    (response, rejection)
}

fn audit_limit_kind_name(kind: LimitKind) -> &'static str {
    match kind {
        LimitKind::InputTokens => "InputTokens",
        LimitKind::OutputTokens => "OutputTokens",
        LimitKind::TotalTokens => "TotalTokens",
        LimitKind::Requests => "Requests",
        LimitKind::CostUsd => "CostUsd",
        LimitKind::Concurrent => "Concurrent",
    }
}

fn limit_kind_name(kind: LimitKind) -> &'static str {
    match kind {
        LimitKind::InputTokens => "input_tokens",
        LimitKind::OutputTokens => "output_tokens",
        LimitKind::TotalTokens => "total_tokens",
        LimitKind::Requests => "requests",
        LimitKind::CostUsd => "cost_usd",
        LimitKind::Concurrent => "concurrent",
    }
}

#[cfg(test)]
mod limit_request_estimate_tests {
    use super::{
        LimitRequest, ProviderCapability, RequestBodyView, StorageUpstreamKind,
        admission_fanout_multiplier,
    };
    use bytes::Bytes;
    use serde_json::json;
    #[test]
    fn admission_fanout_scales_oauth_only() {
        assert_eq!(
            admission_fanout_multiplier(
                StorageUpstreamKind::OpenaiOauth,
                Some(ProviderCapability::OpenaiChatCompletions),
                3,
            ),
            3
        );
        assert_eq!(
            admission_fanout_multiplier(
                StorageUpstreamKind::OpenaiApiKey,
                Some(ProviderCapability::OpenaiChatCompletions),
                3,
            ),
            1
        );
    }

    #[test]
    fn image_admission_rates_are_limited_to_image_capable_routes() {
        assert!(super::use_image_rates_for_admission(
            Some(ProviderCapability::OpenaiResponses),
            "/v1/responses",
        ));
        assert!(super::use_image_rates_for_admission(
            Some(ProviderCapability::OpenaiChatCompletions),
            "/v1/chat/completions",
        ));
        assert!(super::use_image_rates_for_admission(
            Some(ProviderCapability::OpenaiImages),
            "/v1/images/edits",
        ));
        assert!(super::use_image_rates_for_admission(
            Some(ProviderCapability::OpenaiImages),
            "/v1/images/variations",
        ));
        assert!(!super::use_image_rates_for_admission(
            Some(ProviderCapability::OpenaiImages),
            "/v1/images/generations",
        ));
        assert!(!super::use_image_rates_for_admission(
            Some(ProviderCapability::GeminiOpenaiImages),
            "/v1beta/openai/images/generations",
        ));
    }

    #[test]
    fn output_caps_are_capability_aware() {
        let cases = [
            (
                ProviderCapability::AnthropicMessages,
                json!({"max_tokens": 0, "max_output_tokens": 99}),
                Some(0),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"max_tokens": -1, "max_output_tokens": 99}),
                Some(-1),
            ),
            (
                ProviderCapability::AnthropicComplete,
                json!({"max_tokens": 99, "max_tokens_to_sample": 37}),
                Some(37),
            ),
            (
                ProviderCapability::OpenaiResponses,
                json!({"max_tokens": 0, "max_output_tokens": 99}),
                Some(99),
            ),
            (
                ProviderCapability::OpenaiResponses,
                json!({"max_output_tokens": -2, "max_tokens": 99}),
                Some(-2),
            ),
            (
                ProviderCapability::OpenaiChatCompletions,
                json!({"max_completion_tokens": -2, "max_tokens": -3}),
                Some(-2),
            ),
            (
                ProviderCapability::OpenaiChatCompletions,
                json!({"max_completion_tokens": 40, "max_tokens": 99}),
                Some(99),
            ),
            (
                ProviderCapability::GeminiGenerateContent,
                json!({"generationConfig":{"maxOutputTokens": 88}, "max_tokens": 99}),
                Some(88),
            ),
            (
                ProviderCapability::GeminiGenerateContent,
                json!({"generationConfig":{"maxOutputTokens": -3}, "max_tokens": 99}),
                Some(-3),
            ),
            (
                ProviderCapability::MuseResponses,
                json!({"max_tokens": 1, "max_output_tokens": 98}),
                Some(98),
            ),
            (
                ProviderCapability::MuseMessages,
                json!({"max_tokens": 97, "max_output_tokens": 1}),
                Some(97),
            ),
            (
                ProviderCapability::MuseChatCompletions,
                json!({"max_completion_tokens": 96}),
                Some(96),
            ),
            (
                ProviderCapability::XaiResponses,
                json!({"max_tokens": 1, "max_output_tokens": 99}),
                Some(99),
            ),
            (
                ProviderCapability::XaiChatCompletions,
                json!({"max_completion_tokens": 40, "max_tokens": 50, "n": 9}),
                Some(450),
            ),
        ];
        for (capability, value, expected) in cases {
            let request =
                LimitRequest::from_value(Some(&value), "test-model", Some(capability), &[], false);
            assert_eq!(request.max_tokens, expected, "{capability:?}");
        }
        for capability in [
            ProviderCapability::OpenaiResponses,
            ProviderCapability::AnthropicMessages,
            ProviderCapability::AnthropicComplete,
            ProviderCapability::OpenaiChatCompletions,
            ProviderCapability::OpenaiCompletions,
            ProviderCapability::GeminiGenerateContent,
            ProviderCapability::XaiResponses,
            ProviderCapability::XaiChatCompletions,
        ] {
            let request = LimitRequest::from_value(
                Some(&json!({"max_tokens": "wrong", "max_output_tokens": null})),
                "test-model",
                Some(capability),
                &[],
                false,
            );
            assert_eq!(request.max_tokens, None, "{capability:?}");
        }
    }

    #[test]
    fn zero_and_negative_output_caps_remain_visible_for_fail_closed_rejection() {
        for (capability, value, expected) in [
            (
                ProviderCapability::AnthropicMessages,
                json!({"max_tokens": 0, "max_completion_tokens": 99, "max_output_tokens": 99}),
                Some(0),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"max_tokens": -1, "max_completion_tokens": 99, "max_output_tokens": 99}),
                Some(-1),
            ),
            (
                ProviderCapability::OpenaiResponses,
                json!({"max_output_tokens": -2, "max_tokens": 99}),
                Some(-2),
            ),
        ] {
            let request =
                LimitRequest::from_value(Some(&value), "test-model", Some(capability), &[], false);
            assert_eq!(request.max_tokens, expected, "{capability:?}");
        }
    }

    #[test]
    fn non_generation_operations_reserve_zero_output_tokens() {
        for capability in [
            ProviderCapability::AnthropicCountTokens,
            ProviderCapability::GeminiCountTokens,
            ProviderCapability::OpenaiEmbeddings,
            ProviderCapability::OpenaiModerations,
            ProviderCapability::OpenaiModels,
            ProviderCapability::GeminiModels,
            ProviderCapability::XaiModels,
            ProviderCapability::XaiImageModels,
            ProviderCapability::XaiImages,
            ProviderCapability::XaiVideos,
            ProviderCapability::XaiVideoPoll,
            ProviderCapability::XaiTts,
            ProviderCapability::MuseStoredResponse,
            ProviderCapability::MuseVideoResource,
            ProviderCapability::MuseFiles,
            ProviderCapability::MuseContainers,
            ProviderCapability::MuseModels,
            ProviderCapability::MuseStatus,
            ProviderCapability::MuseTranscribe,
            ProviderCapability::MuseClientModels,
            ProviderCapability::MuseClientTools,
            ProviderCapability::Muse3dJob,
        ] {
            let request = LimitRequest::from_value(
                Some(&json!({"max_tokens": 99, "max_output_tokens": 88})),
                "test-model",
                Some(capability),
                &[],
                false,
            );
            assert_eq!(request.max_tokens, Some(0), "{capability:?}");
        }
    }

    #[test]
    fn openai_chat_completions_accept_max_completion_tokens() {
        let body = json!({"model":"gpt-test","max_completion_tokens":100});
        for capability in [
            ProviderCapability::OpenaiChatCompletions,
            ProviderCapability::GeminiOpenaiChatCompletions,
        ] {
            let request = LimitRequest::from_value(Some(&body), "", Some(capability), &[], false);
            assert_eq!(request.max_tokens, Some(100), "{capability:?}");
        }
    }

    #[test]
    fn malformed_json_keeps_existing_default_without_local_regions() {
        let view = RequestBodyView::new(&Bytes::from_static(b"{"));
        let request = view.limit_request(
            "claude-test",
            Some(ProviderCapability::AnthropicMessages),
            &[],
            false,
        );
        assert_eq!(request.input_tokens_estimate, 4_000);
        assert_eq!(request.max_tokens, None);
        assert!(request.local_cache_input.is_none());
    }

    #[test]
    fn optional_model_operations_do_not_invent_model_ids() {
        for capability in [
            ProviderCapability::AnthropicModels,
            ProviderCapability::OpenaiModels,
            ProviderCapability::GeminiModels,
            ProviderCapability::GeminiOpenaiModels,
            ProviderCapability::OpenaiModerations,
            ProviderCapability::OpenaiCodexAuxiliary,
            ProviderCapability::XaiModels,
            ProviderCapability::XaiImageModels,
            ProviderCapability::XaiVideoPoll,
            ProviderCapability::XaiTts,
            ProviderCapability::MuseStoredResponse,
            ProviderCapability::MuseVideoResource,
            ProviderCapability::MuseFiles,
            ProviderCapability::MuseContainers,
            ProviderCapability::MuseModels,
            ProviderCapability::MuseStatus,
            ProviderCapability::MuseTranscribe,
            ProviderCapability::MuseClientModels,
            ProviderCapability::MuseClientTools,
            ProviderCapability::Muse3dJob,
        ] {
            let request = LimitRequest::from_value(None, "", Some(capability), &[], false);
            assert_eq!(request.model, "", "{capability:?}");
            assert_eq!(request.input_tokens_estimate, 0);
            assert_eq!(request.max_tokens, Some(0));
        }
        let body = json!({"model":"omni-moderation-latest"});
        let explicit = LimitRequest::from_value(
            Some(&body),
            "",
            Some(ProviderCapability::OpenaiModerations),
            &[],
            false,
        );
        assert_eq!(explicit.model, "omni-moderation-latest");
        let missing = LimitRequest::from_value(
            None,
            "",
            Some(ProviderCapability::OpenaiResponses),
            &[],
            false,
        );
        assert_eq!(missing.model, "unknown");
        let empty = json!({"model":""});
        let empty_required = LimitRequest::from_value(
            Some(&empty),
            "",
            Some(ProviderCapability::OpenaiResponses),
            &[],
            false,
        );
        assert_eq!(empty_required.model, "unknown");
    }

    #[test]
    fn native_gemini_model_is_authoritative_but_openai_compat_uses_body() {
        let body = json!({"model":"body-model"});
        for capability in [
            ProviderCapability::GeminiGenerateContent,
            ProviderCapability::GeminiCountTokens,
            ProviderCapability::GeminiEmbedContent,
            ProviderCapability::GeminiPredict,
        ] {
            let request = LimitRequest::from_value(
                Some(&body),
                "models/path-model",
                Some(capability),
                &[],
                false,
            );
            assert_eq!(request.model, "path-model");
        }
        for capability in [
            ProviderCapability::OpenaiChatCompletions,
            ProviderCapability::GeminiOpenaiChatCompletions,
        ] {
            let request =
                LimitRequest::from_value(Some(&body), "fallback", Some(capability), &[], false);
            assert_eq!(request.model, "body-model");
        }
        let cached_body = json!({"model":"models/gemini-2.5-flash"});
        let cached = LimitRequest::from_value(
            Some(&cached_body),
            "",
            Some(ProviderCapability::GeminiCachedContentsCreate),
            &[],
            false,
        );
        assert_eq!(cached.model, "gemini-2.5-flash");
    }
    #[test]
    fn gemini_candidates_scale_output_not_input_estimates() {
        let native = Some(ProviderCapability::GeminiGenerateContent);
        let chat = Some(ProviderCapability::GeminiOpenaiChatCompletions);
        let limit = |body: serde_json::Value, capability| {
            LimitRequest::from_value(Some(&body), "gemini-helium", capability, &[], false)
        };
        let single = limit(json!({"generationConfig":{"maxOutputTokens":512}}), native);
        assert_eq!(single.max_tokens, Some(512));
        for (body, capability) in [
            (
                json!({"generationConfig":{"maxOutputTokens":512,"candidateCount":3}}),
                native,
            ),
            (
                json!({"generation_config":{"max_output_tokens":512,"candidate_count":3}}),
                native,
            ),
            (json!({"max_completion_tokens":512,"n":3}), chat),
        ] {
            let fanout = limit(body, capability);
            assert_eq!(fanout.max_tokens, Some(1_536));
            assert_eq!(fanout.input_tokens_estimate, single.input_tokens_estimate);
        }
        let unbounded = limit(json!({"generationConfig":{"candidateCount":3}}), native);
        assert_eq!(unbounded.max_tokens, None);
    }

    #[test]
    fn audio_requests_split_the_reservation_by_modality() {
        let capability = Some(ProviderCapability::GeminiGenerateContent);
        let limit = |body: &serde_json::Value, model, upstream| {
            LimitRequest::for_upstream(Some(body), model, capability, &[], false, upstream)
        };
        let minute = "A".repeat(60 * 32_000 / 3 * 4);
        let body = json!({
            "contents":[{"parts":[{"text":"x".repeat(20_000)},
                {"inlineData":{"mimeType":"image/heic","data":"AAAA"}},
                {"inlineData":{"mimeType":"audio/pcm","data":minute}}]}],
            "generationConfig":{"maxOutputTokens":100,"candidateCount":2,
                "responseModalities":["TEXT"]}
        });
        for (kind, audio) in [
            (StorageUpstreamKind::VertexCredential, 1_500),
            (StorageUpstreamKind::GeminiApiKey, 1_920),
        ] {
            let request = limit(&body, "gemini-4-neon", Some(kind));
            let split = request.modality_estimate.unwrap();
            assert_eq!(split.input.audio, Some(audio));
            assert_eq!(split.input.image, Some(1_120));
            assert_eq!(
                split.input.text.unwrap() + audio + 1_120,
                request.input_tokens_estimate as u64
            );
            assert_eq!(split.max_output_tokens, 200);
            assert!(!split.output_may_be_audio);
        }

        // The model default, an explicit request and a mixed response may all be audio.
        let speech = json!({"contents":[{"parts":[{"text":"Say hello."}]}]});
        let split = limit(&speech, "gemini-3.8-flash-tts", None)
            .modality_estimate
            .unwrap();
        assert_eq!(split.input.text, Some(4_000));
        assert_eq!(split.input.audio, Some(0));
        assert!(split.output_may_be_audio);
        for modalities in [json!(["AUDIO"]), json!(["TEXT", "AUDIO"])] {
            let body = json!({"generationConfig":{"responseModalities":modalities}});
            let split = limit(&body, "gemini-3.8-live", None).modality_estimate;
            assert!(split.unwrap().output_may_be_audio);
        }

        // Text and image requests keep the existing reservation.
        let vision = json!({"contents":[{"parts":[{"text":"hi"},
            {"inlineData":{"mimeType":"image/heic","data":"AAAA"}}]}]});
        assert_eq!(
            limit(&vision, "gemini-helium", None).modality_estimate,
            None
        );
    }

    #[test]
    fn chat_fanout_reservation_scales_output_not_input_estimates() {
        let single_body = json!({
            "model": "gpt-test",
            "n": 1,
            "max_completion_tokens": 10,
        });
        let fanout_body = json!({
            "model": "gpt-test",
            "n": 3,
            "max_completion_tokens": 10,
        });
        let single = LimitRequest::from_value(
            Some(&single_body),
            "",
            Some(ProviderCapability::OpenaiChatCompletions),
            &[],
            false,
        );
        let fanout = LimitRequest::from_value(
            Some(&fanout_body),
            "",
            Some(ProviderCapability::OpenaiChatCompletions),
            &[],
            false,
        );
        assert_eq!(single.max_tokens, Some(10));
        assert_eq!(fanout.max_tokens, Some(30));
        assert_eq!(fanout.input_tokens_estimate, single.input_tokens_estimate);
    }

    #[test]
    fn gemini_cache_references_and_wrapped_requests_accept_both_spellings() {
        use super::{estimate_input_tokens, request_can_cross_cache_cliff};

        for body in [
            json!({"cachedContent": "cachedContents/a"}),
            json!({"cached_content": "cachedContents/a"}),
            json!({"generateContentRequest": {"cachedContent": "cachedContents/a"}}),
            json!({"generateContentRequest": {"cached_content": "cachedContents/a"}}),
            json!({"generate_content_request": {"cachedContent": "cachedContents/a"}}),
            json!({"generate_content_request": {"cached_content": "cachedContents/a"}}),
        ] {
            assert!(request_can_cross_cache_cliff(&body), "{body}");
        }
        assert!(!request_can_cross_cache_cliff(
            &json!({"generate_content_request": {"cached_content": null}})
        ));

        let request = json!({
            "systemInstruction": {"parts": [{"text": "x".repeat(20_000)}]},
            "contents": [{"parts": [{"text": "x".repeat(20_000)}]}],
        });
        let capability = Some(ProviderCapability::GeminiCountTokens);
        for body in [
            json!({"generateContentRequest": &request}),
            json!({"generate_content_request": &request}),
        ] {
            assert_eq!(estimate_input_tokens(&body), 10_000);
            let limit = LimitRequest::from_value(Some(&body), "gemini-4", capability, &[], false);
            assert_eq!(limit.input_tokens_estimate, 10_000);
        }
    }

    #[test]
    fn a_search_tool_reserves_one_search_and_nothing_else_does() {
        let capability = Some(ProviderCapability::GeminiGenerateContent);
        let limit = |tools: &serde_json::Value, capability| {
            let body = json!({"contents": [{"parts": [{"text": "hi"}]}], "tools": tools});
            LimitRequest::from_value(Some(&body), "gemini-3.8-flash", capability, &[], false)
        };
        for name in [
            "googleSearch",
            "google_search",
            "googleSearchRetrieval",
            "google_search_retrieval",
            "enterpriseWebSearch",
            "enterprise_web_search",
        ] {
            let mut tool = json!({});
            tool[name] = json!({});
            let request = limit(&json!([{"codeExecution": {}}, tool, tool]), capability);
            assert!(request.may_search, "{name}");
            // Tokens are priced as without the tool.
            assert_eq!(request.modality_estimate, None);
            // Counting tokens runs no search.
            let counted = limit(&json!([tool]), Some(ProviderCapability::GeminiCountTokens));
            assert!(!counted.may_search);
        }
        for tools in [
            json!([]),
            json!([{"googleSearch": null}]),
            json!([{"googleMaps": {}}, {"urlContext": {}}]),
            json!([{"functionDeclarations": [{"name": "googleSearch"}]}]),
        ] {
            assert!(!limit(&tools, capability).may_search, "{tools}");
        }
    }

    #[test]
    fn live_setup_reserves_one_output_token_unless_it_states_a_bound() {
        let limit = |setup: serde_json::Value| {
            LimitRequest::for_live_setup(
                Some(&setup),
                "models/gemini-3.8-live",
                StorageUpstreamKind::VertexCredential,
            )
        };
        let open = limit(json!({"model": "models/gemini-3.8-live"}));
        assert_eq!(open.model, "gemini-3.8-live");
        assert_eq!(open.max_tokens, Some(1));
        assert_eq!(open.input_tokens_estimate, 4_000);
        let estimate = open.modality_estimate.unwrap();
        assert_eq!(estimate.max_output_tokens, 1);
        assert!(estimate.output_may_be_audio);
        assert!(!open.may_search);

        for setup in [
            json!({"generationConfig": {"maxOutputTokens": 512}, "tools": [{"googleSearch": {}}]}),
            json!({"generation_config": {"max_output_tokens": 512}, "tools": [{"google_search": {}}]}),
        ] {
            let bounded = limit(setup);
            assert_eq!(bounded.max_tokens, Some(512));
            let estimate = bounded.modality_estimate.unwrap();
            assert_eq!(estimate.max_output_tokens, 512);
            assert!(bounded.may_search);
        }
    }

    #[test]
    fn interaction_admission_reads_its_own_fields() {
        let limit = |body: serde_json::Value| {
            LimitRequest::from_value(
                Some(&body),
                "",
                Some(ProviderCapability::GeminiInteractions),
                &[],
                false,
            )
        };
        let plain = limit(json!({"model": "models/gemini-3.8-flash", "input": "hi"}));
        assert_eq!(plain.model, "gemini-3.8-flash");
        assert_eq!(plain.max_tokens, None);
        assert_eq!(plain.modality_estimate, None);
        assert!(!plain.may_search && !plain.can_cross_cache_cliff);

        let full = limit(json!({
            "model": "gemini-3.8-flash",
            "previous_interaction_id": "v1_a",
            "input": [{"type": "user_input", "content": [{"type": "text", "text": "x".repeat(20_000)}]}],
            "system_instruction": "y".repeat(4_000),
            "tools": [{"type": "google_search"}],
            "generation_config": {"max_output_tokens": 512},
            "service_tier": "flex",
        }));
        assert_eq!(full.max_tokens, Some(512));
        assert!(full.input_tokens_estimate >= 6_000);
        assert!(full.may_search && full.can_cross_cache_cliff);
        assert_eq!(full.service_tier.as_deref(), Some("flex"));

        assert!(
            !limit(json!({"model": "m", "tools": [{"type": "function", "name": "google_search"}]}))
                .may_search
        );
        for (body, audio) in [
            (json!({"model": "gemini-3.8-flash-tts"}), true),
            (
                json!({"model": "m", "response_format": {"type": "audio"}}),
                true,
            ),
            (
                json!({"model": "m", "response_format": [{"type": "text"}, {"type": "audio"}]}),
                true,
            ),
            (
                json!({"model": "m", "response_modalities": ["audio"]}),
                true,
            ),
            (
                json!({"model": "m", "response_format": {"type": "text"}}),
                false,
            ),
        ] {
            let estimate = limit(body.clone()).modality_estimate;
            assert_eq!(
                estimate.is_some_and(|estimate| estimate.output_may_be_audio),
                audio,
                "{body}"
            );
        }
    }

    #[test]
    fn interaction_media_is_not_estimated_from_its_encoding() {
        let encoded = "A".repeat(4 << 20);
        for (content, expected) in [
            (
                json!({"type": "image", "mime_type": "image/png", "data": encoded}),
                4_000,
            ),
            (json!({"type": "thought", "signature": encoded}), 4_000),
            // Only Google can read how long a referenced clip is.
            (
                json!({"type": "audio", "uri": "files/a"}),
                i64::try_from(cc_lb_pricing::OPAQUE_CACHE_WORST_CASE_INPUT_TOKENS).unwrap(),
            ),
        ] {
            for input in [
                content.clone(),
                json!([content]),
                json!([{"type": "user_input", "content": [content]}]),
            ] {
                let limit = LimitRequest::from_value(
                    Some(&json!({"model": "gemini-3.8-flash", "input": input})),
                    "",
                    Some(ProviderCapability::GeminiInteractions),
                    &[],
                    false,
                );
                // The short field values around the media still count as text.
                assert!(
                    (expected..expected + 10).contains(&limit.input_tokens_estimate),
                    "{} {}",
                    content["type"],
                    limit.input_tokens_estimate
                );
            }
        }
    }

    #[test]
    fn operations_on_an_interaction_reserve_no_tokens() {
        let limit = LimitRequest::from_value(
            None,
            "",
            Some(ProviderCapability::GeminiInteractionResource),
            &[],
            false,
        );
        assert_eq!(limit.model, "");
        assert_eq!(
            (limit.max_tokens, limit.input_tokens_estimate),
            (Some(0), 0)
        );
    }

    #[test]
    fn live_setup_speaks_by_default_unless_it_transcribes() {
        let audio = |setup: serde_json::Value, model| {
            LimitRequest::for_live_setup(Some(&setup), model, StorageUpstreamKind::GeminiApiKey)
                .modality_estimate
                .is_some_and(|estimate| estimate.output_may_be_audio)
        };
        assert!(audio(json!({}), "gemini-live-1"));
        let absent =
            LimitRequest::for_live_setup(None, "gemini-live-1", StorageUpstreamKind::GeminiApiKey);
        assert!(absent.modality_estimate.unwrap().output_may_be_audio);
        assert!(!audio(json!({}), "gemini-3.5-transcribe-live"));
        assert!(!audio(
            json!({"generationConfig": {"responseModalities": ["TEXT"]}}),
            "gemini-3.8-live"
        ));
        assert!(audio(
            json!({"generation_config": {"response_modalities": ["AUDIO"]}}),
            "gemini-3.5-transcribe-live"
        ));
        // HTTP requests keep the default they had.
        let http = LimitRequest::from_value(
            Some(&json!({})),
            "gemini-3.8-live",
            Some(ProviderCapability::GeminiGenerateContent),
            &[],
            false,
        );
        assert_eq!((http.modality_estimate, http.max_tokens), (None, None));
    }

    #[test]
    fn live_setup_counts_system_tools_and_transcription_text() {
        let text = "x".repeat(8_000);
        let camel = json!({
            "systemInstruction": {"parts": [{"text": &text}]},
            "tools": [{"functionDeclarations": [{"description": &text}]}],
            "inputAudioTranscription": {"mode": "SMART", "sourceText": &text, "customVocabulary": [&text]},
        });
        let snake = json!({
            "system_instruction": {"parts": [{"text": &text}]},
            "tools": [{"function_declarations": [{"description": &text}]}],
            "input_audio_transcription": {"mode": "SMART", "source_text": &text, "custom_vocabulary": [&text]},
        });
        for setup in [camel, snake] {
            let request = LimitRequest::for_live_setup(
                Some(&setup),
                "gemini-live-1",
                StorageUpstreamKind::GeminiApiKey,
            );
            assert_eq!(request.input_tokens_estimate, 8_000, "{setup}");
        }
    }
}
