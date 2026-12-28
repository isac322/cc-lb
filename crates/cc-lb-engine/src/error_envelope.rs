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
        normalize_error_identifier(value).as_str(),
        "server_is_overloaded"
            | "service_unavailable_error"
            | "overloaded_error"
            | "unavailable"
            | "turn_rate_limit_exceeded"
            // Muse
            | "service_overloaded"
            | "backend_unavailable"
            | "server_shutting_down"
    )
}

fn normalize_error_identifier(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch == '-' {
                '_'
            } else {
                ch.to_ascii_lowercase()
            }
        })
        .collect()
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
    parse_google_retry_info(event)
}

/// Whether a Google 429 names a limit that every model in the project shares.
///
/// Ordinary capacity errors carry no quota details, and `metadata.consumer` names the
/// project for limits of any scope, so neither counts. Token counting has a separate
/// request limit, so only a spending cap reported there affects generation (`generates`).
pub(crate) fn google_quota_is_project_wide(event: &Value, generates: bool) -> bool {
    // `streamGenerateContent` without SSE wraps the error in an array.
    let Some(error) = event.get("error").or_else(|| event.pointer("/0/error")) else {
        return false;
    };
    let spend_cap = error
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|message| {
            let message = message.to_ascii_lowercase();
            message.contains("spend cap") || message.contains("spending cap")
        });
    let shared = |names: &[Option<&str>]| {
        let names = names.iter().flatten().map(|name| name.to_ascii_lowercase());
        let (mut project, mut model) = (false, false);
        for name in names {
            project |= name.contains("perproject");
            model |= name.contains("model");
        }
        project && !model
    };
    if spend_cap || !generates {
        return spend_cap;
    }
    error
        .get("details")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|detail| {
            let metadata = detail.get("metadata").unwrap_or(&Value::Null);
            shared(&[
                metadata.get("quota_limit").and_then(Value::as_str),
                metadata.get("quota_metric").and_then(Value::as_str),
            ]) || detail
                .get("violations")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|violation| {
                    let by_model = violation
                        .get("quotaDimensions")
                        .and_then(Value::as_object)
                        .is_some_and(|dimensions| dimensions.contains_key("model"));
                    !by_model
                        && shared(&[
                            violation.get("quotaId").and_then(Value::as_str),
                            violation.get("quotaMetric").and_then(Value::as_str),
                        ])
                })
        })
}

/// Detail objects of a Google error in any shape a Gemini endpoint returns.
fn google_error_details(event: &Value) -> impl Iterator<Item = &Value> {
    // `streamGenerateContent` without SSE wraps the error in an array.
    [
        "/error/details",
        "/response/error/details",
        "/0/error/details",
    ]
    .into_iter()
    .filter_map(|pointer| event.pointer(pointer)?.as_array())
    .flatten()
}

pub(crate) fn parse_google_retry_info(event: &Value) -> Option<Duration> {
    google_error_details(event)
        .filter(|detail| {
            detail.get("@type").and_then(Value::as_str)
                == Some("type.googleapis.com/google.rpc.RetryInfo")
        })
        .find_map(|detail| {
            let raw = detail.get("retryDelay")?.as_str()?;
            let secs = raw.strip_suffix('s')?.parse::<f64>().ok()?;
            (secs.is_finite() && secs >= 0.0).then(|| {
                Duration::from_secs(secs.ceil().min(MAX_RETRY_AFTER_DURATION.as_secs_f64()) as u64)
            })
        })
}

/// How long a Google 429 body asks to wait, or `None` when it gives no usable delay.
///
/// Google attaches a delay of seconds to daily quotas too, so for those the delay can
/// only lengthen `fallback`.
pub(crate) fn google_cooldown(event: &Value, fallback: Duration) -> Option<Duration> {
    let delay = parse_google_retry_info(event).filter(|delay| !delay.is_zero())?;
    let daily = |name: Option<&Value>| {
        name.and_then(Value::as_str).is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            name.contains("perday") || name.contains("daily")
        })
    };
    let is_daily = google_error_details(event).any(|detail| {
        daily(detail.pointer("/metadata/quota_limit"))
            || detail
                .get("violations")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|violation| daily(violation.get("quotaId")))
    });
    Some(if is_daily { delay.max(fallback) } else { delay })
}

fn google_error_status(identifier: &str) -> Option<u16> {
    match identifier {
        "resource_exhausted" => Some(429),
        "unavailable" => Some(503),
        "deadline_exceeded" => Some(504),
        "invalid_argument" => Some(400),
        "permission_denied" => Some(403),
        "unauthenticated" => Some(401),
        _ => None,
    }
}

