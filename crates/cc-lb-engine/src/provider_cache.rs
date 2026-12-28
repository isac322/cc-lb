//! Provider-native prompt-cache boundaries and evidence.
//!
//! This module deliberately does not produce Anthropic breakpoint objects. It
//! extracts native cache hints from OpenAI Responses and Gemini requests.
//! Cache identities remain opaque: we store hashes rather than prompt text,
//! provider cache keys, or resource names.

use std::time::Instant;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::provider_capability::{ProviderCapability, gemini_context_caching_unsupported};
use cc_lb_request_log::{RequestCacheEvidence, RequestNativeCacheObservation};

const MAX_BOUNDARY_BYTES: usize = 512;
const MAX_SCOPE_BYTES: usize = 256;

/// Analyze only the supported provider-native request paths.
///
/// `None` means the provider/model/request form is not known well enough to
/// make a cache claim. This is intentionally fail-closed.
pub(crate) fn analyze(
    capability: ProviderCapability,
    body: &Value,
    model: &str,
    headers: &http::HeaderMap,
) -> Option<RequestNativeCacheObservation> {
    analyze_with_openai_interpretation(capability, body, model, headers, None, &mut Vec::new())
}

pub(crate) fn analyze_with_openai_interpretation(
    capability: ProviderCapability,
    body: &Value,
    model: &str,
    headers: &http::HeaderMap,
    modern_interpretation: Option<Option<&crate::cache_keepalive::openai::Interpretation>>,
    gemini_prefixes: &mut Vec<GeminiPrefix>,
) -> Option<RequestNativeCacheObservation> {
    let started = Instant::now();
    let mut observation = match capability {
        ProviderCapability::OpenaiResponses => {
            analyze_openai(body, model, headers, modern_interpretation)?
        }
        ProviderCapability::GeminiGenerateContent => {
            analyze_gemini_prefixes(body, model, gemini_prefixes)
        }
        _ => return None,
    };
    observation.analysis_ms = Some(started.elapsed().as_secs_f64() * 1_000.0);
    Some(observation)
}

/// Project provider-native usage without borrowing Anthropic creation counters.
/// Unsupported request forms and malformed writes cannot establish cache state.
pub fn project_usage(
    native: &RequestNativeCacheObservation,
    read_evidence: RequestCacheEvidence,
    cached_tokens: u64,
    write_evidence: RequestCacheEvidence,
    write_tokens: Option<u64>,
) -> (RequestCacheEvidence, Option<u64>, Option<u64>) {
    if native.mode == "unknown"
        || native.evidence_source.as_deref() == Some("unsupported_model_or_api")
    {
        return (RequestCacheEvidence::Unreported, None, None);
    }
    if write_evidence == RequestCacheEvidence::Invalid {
        return (RequestCacheEvidence::Invalid, None, None);
    }
    let cached_tokens = match read_evidence {
        RequestCacheEvidence::Zero | RequestCacheEvidence::Positive => Some(cached_tokens),
        RequestCacheEvidence::Unreported | RequestCacheEvidence::Invalid => None,
    };
    (read_evidence, cached_tokens, write_tokens)
}

