//! Helpers for xAI's flat JSON error envelopes and funding/credential classifications.

use http::StatusCode;
use serde_json::Value;

/// Extracted fields from an xAI flat JSON error envelope (`{"code":"...","error":"..."}`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XaiErrorFields<'a> {
    /// Top-level machine error code string, if non-empty.
    pub code: Option<&'a str>,
    /// Top-level string error message, if non-empty.
    pub message: Option<&'a str>,
}

/// Parses xAI's flat error JSON shape (`{"code": "...", ...}`) when `error`
/// is a string, null, or omitted.
///
/// Returns `None` when `code` is missing or empty, or when `error` is a
/// non-string, non-null value (such as the standard nested `{"error": {...}}`
/// envelope).
pub fn parse_xai_flat_error_value(value: &Value) -> Option<XaiErrorFields<'_>> {
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .filter(|candidate| !candidate.is_empty())?;
    if value
        .get("error")
        .is_some_and(|error| !error.is_string() && !error.is_null())
    {
        return None;
    }
    let message = value
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|candidate| !candidate.is_empty());
    Some(XaiErrorFields {
        code: Some(code),
        message,
    })
}

/// Returns whether an xAI status + flat error tuple denotes an invalid API key / credential.
pub fn is_xai_invalid_api_key_fields(
    status: StatusCode,
    code: Option<&str>,
    message: Option<&str>,
) -> bool {
    status == StatusCode::BAD_REQUEST
        && code == Some("invalid-argument")
        && message.is_some_and(|msg| msg.starts_with("Incorrect API key provided"))
}

/// Returns whether an xAI code indicates a team or account spending-limit rejection.
pub fn is_xai_spending_limit_code(code: Option<&str>) -> bool {
    matches!(
        code,
        Some("spending-limit" | "personal-team-blocked:spending-limit")
    )
}

/// Returns whether an xAI rate-limit error message reports a `0` requests-per-minute quota.
pub fn xai_error_has_zero_rpm(message: &str) -> bool {
    message.lines().any(|line| {
        line.trim()
            .strip_prefix("Requests per Minute (actual/limit):")
            .and_then(|counts| counts.split_once('/'))
            .is_some_and(|(_, limit)| limit.trim() == "0")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_flat_xai_error_and_ignores_nested_object() {
        let flat = json!({
            "code": "invalid-argument",
            "error": "Incorrect API key provided: xai-***."
        });
        assert_eq!(
            parse_xai_flat_error_value(&flat),
            Some(XaiErrorFields {
                code: Some("invalid-argument"),
                message: Some("Incorrect API key provided: xai-***."),
            })
        );
        assert!(is_xai_invalid_api_key_fields(
            StatusCode::BAD_REQUEST,
            Some("invalid-argument"),
            Some("Incorrect API key provided: xai-***."),
        ));

        let nested = json!({
            "error": { "type": "invalid_request_error", "code": "bad", "message": "oops" }
        });
        assert_eq!(parse_xai_flat_error_value(&nested), None);

        let nested_with_top_code = json!({
            "code": "personal-team-blocked:spending-limit",
            "error": { "type": "invalid_request_error", "message": "oops" }
        });
        assert_eq!(parse_xai_flat_error_value(&nested_with_top_code), None);

        let code_only = json!({
            "code": "personal-team-blocked:spending-limit"
        });
        assert_eq!(
            parse_xai_flat_error_value(&code_only),
            Some(XaiErrorFields {
                code: Some("personal-team-blocked:spending-limit"),
                message: None,
            })
        );

        let code_with_null_error = json!({
            "code": "spending-limit",
            "error": null
        });
        assert_eq!(
            parse_xai_flat_error_value(&code_with_null_error),
            Some(XaiErrorFields {
                code: Some("spending-limit"),
                message: None,
            })
        );
    }

    #[test]
    fn detects_spending_limit_and_zero_rpm_messages() {
        assert!(is_xai_spending_limit_code(Some("spending-limit")));
        assert!(is_xai_spending_limit_code(Some(
            "personal-team-blocked:spending-limit"
        )));
        assert!(!is_xai_spending_limit_code(Some("invalid-argument")));
        assert!(xai_error_has_zero_rpm(
            "Rate limit exceeded\nRequests per Minute (actual/limit): 0 / 0\n"
        ));
        assert!(!xai_error_has_zero_rpm(
            "Requests per Minute (actual/limit): 60 / 60"
        ));
    }
}
