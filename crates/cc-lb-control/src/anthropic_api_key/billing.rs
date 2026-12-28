//! Classification of a terminal provider response as a billing stop.

use serde::{Deserialize, Serialize};

/// Why a provider stopped serving an upstream for billing reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingStopKind {
    /// Anthropic 402: payment problem.
    BillingError,
    /// Anthropic 400 `invalid_request_error` mentioning the credit balance.
    CreditsExhausted,
    /// Anthropic 400 for a self-set spend limit.
    SpendLimit,
    /// Anthropic 429 `rate_limit_error` for the tier's monthly spend cap.
    TierSpendCap,
    OpenaiCreditBalanceExhausted,
    OpenaiOrganizationSpendLimitExceeded,
    OpenaiProjectSpendLimitExceeded,
    OpenaiOrganizationUsageLimitExceeded,
    OpenaiApiKeySpendLimitExceeded,
    OpenaiInsufficientQuota,
    GeminiBillingDisabled,
    GeminiPaymentRequired,
    GeminiFailedPrecondition,
    XaiSpendingLimit,
    XaiZeroRpm,
    /// Muse 402 `billing_error` / `billing_not_configured`.
    MuseBillingError,
}

impl BillingStopKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BillingError => "billing_error",
            Self::CreditsExhausted => "credits_exhausted",
            Self::SpendLimit => "spend_limit",
            Self::TierSpendCap => "tier_spend_cap",
            Self::OpenaiCreditBalanceExhausted => "openai_credit_balance_exhausted",
            Self::OpenaiOrganizationSpendLimitExceeded => {
                "openai_organization_spend_limit_exceeded"
            }
            Self::OpenaiProjectSpendLimitExceeded => "openai_project_spend_limit_exceeded",
            Self::OpenaiOrganizationUsageLimitExceeded => {
                "openai_organization_usage_limit_exceeded"
            }
            Self::OpenaiApiKeySpendLimitExceeded => "openai_api_key_spend_limit_exceeded",
            Self::OpenaiInsufficientQuota => "openai_insufficient_quota",
            Self::GeminiBillingDisabled => "gemini_billing_disabled",
            Self::GeminiPaymentRequired => "gemini_payment_required",
            Self::GeminiFailedPrecondition => "gemini_failed_precondition",
            Self::XaiSpendingLimit => "xai_spending_limit",
            Self::XaiZeroRpm => "xai_zero_rpm",
            Self::MuseBillingError => "muse_billing_error",
        }
    }
}

