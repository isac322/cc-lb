//! First-frame credential contract shared by the two Muse realtime sockets.
//!
//! Meta reads the credential from the first JSON text frame, not from HTTP
//! headers. The client's `authorization` object is dropped before plugins and
//! observability see the frame, and the upstream credential is added back
//! immediately before the provider write.
use crate::Authenticated;
use crate::realtime_websocket::{RealtimeWebSocketKind, contains_bytes};
use crate::responses_websocket::{WebSocketError, WebSocketErrorOrigin};
use crate::terminal_observer::error_codes;
use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE};
use http::{HeaderMap, HeaderValue, StatusCode};
use serde_json::{Map, Value, json};
use std::fmt;
use std::time::Duration;

pub const ASR_REALTIME_PATH: &str = "/v1/asr/realtime";
pub const VOICE_REALTIME_PATH: &str = "/v1/voice/realtime";

/// Close code for a client frame that violates the socket contract.
pub const POLICY_VIOLATION_CLOSE_CODE: u16 = 1008;

const AUTHORIZATION_FIELD: &str = "authorization";

/// Upstream key written into the first provider frame.
pub(crate) struct MuseFrameCredential(String);

impl fmt::Debug for MuseFrameCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("MuseFrameCredential([REDACTED])")
    }
}

impl MuseFrameCredential {
    /// Moves the signed key out of the upgrade headers. Muse sockets send no
    /// HTTP credential or cookie.
    pub(crate) fn take_from(headers: &mut HeaderMap) -> Result<Self, WebSocketError> {
        let credential = headers
            .remove(AUTHORIZATION)
            .as_ref()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|key| !key.is_empty())
            .map(|key| Self(key.to_owned()));
        headers.remove("x-api-key");
        headers.remove(COOKIE);
        credential.ok_or_else(|| {
            WebSocketError::new(
                502,
                "upstream_signing_failed",
                "could not sign provider WebSocket request",
            )
        })
    }

    /// Returns the provider handshake, or `None` when `frame` is not a JSON object.
    pub(crate) fn authorize(&self, kind: RealtimeWebSocketKind, frame: &[u8]) -> Option<String> {
        let mut handshake = parse_object(frame)?;
        let authorization = match kind {
            RealtimeWebSocketKind::MuseAsr => json!({"accessToken": format!("Bearer {}", self.0)}),
            RealtimeWebSocketKind::MuseVoice => json!({"access_token": self.0}),
            RealtimeWebSocketKind::Openai | RealtimeWebSocketKind::Gemini => return None,
        };
        handshake.insert(AUTHORIZATION_FIELD.to_owned(), authorization);
        serde_json::to_string(&handshake).ok()
    }
}

/// Selects the socket contract for a provider-relative path.
pub fn kind_for_path(path: &str) -> Option<RealtimeWebSocketKind> {
    match path {
        ASR_REALTIME_PATH => Some(RealtimeWebSocketKind::MuseAsr),
        VOICE_REALTIME_PATH => Some(RealtimeWebSocketKind::MuseVoice),
        _ => None,
    }
}

/// Time Meta allows between the upgrade and the handshake frame.
pub fn handshake_timeout(kind: RealtimeWebSocketKind) -> Duration {
    match kind {
        RealtimeWebSocketKind::MuseAsr => Duration::from_secs(10),
        RealtimeWebSocketKind::MuseVoice
        | RealtimeWebSocketKind::Openai
        | RealtimeWebSocketKind::Gemini => Duration::from_secs(30),
    }
}

