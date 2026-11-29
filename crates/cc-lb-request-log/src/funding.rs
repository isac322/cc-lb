use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fmt, str::FromStr};

/// Estimate of this response's main-limit meter state, never a billing receipt.
/// Missing evidence is represented by `None`, including on legacy request rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestFunding {
    /// Complete supported main-limit meters were below exhaustion.
    IncludedEstimated,
    /// An exhausted main meter accompanied explicit available credit flags.
    CreditsEstimated,
}

impl RequestFunding {
    /// Stable database and API vocabulary.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IncludedEstimated => "included_estimated",
            Self::CreditsEstimated => "credits_estimated",
        }
    }
}

#[derive(Default)]
struct ParsedWindowSlots {
    five_hour: Option<f64>,
    seven_day: Option<f64>,
}

/// Marker stored when an upstream response repeats a conflicting `x-codex-*`
/// header or sends non-UTF-8 bytes so funding parsers fail closed instead of
/// picking the first or last value.
///
/// Uses `"\u{FFFD}"` because `http::HeaderValue::to_str()` only yields visible
/// ASCII (no collision with valid headers), and fails `HeaderValue::to_str()`
/// when reconstructed into an `http::HeaderMap` (so both funding and quota
/// parsers detect corruption instead of dropping the header silently).
pub const INVALID_CODEX_HEADER_SENTINEL: &str = "\u{FFFD}";

fn parse_codex_bool(value: &str) -> Option<bool> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("true") || trimmed == "1" {
        Some(true)
    } else if trimmed.eq_ignore_ascii_case("false") || trimmed == "0" {
        Some(false)
    } else {
        None
    }
}

fn is_codex_bool_header(name: &str) -> bool {
    matches!(
        name,
        "x-codex-credits-has-credits"
            | "x-codex-credits-unlimited"
            | "x-codex-credits-limit-reached"
    )
}

fn parse_finite_f64(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

fn is_codex_percent_header(name: &str) -> bool {
    matches!(
        name,
        "x-codex-primary-used-percent" | "x-codex-secondary-used-percent"
    )
}

fn is_codex_u64_header(name: &str) -> bool {
    matches!(
        name,
        "x-codex-primary-window-minutes"
            | "x-codex-secondary-window-minutes"
            | "x-codex-primary-reset-at"
            | "x-codex-secondary-reset-at"
            | "x-codex-primary-reset-after-seconds"
            | "x-codex-secondary-reset-after-seconds"
    )
}

/// Folds repeated `x-codex-*` header values into a single scalar value,
/// preserving identical duplicates, equivalent boolean spellings on
/// `x-codex-credits-{has-credits,unlimited,limit-reached}`, and numerically
/// equivalent finite percentages or unsigned-integer meter/reset headers,
/// while returning [`INVALID_CODEX_HEADER_SENTINEL`] when any occurrence is
/// non-UTF-8 (`None`) or repeated occurrences disagree.
pub fn fold_codex_header_value<'a>(
    name: &str,
    current: Option<&'a str>,
    next: Option<&'a str>,
) -> &'a str {
    match (current, next) {
        (_, None) => INVALID_CODEX_HEADER_SENTINEL,
        (Some(INVALID_CODEX_HEADER_SENTINEL), _) => INVALID_CODEX_HEADER_SENTINEL,
        (None, Some(val)) => val,
        (Some(prev), Some(val)) if is_codex_bool_header(name) => {
            match (parse_codex_bool(prev), parse_codex_bool(val)) {
                (Some(a), Some(b)) if a == b => prev,
                _ => INVALID_CODEX_HEADER_SENTINEL,
            }
        }
        (Some(prev), Some(val)) if is_codex_percent_header(name) => {
            match (parse_finite_f64(prev), parse_finite_f64(val)) {
                (Some(a), Some(b)) if a == b => prev,
                _ => INVALID_CODEX_HEADER_SENTINEL,
            }
        }
        (Some(prev), Some(val)) if is_codex_u64_header(name) => {
            match (prev.trim().parse::<u64>(), val.trim().parse::<u64>()) {
                (Ok(a), Ok(b)) if a == b => prev,
                _ => INVALID_CODEX_HEADER_SENTINEL,
            }
        }
        (Some(prev), Some(val)) if prev.trim().eq_ignore_ascii_case(val.trim()) => prev,
        (Some(_), Some(_)) => INVALID_CODEX_HEADER_SENTINEL,
    }
}

