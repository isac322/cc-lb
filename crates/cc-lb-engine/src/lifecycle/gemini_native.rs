use std::sync::Arc;

use serde_json::Value;

use super::identity::{metadata_identity, request_session_identity_for_capability};
use super::{Body, RequestContext, Response, StorageUpstreamKind};
use crate::provider_capability::{ProviderCapability, canonical_gemini_model_id};

pub(super) const JSON_SSE_FRAMING_ERROR_MESSAGE: &str =
    "upstream Gemini SSE response used application/json instead of text/event-stream";

pub(super) fn rejects_json_success(
    context: &RequestContext,
    upstream_kind: StorageUpstreamKind,
    response: &Response<Body>,
) -> bool {
    upstream_kind == StorageUpstreamKind::GeminiApiKey
        && response.status().is_success()
        && requests_sse(&context.path, context.query.as_deref())
        && response
            .headers()
            .get(super::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("application/json"))
}

pub(super) fn requests_sse(path: &str, query: Option<&str>) -> bool {
    path.ends_with(":streamGenerateContent")
        && query.is_some_and(|query| query.split('&').any(|pair| pair == "alt=sse"))
}

/// Returns `true` when a `:streamGenerateContent` request will use SSE
/// upstream — either because the caller asked for `alt=sse`, or because the
/// Gemini/Vertex signer defaults omitted `alt` to `alt=sse` (while preserving
/// explicit non-SSE values such as `alt=json`).
pub(super) fn requests_upstream_sse(
    path: &str,
    query: Option<&str>,
    upstream_kind: StorageUpstreamKind,
) -> bool {
    if requests_sse(path, query) {
        return true;
    }
    if !path.ends_with(":streamGenerateContent")
        || !matches!(
            upstream_kind,
            StorageUpstreamKind::GeminiApiKey
                | StorageUpstreamKind::GeminiOauth
                | StorageUpstreamKind::VertexApiKey
                | StorageUpstreamKind::VertexCredential
        )
    {
        return false;
    }
    !query.is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair == "alt" || pair.starts_with("alt="))
    })
}

/// Request fields that must not appear beside a wrapped `request`: upstreams
/// disagree on which of the two they run.
const NATIVE_REQUEST_FIELDS: [&str; 8] = [
    "contents",
    "tools",
    "generationConfig",
    "generation_config",
    "systemInstruction",
    "system_instruction",
    "cachedContent",
    "cached_content",
];

/// Fields that can hold a session ID.
const SESSION_FIELDS: [&str; 6] = [
    "labels",
    "metadata",
    "client_metadata",
    "tags",
    "session_id",
    "sessionId",
];

