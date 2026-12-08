//! Unified upstream error envelope parser supporting both nested JSON
//! objects (`{"error": {"type": ..., "code": ..., "message": ...}}`) and xAI's
//! flat JSON envelope (`{"code": ..., "error": "..."}`).

use cc_lb_provider_xai::error::{
    XaiErrorFields, is_xai_invalid_api_key_fields, is_xai_spending_limit_code,
    parse_xai_flat_error_value,
};
use http::{HeaderMap, StatusCode};
use serde_json::Value;
use std::time::Duration;

pub(crate) const MAX_RETRY_AFTER_DURATION: Duration = Duration::from_secs(18_000);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClassifiedProviderError {
    pub(crate) status: u16,
    pub(crate) public_type: String,
    pub(crate) native_code: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) param: Option<String>,
    pub(crate) retry_after: Option<Duration>,
    pub(crate) is_overload: bool,
}

pub(crate) fn is_overload_error_identifier(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "server_is_overloaded" | "service_unavailable_error" | "overloaded_error" | "unavailable"
    )
}

fn non_empty_pointer_str<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn parse_retry_after_header_value(raw: &str, now_unix_secs: i64) -> Option<Duration> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return (secs > 0).then(|| Duration::from_secs(secs).min(MAX_RETRY_AFTER_DURATION));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(trimmed) {
        let delta = dt.timestamp().saturating_sub(now_unix_secs);
        if delta > 0 {
            return Some(Duration::from_secs(delta as u64).min(MAX_RETRY_AFTER_DURATION));
        }
    }
    None
}

pub fn parse_retry_after_from_headers(headers: &HeaderMap, now_unix_secs: i64) -> Option<Duration> {
    if let Some(ms_raw) = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        && let Ok(ms) = ms_raw.parse::<u64>()
        && ms > 0
    {
        return Some(Duration::from_millis(ms).min(MAX_RETRY_AFTER_DURATION));
    }
    headers
        .get(http::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| parse_retry_after_header_value(raw, now_unix_secs))
}

pub(crate) fn parse_retry_after_from_event(event: &Value, now_unix_secs: i64) -> Option<Duration> {
    for ptr in [
        "/error/headers/retry-after-ms",
        "/response/error/headers/retry-after-ms",
        "/headers/retry-after-ms",
    ] {
        if let Some(val) = event.pointer(ptr) {
            let ms = val
                .as_u64()
                .or_else(|| val.as_str().and_then(|s| s.trim().parse::<u64>().ok()));
            if let Some(ms) = ms
                && ms > 0
            {
                return Some(Duration::from_millis(ms).min(MAX_RETRY_AFTER_DURATION));
            }
        }
    }
    for ptr in [
        "/error/headers/retry-after",
        "/response/error/headers/retry-after",
        "/headers/retry-after",
        "/error/retry_after_seconds",
        "/response/error/retry_after_seconds",
        "/error/retry_after",
        "/response/error/retry_after",
    ] {
        if let Some(val) = event.pointer(ptr) {
            if let Some(secs) = val.as_u64()
                && secs > 0
            {
                return Some(Duration::from_secs(secs).min(MAX_RETRY_AFTER_DURATION));
            }
            if let Some(raw) = val.as_str()
                && let Some(dur) = parse_retry_after_header_value(raw, now_unix_secs)
            {
                return Some(dur);
            }
        }
    }
    None
}

pub(crate) fn classify_provider_error(
    event: &Value,
    default_status: u16,
    now_unix_secs: Option<i64>,
) -> ClassifiedProviderError {
    let error_type = non_empty_pointer_str(event, "/response/error/type")
        .or_else(|| non_empty_pointer_str(event, "/error/type"))
        .or_else(|| non_empty_pointer_str(event, "/code"));
    let native_code = non_empty_pointer_str(event, "/response/error/code")
        .or_else(|| non_empty_pointer_str(event, "/response/error/type"))
        .or_else(|| non_empty_pointer_str(event, "/error/code"))
        .or_else(|| non_empty_pointer_str(event, "/error/type"))
        .or_else(|| non_empty_pointer_str(event, "/code"))
        .map(str::to_owned);
    let code_lower = native_code
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let type_lower = error_type.unwrap_or_default().to_ascii_lowercase();

    let explicit_status = event
        .get("status")
        .or_else(|| event.pointer("/error/status"))
        .or_else(|| event.pointer("/response/error/status"))
        .and_then(Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
        .filter(|&code| (400..=599).contains(&code));

    let overload_identifier =
        is_overload_error_identifier(&code_lower) || is_overload_error_identifier(&type_lower);
    let status = explicit_status.unwrap_or_else(|| {
        if overload_identifier {
            503
        } else if matches!(
            code_lower.as_str(),
            "rate_limit_exceeded"
                | "rate_limit_error"
                | "usage_limit_reached"
                | "usage_limit_exceeded"
                | "resource-exhausted"
                | "too-many-requests"
        ) || matches!(
            type_lower.as_str(),
            "rate_limit_error"
                | "usage_limit_reached"
                | "usage_limit_exceeded"
                | "resource-exhausted"
                | "too-many-requests"
        ) || code_lower.contains("rate_limit")
            || code_lower.contains("usage_limit")
            || code_lower.contains("quota")
        {
            429
        } else if matches!(
            code_lower.as_str(),
            "spending-limit" | "personal-team-blocked:spending-limit"
        ) || matches!(
            type_lower.as_str(),
            "spending-limit" | "personal-team-blocked:spending-limit"
        ) {
            403
        } else if matches!(
            code_lower.as_str(),
            "context_length_exceeded" | "invalid_request_error" | "invalid-argument"
        ) || matches!(
            type_lower.as_str(),
            "invalid_request_error" | "invalid-argument"
        ) {
            400
        } else {
            default_status
        }
    });

    let is_overload = overload_identifier || matches!(status, 503 | 529);
    let public_type = if status == 400 {
        "invalid_request_error".to_owned()
    } else if status == 429 {
        "rate_limit_error".to_owned()
    } else if is_overload {
        match error_type {
            Some(t) if is_overload_error_identifier(t) => t.to_owned(),
            _ => "service_unavailable_error".to_owned(),
        }
    } else {
        "server_error".to_owned()
    };

    let message = non_empty_pointer_str(event, "/response/error/message")
        .or_else(|| non_empty_pointer_str(event, "/error/message"))
        .or_else(|| non_empty_pointer_str(event, "/error"))
        .or_else(|| non_empty_pointer_str(event, "/message"))
        .map(str::to_owned);
    let param = non_empty_pointer_str(event, "/response/error/param")
        .or_else(|| non_empty_pointer_str(event, "/error/param"))
        .or_else(|| non_empty_pointer_str(event, "/param"))
        .map(str::to_owned);
    let retry_after = parse_retry_after_from_event(
        event,
        now_unix_secs.unwrap_or_else(|| chrono::Utc::now().timestamp()),
    );

    ClassifiedProviderError {
        status,
        public_type,
        native_code,
        message,
        param,
        retry_after,
        is_overload,
    }
}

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