/// Maps a proxied request's final status and provider error fields to a billing stop.
/// Vertex records do not treat generic `FAILED_PRECONDITION` as billing.
///
/// This is the diagnostic (display) classifier. Routing exclusion reuses it
/// for Gemini payment-required and xAI spending-limit stops through
/// `crate::api_key_stop::classify`, which applies stricter Anthropic
/// envelope/prefix matching and never stops on Gemini `FAILED_PRECONDITION`
/// or xAI zero-RPM.
pub fn classify_billing_stop(
    kind: cc_lb_storage_api::UpstreamKind,
    status: u16,
    error_type: Option<&str>,
    error_code: Option<&str>,
    message: Option<&str>,
) -> Option<BillingStopKind> {
    if matches!(
        kind,
        cc_lb_storage_api::UpstreamKind::VertexApiKey
            | cc_lb_storage_api::UpstreamKind::VertexCredential
    ) && (error_type.is_some_and(|value| value.eq_ignore_ascii_case("failed_precondition"))
        || error_code.is_some_and(|value| value.eq_ignore_ascii_case("failed_precondition")))
    {
        return None;
    }
    match kind.provider() {
        cc_lb_storage_api::Provider::Anthropic => classify_anthropic(status, error_type, message),
        cc_lb_storage_api::Provider::Openai => {
            if status != 429 || error_type != Some("insufficient_quota") {
                return None;
            }
            match error_code {
                Some("credit_balance_exhausted") => {
                    Some(BillingStopKind::OpenaiCreditBalanceExhausted)
                }
                Some("organization_spend_limit_exceeded") => {
                    Some(BillingStopKind::OpenaiOrganizationSpendLimitExceeded)
                }
                Some("project_spend_limit_exceeded") => {
                    Some(BillingStopKind::OpenaiProjectSpendLimitExceeded)
                }
                Some("organization_usage_limit_exceeded") => {
                    Some(BillingStopKind::OpenaiOrganizationUsageLimitExceeded)
                }
                _ => None,
            }
        }
        cc_lb_storage_api::Provider::Gemini => {
            let is_payment_required = error_type
                .is_some_and(|token| token.eq_ignore_ascii_case("payment_required"))
                || error_code.is_some_and(|token| token.eq_ignore_ascii_case("payment_required"));
            let is_failed_precondition = error_type
                .is_some_and(|token| token.eq_ignore_ascii_case("failed_precondition"))
                || error_code
                    .is_some_and(|token| token.eq_ignore_ascii_case("failed_precondition"));
            match status {
                402 if is_payment_required => Some(BillingStopKind::GeminiPaymentRequired),
                400 if is_failed_precondition => Some(BillingStopKind::GeminiFailedPrecondition),
                _ => None,
            }
        }
        cc_lb_storage_api::Provider::Xai => {
            let is_spending_limit =
                cc_lb_provider_xai::error::is_xai_spending_limit_code(error_code)
                    || cc_lb_provider_xai::error::is_xai_spending_limit_code(error_type);
            let is_zero_rpm =
                message.is_some_and(cc_lb_provider_xai::error::xai_error_has_zero_rpm);
            match status {
                403 if is_spending_limit => Some(BillingStopKind::XaiSpendingLimit),
                429 if is_zero_rpm => Some(BillingStopKind::XaiZeroRpm),
                _ => None,
            }
        }
        cc_lb_storage_api::Provider::Muse => http::StatusCode::from_u16(status)
            .is_ok_and(|status| {
                cc_lb_provider_muse::error::is_muse_billing_error(status, error_type, error_code)
            })
            .then_some(BillingStopKind::MuseBillingError),
    }
}

