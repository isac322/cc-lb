//! Unified upstream error envelope parser supporting both nested JSON
//! objects (`{"error": {"type": ..., "code": ..., "message": ...}}`) and xAI's
//! flat JSON envelope (`{"code": ..., "error": "..."}`).

use cc_lb_provider_xai::error::{
    XaiErrorFields, is_xai_invalid_api_key_fields, is_xai_spending_limit_code,
    parse_xai_flat_error_value,
};
use http::StatusCode;
use serde_json::Value;

/// Extracted raw error fields prior to caller-specific bounding and secret scrubbing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RawErrorEnvelope<'a> {
    pub(crate) is_flat: bool,
    pub(crate) error_type: Option<&'a str>,
    pub(crate) error_code: Option<&'a str>,
    pub(crate) error_status: Option<&'a str>,
    pub(crate) error_message: Option<&'a str>,
}

/// Parses either xAI's flat `{"code": "...", "error": "..."}` envelope or a
/// nested `{"error": {...}}` object from an already-parsed JSON `Value`.
pub(crate) fn extract_raw_error_envelope(value: &Value) -> Option<RawErrorEnvelope<'_>> {
    if let Some(XaiErrorFields { code, message }) = parse_xai_flat_error_value(value) {
        return Some(RawErrorEnvelope {
            is_flat: true,
            error_type: code,
            error_code: code,
            error_status: None,
            error_message: message,
        });
    }
    let error_obj = value.get("error").filter(|v| v.is_object())?;
    let error_type = error_obj
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let error_code = error_obj
        .get("code")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let error_status = error_obj
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let error_message = error_obj
        .get("message")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if error_type.is_none()
        && error_code.is_none()
        && error_status.is_none()
        && error_message.is_none()
    {
        return None;
    }
    Some(RawErrorEnvelope {
        is_flat: false,
        error_type,
        error_code,
        error_status,
        error_message,
    })
}

/// Zero-copy sonic-rs check for xAI's `400 Incorrect API key provided` payload.
pub(crate) fn is_xai_invalid_api_key_body(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Error<'a> {
        #[serde(borrow)]
        code: std::borrow::Cow<'a, str>,
        #[serde(borrow)]
        error: std::borrow::Cow<'a, str>,
    }
    sonic_rs::from_slice::<Error<'_>>(body).is_ok_and(|parsed| {
        is_xai_invalid_api_key_fields(
            StatusCode::BAD_REQUEST,
            Some(parsed.code.as_ref()),
            Some(parsed.error.as_ref()),
        )
    })
}

/// Zero-copy sonic-rs check for xAI's `403 spending-limit` / `personal-team-blocked:spending-limit` payload.
pub(crate) fn is_xai_spending_limit_body(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct CodeOnly<'a> {
        #[serde(borrow)]
        code: Option<std::borrow::Cow<'a, str>>,
    }
    sonic_rs::from_slice::<CodeOnly<'_>>(body)
        .ok()
        .and_then(|parsed| parsed.code)
        .is_some_and(|code| is_xai_spending_limit_code(Some(code.as_ref())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_flat_xai_and_nested_envelopes() {
        let flat = json!({
            "code": "invalid-argument",
            "error": "Incorrect API key provided: xai-secret."
        });
        assert_eq!(
            extract_raw_error_envelope(&flat),
            Some(RawErrorEnvelope {
                is_flat: true,
                error_type: Some("invalid-argument"),
                error_code: Some("invalid-argument"),
                error_status: None,
                error_message: Some("Incorrect API key provided: xai-secret."),
            })
        );
        assert!(is_xai_invalid_api_key_body(
            br#"{"code":"invalid-argument","error":"Incorrect API key provided: xai-123."}"#
        ));

        let nested = json!({
            "error": {
                "type": "invalid_request_error",
                "code": "bad_param",
                "message": "bad request"
            }
        });
        assert_eq!(
            extract_raw_error_envelope(&nested),
            Some(RawErrorEnvelope {
                is_flat: false,
                error_type: Some("invalid_request_error"),
                error_code: Some("bad_param"),
                error_status: None,
                error_message: Some("bad request"),
            })
        );
    }
}
