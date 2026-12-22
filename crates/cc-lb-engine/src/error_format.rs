use axum::body::Body;
use bytes::Bytes;
use http::header::{CONTENT_TYPE, RETRY_AFTER};
use http::{HeaderValue, Response, StatusCode};
use serde_json::json;

use crate::provider_capability::ProviderCapability;
pub fn anthropic_error_body(error_type: &str, message: &str) -> Bytes {
    cc_lb_providers::builtin_provider_registry()
        .for_wire_provider(cc_lb_domain::Provider::Anthropic)
        .expect("anthropic provider registered")
        .format_error_body(cc_lb_provider_spi::ErrorFormatRequest {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error_type,
            message,
            limit_kind: None,
        })
}

pub fn anthropic_error_response(
    status: StatusCode,
    error_type: &str,
    message: &str,
) -> Response<Body> {
    let mut response = Response::new(Body::from(anthropic_error_body(error_type, message)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

pub(crate) fn provider_error_body(
    capability: ProviderCapability,
    status: StatusCode,
    error_type: &str,
    message: &str,
    limit_kind: Option<&str>,
) -> Bytes {
    let request = cc_lb_provider_spi::ErrorFormatRequest {
        status,
        error_type,
        message,
        limit_kind,
    };
    if matches!(
        capability,
        ProviderCapability::MuseMessages | ProviderCapability::MuseCountTokens
    ) {
        return cc_lb_provider_muse::format_messages_error_body(request);
    }
    cc_lb_providers::builtin_provider_registry()
        .for_wire_provider(capability.provider())
        .expect("wire provider registered")
        .format_error_body(request)
}

pub(crate) fn compat_reject_body(reject: &crate::openai_compat::CompatReject) -> Bytes {
    Bytes::from(
        json!({"error": {
            "message": &reject.message,
            "type": "invalid_request_error",
            "param": &reject.param,
            "code": reject.code,
        }})
        .to_string(),
    )
}

pub(crate) fn compat_reject_response(
    reject: &crate::openai_compat::CompatReject,
) -> Response<Body> {
    let mut response = Response::new(Body::from(compat_reject_body(reject)));
    *response.status_mut() = StatusCode::BAD_REQUEST;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

pub(crate) fn provider_error_response(
    capability: ProviderCapability,
    status: StatusCode,
    error_type: &str,
    message: &str,
    limit_kind: Option<&str>,
) -> Response<Body> {
    let mut response = Response::new(Body::from(provider_error_body(
        capability, status, error_type, message, limit_kind,
    )));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

pub fn provider_scope_error_response(
    provider: cc_lb_domain::Provider,
    status: StatusCode,
    error_type: &str,
    message: &str,
) -> Response<Body> {
    let capability = match provider {
        cc_lb_domain::Provider::Anthropic => ProviderCapability::AnthropicMessages,
        cc_lb_domain::Provider::Openai => ProviderCapability::OpenaiResponses,
        cc_lb_domain::Provider::Gemini => ProviderCapability::GeminiGenerateContent,
        cc_lb_domain::Provider::Xai => ProviderCapability::XaiResponses,
        cc_lb_domain::Provider::Muse => ProviderCapability::MuseResponses,
    };
    provider_error_response(capability, status, error_type, message, None)
}

/// Like [`provider_scope_error_response`], for a provider whose envelope also
/// depends on the scope-relative path.
pub fn provider_route_error_response(
    provider: cc_lb_domain::Provider,
    path: &str,
    status: StatusCode,
    error_type: &str,
    message: &str,
) -> Response<Body> {
    if provider == cc_lb_domain::Provider::Muse && crate::muse::is_messages_path(path) {
        return provider_error_response(
            ProviderCapability::MuseMessages,
            status,
            error_type,
            message,
            None,
        );
    }
    provider_scope_error_response(provider, status, error_type, message)
}

pub(crate) fn provider_error_response_with_retry_after(
    capability: ProviderCapability,
    status: StatusCode,
    error_type: &str,
    message: &str,
    limit_kind: Option<&str>,
    retry_after_secs: u64,
) -> Response<Body> {
    let mut response = provider_error_response(capability, status, error_type, message, limit_kind);
    if let Ok(value) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        response.headers_mut().insert(RETRY_AFTER, value);
    }
    response
}

pub(crate) fn provider_error_body_with_retry_after(
    capability: ProviderCapability,
    status: StatusCode,
    error_type: &str,
    message: &str,
    limit_kind: Option<&str>,
    retry_after_secs: Option<u64>,
) -> Bytes {
    let mut body = provider_error_body(capability, status, error_type, message, limit_kind);
    if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&body)
        && let Some(retry_after_secs) = retry_after_secs
    {
        value["error"]["retry_after_seconds"] = json!(retry_after_secs);
        body = Bytes::from(value.to_string());
    }
    body
}
