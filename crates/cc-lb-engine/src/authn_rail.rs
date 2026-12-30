//! Type-enforced project rule: **authentication happens before any request work.**
//!
//! # The rule
//!
//! A request that has not been authenticated gets nothing. Not a buffered
//! body, not a JSON parse, not a routing decision, not a quota reservation,
//! not a durable row. An unauthenticated caller must be able to cost this
//! process nothing beyond reading its headers and writing back a rejection.
//!
//! # Why this is a type and not a comment
//!
//! Ordering rules written only in prose regress silently: someone adds a
//! "cheap" body peek above the authentication call, every test still passes,
//! and the process will happily buffer 32 MiB for an anonymous caller. So the
//! rule is expressed as a value.
//!
//! [`Authenticated`] is proof that authentication already succeeded. It has no
//! public constructor — [`authenticate_first`] is the only way to obtain one,
//! and it authenticates to hand one back. Every API that does work on behalf
//! of a request takes `&Authenticated`, so calling it without having
//! authenticated is not a bug to be caught in review: it does not compile.
//!
//! The compile-fail proofs live in
//! `crates/cc-lb-engine/tests/trybuild/authn_rail/`.

use axum::body::Body;
use axum::response::Response;
use cc_lb_control::api_keys::builtin_authn::{AuthnSuccess, BuiltinAuthError, BuiltinAuthn};
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_domain::Provider;
use http::header::{CONTENT_TYPE, RETRY_AFTER};
use http::{HeaderValue, Method, StatusCode};

use crate::error_format::{provider_error_response, provider_error_response_with_retry_after};
use crate::provider_capability::{
    ProviderCapability, classify_spelling, is_gemini_interactions_path,
};
use crate::terminal_observer::{LifecycleContext, error_codes};

fn auth_capability(provider: Option<Provider>) -> ProviderCapability {
    match provider {
        Some(Provider::Openai) => ProviderCapability::OpenaiResponses,
        Some(Provider::Gemini) => ProviderCapability::GeminiGenerateContent,
        Some(Provider::Xai) => ProviderCapability::XaiResponses,
        Some(Provider::Muse) => ProviderCapability::MuseResponses,
        Some(Provider::Anthropic) | None => ProviderCapability::AnthropicMessages,
    }
}

/// The error envelope of a route, from metadata available before the body is
/// read. A path that names no provider answers like the Anthropic API.
fn auth_capability_for_route(
    method: &Method,
    path: &str,
    provider: Option<Provider>,
) -> ProviderCapability {
    match provider {
        Some(Provider::Muse) if crate::muse::is_messages_path(path) => {
            ProviderCapability::MuseMessages
        }
        Some(Provider::Gemini) if is_gemini_interactions_path(path) => {
            ProviderCapability::GeminiInteractions
        }
        Some(provider) => auth_capability(Some(provider)),
        // The shared Responses WebSocket route is GET-only and therefore
        // does not appear in the POST capability classifier.
        None if method == Method::GET && path == "/v1/responses" => {
            ProviderCapability::OpenaiResponses
        }
        None => {
            classify_spelling(method, path, None).unwrap_or(ProviderCapability::AnthropicMessages)
        }
    }
}

/// The provider whose error envelope a route uses when a request is refused
/// before its body is parsed.
pub fn route_error_provider(method: &Method, path: &str, scope: Option<Provider>) -> Provider {
    auth_capability_for_route(method, path, scope).provider()
}

fn rejection_status(error: &BuiltinAuthError) -> StatusCode {
    StatusCode::from_u16(error.http_status()).unwrap_or(StatusCode::UNAUTHORIZED)
}

/// Seconds after which a caller may retry; only an outage of the check itself
/// is worth repeating.
fn rejection_retry_after_secs(error: &BuiltinAuthError) -> Option<u64> {
    matches!(error, BuiltinAuthError::Unavailable).then_some(1)
}