fn analyze_openai(
    body: &Value,
    model: &str,
    headers: &http::HeaderMap,
    modern_interpretation: Option<Option<&crate::cache_keepalive::openai::Interpretation>>,
) -> Option<RequestNativeCacheObservation> {
    if model.is_empty() {
        return None;
    }
    let options = match body.get("prompt_cache_options") {
        None => None,
        Some(Value::Object(options)) => Some(options),
        Some(_) => return None,
    };
    let requested_mode = match options.and_then(|options| options.get("mode")) {
        None => false,
        Some(Value::String(mode)) if mode.eq_ignore_ascii_case("implicit") => false,
        Some(Value::String(mode)) if mode.eq_ignore_ascii_case("explicit") => true,
        Some(_) => return None,
    };
    let scope = openai_scope(headers);
    let modern = supports_modern_openai_cache(model);
    if !modern && !supports_older_openai_cache(model) {
        return None;
    }
    if modern {
        let parsed = if modern_interpretation.is_none() {
            Some(crate::cache_keepalive::openai::interpret_modern(body)?)
        } else {
            None
        };
        let interpretation = match modern_interpretation {
            Some(Some(interpretation)) => interpretation,
            Some(None) => return None,
            None => parsed.as_ref()?,
        };
        if interpretation.explicit_count > 4 {
            return Some(unknown_openai(scope, "explicit_write_limit"));
        }
        let mode = match interpretation.mode {
            crate::cache_keepalive::openai::Mode::Explicit => "explicit",
            crate::cache_keepalive::openai::Mode::Implicit => "implicit",
        };
        let retention_secs = interpretation.lifetime.map(|lifetime| match lifetime {
            crate::cache_keepalive::openai::Lifetime::ThirtyMinutes => 30 * 60,
            crate::cache_keepalive::openai::Lifetime::TwelveHours => 12 * 60 * 60,
        });
        let boundary = interpretation
            .selected_boundary
            .as_deref()
            .map(|path| boundary_label(mode, interpretation.explicit_count, path, retention_secs));
        let identity_hash = body
            .get("prompt_cache_key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
            .map(hash_identity);
        return Some(RequestNativeCacheObservation {
            provider: "openai".to_owned(),
            mode: mode.to_owned(),
            scope,
            identity_hash,
            boundary,
            evidence_source: Some(if interpretation.explicit_count > 0 {
                "request.prompt_cache_breakpoint".to_owned()
            } else {
                "provider_managed_implicit_boundary".to_owned()
            }),
            cached_tokens: None,
            write_tokens: None,
            evidence: RequestCacheEvidence::Unreported,
            retention_secs,
            expires_at_unix_secs: None,
            analysis_ms: None,
        });
    }
    let count = crate::cache_keepalive::openai::explicit_breakpoint_count(body)?;
    if requested_mode || count > 0 {
        return Some(unknown_openai(scope, "unsupported_older_explicit"));
    }
    legacy_implicit_cache(body, scope)
}

pub(crate) fn legacy_implicit_cache(
    body: &Value,
    scope: Option<String>,
) -> Option<RequestNativeCacheObservation> {
    let retention_secs = crate::cache_keepalive::openai::legacy_retention_secs(body)?;
    Some(RequestNativeCacheObservation {
        provider: "openai".to_owned(),
        mode: "implicit".to_owned(),
        scope,
        identity_hash: body
            .get("prompt_cache_key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
            .map(hash_identity),
        boundary: Some("opaque_provider_boundary".to_owned()),
        evidence_source: Some("provider_managed_implicit_boundary".to_owned()),
        cached_tokens: None,
        write_tokens: None,
        evidence: RequestCacheEvidence::Unreported,
        retention_secs,
        expires_at_unix_secs: None,
        analysis_ms: None,
    })
}

#[cfg(test)]
fn analyze_gemini(body: &Value, model: &str) -> RequestNativeCacheObservation {
    analyze_gemini_prefixes(body, model, &mut Vec::new())
}

fn analyze_gemini_prefixes(
    body: &Value,
    model: &str,
    prefixes: &mut Vec<GeminiPrefix>,
) -> RequestNativeCacheObservation {
    let request = body
        .get("request")
        .filter(|v| v.is_object())
        .unwrap_or(body);
    let explicit_resource = [body, request]
        .into_iter()
        .find_map(|value| {
            value
                .get("cachedContent")
                .or_else(|| value.get("cached_content"))
        })
        .and_then(Value::as_str)
        .filter(|resource| !resource.is_empty());
    let supported_model = if explicit_resource.is_some() {
        supports_gemini_cache(model)
    } else {
        gemini_supports_implicit_cache(model)
    };
    let mode = if explicit_resource.is_some() {
        "explicit"
    } else {
        "implicit"
    };
    if !supported_model {
        return RequestNativeCacheObservation {
            provider: "gemini".to_owned(),
            mode: mode.to_owned(),
            evidence: RequestCacheEvidence::Unreported,
            evidence_source: Some("unsupported_model_or_api".to_owned()),
            ..Default::default()
        };
    }
    if explicit_resource.is_none() && gemini_context_caching_unsupported(model) {
        // Without a prefix nothing predicts or records reuse. Any cache read the
        // provider still reports stays valid evidence.
        return RequestNativeCacheObservation {
            provider: "gemini".to_owned(),
            mode: mode.to_owned(),
            evidence: RequestCacheEvidence::Unreported,
            evidence_source: Some("provider_usage_metadata".to_owned()),
            ..Default::default()
        };
    }
    let (scope, identity_hash) = explicit_resource
        .map(|resource| {
            let project = resource
                .strip_prefix("projects/")
                .and_then(|rest| rest.split('/').next())
                .filter(|project| !project.is_empty())
                .map(|project| truncate(project, MAX_SCOPE_BYTES));
            (project, Some(hash_identity(resource)))
        })
        .unwrap_or_else(|| {
            gemini_input_prefixes(request, prefixes);
            (None, prefixes.last().map(|prefix| prefix.hash.clone()))
        });
    RequestNativeCacheObservation {
        provider: "gemini".to_owned(),
        mode: mode.to_owned(),
        scope,
        identity_hash,
        boundary: if explicit_resource.is_some() {
            None
        } else {
            Some(format!(
                "minimum_input_tokens={}",
                gemini_minimum_tokens(model)
            ))
        },
        evidence_source: Some(if explicit_resource.is_some() {
            "request.cachedContent".to_owned()
        } else {
            "provider_usage_metadata".to_owned()
        }),
        cached_tokens: None,
        write_tokens: None,
        evidence: RequestCacheEvidence::Unreported,
        retention_secs: None,
        expires_at_unix_secs: None,
        analysis_ms: None,
    }
}

pub(crate) fn supports_modern_openai_cache(model: &str) -> bool {
    crate::cache_keepalive::openai::is_gpt56_or_newer(model)
}

fn supports_gemini_cache(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    (lower.contains("gemini-2.5") || lower.contains("gemini-3")) && !lower.contains("argon")
}

fn gemini_supports_implicit_cache(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    let family = lower.rsplit('/').next().unwrap_or(&lower);
    matches!(family, "gemini-helium" | "gemini-4")
        || family.starts_with("gemini-4-")
        || supports_gemini_cache(model)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GeminiPrefix {
    pub hash: String,
    pub text_bytes: u64,
    pub template: bool,
}

// Only interpret Part fields in the provider's own containers. Tool arguments,
// response JSON and schemas can use the same names for ordinary text.
#[derive(Clone, Copy)]
enum GeminiPosition {
    Json,
    Content,
    Parts,
    Part,
    Opaque,
}

// Lengths and type tags keep distinct JSON trees disjoint without escaping,
// allocating or copying long strings (including tool results) a second time.
struct GeminiDigest<'a> {
    state: Sha256,
    text_bytes: u64,
    pending_resolution: Option<&'a Value>,
}

impl GeminiDigest<'_> {
    fn bytes(&mut self, bytes: &[u8]) {
        self.state.update((bytes.len() as u64).to_le_bytes());
        self.state.update(bytes);
    }

    fn value(&mut self, value: &Value) {
        self.visit(value, GeminiPosition::Json);
    }

    fn visit(&mut self, value: &Value, position: GeminiPosition) {
        use GeminiPosition::*;

        match value {
            Value::Null => self.state.update([0]),
            Value::Bool(b) => self.state.update([1, u8::from(*b)]),
            Value::Number(n) => {
                self.state.update([2]);
                self.bytes(n.to_string().as_bytes());
            }
            Value::String(s) => {
                self.state.update([3]);
                self.bytes(s.as_bytes());
                if !matches!(position, Opaque) {
                    self.text_bytes += s.len() as u64;
                }
            }
            Value::Array(items) => {
                self.state.update([4]);
                self.state.update((items.len() as u64).to_le_bytes());
                let child = match position {
                    Parts => Part,
                    Opaque => Opaque,
                    _ => Json,
                };
                for item in items {
                    self.visit(item, child);
                }
            }
            Value::Object(fields) => {
                self.state.update([5]);
                self.state.update((fields.len() as u64).to_le_bytes());
                for (key, field) in fields {
                    self.bytes(key.as_bytes());
                    let child = match (position, key.as_str()) {
                        (Content, "parts") => Parts,
                        (Part, "functionResponse" | "function_response") => Content,
                        (Part, "inlineData" | "inline_data" | "fileData" | "file_data") => {
                            // Once the first inheriting part enters the rolling hash,
                            // every later prefix already includes the request default.
                            if field.is_object()
                                && fields
                                    .get("mediaResolution")
                                    .or_else(|| fields.get("media_resolution"))
                                    .is_none_or(Value::is_null)
                                && let Some(resolution) = self.pending_resolution.take()
                            {
                                self.state.update([7]);
                                self.visit(resolution, Opaque);
                            }
                            Opaque
                        }
                        (Part, "thoughtSignature" | "thought_signature") | (Opaque, _) => Opaque,
                        _ => Json,
                    };
                    self.visit(field, child);
                }
            }
        }
    }

    fn checkpoint(&self, template: bool) -> GeminiPrefix {
        GeminiPrefix {
            hash: encode_identity(self.state.clone()),
            text_bytes: self.text_bytes,
            template,
        }
    }
}

fn gemini_input_prefixes(request: &Value, prefixes: &mut Vec<GeminiPrefix>) {
    let Some(contents) = request.get("contents").and_then(Value::as_array) else {
        return;
    };
    if contents.is_empty() || contents.len() > u32::MAX as usize {
        return;
    }
    let config = request
        .get("generationConfig")
        .or_else(|| request.get("generation_config"))
        .unwrap_or(&Value::Null);
    let setting = |camel: &str, snake: &str| {
        config
            .get(camel)
            .or_else(|| config.get(snake))
            .unwrap_or(&Value::Null)
    };
    let mut digest = GeminiDigest {
        state: Sha256::new(),
        text_bytes: 0,
        pending_resolution: Some(setting("mediaResolution", "media_resolution")),
    };
    digest.state.update(b"cc-lb-gemini-input-v3\0");
    // https://ai.google.dev/gemini-api/docs/generate-content/caching#prompt-prefix-ordering
    digest.value(setting("thinkingConfig", "thinking_config"));
    let format = setting("responseMimeType", "response_mime_type");
    digest.value(format);
    let schemas = [
        setting("responseSchema", "response_schema"),
        setting("responseJsonSchema", "response_json_schema"),
    ];
    let inline_enum = format.as_str() == Some("text/x.enum");
    if inline_enum {
        for schema in schemas {
            digest.value(schema);
        }
    }
    digest.value(&request["tools"]);
    digest.value(
        request
            .get("toolConfig")
            .or_else(|| request.get("tool_config"))
            .unwrap_or(&Value::Null),
    );
    digest.visit(
        request
            .get("systemInstruction")
            .or_else(|| request.get("system_instruction"))
            .unwrap_or(&Value::Null),
        GeminiPosition::Content,
    );
    // A stateless common template is only a weak tie-breaker, never a hit.
    if digest.text_bytes >= 4096 * 4 {
        prefixes.push(digest.checkpoint(true));
    }
    let schema_before = if !inline_enum && schemas.iter().any(|s| !s.is_null()) {
        contents
            .iter()
            .rposition(|v| v.get("role").and_then(Value::as_str) != Some("model"))
    } else {
        None
    };
    // Keep recent boundaries plus logarithmic history. All unselected turns
    // still enter the digest, including signatures, tool calls and results.
    for (index, content) in contents.iter().enumerate() {
        if !content.is_object() {
            prefixes.clear();
            return;
        }
        if schema_before == Some(index) {
            digest.state.update([6]);
            for schema in schemas {
                digest.value(schema);
            }
        }
        digest.visit(content, GeminiPosition::Content);
        if contents.len() - index <= 16 || (index + 2).is_power_of_two() {
            prefixes.push(digest.checkpoint(false));
        }
    }
}

fn supports_older_openai_cache(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    ["gpt-4o", "gpt-4.1", "gpt-5", "o1", "o3", "o4"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}
pub(crate) fn gemini_minimum_tokens(model: &str) -> u64 {
    let model = model.rsplit('/').next().unwrap_or(model);
    if model.starts_with("gemini-2.5") {
        2_048
    } else if [
        "gemini-3-flash-preview",
        "gemini-3.0-flash-preview",
        "gemini-3.1-pro-preview",
        "gemini-3.7-flash",
    ]
    .iter()
    .any(|prefix| {
        model == *prefix
            || model
                .strip_prefix(prefix)
                .is_some_and(|suffix| suffix.starts_with('-'))
    }) {
        6_144
    } else {
        4_096
    }
}

pub fn normalize_cached_tokens(model: Option<&str>, tokens: u64) -> u64 {
    let Some(model) = model else {
        return tokens;
    };
    if model.starts_with("gpt-") && !supports_modern_openai_cache(model) {
        tokens / 128 * 128
    } else {
        tokens
    }
}

fn openai_scope(headers: &http::HeaderMap) -> Option<String> {
    let organization = headers
        .get("openai-organization")
        .and_then(|value| value.to_str().ok());
    let region = headers
        .get("openai-processing-region")
        .and_then(|value| value.to_str().ok());
    match (organization, region) {
        (None, None) => None,
        (organization, region) => Some(truncate(
            &format!(
                "org={};region={}",
                organization.unwrap_or(""),
                region.unwrap_or("")
            ),
            MAX_SCOPE_BYTES,
        )),
    }
}

fn unknown_openai(scope: Option<String>, boundary: &str) -> RequestNativeCacheObservation {
    RequestNativeCacheObservation {
        provider: "openai".to_owned(),
        mode: "unknown".to_owned(),
        scope,
        boundary: Some(boundary.to_owned()),
        evidence_source: Some("unsupported_request_form".to_owned()),
        evidence: RequestCacheEvidence::Unreported,
        ..Default::default()
    }
}

fn boundary_label(kind: &str, count: usize, path: &str, retention_secs: Option<u64>) -> String {
    truncate(
        &format!(
            "{kind}_writes={count};selected={path};ttl={}",
            retention_secs.map_or_else(|| "unknown".to_owned(), |seconds| seconds.to_string())
        ),
        MAX_BOUNDARY_BYTES,
    )
}

fn hash_identity(value: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"cc-lb-provider-cache-identity-v1\0");
    digest.update(value.as_bytes());
    encode_identity(digest)
}

pub(crate) fn encode_identity(digest: Sha256) -> String {
    let digest = digest.finalize();
    let mut encoded = String::with_capacity(7 + digest.len() * 2);
    encoded.push_str("sha256:");
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn truncate(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    value.get(..max_bytes).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderMap;
    use serde_json::json;

    #[test]
    fn modern_openai_explicit_boundaries_are_bounded_to_four_writes() {
        let body = json!({
            "model": "gpt-5.6",
            "prompt_cache_options": {"mode": "explicit", "ttl": "12h"},
            "input": [
                {"role":"user", "content":[
                    {"type":"input_text", "text":"a", "prompt_cache_breakpoint":{}},
                    {"type":"input_text", "text":"b", "prompt_cache_breakpoint":{}},
                    {"type":"input_text", "text":"c", "prompt_cache_breakpoint":{}},
                    {"type":"input_text", "text":"d", "prompt_cache_breakpoint":{}}
                ]}
            ]
        });
        let observed = analyze(
            ProviderCapability::OpenaiResponses,
            &body,
            "gpt-5.6",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "explicit");
        assert_eq!(observed.retention_secs, Some(12 * 60 * 60));
        assert_eq!(
            observed.boundary.as_deref(),
            Some("explicit_writes=4;selected=input[0].content[3];ttl=43200")
        );
    }
    #[test]
    fn modern_openai_implicit_mode_analyzes_successfully() {
        let body = json!({
            "prompt_cache_options": {"mode": "implicit"},
            "input": [{"role":"user","content":"hello"}]
        });
        let observed = analyze(
            ProviderCapability::OpenaiResponses,
            &body,
            "gpt-5.6",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "implicit");
        assert_eq!(observed.retention_secs, Some(30 * 60));
        assert_eq!(
            observed.boundary.as_deref(),
            Some("implicit_writes=0;selected=input[0];ttl=1800")
        );
    }

    #[test]
    fn modern_openai_explicit_mode_without_marker_is_ineligible() {
        let observed = analyze(
            ProviderCapability::OpenaiResponses,
            &json!({
                "prompt_cache_options":{"mode":"explicit"},
                "input":[{"role":"user","content":"hello"}]
            }),
            "gpt-5.6",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "explicit");
        assert_eq!(observed.retention_secs, None);
    }

    #[test]
    fn modern_openai_unknown_request_form_is_not_observed() {
        assert!(
            analyze(
                ProviderCapability::OpenaiResponses,
                &json!({"prompt_cache_options":{"mode":"implicit"}}),
                "gpt-5.6",
                &HeaderMap::new(),
            )
            .is_none()
        );
    }
    #[test]
    fn unsupported_openai_mode_is_unknown() {
        let body = json!({"prompt_cache_options":{"mode":"unsupported"}});
        assert!(
            analyze(
                ProviderCapability::OpenaiResponses,
                &body,
                "gpt-5.6",
                &HeaderMap::new(),
            )
            .is_none()
        );
    }

    #[test]
    fn invalid_openai_mode_type_is_unknown() {
        assert!(
            analyze(
                ProviderCapability::OpenaiResponses,
                &json!({
                    "prompt_cache_options":{"mode":42},
                    "input":[{"role":"user","content":"hello"}]
                }),
                "gpt-5.6",
                &HeaderMap::new(),
            )
            .is_none()
        );
    }

    #[test]
    fn unsupported_openai_write_count_is_unknown() {
        let body = json!({"model":"gpt-5.6","input":[{"role":"user","content":[
            {"type":"input_text","prompt_cache_breakpoint":{}},
            {"type":"input_text","prompt_cache_breakpoint":{}},
            {"type":"input_text","prompt_cache_breakpoint":{}},
            {"type":"input_text","prompt_cache_breakpoint":{}},
            {"type":"input_text","prompt_cache_breakpoint":{}}
        ]}]});
        let observed = analyze(
            ProviderCapability::OpenaiResponses,
            &body,
            "gpt-5.6",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "unknown");
        assert_eq!(observed.boundary.as_deref(), Some("explicit_write_limit"));
    }

    #[test]
    fn openai_metadata_breakpoint_is_not_cache_boundary_or_retention() {
        let observed = analyze(
            ProviderCapability::OpenaiResponses,
            &json!({
                "metadata":{"prompt_cache_breakpoint":{"ttl":"2h"}},
                "input":[{"role":"user","content":"hello"}]
            }),
            "gpt-5.6",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.retention_secs, Some(30 * 60));
    }

    #[test]
    fn older_o_models_are_accepted_without_the_gpt_prefix() {
        for model in ["o1", "o3-mini", "o4-mini"] {
            let observed = analyze(
                ProviderCapability::OpenaiResponses,
                &json!({"prompt_cache_key":"opaque"}),
                model,
                &HeaderMap::new(),
            )
            .unwrap();
            assert_eq!(observed.mode, "implicit");
        }
    }

    #[test]
    fn older_explicit_boundaries_are_unknown() {
        let observed = analyze(
            ProviderCapability::OpenaiResponses,
            &json!({
                "prompt_cache_options":{"mode":"explicit"},
                "input":[{"role":"user","content":[
                    {"type":"input_text","prompt_cache_breakpoint":{}}
                ]}]
            }),
            "o3",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "unknown");
        assert_eq!(
            observed.boundary.as_deref(),
            Some("unsupported_older_explicit")
        );
    }

    #[test]
    fn unsupported_modern_breakpoint_ttl_fails_closed() {
        assert!(
            analyze(
                ProviderCapability::OpenaiResponses,
                &json!({
                    "prompt_cache_options":{"ttl":"30m"},
                    "input":[{"role":"user","content":[
                        {"type":"input_text","prompt_cache_breakpoint":{"ttl":"2h"}}
                    ]}]
                }),
                "gpt-5.9-preview",
                &HeaderMap::new(),
            )
            .is_none()
        );
    }

    #[test]
    fn unsupported_openai_ttl_is_unknown() {
        assert!(
            analyze(
                ProviderCapability::OpenaiResponses,
                &json!({"prompt_cache_options":{"ttl":"forever"}}),
                "gpt-5.6",
                &HeaderMap::new(),
            )
            .is_none()
        );
    }

    #[test]
    fn gemini_implicit_cache_distinguishes_branches_and_matches_shared_history() {
        let original: Value = serde_json::from_str(
            r#"{"systemInstruction":{"parts":[{"text":"system"}]},"tools":[{"a":1,"b":2}],"contents":[{"role":"user","parts":[{"text":"first"}]},{"parts":[{"text":"old tail"}]}]}"#,
        )
        .unwrap();
        let extended: Value = serde_json::from_str(
            r#"{"contents":[{"parts":[{"text":"first"}],"role":"user"},{"parts":[{"text":"new tail"}]},{"parts":[{"text":"appended turn"}]}],"tools":[{"b":2,"a":1}],"system_instruction":{"parts":[{"text":"system"}]}}"#,
        )
        .unwrap();
        for model in [
            "gemini-2.5-pro",
            "gemini-3-flash",
            "gemini-4",
            "gemini-4-argon",
            "gemini-helium",
        ] {
            let mut prior = Vec::new();
            let observed = analyze_gemini_prefixes(&original, model, &mut prior);
            let hash = observed.identity_hash.expect("implicit prefix hash");
            assert_eq!(hash.len(), 71);
            assert_eq!(observed.mode, "implicit");
            assert_eq!(observed.retention_secs, None);
            assert_eq!(observed.evidence, RequestCacheEvidence::Unreported);
            let wrapped = json!({"request": &extended});
            let mut branch = Vec::new();
            analyze_gemini_prefixes(&wrapped, model, &mut branch);
            assert_eq!(prior[0], branch[0]);
            assert!(branch.iter().all(|p| p.hash != hash));
            let mut continued = original.clone();
            continued["contents"]
                .as_array_mut()
                .unwrap()
                .push(json!({"parts":[{"text":"next"}]}));
            let mut continuation = Vec::new();
            analyze_gemini_prefixes(&continued, model, &mut continuation);
            assert_eq!(continuation[1].hash, hash);

            for (pointer, changed) in [
                ("/systemInstruction/parts/0/text", json!("new system")),
                ("/tools/0/a", json!(3)),
                ("/contents/0/parts/0/text", json!("new first")),
            ] {
                let mut modified = original.clone();
                *modified.pointer_mut(pointer).unwrap() = changed;
                assert_ne!(
                    analyze_gemini(&modified, model).identity_hash.as_deref(),
                    Some(hash.as_str())
                );
            }
        }
        for model in ["gemini-1.5-pro", "gemini-40"] {
            assert_eq!(analyze_gemini(&original, model).identity_hash, None);
        }
    }

    #[test]
    fn models_without_caching_predict_no_reuse_but_keep_reported_reads() {
        let body = json!({"contents":[{"parts":[{"text":"x".repeat(40_000)}]}]});
        for model in [
            "gemini-3.8-flash-tts",
            "models/gemini-2.5-pro-preview-tts",
            "gemini-3.5-transcribe",
        ] {
            let mut prefixes = Vec::new();
            let native = analyze_gemini_prefixes(&body, model, &mut prefixes);
            assert!(prefixes.is_empty(), "{model}");
            assert_eq!(native.identity_hash, None, "{model}");
            assert_eq!(native.boundary, None, "{model}");
            assert_eq!(
                project_usage(
                    &native,
                    RequestCacheEvidence::Positive,
                    64,
                    RequestCacheEvidence::Unreported,
                    None,
                ),
                (RequestCacheEvidence::Positive, Some(64), None),
                "{model}"
            );
        }
        let mut prefixes = Vec::new();
        analyze_gemini_prefixes(&body, "gemini-3.8-flash", &mut prefixes);
        assert!(!prefixes.is_empty());
    }

    #[test]
    fn gemini_long_history_retains_first_and_recent_inputs_without_unbounded_keys() {
        let contents: Vec<_> = (0..1000)
            .map(|n| json!({"parts":[{"text":n.to_string()}]}))
            .collect();
        let mut keys = Vec::new();
        gemini_input_prefixes(&json!({"contents":contents}), &mut keys);
        assert!(keys.len() <= 48);
        for end in [1, 3, 7, 998, 1000] {
            let id = analyze_gemini(&json!({"contents":&contents[..end]}), "gemini-helium")
                .identity_hash
                .unwrap();
            assert!(keys.iter().any(|p| p.hash == id));
        }
        assert_eq!(gemini_minimum_tokens("gemini-3.1-pro-preview"), 6144);
        assert_eq!(gemini_minimum_tokens("models/gemini-3.8-flash"), 4096);
        assert_eq!(gemini_minimum_tokens("gemini-3.5-flash-lite"), 4096);
        assert_eq!(gemini_minimum_tokens("gemini-4-argon"), 4096);
        assert_eq!(gemini_minimum_tokens("gemini-helium"), 4096);
    }

    #[test]
    fn gemini_configuration_invalidates_at_the_corresponding_prefix() {
        let base = json!({
            "generationConfig":{"thinkingConfig":{"thinkingLevel":"LOW"},"responseMimeType":"application/json","responseSchema":{"type":"string"}},
            "tools":[{"name":"read"},{"name":"search"}],
            "systemInstruction":{"parts":[{"text":"a".repeat(18000)}]},
            "contents":[{"role":"user","parts":[{"text":"first"}]},{"role":"model","parts":[{"thoughtSignature":"sig"}]},{"role":"user","parts":[{"text":"last"}]}]
        });
        let keys = |value: &Value| {
            let mut keys = Vec::new();
            gemini_input_prefixes(value, &mut keys);
            keys
        };
        let original = keys(&base);
        assert!(original[0].template);
        for (path, value, keep) in [
            ("/generationConfig/thinkingConfig/thinkingLevel", "HIGH", 0),
            ("/generationConfig/responseMimeType", "text/plain", 0),
            ("/generationConfig/responseSchema/type", "number", 3),
            ("/contents/1/parts/0/thoughtSignature", "changed", 2),
            ("/contents/0/parts/0/text", "other", 1),
        ] {
            let mut changed = base.clone();
            *changed.pointer_mut(path).unwrap() = json!(value);
            let other = keys(&changed);
            assert_eq!(
                original
                    .iter()
                    .zip(other.iter())
                    .take_while(|(a, b)| a == b)
                    .count(),
                keep,
                "{path}"
            );
        }
        let mut changed = base.clone();
        changed["tools"].as_array_mut().unwrap().reverse();
        assert_ne!(original[0], keys(&changed)[0]);
        changed = base.clone();
        changed["generationConfig"]["temperature"] = json!(0.7);
        assert_eq!(original, keys(&changed));
        changed["generationConfig"]["responseMimeType"] = json!("text/x.enum");
        let before = keys(&changed);
        changed["generationConfig"]["responseSchema"]["enum"] = json!(["yes", "no"]);
        assert_ne!(before[0], keys(&changed)[0]);
    }

    fn media_prefixes(part: &Value, resolution: &str) -> Vec<GeminiPrefix> {
        let mut keys = Vec::new();
        gemini_input_prefixes(
            &json!({
                "generationConfig":{"mediaResolution":resolution},
                "contents":[
                    {"parts":[{"text":"first"}]},
                    {"parts":[part]},
                    {"parts":[{"text":"last"}]}
                ]
            }),
            &mut keys,
        );
        keys
    }

    #[test]
    fn gemini_media_resolution_applies_from_first_inheriting_part() {
        let low = "MEDIA_RESOLUTION_LOW";
        let high = "MEDIA_RESOLUTION_HIGH";
        for mut part in [
            json!({"inlineData":{"mimeType":"image/png","data":"AA=="}}),
            json!({"file_data":{"mime_type":"image/png","file_uri":"gs://bucket/a.png"}}),
            json!({"functionResponse":{"name":"read","response":{},"parts":[
                {"inlineData":{"mimeType":"image/png","data":"AA=="}}
            ]}}),
        ] {
            let a = media_prefixes(&part, low);
            let b = media_prefixes(&part, high);
            assert_eq!(a[0], b[0]);
            assert_ne!(a[1].hash, b[1].hash);
            assert_ne!(a[2].hash, b[2].hash);
            let media = if part.get("functionResponse").is_some() {
                &mut part["functionResponse"]["parts"][0]
            } else {
                &mut part
            };
            media["mediaResolution"] = json!({"level":low});
            assert_eq!(media_prefixes(&part, low), media_prefixes(&part, high));
        }
        let text = json!({"text":"only text"});
        assert_eq!(media_prefixes(&text, low), media_prefixes(&text, high));
    }

    #[test]
    fn gemini_media_override_does_not_hide_a_later_default() {
        let keys = |resolution: &str| {
            let mut keys = Vec::new();
            gemini_input_prefixes(
                &json!({
                    "generation_config":{"media_resolution":resolution},
                    "contents":[
                        {"parts":[{"inline_data":{"data":"AA=="},
                                   "media_resolution":{"level":"MEDIA_RESOLUTION_LOW"}}]},
                        {"parts":[{"fileData":{"fileUri":"gs://bucket/a.png"}}]}
                    ]
                }),
                &mut keys,
            );
            keys
        };
        let low = keys("MEDIA_RESOLUTION_LOW");
        let high = keys("MEDIA_RESOLUTION_HIGH");
        assert_eq!(low[0], high[0]);
        assert_ne!(low[1].hash, high[1].hash);
    }

    #[test]
    fn gemini_media_opaque_payloads_change_identity_without_growing_text() {
        for (mut part, path) in [
            (json!({"inline_data":{"data":"AA=="}}), "/inline_data/data"),
            (
                json!({"fileData":{"fileUri":"gs://a"}}),
                "/fileData/fileUri",
            ),
            (
                json!({"text":"ok","thoughtSignature":"AA=="}),
                "/thoughtSignature",
            ),
            (json!({"thought_signature":"AA=="}), "/thought_signature"),
            (
                json!({"function_response":{"name":"read","response":{},"parts":[
                    {"inlineData":{"data":"AA=="}}
                ]}}),
                "/function_response/parts/0/inlineData/data",
            ),
        ] {
            let before = media_prefixes(&part, "MEDIA_RESOLUTION_LOW");
            *part.pointer_mut(path).unwrap() = json!("A".repeat(20_000));
            let after = media_prefixes(&part, "MEDIA_RESOLUTION_LOW");
            assert_ne!(before[1].hash, after[1].hash, "{path}");
            assert_eq!(before[1].text_bytes, after[1].text_bytes, "{path}");
        }
    }

    #[test]
    fn gemini_media_does_not_reinterpret_tool_json() {
        let data =
            json!({"parts":[{"inlineData":{"data":"A".repeat(9000)},"thoughtSignature":"x"}]});
        for part in [
            json!({"functionCall":{"name":"write","args":data}}),
            json!({"functionResponse":{"name":"read","response":data}}),
        ] {
            let low = media_prefixes(&part, "MEDIA_RESOLUTION_LOW");
            assert_eq!(low, media_prefixes(&part, "MEDIA_RESOLUTION_HIGH"));
            assert!(low[1].text_bytes - low[0].text_bytes >= 9000);
        }
    }

    #[test]
    fn gemini_media_does_not_create_a_template_from_binary_data() {
        let mut keys = Vec::new();
        gemini_input_prefixes(
            &json!({
                "system_instruction":{"parts":[{"inlineData":{"data":"A".repeat(20_000)}}]},
                "contents":[{"parts":[{"text":"question"}]}]
            }),
            &mut keys,
        );
        assert!(!keys[0].template);
    }

    #[test]
    fn gemini_explicit_resource_keeps_its_identity_when_prompt_changes() {
        let resource = "projects/p1/locations/us/cachedContents/abc";
        let baseline = analyze_gemini(&json!({"cachedContent": resource}), "gemini-2.5-pro");
        let supplied = analyze_gemini(
            &json!({"request": {"cachedContent": resource, "system_instruction": {"parts": [
                {"text": "does not enter the explicit identity"}
            ]}}}),
            "gemini-2.5-pro",
        );
        assert_eq!(supplied.identity_hash, baseline.identity_hash);
        assert_eq!(supplied.mode, "explicit");
        assert_eq!(supplied.scope.as_deref(), Some("p1"));
    }

    #[test]
    fn gemini_explicit_resource_has_unknown_retention() {
        let body = json!({"cachedContent":"projects/p1/locations/us/models/gemini-2.5/cache/abc"});
        let observed = analyze(
            ProviderCapability::GeminiGenerateContent,
            &body,
            "gemini-2.5-pro",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "explicit");
        assert_eq!(observed.scope.as_deref(), Some("p1"));
        assert_eq!(observed.retention_secs, None);
        assert_eq!(observed.expires_at_unix_secs, None);
        assert!(observed.identity_hash.is_some());
    }
    #[test]
    fn older_openai_key_is_hashed_and_retention_is_preserved() {
        let body = json!({"model":"gpt-4.1","prompt_cache_key":"secret-key","prompt_cache_retention":"24h"});
        let observed = analyze(
            ProviderCapability::OpenaiResponses,
            &body,
            "gpt-4.1",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "implicit");
        assert_eq!(observed.retention_secs, Some(24 * 60 * 60));
        assert!(
            observed
                .identity_hash
                .as_deref()
                .unwrap()
                .starts_with("sha256:")
        );
        assert!(
            !serde_json::to_string(&observed)
                .unwrap()
                .contains("secret-key")
        );
    }

    #[test]
    fn gemini_explicit_resource_is_scoped_and_opaque() {
        let body = json!({"cachedContent":"projects/p1/locations/us/models/gemini-2.5/cache/abc"});
        let observed = analyze(
            ProviderCapability::GeminiGenerateContent,
            &body,
            "gemini-2.5-pro",
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(observed.mode, "explicit");
        assert_eq!(observed.scope.as_deref(), Some("p1"));
        assert_eq!(observed.retention_secs, None);
        assert_eq!(observed.expires_at_unix_secs, None);
        assert!(observed.identity_hash.is_some());
    }
}
