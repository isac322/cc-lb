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

/// Extracts [`RequestFunding`] from Codex `x-codex-*` header values using a
/// caller-supplied case-insensitive header lookup.
pub fn funding_from_codex_header_lookup<'a>(
    get: impl Fn(&str) -> Option<&'a str>,
) -> Option<RequestFunding> {
    let mut five_hour = None;
    let mut seven_day = None;
    for window in ["primary", "secondary"] {
        let minutes = get(&format!("x-codex-{window}-window-minutes"))?
            .parse::<u64>()
            .ok()?;
        let used = get(&format!("x-codex-{window}-used-percent"))?
            .parse::<f64>()
            .ok()?;
        if !used.is_finite() || used < 0.0 {
            return None;
        }
        match minutes {
            300 => five_hour = Some(used),
            10_080 => seven_day = Some(used),
            _ => return None,
        }
    }
    let (Some(five_hour), Some(seven_day)) = (five_hour, seven_day) else {
        return None;
    };
    if five_hour < 100.0 && seven_day < 100.0 {
        return Some(RequestFunding::IncludedEstimated);
    }
    let flag =
        |name| get(name).is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1");
    (!flag("x-codex-credits-limit-reached")
        && (flag("x-codex-credits-has-credits") || flag("x-codex-credits-unlimited")))
    .then_some(RequestFunding::CreditsEstimated)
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
        let mut five_hour = None;
        let mut seven_day = None;
        for window in ["primary", "secondary"] {
            let meter = limits.get(window).and_then(Value::as_object)?;
            let minutes = meter.get("window_minutes").and_then(Value::as_u64)?;
            let used = meter.get("used_percent").and_then(Value::as_f64)?;
            if !used.is_finite() || used < 0.0 {
                return None;
            }
            match minutes {
                300 => five_hour = Some(used),
                10_080 => seven_day = Some(used),
                _ => return None,
            }
        }
        let (Some(five_hour), Some(seven_day)) = (five_hour, seven_day) else {
            return None;
        };
        if five_hour < 100.0 && seven_day < 100.0 {
            return Some(RequestFunding::IncludedEstimated);
        }
        let credits = value.get("credits").and_then(Value::as_object);
        let bool_flag = |field: &str| {
            credits
                .and_then(|c| c.get(field))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let credits_depleted = value.get("rate_limit_reached_type").and_then(Value::as_str)
            == Some("workspace_member_credits_depleted");
        let limit_reached = credits_depleted || bool_flag("overage_limit_reached");
        let has_credits = bool_flag("has_credits");
        let unlimited = bool_flag("unlimited");
        (!limit_reached && (has_credits || unlimited)).then_some(RequestFunding::CreditsEstimated)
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
}