fn record_rejection(error: &BuiltinAuthError, observer: Option<&LifecycleContext>) {
    let Some(o) = observer else {
        return;
    };
    let status = rejection_status(error);
    o.emit_request_started(false);
    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::AuthCompleted {
        event_id: o.event_id().to_owned(),
        result: Err(cc_lb_lifecycle::AuthFailure::AuthenticationFailed {
            http_status: status.as_u16(),
            reason: Some(key_auth_failure_reason(error).to_owned()),
        }),
    });
    o.terminate_failure(crate::terminal_observer::InternalFailure {
        status,
        error_code: error_codes::AUTHENTICATION_FAILED,
        error: cc_lb_domain::InternalError {
            stage: cc_lb_domain::InternalErrorStage::Authn,
            kind: if matches!(error, BuiltinAuthError::Unavailable) {
                cc_lb_domain::InternalErrorKind::Unavailable
            } else {
                cc_lb_domain::InternalErrorKind::InvalidInput
            },
            message: Some(error.to_string()),
        },
    });
}

fn reject_unauthenticated_with_capability(
    error: &BuiltinAuthError,
    capability: ProviderCapability,
    observer: Option<&LifecycleContext>,
) -> Response<Body> {
    let status = rejection_status(error);
    let message = error.to_string();
    let response = match rejection_retry_after_secs(error) {
        Some(retry_after_secs) => provider_error_response_with_retry_after(
            capability,
            status,
            "authentication_error",
            &message,
            None,
            retry_after_secs,
        ),
        None => provider_error_response(capability, status, "authentication_error", &message, None),
    };
    record_rejection(error, observer);
    response
}

pub fn reject_unauthenticated_for_provider(
    error: &BuiltinAuthError,
    provider: Option<Provider>,
    observer: Option<&LifecycleContext>,
) -> Response<Body> {
    reject_unauthenticated_with_capability(error, auth_capability(provider), observer)
}

/// Build a provider-native rejection from route metadata available before the
/// request body is read.
pub fn reject_unauthenticated_for_route(
    error: &BuiltinAuthError,
    method: &Method,
    path: &str,
    provider: Option<Provider>,
    observer: Option<&LifecycleContext>,
) -> Response<Body> {
    reject_unauthenticated_with_capability(
        error,
        auth_capability_for_route(method, path, provider),
        observer,
    )
}

/// Build the rejection of cc-lb's own usage query, whose errors are a flat
/// object instead of a provider envelope.
pub fn reject_unauthenticated_usage_query(
    error: &BuiltinAuthError,
    observer: Option<&LifecycleContext>,
) -> Response<Body> {
    let mut response = Response::new(Body::from(
        serde_json::json!({
            "error": "authentication_error",
            "message": error.to_string(),
        })
        .to_string(),
    ));
    *response.status_mut() = rejection_status(error);
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if let Some(retry_after_secs) = rejection_retry_after_secs(error) {
        response
            .headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from(retry_after_secs));
    }
    record_rejection(error, observer);
    response
}

/// Proof that the request carrying it has been authenticated.
///
/// Obtainable only from [`authenticate_first`]. Hold one to be allowed to do
/// work on a request's behalf; see the module documentation for the rule this
/// encodes.
#[derive(Clone)]
pub struct Authenticated {
    success: AuthnSuccess,
    auth_ms: u64,
}

impl Authenticated {
    /// The authenticated principal.
    pub fn principal_id(&self) -> &str {
        &self.success.principal_id
    }

    /// The API key that authenticated the request.
    pub fn key_id(&self) -> &str {
        &self.success.key_id
    }

    /// Returns the managed API key ID, or `None` for federated tokens.
    pub fn managed_api_key_id(&self) -> Option<&str> {
        self.success.managed_api_key_id()
    }

    /// How long authentication took, in milliseconds.
    pub fn auth_ms(&self) -> u64 {
        self.auth_ms
    }

    /// Clock origin of a request whose own work began at `began`, right after
    /// this authentication: the measured duration includes it.
    pub(crate) fn request_started(&self, began: std::time::Instant) -> std::time::Instant {
        began
            .checked_sub(std::time::Duration::from_millis(self.auth_ms))
            .unwrap_or(began)
    }