fn parse_object(frame: &[u8]) -> Option<Map<String, Value>> {
    match sonic_rs::from_slice::<Value>(frame).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Drops the client's whole `authorization` object from the handshake frame.
pub fn sanitize_handshake(_auth: &Authenticated, frame: &[u8]) -> Result<Bytes, WebSocketError> {
    let invalid = || {
        WebSocketError::new(
            400,
            "invalid_handshake",
            "the first frame must be a JSON object text frame",
        )
    };
    let mut handshake = parse_object(frame).ok_or_else(invalid)?;
    handshake.remove(AUTHORIZATION_FIELD);
    serde_json::to_vec(&handshake)
        .map(Bytes::from)
        .map_err(|_| invalid())
}

/// Admission facts read from a sanitized handshake.
#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct MuseSetup {
    pub(crate) model: Option<String>,
    /// Meta runs a separately billed Muse model for this session.
    pub(crate) server_delegation: bool,
}

pub(crate) fn parse_setup(_auth: &Authenticated, frame: &[u8]) -> MuseSetup {
    let Ok(value) = sonic_rs::from_slice::<Value>(frame) else {
        return MuseSetup::default();
    };
    MuseSetup {
        model: value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
        server_delegation: value
            .pointer("/session/delegation/type")
            .and_then(Value::as_str)
            == Some("RESPONSES"),
    }
}

/// Whether a client text frame after the handshake carries a credential object.
pub fn frame_has_authorization(frame: &[u8]) -> bool {
    // A JSON key can hide behind a unicode escape, so those frames are parsed too.
    let may_match =
        contains_bytes(frame, AUTHORIZATION_FIELD.as_bytes()) || contains_bytes(frame, b"\\u");
    may_match
        && parse_object(frame).is_some_and(|event| {
            event.contains_key(AUTHORIZATION_FIELD)
                || event
                    .get("message")
                    .is_some_and(|message| message.get(AUTHORIZATION_FIELD).is_some())
        })
}

/// Keeps subscription upstreams for Muse Code requests only.
pub(crate) fn retain_permitted_candidates(
    candidates: &mut Vec<cc_lb_domain::UpstreamCandidate>,
    headers: &HeaderMap,
) -> Result<(), WebSocketError> {
    if crate::muse::retain_client_eligible(candidates, headers) && candidates.is_empty() {
        return Err(WebSocketError::new(
            403,
            crate::muse::SUBSCRIPTION_CLIENT_ERROR_CODE,
            crate::muse::SUBSCRIPTION_CLIENT_ERROR_MESSAGE,
        )
        .with_origin(WebSocketErrorOrigin::LocalPolicyOrValidation));
    }
    Ok(())
}

pub(crate) fn no_eligible_upstream() -> WebSocketError {
    WebSocketError::new(
        503,
        error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
        "no eligible Muse upstream",
    )
}

fn error_type(status: u16) -> &'static str {
    match status {
        401 => "authentication_error",
        402 => "billing_error",
        403 => "permission_error",
        429 => "rate_limit_error",
        400..=499 => "invalid_request_error",
        _ => "server_error",
    }
}

/// Error event in the native shape of each socket.
pub fn error_frame(
    kind: RealtimeWebSocketKind,
    session_id: Option<&str>,
    error: &WebSocketError,
) -> String {
    let error_type = error_type(error.status);
    match kind {
        RealtimeWebSocketKind::MuseAsr => json!({
            "type": "error",
            "message": error.message,
            "sessionId": session_id.unwrap_or_default(),
            "errorType": error_type,
            "errorCode": error.code,
        }),
        RealtimeWebSocketKind::MuseVoice
        | RealtimeWebSocketKind::Openai
        | RealtimeWebSocketKind::Gemini => json!({
            "event_id": format!("evt_{}", uuid::Uuid::new_v4().simple()),
            "type": "error",
            "message": {
                "type": "error",
                "error": {
                    "type": error_type,
                    "code": error.code,
                    "message": error.message,
                },
            },
        }),
    }
    .to_string()
}

/// Maps a local or provider-upgrade failure to Meta's documented close codes.
pub fn close_code(status: u16) -> u16 {
    match status {
        429 | 503 => 1013,
        400..=499 => POLICY_VIOLATION_CLOSE_CODE,
        _ => 1011,
    }
}

