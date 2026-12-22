//! Muse (Meta Model API) request identity, ownership, and settlement policy.

pub(crate) mod admission;
pub(crate) mod listing;
pub(crate) mod multipart;
pub(crate) mod references;
pub(crate) mod session;
pub(crate) mod settlement;
pub(crate) mod stream;
pub(crate) mod subscription;

use axum::body::Body;
use cc_lb_domain::{Provider, UpstreamCandidate, UpstreamKind};
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderValue, Method, Response, StatusCode};
use serde_json::json;

use crate::provider_capability::{ProviderCapability, classify};

/// `error.code` returned when only a Muse Code subscription could serve a
/// request that did not come from Muse Code.
pub const SUBSCRIPTION_CLIENT_ERROR_CODE: &str = "muse_subscription_requires_muse_code";
pub const SUBSCRIPTION_CLIENT_ERROR_MESSAGE: &str = "Muse Code subscriptions only serve the Muse Code client; add a pay-as-you-go Muse API key upstream to serve this client";

/// Whether the request identifies itself as Muse Code.
///
/// This limits subscription credentials to the client their terms cover. It is
/// not proof of a genuine client; Meta makes that decision.
pub fn is_muse_code_client(headers: &HeaderMap) -> bool {
    let starts_with = |name: &str, prefix: &str| {
        headers
            .get(name)
            .is_some_and(|value| value.as_bytes().starts_with(prefix.as_bytes()))
    };
    starts_with("x-client-id", "tbh:") && starts_with("user-agent", "muse-")
}

/// Whether a path relative to the `/muse` scope supports this method.
pub fn is_muse_http_route(method: &Method, path: &str) -> bool {
    classify(method, path, Some(Provider::Muse)).is_some()
}

/// Whether a scope-relative path speaks the Anthropic Messages protocol, whose
/// error envelope differs from every other Muse route.
pub fn is_messages_path(path: &str) -> bool {
    path == "/v1/messages" || path.starts_with("/v1/messages/")
}

/// Drops subscription upstreams for clients other than Muse Code. Returns
/// whether any candidate was dropped.
pub(crate) fn retain_client_eligible(
    candidates: &mut Vec<UpstreamCandidate>,
    headers: &HeaderMap,
) -> bool {
    if is_muse_code_client(headers) {
        return false;
    }
    let before = candidates.len();
    candidates.retain(|candidate| candidate.kind != UpstreamKind::MuseOauth);
    candidates.len() != before
}

/// Drops subscriptions with an exhausted window until it resets, even when no
/// other candidate remains.
pub(crate) fn retain_quota_available(
    candidates: &mut Vec<UpstreamCandidate>,
    model: &str,
    now_unix_millis: u64,
) {
    candidates.retain(|candidate| {
        candidate.kind != UpstreamKind::MuseOauth
            || !crate::builtin_filters::subscription_preference::subscription_hard_blocked(
                model,
                candidate,
                now_unix_millis,
            )
    });
}

pub(crate) fn subscription_client_error_response(capability: ProviderCapability) -> Response<Body> {
    let mut error = json!({
        "type": "permission_error",
        "code": SUBSCRIPTION_CLIENT_ERROR_CODE,
        "message": SUBSCRIPTION_CLIENT_ERROR_MESSAGE,
    });
    let body = if matches!(
        capability,
        ProviderCapability::MuseMessages | ProviderCapability::MuseCountTokens
    ) {
        json!({"type": "error", "error": error})
    } else {
        error["param"] = serde_json::Value::Null;
        json!({"error": error})
    };
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() = StatusCode::FORBIDDEN;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

/// Whether a successful response is an opaque binary body relayed as it
/// arrives instead of being buffered and parsed.
pub(crate) fn is_opaque_content_download(
    capability: ProviderCapability,
    method: &Method,
    path: &str,
) -> bool {
    method == Method::GET
        && path.ends_with("/content")
        && matches!(
            capability,
            ProviderCapability::MuseFiles
                | ProviderCapability::MuseContainers
                | ProviderCapability::MuseVideoResource
                | ProviderCapability::Muse3dJob
        )
}

/// Streaming intent of a stored-response retrieval, which is in the query.
pub(crate) fn query_requests_stream(
    capability: Option<ProviderCapability>,
    query: Option<&str>,
) -> bool {
    capability == Some(ProviderCapability::MuseStoredResponse)
        && query.is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .any(|(name, value)| name == "stream" && value == "true")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(client_id: Option<&'static str>, user_agent: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(client_id) = client_id {
            headers.insert("x-client-id", HeaderValue::from_static(client_id));
        }
        headers.insert("user-agent", HeaderValue::from_static(user_agent));
        headers
    }

    #[test]
    fn subscription_client_requires_both_identity_headers() {
        assert!(is_muse_code_client(&headers(
            Some("tbh:exec"),
            "muse-build/1.5.1 (non-interactive; macos-aarch64)"
        )));
        assert!(!is_muse_code_client(&headers(None, "muse-build/1.5.1")));
        assert!(!is_muse_code_client(&headers(Some("tbh:tui"), "curl/8")));
        assert!(!is_muse_code_client(&headers(
            Some("other"),
            "muse-build/1.5.1"
        )));
    }

    #[test]
    fn stored_response_stream_flag_comes_from_the_query() {
        let stored = Some(ProviderCapability::MuseStoredResponse);
        assert!(query_requests_stream(
            stored,
            Some("starting_after=3&stream=true")
        ));
        assert!(!query_requests_stream(stored, Some("stream=false")));
        assert!(!query_requests_stream(
            Some(ProviderCapability::MuseVideoResource),
            Some("stream=true")
        ));
    }
}