impl ParsedWindowSlots {
    /// Parses and records one Codex quota slot (`primary` or `secondary`),
    /// returning `None` on malformed, unsupported, or duplicate windows. When
    /// `allow_empty_placeholder` is `true` (HTTP headers), Codex's empty-window
    /// placeholder (`used_percent == 0`, `window_minutes` absent or `0`, and no
    /// reset header) is skipped as absent.
    fn record_slot(
        &mut self,
        minutes: Option<u64>,
        used: f64,
        has_reset: bool,
        allow_empty_placeholder: bool,
    ) -> Option<()> {
        if !used.is_finite() || used < 0.0 {
            return None;
        }
        // Match OpenAI Codex CLI (`codex-api/src/rate_limits.rs`): on HTTP headers, a
        // slot with zero usage, zero or omitted window_minutes, and no reset represents
        // an absent secondary window; WebSocket payloads represent absent windows as
        // missing or `null`, so partial JSON objects must still fail closed.
        if allow_empty_placeholder && used == 0.0 && minutes.is_none_or(|m| m == 0) && !has_reset {
            return Some(());
        }
        let duplicate = match minutes? {
            300 => self.five_hour.replace(used).is_some(),
            10_080 => self.seven_day.replace(used).is_some(),
            _ => return None,
        };
        (!duplicate).then_some(())
    }
}

/// Classifies parsed main-limit windows (`5h` and `7d`).
///
/// `IncludedEstimated` requires both windows to be present and below `100.0`%.
/// `CreditsEstimated` triggers whenever both windows are valid OR a single
/// valid window (e.g., ChatGPT Pro 7d-only plans) is exhausted (`>= 100.0`%)
/// with available/unlimited credits and no malformed/unknown sibling slot.
fn classify_window_funding(
    slots: ParsedWindowSlots,
    credits_available: bool,
) -> Option<RequestFunding> {
    match (slots.five_hour, slots.seven_day) {
        (Some(five_hour), Some(seven_day)) => {
            if five_hour < 100.0 && seven_day < 100.0 {
                Some(RequestFunding::IncludedEstimated)
            } else {
                credits_available.then_some(RequestFunding::CreditsEstimated)
            }
        }
        (Some(used), None) | (None, Some(used)) => {
            (used >= 100.0 && credits_available).then_some(RequestFunding::CreditsEstimated)
        }
        (None, None) => None,
    }
}

/// Extracts [`RequestFunding`] from Codex `x-codex-*` header values using a
/// caller-supplied case-insensitive header lookup.
pub fn funding_from_codex_header_lookup<'a>(
    get: impl Fn(&str) -> Option<&'a str>,
) -> Option<RequestFunding> {
    let mut slots = ParsedWindowSlots::default();
    for window in ["primary", "secondary"] {
        let raw_minutes = get(&format!("x-codex-{window}-window-minutes"));
        let raw_used = get(&format!("x-codex-{window}-used-percent"));
        let raw_reset_at = get(&format!("x-codex-{window}-reset-at"));
        let raw_reset_after = get(&format!("x-codex-{window}-reset-after-seconds"));
        if raw_reset_at.is_some_and(|v| v == INVALID_CODEX_HEADER_SENTINEL)
            || raw_reset_after.is_some_and(|v| v == INVALID_CODEX_HEADER_SENTINEL)
        {
            return None;
        }
        let has_reset = raw_reset_at.is_some() || raw_reset_after.is_some();
        if raw_minutes.is_none() && raw_used.is_none() && !has_reset {
            continue;
        }
        let used = raw_used?.trim().parse::<f64>().ok()?;
        let minutes = match raw_minutes {
            None => None,
            Some(raw) => Some(raw.trim().parse::<u64>().ok()?),
        };
        slots.record_slot(minutes, used, has_reset, true)?;
    }
    let parse_optional_bool = |name| -> Option<Option<bool>> {
        match get(name) {
            None => Some(None),
            Some(value) => parse_codex_bool(value).map(Some),
        }
    };
    let limit_reached = parse_optional_bool("x-codex-credits-limit-reached")?.unwrap_or(false);
    let has_credits = parse_optional_bool("x-codex-credits-has-credits")?.unwrap_or(false);
    let unlimited = parse_optional_bool("x-codex-credits-unlimited")?.unwrap_or(false);
    let credits_available = !limit_reached && (has_credits || unlimited);
    classify_window_funding(slots, credits_available)
}

