//! xAI-specific conversation/session identity extraction.

use http::HeaderMap;
use serde_json::Value;

use crate::lifecycle::identity::{MetadataIdentity, bounded_identity, header_identity};
use crate::responses_wire;

pub(crate) type BodySessionFallbackFn =
    fn(&HeaderMap, &MetadataIdentity, Option<&Value>) -> Option<(String, &'static str)>;

/// Resolves an xAI session identity without modifying the shared resolution
/// path used by Anthropic, OpenAI, and Gemini.
///
/// Precedence for xAI requests:
/// 1. Standard shared session headers (e.g. `x-session-id` from harnesses like OMP)
/// 2. `x-grok-conv-id` header (`session_id_source = "x-grok-conv-id"`)
/// 3. Responses body `conversation` (`"conv_..."` or `{"id": "..."}`, `session_id_source = "conversation"`)
/// 4. Existing body/header metadata fallbacks (`x-codex-turn-metadata`, Hermes, `client_metadata`, `metadata.user_id`)
///
/// `prompt_cache_key` is intentionally NOT promoted to `observed_session_id`
/// because cache keys can group multiple turns or prompts; it remains a
/// session-hint affinity key only.
pub(crate) fn resolve_xai_session_identity<F>(
    headers: &HeaderMap,
    metadata: &MetadataIdentity,
    value: Option<&Value>,
    common_header_fallback: F,
    common_body_fallback: BodySessionFallbackFn,
) -> Option<(String, &'static str)>
where
    F: FnOnce(&HeaderMap) -> Option<(String, &'static str)>,
{
    common_header_fallback(headers)
        .or_else(|| header_identity(headers, "x-grok-conv-id").map(|id| (id, "x-grok-conv-id")))
        .or_else(|| {
            value
                .and_then(responses_wire::conversation_id)
                .and_then(bounded_identity)
                .map(|id| (id, "conversation"))
        })
        .or_else(|| common_body_fallback(headers, metadata, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::identity::header_identity;
    use http::HeaderValue;
    use serde_json::json;

    fn shared_headers_only(headers: &HeaderMap) -> Option<(String, &'static str)> {
        header_identity(headers, "x-session-id").map(|id| (id, "x-session-id"))
    }

    fn no_body_fallback(
        _headers: &HeaderMap,
        _metadata: &MetadataIdentity,
        _value: Option<&Value>,
    ) -> Option<(String, &'static str)> {
        None
    }

    #[test]
    fn resolves_xai_session_precedence_and_excludes_prompt_cache_key() {
        let meta = MetadataIdentity::default();

        // prompt_cache_key alone never becomes observed_session_id
        let cache_only = json!({"model": "grok-4.7", "prompt_cache_key": "pc-key-1"});
        assert_eq!(
            resolve_xai_session_identity(
                &HeaderMap::new(),
                &meta,
                Some(&cache_only),
                shared_headers_only,
                no_body_fallback,
            ),
            None
        );

        // conversation id string & object resolve cleanly
        let conv_str = json!({"conversation": "conv_123"});
        assert_eq!(
            resolve_xai_session_identity(
                &HeaderMap::new(),
                &meta,
                Some(&conv_str),
                shared_headers_only,
                no_body_fallback,
            ),
            Some(("conv_123".to_owned(), "conversation"))
        );

        // x-grok-conv-id takes precedence over body conversation
        let mut grok_hdr = HeaderMap::new();
        grok_hdr.insert("x-grok-conv-id", HeaderValue::from_static("grok-conv-9"));
        assert_eq!(
            resolve_xai_session_identity(
                &grok_hdr,
                &meta,
                Some(&conv_str),
                shared_headers_only,
                no_body_fallback,
            ),
            Some(("grok-conv-9".to_owned(), "x-grok-conv-id"))
        );

        // shared x-session-id wins over x-grok-conv-id
        grok_hdr.insert("x-session-id", HeaderValue::from_static("omp-sess-7"));
        assert_eq!(
            resolve_xai_session_identity(
                &grok_hdr,
                &meta,
                Some(&conv_str),
                shared_headers_only,
                no_body_fallback,
            ),
            Some(("omp-sess-7".to_owned(), "x-session-id"))
        );
    }
}