pub(crate) fn classify_provider_error(
    event: &Value,
    default_status: u16,
    now_unix_secs: Option<i64>,
) -> ClassifiedProviderError {
    let error_type = non_empty_pointer_str(event, "/response/error/type")
        .or_else(|| non_empty_pointer_str(event, "/error/type"))
        .or_else(|| non_empty_pointer_str(event, "/code"));
    let symbolic_status = non_empty_pointer_str(event, "/response/error/status")
        .or_else(|| non_empty_pointer_str(event, "/error/status"));
    let native_code = non_empty_pointer_str(event, "/response/error/code")
        .or_else(|| non_empty_pointer_str(event, "/response/error/type"))
        .or_else(|| non_empty_pointer_str(event, "/error/code"))
        .or_else(|| non_empty_pointer_str(event, "/error/type"))
        .or_else(|| non_empty_pointer_str(event, "/code"))
        .or(symbolic_status);
    let code_lower = normalize_error_identifier(native_code.unwrap_or_default());
    let type_lower = normalize_error_identifier(error_type.unwrap_or_default());
    let google_status = symbolic_status
        .map(normalize_error_identifier)
        .as_deref()
        .and_then(google_error_status)
        .or_else(|| google_error_status(&code_lower))
        .or_else(|| google_error_status(&type_lower));

    let explicit_status = event
        .get("status")
        .or_else(|| event.pointer("/error/status"))
        .or_else(|| event.pointer("/response/error/status"))
        .and_then(Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
        .filter(|&code| (400..=599).contains(&code));

    let overload_identifier = google_status == Some(503)
        || error_type.is_some_and(is_overload_error_identifier)
        || native_code.is_some_and(is_overload_error_identifier);
    let status = explicit_status.unwrap_or_else(|| {
        if overload_identifier {
            503
        } else if let Some(status) = google_status {
            status
        } else if matches!(
            code_lower.as_str(),
            "rate_limit_exceeded"
                | "rate_limit_error"
                | "usage_limit_reached"
                | "usage_limit_exceeded"
                | "too_many_requests"
        ) || matches!(
            type_lower.as_str(),
            "rate_limit_error"
                | "usage_limit_reached"
                | "usage_limit_exceeded"
                | "too_many_requests"
        ) || code_lower.contains("rate_limit")
            || code_lower.contains("usage_limit")
            || code_lower.contains("quota")
        {
            429
        } else if matches!(
            code_lower.as_str(),
            "spending_limit" | "personal_team_blocked:spending_limit"
        ) || matches!(
            type_lower.as_str(),
            "spending_limit" | "personal_team_blocked:spending_limit"
        ) {
            403
        } else if matches!(
            code_lower.as_str(),
            "context_length_exceeded" | "invalid_request_error"
        ) || type_lower == "invalid_request_error"
        {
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
        native_code: native_code.map(str::to_owned),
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
    fn google_retry_info_rounds_up_and_caps_finite_seconds() {
        for (raw, expected) in [
            ("5s", Some(5)),
            ("1.5s", Some(2)),
            ("0.25s", Some(1)),
            ("12.345s", Some(13)),
            ("0s", Some(0)),
            ("100000000000000000000s", Some(18_000)),
            ("-0.5s", None),
            ("NaNs", None),
            ("infs", None),
            ("12ms", None),
        ] {
            let event = json!({"error": {"details": [
                {"@type": "type.googleapis.com/google.rpc.ErrorInfo", "retryDelay": "9s"},
                {"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": raw}
            ]}});
            assert_eq!(
                parse_retry_after_from_event(&event, 0),
                expected.map(Duration::from_secs),
                "{raw}"
            );
        }
    }

    #[test]
    fn google_cooldown_ignores_zero_and_short_daily_delays() {
        let body = |delay: &str, details: Value| {
            let retry =
                json!({"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": delay});
            json!({"error": {"details": [details, retry]}})
        };
        let quota = |id: &str| json!({"violations": [{"quotaId": id}]});
        let limit = |id: &str| json!({"metadata": {"quota_limit": id}});
        let minute = quota("GenerateRequestsPerMinutePerProjectPerModel");
        for (event, expected) in [
            (body("2s", minute.clone()), Some(2)),
            (json!([body("2s", minute)]), Some(2)),
            (body("0s", json!({})), None),
            (
                body(
                    "34s",
                    quota("GenerateRequestsPerDayPerProjectPerModel-FreeTier"),
                ),
                Some(60),
            ),
            (body("34s", limit("DailyRequestsPerProject")), Some(60)),
            (
                json!({"response": body("34s", limit("DailyRequestsPerProject"))}),
                Some(60),
            ),
            (body("90s", limit("DailyRequestsPerProject")), Some(90)),
            (json!({"error": {"message": "Resource exhausted"}}), None),
        ] {
            assert_eq!(
                google_cooldown(&event, Duration::from_secs(60)),
                expected.map(Duration::from_secs),
                "{event}"
            );
        }
    }

    #[test]
    fn only_named_project_limits_and_spend_caps_are_project_wide() {
        let info = |metadata: Value| json!({"error":{"details":[{"metadata":metadata}]}});
        let failure = |violation: Value| json!({"error":{"details":[{"violations":[violation]}]}});
        let wide = json!({"quota_limit":"OnlinePredictionRequestsPerMinutePerProjectPerRegion",
            "quota_metric":"aiplatform.googleapis.com/online_prediction_requests"});
        for (event, expected) in [
            (info(wide.clone()), true),
            (json!([info(wide)]), true),
            (
                failure(json!({"quotaId":"GenerateRequestsPerMinutePerProject"})),
                true,
            ),
            (
                json!({"error":{"message":"Project exceeded its monthly spending cap."}}),
                true,
            ),
            (
                json!({"error":{"message":"Resource exhausted, please try again later."}}),
                false,
            ),
            (
                info(json!({"consumer":"projects/1","quota_limit_value":"60"})),
                false,
            ),
            (
                info(json!({"quota_limit":"RequestsPerMinutePerProjectPerRegion",
                "quota_metric":"generate_content_requests_per_minute_per_project_per_base_model"})),
                false,
            ),
            (
                failure(json!({"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"})),
                false,
            ),
            (
                failure(json!({"quotaId":"GenerateRequestsPerDayPerProject",
                "quotaDimensions":{"model":"gemini-4-neon"}})),
                false,
            ),
            (json!({"error":"quota"}), false),
            (json!("quota"), false),
        ] {
            assert_eq!(
                google_quota_is_project_wide(&event, true),
                expected,
                "{event}"
            );
            let spend_cap = event.pointer("/error/message").is_some() && expected;
            assert_eq!(
                google_quota_is_project_wide(&event, false),
                spend_cap,
                "token counting: {event}"
            );
        }
    }

    #[test]
    fn google_symbolic_status_classifies_with_or_without_type_or_code() {
        for (status, expected) in [
            ("RESOURCE_EXHAUSTED", 429),
            ("Resource-Exhausted", 429),
            ("UNAVAILABLE", 503),
            ("DEADLINE_EXCEEDED", 504),
            ("INVALID_ARGUMENT", 400),
            ("PERMISSION_DENIED", 403),
            ("UNAUTHENTICATED", 401),
        ] {
            let event = json!({"error": {"status": status, "type": "api_error", "code": expected}});
            let classified = classify_provider_error(&event, 500, Some(0));
            assert_eq!(classified.status, expected);
            assert_eq!(classified.is_overload, expected == 503);
        }

        let event = json!({"error": {"status": "RESOURCE_EXHAUSTED"}});
        let classified = classify_provider_error(&event, 500, Some(0));
        assert_eq!(classified.public_type, "rate_limit_error");
        assert_eq!(
            classified.native_code.as_deref(),
            Some("RESOURCE_EXHAUSTED")
        );
    }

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

    #[test]
    fn turn_rate_limit_exceeded_classifies_as_capacity_overload() {
        let statusless = json!({
            "type": "error",
            "error": {
                "type": "turn_rate_limit_exceeded",
                "code": "turn_rate_limit_exceeded",
                "message": "Codex is at capacity, please try again later"
            }
        });
        let classified = classify_provider_error(&statusless, 502, Some(0));
        assert_eq!(classified.status, 503);
        assert!(classified.is_overload);
        assert_eq!(
            classified.native_code.as_deref(),
            Some("turn_rate_limit_exceeded")
        );

        let with_429 = json!({
            "type": "error",
            "status": 429,
            "error": {
                "type": "turn_rate_limit_exceeded",
                "message": "Codex is at capacity, please try again later"
            }
        });
        let classified_429 = classify_provider_error(&with_429, 502, Some(0));
        assert!(classified_429.is_overload);
    }
}