/// Extracts [`RequestFunding`] from a sanitized [`crate::HeaderSnapshot`] when
/// `x-codex-*` headers are present.
pub fn funding_from_header_snapshot(headers: &crate::HeaderSnapshot) -> Option<RequestFunding> {
    if !headers
        .provider_headers
        .keys()
        .any(|key| key.starts_with("x-codex-"))
    {
        return None;
    }
    funding_from_codex_header_lookup(|name| headers.provider_headers.get(name).map(String::as_str))
}

/// Returns whether a `codex.rate_limits` frame belongs to the main `codex`
/// meter family rather than an auxiliary limit family (`codex_bengalfox`, `premium`, etc.).
pub fn is_main_codex_quota_frame(value: &Value) -> bool {
    ["metered_limit_name", "limit_name", "limit_id"]
        .into_iter()
        .all(|key| {
            value
                .get(key)
                .and_then(Value::as_str)
                .is_none_or(|family| family.eq_ignore_ascii_case("codex"))
        })
}

/// Extracts [`RequestFunding`] from a parsed `codex.rate_limits` WebSocket frame.
///
/// Returns `None` when the frame is not a main-family `codex.rate_limits` event
/// so callers ignore unrelated or supplemental-meter frames without clobbering
/// earlier funding state. Returns `Some(funding)` when the frame belongs to the
/// main `codex` meter family.
pub fn codex_ws_frame_funding(value: &Value) -> Option<Option<RequestFunding>> {
    if value.get("type").and_then(Value::as_str) != Some("codex.rate_limits")
        || !is_main_codex_quota_frame(value)
    {
        return None;
    }
    let funding = (|| {
        let limits = value
            .get("rate_limits")
            .filter(|limits| limits.is_object())
            .unwrap_or(value);
        let mut slots = ParsedWindowSlots::default();
        for window in ["primary", "secondary"] {
            let meter = match limits.get(window) {
                None | Some(Value::Null) => continue,
                Some(slot) => slot.as_object()?,
            };
            let used = meter.get("used_percent").and_then(Value::as_f64)?;
            let minutes = match meter.get("window_minutes") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_u64()?),
            };
            slots.record_slot(minutes, used, false, false)?;
        }
        let credits = match value.get("credits") {
            None | Some(Value::Null) => None,
            Some(c) => Some(c.as_object()?),
        };
        let optional_bool_flag = |field: &str| -> Option<Option<bool>> {
            match credits.and_then(|c| c.get(field)) {
                None | Some(Value::Null) => Some(None),
                Some(v) => v.as_bool().map(Some),
            }
        };
        let credits_depleted = value.get("rate_limit_reached_type").and_then(Value::as_str)
            == Some("workspace_member_credits_depleted");
        let limit_reached =
            credits_depleted || optional_bool_flag("overage_limit_reached")?.unwrap_or(false);
        let has_credits = optional_bool_flag("has_credits")?.unwrap_or(false);
        let unlimited = optional_bool_flag("unlimited")?.unwrap_or(false);
        let credits_available = !limit_reached && (has_credits || unlimited);
        classify_window_funding(slots, credits_available)
    })();
    Some(funding)
}

/// A stored funding value outside the supported vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseRequestFundingError;

impl fmt::Display for ParseRequestFundingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid request funding estimate")
    }
}
impl std::error::Error for ParseRequestFundingError {}