fn classify_anthropic(
    status: u16,
    error_type: Option<&str>,
    message: Option<&str>,
) -> Option<BillingStopKind> {
    let message = message.unwrap_or_default();
    match status {
        402 => Some(BillingStopKind::BillingError),
        400 if error_type == Some("invalid_request_error")
            && contains_ignore_ascii_case(message, "credit balance") =>
        {
            Some(BillingStopKind::CreditsExhausted)
        }
        400 if contains_ignore_ascii_case(message, "reached your specified")
            && contains_ignore_ascii_case(message, "API usage limits") =>
        {
            Some(BillingStopKind::SpendLimit)
        }
        429 if error_type == Some("rate_limit_error")
            && contains_ignore_ascii_case(message, "You have reached your API usage limits") =>
        {
            Some(BillingStopKind::TierSpendCap)
        }
        _ => None,
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    needle.is_empty()
        || haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_each_billing_stop() {
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
                402,
                None,
                None,
                None,
            ),
            Some(BillingStopKind::BillingError)
        );
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
                400,
                Some("invalid_request_error"),
                None,
                Some("Your credit balance is too low to access the Anthropic API."),
            ),
            Some(BillingStopKind::CreditsExhausted)
        );
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
                400,
                Some("invalid_request_error"),
                None,
                Some("You have reached your specified API usage limits."),
            ),
            Some(BillingStopKind::SpendLimit)
        );
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
                429,
                Some("rate_limit_error"),
                None,
                Some("You have reached your API usage limits for this month."),
            ),
            Some(BillingStopKind::TierSpendCap)
        );
    }

    #[test]
    fn classifies_openai_documented_codes() {
        let cases = [
            (
                "credit_balance_exhausted",
                BillingStopKind::OpenaiCreditBalanceExhausted,
            ),
            (
                "organization_spend_limit_exceeded",
                BillingStopKind::OpenaiOrganizationSpendLimitExceeded,
            ),
            (
                "project_spend_limit_exceeded",
                BillingStopKind::OpenaiProjectSpendLimitExceeded,
            ),
            (
                "organization_usage_limit_exceeded",
                BillingStopKind::OpenaiOrganizationUsageLimitExceeded,
            ),
        ];
        for (code, expected) in cases {
            assert_eq!(
                classify_billing_stop(
                    cc_lb_storage_api::UpstreamKind::OpenaiApiKey,
                    429,
                    Some("insufficient_quota"),
                    Some(code),
                    Some("provider message"),
                ),
                Some(expected),
                "{code}"
            );
        }
    }

    #[test]
    fn classifies_gemini_billing_tokens_case_insensitively() {
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::GeminiApiKey,
                402,
                Some("PAYMENT_REQUIRED"),
                None,
                None,
            ),
            Some(BillingStopKind::GeminiPaymentRequired)
        );
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::GeminiApiKey,
                400,
                Some("FAILED_PRECONDITION"),
                None,
                None,
            ),
            Some(BillingStopKind::GeminiFailedPrecondition)
        );
    }

    #[test]
    fn ignores_unrelated_failures() {
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
                400,
                Some("invalid_request_error"),
                None,
                Some("bad model"),
            ),
            None
        );
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::OpenaiApiKey,
                429,
                Some("rate_limit_error"),
                Some("rate_limit_exceeded"),
                Some("slow down"),
            ),
            None
        );
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::OpenaiApiKey,
                429,
                Some("insufficient_quota"),
                None,
                Some("quota"),
            ),
            None
        );
        for token in ["rate_limit_exceeded", "quota_exceeded", "too_many_requests"] {
            assert_eq!(
                classify_billing_stop(
                    cc_lb_storage_api::UpstreamKind::GeminiApiKey,
                    429,
                    Some(token),
                    None,
                    Some("quota"),
                ),
                None,
                "{token}"
            );
        }
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
                500,
                None,
                None,
                Some("credit balance"),
            ),
            None
        );
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::AnthropicApiKey,
                200,
                None,
                None,
                None,
            ),
            None
        );
    }
    #[test]
    fn qa_err_4_vertex_failed_precondition_is_not_a_billing_stop() {
        assert_eq!(
            classify_billing_stop(
                cc_lb_storage_api::UpstreamKind::VertexCredential,
                400,
                Some("FAILED_PRECONDITION"),
                None,
                Some("precondition failed"),
            ),
            None
        );
    }

    #[test]
    fn classifies_xai_spending_limit_and_zero_rpm_billing_stops() {
        for kind in [
            cc_lb_storage_api::UpstreamKind::XaiApiKey,
            cc_lb_storage_api::UpstreamKind::XaiOauth,
        ] {
            assert_eq!(
                classify_billing_stop(
                    kind,
                    403,
                    None,
                    Some("spending-limit"),
                    Some("Team spending limit reached"),
                ),
                Some(BillingStopKind::XaiSpendingLimit)
            );
            assert_eq!(
                classify_billing_stop(
                    kind,
                    403,
                    Some("personal-team-blocked:spending-limit"),
                    None,
                    None,
                ),
                Some(BillingStopKind::XaiSpendingLimit)
            );
            assert_eq!(
                classify_billing_stop(
                    kind,
                    429,
                    None,
                    None,
                    Some("Too many requests\nRequests per Minute (actual/limit): 0 / 0"),
                ),
                Some(BillingStopKind::XaiZeroRpm)
            );
            assert_eq!(
                classify_billing_stop(kind, 429, None, None, Some("Rate limit reached: 60 rpm")),
                None
            );
        }
    }
}