    /// The full authentication result.
    pub fn success(&self) -> &AuthnSuccess {
        &self.success
    }

    /// Snapshot of custom proxy-auth headers captured when this request was authenticated.
    pub fn strip_proxy_headers(&self) -> &[http::HeaderName] {
        &self.success.strip_proxy_headers
    }
}

/// Authenticate a request from its headers, before anything else happens to it.
///
/// This is the only constructor of [`Authenticated`]. It deliberately takes
/// **only** headers: there is no parameter through which a caller could pass a
/// body, because reading the body is work and work comes after this returns.
pub async fn authenticate_first(
    authn: &BuiltinAuthn,
    headers: &http::HeaderMap,
    view: &PrincipalView,
) -> Result<Authenticated, BuiltinAuthError> {
    let started = std::time::Instant::now();
    let success = authn.authenticate(headers, view).await?;
    let auth_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    Ok(Authenticated { success, auth_ms })
}

/// Coarse reason label consumed by the api-key metrics subscriber to tag
/// `cclb_key_auth_failures_total`. The buckets are deliberately coarse: a
/// per-variant label would let an attacker probe which part of a credential
/// was wrong by watching the metrics endpoint.
fn key_auth_failure_reason(source: &BuiltinAuthError) -> &'static str {
    match source {
        BuiltinAuthError::Expired => "Expired",
        BuiltinAuthError::KeyRevoked => "Revoked",
        BuiltinAuthError::PrincipalDisabled => "PrincipalDisabled",
        BuiltinAuthError::AccessDenied => "AccessDenied",
        BuiltinAuthError::ProxyKeysDisabled => "ProxyKeysDisabled",
        BuiltinAuthError::Unavailable => "Unavailable",
        BuiltinAuthError::MissingHeader
        | BuiltinAuthError::InvalidFormat
        | BuiltinAuthError::NotFound
        | BuiltinAuthError::SignatureMismatch
        | BuiltinAuthError::PrincipalMissing => "InvalidKey",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_control::RequestEventBus;
    use http_body_util::BodyExt;
    use serde_json::Value;

    /// A disabled principal is a 403, and `Unavailable` degrades to 503 with a
    /// Retry-After rather than looking like a bad credential.
    #[test]
    fn rejection_maps_status_per_error_kind() {
        assert_eq!(
            reject_unauthenticated_for_provider(&BuiltinAuthError::PrincipalDisabled, None, None)
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            reject_unauthenticated_for_provider(&BuiltinAuthError::ProxyKeysDisabled, None, None)
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            key_auth_failure_reason(&BuiltinAuthError::ProxyKeysDisabled),
            "ProxyKeysDisabled"
        );
        let unavailable =
            reject_unauthenticated_for_provider(&BuiltinAuthError::Unavailable, None, None);
        assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            unavailable
                .headers()
                .contains_key(http::header::RETRY_AFTER)
        );
    }

    /// The metric label must stay coarse: a per-variant reason would let an
    /// attacker probe which part of a credential was wrong via the metrics
    /// endpoint.
    #[test]
    fn credential_shape_failures_share_one_coarse_reason() {
        for error in [
            BuiltinAuthError::MissingHeader,
            BuiltinAuthError::InvalidFormat,
            BuiltinAuthError::NotFound,
            BuiltinAuthError::SignatureMismatch,
            BuiltinAuthError::PrincipalMissing,
        ] {
            assert_eq!(key_auth_failure_reason(&error), "InvalidKey");
        }
        assert_eq!(
            key_auth_failure_reason(&BuiltinAuthError::Expired),
            "Expired"
        );
    }

    #[tokio::test]
    async fn provider_rejections_use_native_envelopes_for_all_auth_statuses() {
        for provider in [
            cc_lb_domain::Provider::Anthropic,
            cc_lb_domain::Provider::Openai,
            cc_lb_domain::Provider::Gemini,
            cc_lb_domain::Provider::Xai,
            cc_lb_domain::Provider::Muse,
        ] {
            for error in [
                BuiltinAuthError::MissingHeader,
                BuiltinAuthError::PrincipalDisabled,
                BuiltinAuthError::ProxyKeysDisabled,
                BuiltinAuthError::Unavailable,
            ] {
                let expected_status = match &error {
                    BuiltinAuthError::MissingHeader => StatusCode::UNAUTHORIZED,
                    BuiltinAuthError::PrincipalDisabled | BuiltinAuthError::ProxyKeysDisabled => {
                        StatusCode::FORBIDDEN
                    }
                    BuiltinAuthError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
                    _ => unreachable!("fixture covers only status mapping"),
                };
                let response = reject_unauthenticated_for_provider(&error, Some(provider), None);
                assert_eq!(response.status(), expected_status);
                assert_eq!(
                    response.headers().get(http::header::CONTENT_TYPE),
                    Some(&http::HeaderValue::from_static(
                        "application/json; charset=utf-8"
                    ))
                );
                assert_eq!(
                    response
                        .headers()
                        .get(http::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()),
                    (error == BuiltinAuthError::Unavailable).then_some("1")
                );
                let body = response
                    .into_body()
                    .collect()
                    .await
                    .expect("auth response body collects")
                    .to_bytes();
                let value: Value = serde_json::from_slice(&body).expect("auth response is JSON");
                match provider {
                    cc_lb_domain::Provider::Anthropic => {
                        assert!(value.get("error").and_then(Value::as_object).is_some());
                        assert_eq!(value.get("type").and_then(Value::as_str), Some("error"));
                    }
                    cc_lb_domain::Provider::Openai
                    | cc_lb_domain::Provider::Xai
                    | cc_lb_domain::Provider::Muse => {
                        assert!(value.get("error").and_then(Value::as_object).is_some());
                        assert!(value.get("type").is_none());
                    }
                    cc_lb_domain::Provider::Gemini => {
                        let error = value
                            .get("error")
                            .and_then(Value::as_object)
                            .expect("Gemini error object");
                        assert!(error.get("code").and_then(Value::as_u64).is_some());
                        assert!(error.get("status").and_then(Value::as_str).is_some());
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn provider_rejections_emit_one_auth_failure_and_terminal_event() {
        for provider in [
            cc_lb_domain::Provider::Anthropic,
            cc_lb_domain::Provider::Openai,
            cc_lb_domain::Provider::Gemini,
            cc_lb_domain::Provider::Xai,
            cc_lb_domain::Provider::Muse,
        ] {
            let bus = std::sync::Arc::new(cc_lb_control::InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let clock: cc_lb_clock::ClockHandle = std::sync::Arc::new(cc_lb_clock::SystemClock);
            let observer = LifecycleContext::new(
                format!("auth-rejection-{provider:?}"),
                bus.clone() as std::sync::Arc<dyn cc_lb_control::RequestEventBus>,
                &clock,
            );
            observer.mark_authn_reached();
            let response = reject_unauthenticated_for_provider(
                &BuiltinAuthError::MissingHeader,
                Some(provider),
                Some(&observer),
            );
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            drop(observer);

            let events = std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        cc_lb_lifecycle::LifecycleEvent::AuthCompleted {
                            result: Err(cc_lb_lifecycle::AuthFailure::AuthenticationFailed { .. }),
                            ..
                        }
                    ))
                    .count(),
                1,
                "{provider:?} must emit exactly one auth failure event",
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        cc_lb_lifecycle::LifecycleEvent::RequestTerminated { .. }
                    ))
                    .count(),
                1,
                "{provider:?} must emit exactly one terminal event",
            );
            assert!(
                !events.iter().any(|event| matches!(
                    event,
                    cc_lb_lifecycle::LifecycleEvent::UpstreamAttempt { .. }
                        | cc_lb_lifecycle::LifecycleEvent::RouteCompleted { .. }
                )),
                "{provider:?} rejection must not dispatch or route: {events:?}",
            );
        }
    }

    /// Every unscoped route and the provider whose envelope it answers with.
    const UNSCOPED_ROUTES: [(Method, &str, Provider); 18] = [
        (Method::POST, "/v1/responses", Provider::Openai),
        (Method::GET, "/v1/responses", Provider::Openai),
        (
            Method::POST,
            "/v1beta/models/gemini-2.5-pro:generateContent",
            Provider::Gemini,
        ),
        (
            Method::POST,
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
            Provider::Gemini,
        ),
        (
            Method::POST,
            "/v1beta/models/gemini-2.5-pro:countTokens",
            Provider::Gemini,
        ),
        (Method::POST, "/v1/messages", Provider::Anthropic),
        (
            Method::POST,
            "/v1/messages/count_tokens",
            Provider::Anthropic,
        ),
        (Method::GET, "/v1/models", Provider::Anthropic),
        (Method::GET, "/v1/models/x", Provider::Anthropic),
        (Method::GET, "/v1/files", Provider::Anthropic),
        (Method::POST, "/v1/files", Provider::Anthropic),
        (Method::POST, "/v1/chat/completions", Provider::Anthropic),
        (Method::POST, "/v1/embeddings", Provider::Anthropic),
        (Method::GET, "/v1beta/models", Provider::Anthropic),
        (Method::POST, "/v1beta/cachedContents", Provider::Anthropic),
        (Method::GET, "/v1/realtime", Provider::Anthropic),
        (Method::POST, "/v1/unknown", Provider::Anthropic),
        (Method::GET, "/", Provider::Anthropic),
    ];

    #[test]
    fn route_error_provider_respects_scope_and_unscoped_routes() {
        for (method, path, expected) in UNSCOPED_ROUTES {
            assert_eq!(
                route_error_provider(&method, path, None),
                expected,
                "{method} {path}"
            );
            for scope in [
                Provider::Anthropic,
                Provider::Openai,
                Provider::Gemini,
                Provider::Xai,
                Provider::Muse,
            ] {
                assert_eq!(
                    route_error_provider(&method, path, Some(scope)),
                    scope,
                    "{method} {path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn route_auth_rejections_classify_generation_paths_before_body_reads() {
        for (error, status) in [
            (BuiltinAuthError::MissingHeader, 401),
            (BuiltinAuthError::PrincipalDisabled, 403),
            (BuiltinAuthError::Unavailable, 503),
        ] {
            let message = error.to_string();
            for (method, path, provider) in UNSCOPED_ROUTES {
                let response = reject_unauthenticated_for_route(&error, &method, path, None, None);
                assert_eq!(response.status(), status, "{method} {path}");
                assert_eq!(
                    response
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()),
                    (status == 503).then_some("1"),
                    "{method} {path}"
                );
                let body = response
                    .into_body()
                    .collect()
                    .await
                    .expect("auth response body collects")
                    .to_bytes();
                let value: Value = serde_json::from_slice(&body).expect("auth response is JSON");
                assert_eq!(value["error"]["message"], message, "{method} {path}");
                assert_eq!(
                    value["error"]["type"], "authentication_error",
                    "{method} {path}"
                );
                match provider {
                    Provider::Anthropic => assert_eq!(
                        value,
                        serde_json::json!({
                            "type": "error",
                            "error": {
                                "type": "authentication_error",
                                "message": message,
                            },
                        }),
                        "{method} {path}"
                    ),
                    Provider::Gemini => {
                        assert_eq!(value["error"]["code"], status, "{method} {path}");
                        assert!(value["error"]["status"].is_string(), "{method} {path}");
                    }
                    _ => assert!(value.get("type").is_none(), "{method} {path}: {value}"),
                }
            }
        }

        let response = reject_unauthenticated_for_route(
            &BuiltinAuthError::MissingHeader,
            &Method::POST,
            "/v1/messages",
            Some(Provider::Openai),
            None,
        );
        let body = response
            .into_body()
            .collect()
            .await
            .expect("scoped auth response body collects")
            .to_bytes();
        let value: Value = serde_json::from_slice(&body).expect("scoped auth response is JSON");
        assert!(value.get("error").and_then(Value::as_object).is_some());
        assert!(value.get("type").is_none());
    }
}