/// Replaces a parsed Code Assist envelope (`model` beside `request`) with the
/// request inside it, so that every later reader sees what the provider runs.
/// A session beside a request that names none is kept. The bytes to forward keep
/// the envelope and its model, which must therefore be `path_model`, the
/// canonical model of the path.
///
/// Returns the message of the client error for an envelope that is not valid.
pub(super) fn unwrap_envelope(
    body: &mut Arc<Value>,
    path_model: Option<&str>,
) -> Result<(), &'static str> {
    let Some(model) = body.get("request").and_then(|_| body.get("model")) else {
        return Ok(());
    };
    if model.as_str().map(canonical_gemini_model_id) != path_model {
        return Err("model in the request body must match the model in the path");
    }
    if NATIVE_REQUEST_FIELDS
        .iter()
        .any(|field| body.get(field).is_some())
    {
        return Err("a request body with `request` must not also have native request fields");
    }
    let envelope = Arc::make_mut(body);
    let mut request = envelope["request"].take();
    let has_session = request_session_identity_for_capability(
        &http::HeaderMap::new(),
        &metadata_identity(&request),
        Some(&request),
        Some(ProviderCapability::GeminiGenerateContent),
    )
    .is_some();
    if !has_session && let Some(request) = request.as_object_mut() {
        for field in SESSION_FIELDS {
            if let Some(value) = envelope.get_mut(field) {
                request.insert(field.to_owned(), value.take());
            }
        }
    }
    *body = Arc::new(request);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::super::identity::request_identity_metadata;
    use super::{
        ProviderCapability, StorageUpstreamKind, requests_sse, requests_upstream_sse,
        unwrap_envelope,
    };

    #[test]
    fn native_sse_requires_exact_action_and_query_pair() {
        let stream_path = "/v1beta/models/gemini-test:streamGenerateContent";
        for query in ["alt=sse", "key=ignored&alt=sse", "alt=sse&other=value"] {
            assert!(requests_sse(stream_path, Some(query)), "{query}");
        }
        for query in [
            None,
            Some("alt=json"),
            Some("other=alt=sse"),
            Some("alt=sse-extra"),
            Some("alt=sse=extra"),
            Some("alt=%73se"),
            Some("Alt=sse"),
        ] {
            assert!(!requests_sse(stream_path, query), "{query:?}");
        }
        assert!(!requests_sse(
            "/v1beta/models/gemini-test:generateContent",
            Some("alt=sse"),
        ));
        assert!(!requests_sse(
            "/v1beta/models/gemini-test:streamGenerateContent/extra",
            Some("alt=sse"),
        ));
    }

    #[test]
    fn upstream_sse_covers_defaulted_alt_for_gemini_and_vertex_signers() {
        let stream_path = "/v1beta/models/gemini-test:streamGenerateContent";
        for kind in [
            StorageUpstreamKind::GeminiApiKey,
            StorageUpstreamKind::GeminiOauth,
            StorageUpstreamKind::VertexApiKey,
            StorageUpstreamKind::VertexCredential,
        ] {
            for (query, expected) in [
                (None, true),
                (Some("key=ignored"), true),
                (Some("alt=json"), false),
                (Some("alt"), false),
            ] {
                assert_eq!(
                    requests_upstream_sse(stream_path, query, kind),
                    expected,
                    "{kind:?} query={query:?}"
                );
            }
            assert!(
                !requests_upstream_sse("/v1beta/models/gemini-test:generateContent", None, kind),
                "{kind:?}"
            );
        }
        assert!(!requests_upstream_sse(
            stream_path,
            None,
            StorageUpstreamKind::AnthropicApiKey,
        ));
    }

    #[test]
    fn a_wrapped_request_keeps_the_session_beside_it() {
        let session = |fields: serde_json::Value, request: serde_json::Value| {
            let mut body = json!({"model": "gemini-test", "request": request});
            body.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let mut body = Arc::new(body);
            unwrap_envelope(&mut body, Some("gemini-test")).unwrap();
            assert_eq!(body["contents"], json!([]));
            let identity = request_identity_metadata(
                &http::HeaderMap::new(),
                Some(&body),
                Some(ProviderCapability::GeminiGenerateContent),
            );
            (identity.observed_session_id, identity.session_id_source)
        };
        let found = |id: &str, source: &str| (Some(id.to_owned()), Some(source.to_owned()));
        let bare = json!({"contents": []});
        for (fields, source) in [
            (json!({"sessionId": "outer"}), "sessionId"),
            (json!({"session_id": "outer"}), "session_id"),
            (
                json!({"labels": {"session_id": "outer"}}),
                "labels.session_id",
            ),
            (
                json!({"metadata": {"sessionId": "outer"}}),
                "metadata.sessionId",
            ),
            (
                json!({"client_metadata": {"session_id": "outer"}}),
                "client_metadata.session_id",
            ),
        ] {
            assert_eq!(
                session(fields.clone(), bare.clone()),
                found("outer", source)
            );
            // Unrelated labels inside the request do not hide it.
            let labelled = json!({"contents": [], "labels": {"team": "a"}});
            assert_eq!(session(fields.clone(), labelled), found("outer", source));
            let own = json!({"contents": [], "sessionId": "inner"});
            assert_eq!(session(fields, own), found("inner", "sessionId"));
        }
        assert_eq!(session(json!({}), bare), (None, None));
    }
}