/// OpenAI-shaped HTTP error for failures before the client upgrade.
pub fn http_error_response(error: &WebSocketError) -> Response<Body> {
    let body = json!({"error": {
        "message": error.message,
        "type": error_type(error.status),
        "param": null,
        "code": error.code,
    }});
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() =
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    error.copy_provider_headers(response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "LLM_1_test";

    fn signed_headers() -> HeaderMap {
        HeaderMap::from_iter([
            (AUTHORIZATION, HeaderValue::from_static("Bearer LLM_1_test")),
            (
                http::HeaderName::from_static("x-api-key"),
                HeaderValue::from_static("caller"),
            ),
            (COOKIE, HeaderValue::from_static("session=caller")),
            (
                http::header::USER_AGENT,
                HeaderValue::from_static("client/1"),
            ),
        ])
    }

    #[test]
    fn credential_moves_from_headers_to_the_native_frame_field() {
        for (kind, expected) in [
            (
                RealtimeWebSocketKind::MuseAsr,
                json!({"accessToken": "Bearer LLM_1_test"}),
            ),
            (
                RealtimeWebSocketKind::MuseVoice,
                json!({"access_token": "LLM_1_test"}),
            ),
        ] {
            let mut headers = signed_headers();
            let credential = MuseFrameCredential::take_from(&mut headers).unwrap();
            assert_eq!(headers.len(), 1, "only the client user-agent remains");
            assert_eq!(headers["user-agent"], "client/1");
            assert!(!format!("{credential:?}").contains(KEY));

            // A plugin cannot choose the credential.
            let frame = credential
                .authorize(
                    kind,
                    br#"{"authorization":{"other":"x"},"model":"m","n":1.5}"#,
                )
                .unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&frame).unwrap(),
                json!({"authorization": expected, "model": "m", "n": 1.5})
            );
            assert!(credential.authorize(kind, b"[]").is_none());
        }
        assert!(MuseFrameCredential::take_from(&mut HeaderMap::new()).is_err());
    }

    #[test]
    fn later_authorization_is_detected_as_a_key_not_as_text() {
        for frame in [
            r#"{"type":"endStream","authorization":{"accessToken":"x"}}"#,
            r#"{"type":"x","message":{"type":"x","authorization":{"access_token":"x"}}}"#,
            r#"{"\u0061uthorization":{}}"#,
        ] {
            assert!(frame_has_authorization(frame.as_bytes()), "{frame}");
        }
        for frame in [
            r#"{"type":"endStream"}"#,
            r#"{"type":"x","message":{"text":"check the authorization header"}}"#,
            r#"{"type":"x","message":{"text":"\uc548\ub155"}}"#,
            "authorization",
        ] {
            assert!(!frame_has_authorization(frame.as_bytes()), "{frame}");
        }
    }

    #[test]
    fn local_failures_use_native_events_and_close_codes() {
        let error = WebSocketError::new(429, "limit_rejected", "slow down");
        let asr: Value = serde_json::from_str(&error_frame(
            RealtimeWebSocketKind::MuseAsr,
            Some("stream-1"),
            &error,
        ))
        .unwrap();
        assert_eq!(
            asr,
            json!({"type":"error","message":"slow down","sessionId":"stream-1",
                "errorType":"rate_limit_error","errorCode":"limit_rejected"})
        );
        let voice: Value =
            serde_json::from_str(&error_frame(RealtimeWebSocketKind::MuseVoice, None, &error))
                .unwrap();
        assert_eq!(voice["type"], "error");
        assert_eq!(voice["message"]["error"]["type"], "rate_limit_error");
        for (status, code) in [
            (400, 1008),
            (403, 1008),
            (429, 1013),
            (503, 1013),
            (502, 1011),
        ] {
            assert_eq!(close_code(status), code, "status {status}");
        }
    }
}