impl FromStr for RequestFunding {
    type Err = ParseRequestFundingError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "included_estimated" => Ok(Self::IncludedEstimated),
            "credits_estimated" => Ok(Self::CreditsEstimated),
            _ => Err(ParseRequestFundingError),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_stored_values_fail_closed_and_legacy_rows_remain_unknown() {
        for invalid in ["credits", "included", "unknown", "", "CREDITS_ESTIMATED"] {
            assert!(invalid.parse::<RequestFunding>().is_err());
        }
        let legacy: crate::RequestEvent =
            serde_json::from_str(r#"{"status":200,"duration_ms":0}"#).unwrap();
        assert_eq!(legacy.funding, None);
        for funding in [
            RequestFunding::IncludedEstimated,
            RequestFunding::CreditsEstimated,
        ] {
            let event = crate::RequestEvent {
                funding: Some(funding),
                ..Default::default()
            };
            let restored: crate::RequestEvent =
                serde_json::from_value(serde_json::to_value(event).unwrap()).unwrap();
            assert_eq!(restored.funding, Some(funding));
            assert_eq!(funding.as_str().parse(), Ok(funding));
        }
    }

    #[test]
    fn codex_header_snapshot_and_ws_frame_extract_funding_accurately() {
        let mut snapshot = crate::HeaderSnapshot::default();
        assert_eq!(funding_from_header_snapshot(&snapshot), None);

        snapshot.provider_headers.insert(
            "x-codex-primary-window-minutes".to_owned(),
            "300".to_owned(),
        );
        snapshot
            .provider_headers
            .insert("x-codex-primary-used-percent".to_owned(), "12.5".to_owned());
        snapshot.provider_headers.insert(
            "x-codex-secondary-window-minutes".to_owned(),
            "10080".to_owned(),
        );
        snapshot
            .provider_headers
            .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
        snapshot
            .provider_headers
            .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
        assert_eq!(
            funding_from_header_snapshot(&snapshot),
            Some(RequestFunding::IncludedEstimated)
        );

        snapshot
            .provider_headers
            .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
        assert_eq!(
            funding_from_header_snapshot(&snapshot),
            Some(RequestFunding::CreditsEstimated)
        );

        snapshot.provider_headers.insert(
            "x-codex-credits-limit-reached".to_owned(),
            "true".to_owned(),
        );
        assert_eq!(funding_from_header_snapshot(&snapshot), None);

        let mut ws_frame = json!({
            "type": "codex.rate_limits",
            "rate_limits": {
                "primary": {"used_percent": 12.5, "window_minutes": 300},
                "secondary": {"used_percent": 50, "window_minutes": 10080}
            },
            "credits": {"has_credits": true, "unlimited": false}
        });
        assert_eq!(
            codex_ws_frame_funding(&ws_frame),
            Some(Some(RequestFunding::IncludedEstimated))
        );

        ws_frame["rate_limits"]["primary"]["used_percent"] = json!(100);
        assert_eq!(
            codex_ws_frame_funding(&ws_frame),
            Some(Some(RequestFunding::CreditsEstimated))
        );

        ws_frame["rate_limit_reached_type"] = json!("workspace_member_credits_depleted");
        assert_eq!(codex_ws_frame_funding(&ws_frame), Some(None));

        ws_frame["rate_limit_reached_type"] = Value::Null;
        ws_frame["limit_id"] = json!("codex_bengalfox");
        assert_eq!(codex_ws_frame_funding(&ws_frame), None);

        let missing_secondary = json!({
            "type": "codex.rate_limits",
            "rate_limits": {
                "primary": {"used_percent": 10, "window_minutes": 300},
                "secondary": null
            },
            "credits": {"has_credits": true}
        });
        assert_eq!(codex_ws_frame_funding(&missing_secondary), Some(None));

        let non_quota = json!({"type": "response.completed"});
        assert_eq!(codex_ws_frame_funding(&non_quota), None);
    }

    #[test]
    fn single_exhausted_window_estimates_credits_and_malformed_sibling_fails_closed() {
        // Pro plan (7d-only window, secondary absent): <100% remains None, >=100% with credits
        // (has_credits or unlimited) estimates CreditsEstimated, limit_reached/no-credits -> None.
        let header_cases = [
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "45"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                None,
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                Some(RequestFunding::CreditsEstimated),
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-credits-unlimited", "true"),
                ],
                Some(RequestFunding::CreditsEstimated),
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-credits-has-credits", "false"),
                ],
                None,
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-credits-has-credits", "true"),
                    ("x-codex-credits-limit-reached", "true"),
                ],
                None,
            ),
            // 5h-only window (secondary absent)
            (
                vec![
                    ("x-codex-primary-window-minutes", "300"),
                    ("x-codex-primary-used-percent", "45"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                None,
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "300"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                Some(RequestFunding::CreditsEstimated),
            ),
            // Exhausted 7d in secondary when primary is absent
            (
                vec![
                    ("x-codex-secondary-window-minutes", "10080"),
                    ("x-codex-secondary-used-percent", "100"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                Some(RequestFunding::CreditsEstimated),
            ),
            // Fail closed: duplicate window duration
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-secondary-window-minutes", "10080"),
                    ("x-codex-secondary-used-percent", "20"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                None,
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "300"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-secondary-window-minutes", "300"),
                    ("x-codex-secondary-used-percent", "20"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                None,
            ),
            // Fail closed: exhausted primary + unknown/malformed/partial sibling
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-secondary-window-minutes", "60"),
                    ("x-codex-secondary-used-percent", "10"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                None,
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-secondary-window-minutes", "300"),
                    ("x-codex-secondary-used-percent", "-1"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                None,
            ),
            (
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-secondary-window-minutes", "300"),
                    ("x-codex-credits-has-credits", "true"),
                ],
                None,
            ),
        ];
        for (pairs, expected) in header_cases {
            let mut snapshot = crate::HeaderSnapshot::default();
            for (k, v) in &pairs {
                snapshot
                    .provider_headers
                    .insert((*k).to_owned(), (*v).to_owned());
            }
            assert_eq!(
                funding_from_header_snapshot(&snapshot),
                expected,
                "headers={pairs:?}"
            );
        }

        // Mirror WebSocket `codex.rate_limits` checks:
        assert_eq!(
            codex_ws_frame_funding(&json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 45, "window_minutes": 10080},
                    "secondary": null
                },
                "credits": {"has_credits": true}
            })),
            Some(None)
        );
        assert_eq!(
            codex_ws_frame_funding(&json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": null
                },
                "credits": {"has_credits": true, "unlimited": false}
            })),
            Some(Some(RequestFunding::CreditsEstimated))
        );
        assert_eq!(
            codex_ws_frame_funding(&json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080}
                },
                "credits": {"has_credits": false, "unlimited": true}
            })),
            Some(Some(RequestFunding::CreditsEstimated))
        );
        assert_eq!(
            codex_ws_frame_funding(&json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 300},
                    "secondary": null
                },
                "credits": {"has_credits": true}
            })),
            Some(Some(RequestFunding::CreditsEstimated))
        );
        for invalid_ws in [
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": null
                },
                "credits": {"has_credits": true, "overage_limit_reached": true}
            }),
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": {"used_percent": 10, "window_minutes": 10080}
                },
                "credits": {"has_credits": true}
            }),
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": {"used_percent": 10, "window_minutes": 60}
                },
                "credits": {"has_credits": true}
            }),
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": "corrupt"
                },
                "credits": {"has_credits": true}
            }),
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": {"reset_at": 1_900_000_000u64}
                },
                "credits": {"has_credits": true}
            }),
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": {"used_percent": 0, "window_minutes": 0, "reset_at": 1_900_000_000u64}
                },
                "credits": {"has_credits": true}
            }),
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": {"used_percent": 5, "window_minutes": 0}
                },
                "credits": {"has_credits": true}
            }),
        ] {
            assert_eq!(
                codex_ws_frame_funding(&invalid_ws),
                Some(None),
                "ws={invalid_ws}"
            );
        }

        // Official Codex empty-window placeholder (used_percent == 0, window_minutes == 0 or absent, no reset)
        // must be treated as absent in both HTTP headers and WS frames.
        for empty_http in [
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-window-minutes", "0"),
                ("x-codex-secondary-used-percent", "0"),
                ("x-codex-credits-has-credits", "true"),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-used-percent", "0"),
                ("x-codex-credits-has-credits", "true"),
            ],
            vec![
                ("x-codex-primary-window-minutes", " 10080 "),
                ("x-codex-primary-used-percent", " 100 "),
                ("x-codex-credits-has-credits", " true "),
            ],
        ] {
            let mut snapshot = crate::HeaderSnapshot::default();
            for (k, v) in &empty_http {
                snapshot
                    .provider_headers
                    .insert((*k).to_owned(), (*v).to_owned());
            }
            assert_eq!(
                funding_from_header_snapshot(&snapshot),
                Some(RequestFunding::CreditsEstimated),
                "empty_http={empty_http:?}"
            );
        }

        // Real 0% 5h window with valid 7d window remains IncludedEstimated.
        let mut real_zero_dual = crate::HeaderSnapshot::default();
        for (k, v) in [
            ("x-codex-primary-window-minutes", "300"),
            ("x-codex-primary-used-percent", "0"),
            ("x-codex-secondary-window-minutes", "10080"),
            ("x-codex-secondary-used-percent", "50"),
        ] {
            real_zero_dual
                .provider_headers
                .insert(k.to_owned(), v.to_owned());
        }
        assert_eq!(
            funding_from_header_snapshot(&real_zero_dual),
            Some(RequestFunding::IncludedEstimated)
        );

        // Reset-only or non-empty zero-duration siblings MUST fail closed (`None`).
        for fail_closed_http in [
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-reset-at", "1900000000"),
                ("x-codex-credits-has-credits", "true"),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-reset-after-seconds", "18000"),
                ("x-codex-credits-has-credits", "true"),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-window-minutes", "0"),
                ("x-codex-credits-has-credits", "true"),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-window-minutes", "0"),
                ("x-codex-secondary-used-percent", "0"),
                ("x-codex-secondary-reset-at", "1900000000"),
                ("x-codex-credits-has-credits", "true"),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-window-minutes", "0"),
                ("x-codex-secondary-used-percent", "5"),
                ("x-codex-credits-has-credits", "true"),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-window-minutes", "60"),
                ("x-codex-secondary-used-percent", "0"),
                ("x-codex-credits-has-credits", "true"),
            ],
        ] {
            let mut snapshot = crate::HeaderSnapshot::default();
            for (k, v) in &fail_closed_http {
                snapshot
                    .provider_headers
                    .insert((*k).to_owned(), (*v).to_owned());
            }
            assert_eq!(
                funding_from_header_snapshot(&snapshot),
                None,
                "fail_closed_http={fail_closed_http:?}"
            );
        }

        // WebSocket payloads represent absent windows solely as missing or `null`
        // slots, so partial or zero-duration sibling objects must fail closed.
        for fail_closed_ws in [
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": {"used_percent": 0, "window_minutes": 0}
                },
                "credits": {"has_credits": true}
            }),
            json!({
                "type": "codex.rate_limits",
                "rate_limits": {
                    "primary": {"used_percent": 100, "window_minutes": 10080},
                    "secondary": {"used_percent": 0}
                },
                "credits": {"has_credits": true}
            }),
        ] {
            assert_eq!(
                codex_ws_frame_funding(&fail_closed_ws),
                Some(None),
                "fail_closed_ws={fail_closed_ws}"
            );
        }

        // Corrupted or ambiguous credit flags and sentinels must fail closed rather
        // than defaulting `!limit_reached` to `true`.
        for invalid_credit_headers in [
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-credits-has-credits", "true"),
                (
                    "x-codex-credits-limit-reached",
                    INVALID_CODEX_HEADER_SENTINEL,
                ),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-credits-has-credits", "true"),
                ("x-codex-credits-limit-reached", "maybe"),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "20"),
                ("x-codex-credits-has-credits", INVALID_CODEX_HEADER_SENTINEL),
            ],
            vec![
                ("x-codex-primary-window-minutes", "10080"),
                ("x-codex-primary-used-percent", "100"),
                ("x-codex-secondary-used-percent", "0"),
                ("x-codex-secondary-reset-at", INVALID_CODEX_HEADER_SENTINEL),
                ("x-codex-credits-has-credits", "true"),
            ],
        ] {
            let mut snapshot = crate::HeaderSnapshot::default();
            for (k, v) in &invalid_credit_headers {
                snapshot
                    .provider_headers
                    .insert((*k).to_owned(), (*v).to_owned());
            }
            assert_eq!(
                funding_from_header_snapshot(&snapshot),
                None,
                "invalid_credit_headers={invalid_credit_headers:?}"
            );
        }
    }
}
