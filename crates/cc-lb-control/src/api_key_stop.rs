//! Classification of terminal API-key upstream responses that prove the
//! credential cannot currently serve traffic.
//!
//! Only explicit provider evidence qualifies: a documented invalid-key error
//! or a documented billing/spend stop. Ordinary 4xx responses (malformed
//! requests, generic 401/403, CORS or referrer blocks, rate limits, generic
//! `FAILED_PRECONDITION`) never classify, because they say nothing durable
//! about the key itself.
//!
//! Billing stops apply to stored API-key upstreams and workload identity:
//! minting a new credential does not replenish the provider account. A billing
//! stop is temporary and only a leased recovery probe can verify recovery.
//! Invalid-key stops apply only to stored secrets, never to minted credentials.

use cc_lb_storage_api::{
    ApiKeyStopReason, CredentialKind, CredentialMode, UpstreamKind, UpstreamRecord,
    UpstreamRequestOutcome,
};
use http::StatusCode;
use serde_json::Value;

use crate::anthropic_api_key::billing::{BillingStopKind, classify_billing_stop};

/// Exact message prefixes Anthropic emits for API-key stops. Anchoring to the
/// start keeps provider messages that echo request text (for example a
/// validation error quoting a prompt that mentions a credit balance) out.
const ANTHROPIC_INVALID_KEY_PREFIX: &str = "invalid x-api-key";
const ANTHROPIC_CREDIT_BALANCE_PREFIX: &str =
    "Your credit balance is too low to access the Anthropic API";
const ANTHROPIC_SPEND_LIMIT_PREFIX: &str = "You have reached your specified API usage limits";
const ANTHROPIC_WORKSPACE_LIMIT_PREFIX: &str =
    "You have reached your specified workspace API usage limits";
const ANTHROPIC_TIER_CAP_PREFIX: &str = "You have reached your API usage limits";

/// OpenAI 429 `error.code` values that document a credit, spend, or usage stop.
/// <https://developers.openai.com/api/docs/guides/error-codes>
const OPENAI_BILLING_CODES: [&str; 6] = [
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "api_key_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    "insufficient_quota",
];

/// OpenAI 429 `error.code` values that are ordinary rate limiting.
const OPENAI_RATE_CODES: [&str; 2] = ["rate_limit_exceeded", "slow_down"];

const GOOGLE_ERROR_INFO_TYPE: &str = "type.googleapis.com/google.rpc.ErrorInfo";

/// Provider evidence that passed the strict routing exclusion classifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiKeyStopEvidence {
    Invalid,
    Billing(BillingStopKind),
}

impl ApiKeyStopEvidence {
    pub const fn reason(self) -> ApiKeyStopReason {
        match self {
            Self::Invalid => ApiKeyStopReason::Invalid,
            Self::Billing(_) => ApiKeyStopReason::Billing,
        }
    }
}

/// Whether this credential mode can be stopped for the given provider evidence.
pub fn stop_applies(upstream: &UpstreamRecord, reason: ApiKeyStopReason) -> bool {
    match upstream.credential_mode {
        CredentialMode::StoredSecret => upstream.kind.credential_kind() == CredentialKind::ApiKey,
        CredentialMode::Wif => reason == ApiKeyStopReason::Billing && upstream.kind.supports_wif(),
        CredentialMode::Oauth => false,
    }
}

/// Meta key counting how often a Muse billing stop was lifted for a trial
/// client request without a success being known.
pub fn muse_half_open_meta_key(upstream_id: uuid::Uuid) -> String {
    format!("muse_billing_half_open:{upstream_id}")
}

/// Whether evidence from a spec revision still applies to this upstream.
/// Billing evidence survives non-identity changes; invalid-key evidence is
/// tied to the exact revision.
pub fn stop_matches_revision(
    upstream: &UpstreamRecord,
    reason: ApiKeyStopReason,
    observed_revision: u64,
) -> bool {
    observed_revision == upstream.revision
        || (reason == ApiKeyStopReason::Billing
            && upstream.billing_identity_revision != 0
            && (upstream.billing_identity_revision..upstream.revision).contains(&observed_revision))
}

/// Classifies a response and discards reasons that do not apply to the upstream.
pub fn classify_for_upstream(
    upstream: &UpstreamRecord,
    status: u16,
    body: &[u8],
) -> Option<ApiKeyStopEvidence> {
    let possible_reason = if status == 401 {
        ApiKeyStopReason::Invalid
    } else {
        ApiKeyStopReason::Billing
    };
    if !stop_applies(upstream, possible_reason) {
        return None;
    }
    classify(upstream.kind, status, body).filter(|stop| stop_applies(upstream, stop.reason()))
}

/// Classifies an already parsed response under the same credential-mode policy.
pub fn classify_value_for_upstream(
    upstream: &UpstreamRecord,
    status: u16,
    value: &Value,
) -> Option<ApiKeyStopEvidence> {
    classify_value(upstream.kind, status, value)
        .filter(|stop| stop_applies(upstream, stop.reason()))
}

/// Classifies a terminal non-success response from an API-key upstream.
///
/// Returns `None` for OAuth upstreams, non-4xx statuses, non-JSON bodies, and
/// every response without explicit invalid-key or billing evidence.
pub fn classify(kind: UpstreamKind, status: u16, body: &[u8]) -> Option<ApiKeyStopEvidence> {
    if kind.credential_kind() != CredentialKind::ApiKey || !(400..500).contains(&status) {
        return None;
    }
    let value: Value = sonic_rs::from_slice(body).ok()?;
    classify_value(kind, status, &value)
}

/// Reuse an already parsed error, including Responses `response.failed` frames.
pub fn classify_value(
    kind: UpstreamKind,
    status: u16,
    value: &Value,
) -> Option<ApiKeyStopEvidence> {
    if kind.credential_kind() != CredentialKind::ApiKey || !(400..500).contains(&status) {
        return None;
    }
    let envelope = value
        .get("response")
        .filter(|response| response.get("error").is_some())
        .unwrap_or(value);
    let fields = ErrorFields::from_value(envelope);
    if is_invalid_key(kind, status, &fields) {
        return Some(ApiKeyStopEvidence::Invalid);
    }
    billing_kind(kind, status, &fields).map(ApiKeyStopEvidence::Billing)
}

/// Classifies a historical upstream outcome using only retained provider
/// fields. ErrorInfo details are not retained, so a generic 403 cannot
/// reconstruct a Gemini billing-disabled stop.
pub fn classify_recorded_billing(
    kind: UpstreamKind,
    outcome: &UpstreamRequestOutcome,
) -> Option<BillingStopKind> {
    if kind.credential_kind() != CredentialKind::ApiKey {
        return None;
    }
    let fields = ErrorFields {
        // A retained native Anthropic type and an anchored billing message
        // are the available legacy evidence; the outer envelope was dropped.
        typed_envelope: true,
        error_type: outcome.upstream_error_type.as_deref().map(str::trim),
        code: outcome.upstream_error_code.as_deref().map(str::trim),
        message: outcome.upstream_error_message.as_deref().map(str::trim),
        details: &[],
    };
    billing_kind(kind, outcome.status, &fields)
}

/// Provider error fields borrowed from either the nested
/// `{"error":{...}}` envelope or xAI's flat `{"code":..,"error":".."}` shape.
struct ErrorFields<'a> {
    /// Top-level `"type": "error"`, Anthropic's typed error envelope.
    typed_envelope: bool,
    error_type: Option<&'a str>,
    code: Option<&'a str>,
    message: Option<&'a str>,
    /// Google `error.details`, searched for `google.rpc.ErrorInfo` reasons.
    details: &'a [Value],
}

impl<'a> ErrorFields<'a> {
    fn from_value(value: &'a Value) -> Self {
        let non_empty = |field: Option<&'a Value>| {
            field
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let typed_envelope = value.get("type").and_then(|kind| kind.as_str()) == Some("error");
        match value.get("error").filter(|error| error.is_object()) {
            Some(error) => Self {
                typed_envelope,
                error_type: non_empty(error.get("type")).or_else(|| non_empty(error.get("status"))),
                code: non_empty(error.get("code")),
                message: non_empty(error.get("message")),
                details: error
                    .get("details")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            },
            None => Self {
                typed_envelope,
                error_type: None,
                code: non_empty(value.get("code")),
                message: non_empty(value.get("error")),
                details: &[],
            },
        }
    }

    /// Anthropic typed envelope with `error.type == error_type` whose message
    /// starts with `prefix`.
    fn is_anthropic(&self, error_type: &str, prefix: &str) -> bool {
        self.typed_envelope
            && self.error_type == Some(error_type)
            && self
                .message
                .is_some_and(|message| message.starts_with(prefix))
    }

    // Vertex uses CREDENTIALS_MISSING both when no credential arrived and
    // when this endpoint refused API-key authentication. Only the latter
    // establishes that this key cannot serve generation on this target.
    fn vertex_rejected_key(&self) -> bool {
        self.error_type == Some("UNAUTHENTICATED")
            && self.message.is_some_and(|message| {
                message.starts_with("API keys are not supported by this API.")
            })
            && self.details.iter().any(|detail| {
                let metadata = &detail["metadata"];
                detail["@type"] == GOOGLE_ERROR_INFO_TYPE
                    && detail["domain"] == "googleapis.com"
                    && detail["reason"] == "CREDENTIALS_MISSING"
                    && metadata["service"] == "aiplatform.googleapis.com"
                    && matches!(
                        metadata["method"].as_str(),
                        Some(
                            "google.cloud.aiplatform.v1.PredictionService.GenerateContent"
                            | "google.cloud.aiplatform.v1.PredictionService.StreamGenerateContent"
                            | "google.cloud.aiplatform.v1beta1.PredictionService.GenerateContent"
                            | "google.cloud.aiplatform.v1beta1.PredictionService.StreamGenerateContent"
                        )
                    )
            })
    }

    fn has_reason(&self, reason: &str) -> bool {
        self.details.iter().any(|detail| {
            detail.get("@type").and_then(|kind| kind.as_str()) == Some(GOOGLE_ERROR_INFO_TYPE)
                && detail.get("reason").and_then(|value| value.as_str()) == Some(reason)
        })
    }
}

fn is_invalid_key(kind: UpstreamKind, status: u16, fields: &ErrorFields<'_>) -> bool {
    match kind.provider() {
        // A 403 `client_attestation_denied` proves the key works for another
        // client, so only a 401 is evidence against the key.
        cc_lb_storage_api::Provider::Muse => StatusCode::from_u16(status).is_ok_and(|status| {
            cc_lb_provider_muse::error::is_muse_invalid_api_key(
                status,
                fields.error_type,
                fields.code,
            )
        }),
        // Anthropic documents revoked and expired keys as 401
        // `authentication_error` without a distinct message, and the same
        // status/type also covers CORS and cloud-credential failures, so only
        // the exact invalid-key message qualifies.
        cc_lb_storage_api::Provider::Anthropic => {
            status == 401
                && fields.is_anthropic("authentication_error", ANTHROPIC_INVALID_KEY_PREFIX)
        }
        cc_lb_storage_api::Provider::Openai => {
            status == 401 && fields.code == Some("invalid_api_key")
        }
        cc_lb_storage_api::Provider::Gemini => {
            (matches!(status, 400 | 401 | 403) && fields.has_reason("API_KEY_INVALID"))
                || (kind == UpstreamKind::VertexApiKey
                    && status == 401
                    && fields.vertex_rejected_key())
        }
        cc_lb_storage_api::Provider::Xai => StatusCode::from_u16(status).is_ok_and(|status| {
            cc_lb_provider_xai::error::is_xai_invalid_api_key_fields(
                status,
                fields.code,
                fields.message,
            )
        }),
    }
}

fn billing_kind(
    kind: UpstreamKind,
    status: u16,
    fields: &ErrorFields<'_>,
) -> Option<BillingStopKind> {
    match kind.provider() {
        cc_lb_storage_api::Provider::Anthropic => match status {
            // The matching prefix is authoritative. Text that follows it
            // cannot reinterpret a spend stop as a credit-balance stop.
            400 if fields
                .is_anthropic("invalid_request_error", ANTHROPIC_CREDIT_BALANCE_PREFIX) =>
            {
                Some(BillingStopKind::CreditsExhausted)
            }
            400 if fields.is_anthropic("invalid_request_error", ANTHROPIC_SPEND_LIMIT_PREFIX)
                || fields
                    .is_anthropic("invalid_request_error", ANTHROPIC_WORKSPACE_LIMIT_PREFIX) =>
            {
                Some(BillingStopKind::SpendLimit)
            }
            402 if fields.typed_envelope && fields.error_type == Some("billing_error") => {
                Some(BillingStopKind::BillingError)
            }
            429 if fields.is_anthropic("rate_limit_error", ANTHROPIC_TIER_CAP_PREFIX) => {
                Some(BillingStopKind::TierSpendCap)
            }
            _ => None,
        },
        cc_lb_storage_api::Provider::Openai => {
            let explicit_code = fields
                .code
                .is_some_and(|code| OPENAI_BILLING_CODES.contains(&code));
            let quota_type = fields.error_type == Some("insufficient_quota")
                && !fields
                    .code
                    .is_some_and(|code| OPENAI_RATE_CODES.contains(&code));
            if status != 429 || !(explicit_code || quota_type) {
                return None;
            }
            // An exact provider code remains sufficient without error.type.
            Some(
                classify_billing_stop(
                    kind,
                    status,
                    Some("insufficient_quota"),
                    fields.code,
                    fields.message,
                )
                .unwrap_or(
                    if fields.code == Some("api_key_spend_limit_exceeded") {
                        BillingStopKind::OpenaiApiKeySpendLimitExceeded
                    } else {
                        BillingStopKind::OpenaiInsufficientQuota
                    },
                ),
            )
        }
        // Gemini documents `FAILED_PRECONDITION` for many non-billing
        // prerequisites, so only payment-required and `BILLING_DISABLED` count.
        cc_lb_storage_api::Provider::Gemini => {
            if status == 403 && fields.has_reason("BILLING_DISABLED") {
                return Some(BillingStopKind::GeminiBillingDisabled);
            }
            shared_billing_kind(kind, status, fields)
                .filter(|kind| *kind == BillingStopKind::GeminiPaymentRequired)
        }
        // A zero-RPM 429 is not billing proof and may be model-scoped; it stays
        // a diagnostic-only signal instead of a whole-upstream stop.
        cc_lb_storage_api::Provider::Xai => shared_billing_kind(kind, status, fields)
            .filter(|kind| *kind == BillingStopKind::XaiSpendingLimit),
        cc_lb_storage_api::Provider::Muse => shared_billing_kind(kind, status, fields),
    }
}

fn shared_billing_kind(
    kind: UpstreamKind,
    status: u16,
    fields: &ErrorFields<'_>,
) -> Option<BillingStopKind> {
    classify_billing_stop(kind, status, fields.error_type, fields.code, fields.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_classifies(
        kind: UpstreamKind,
        status: u16,
        body: &str,
        expected: Option<ApiKeyStopReason>,
    ) {
        assert_eq!(
            classify(kind, status, body.as_bytes()).map(ApiKeyStopEvidence::reason),
            expected,
            "{kind:?} {status} {body}"
        );
    }

    #[test]
    fn anthropic_invalid_x_api_key_is_invalid() {
        assert_classifies(
            UpstreamKind::AnthropicApiKey,
            401,
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"},"request_id":"req_1"}"#,
            Some(ApiKeyStopReason::Invalid),
        );
    }

    #[test]
    fn anthropic_generic_auth_and_permission_errors_do_not_stop() {
        for (status, body) in [
            (
                401,
                r#"{"type":"error","error":{"type":"authentication_error","message":"authentication failed"}}"#,
            ),
            (
                401,
                r#"{"type":"error","error":{"type":"authentication_error"}}"#,
            ),
            (
                403,
                r#"{"type":"error","error":{"type":"permission_error","message":"Your API key does not have permission to use the specified resource."}}"#,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: Field required"}}"#,
            ),
            (
                429,
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"}}"#,
            ),
        ] {
            assert_classifies(UpstreamKind::AnthropicApiKey, status, body, None);
        }
    }

    #[test]
    fn anthropic_billing_stops_keep_the_exact_reason() {
        for (status, body, kind) in [
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."}}"#,
                BillingStopKind::CreditsExhausted,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified API usage limits. You will regain access on 2027-01-01 at 00:00 UTC."}}"#,
                BillingStopKind::SpendLimit,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified workspace API usage limits. Check your credit balance."}}"#,
                BillingStopKind::SpendLimit,
            ),
            (
                402,
                r#"{"type":"error","error":{"type":"billing_error","message":"There is an issue with your billing information."}}"#,
                BillingStopKind::BillingError,
            ),
            (
                429,
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"You have reached your API usage limits for this month."}}"#,
                BillingStopKind::TierSpendCap,
            ),
        ] {
            assert_eq!(
                classify(UpstreamKind::AnthropicApiKey, status, body.as_bytes()),
                Some(ApiKeyStopEvidence::Billing(kind)),
            );
        }
    }

    #[test]
    fn code_only_billing_without_message_classifies_as_billing() {
        for (kind, status, body) in [
            (
                UpstreamKind::AnthropicApiKey,
                402,
                r#"{"type":"error","error":{"type":"billing_error"}}"#,
            ),
            (
                UpstreamKind::OpenaiApiKey,
                429,
                r#"{"error":{"code":"api_key_spend_limit_exceeded"}}"#,
            ),
            (
                UpstreamKind::OpenaiApiKey,
                429,
                r#"{"error":{"type":"insufficient_quota"}}"#,
            ),
            (
                UpstreamKind::GeminiApiKey,
                402,
                r#"{"error":{"code":"payment_required"}}"#,
            ),
            (
                UpstreamKind::GeminiApiKey,
                403,
                r#"{"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"BILLING_DISABLED"}]}}"#,
            ),
            (
                UpstreamKind::XaiApiKey,
                403,
                r#"{"code":"spending-limit","error":null}"#,
            ),
        ] {
            assert_classifies(kind, status, body, Some(ApiKeyStopReason::Billing));
        }
    }

    #[test]
    fn message_dependent_evidence_without_message_does_not_stop() {
        for (kind, status, body) in [
            (
                UpstreamKind::AnthropicApiKey,
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error"}}"#,
            ),
            (
                UpstreamKind::AnthropicApiKey,
                429,
                r#"{"type":"error","error":{"type":"rate_limit_error"}}"#,
            ),
            (
                UpstreamKind::XaiApiKey,
                400,
                r#"{"code":"invalid-argument"}"#,
            ),
            (UpstreamKind::XaiApiKey, 429, r#"{"code":"rate-limit"}"#),
            (UpstreamKind::OpenaiApiKey, 429, r#"{"error":{}}"#),
        ] {
            assert_classifies(kind, status, body, None);
        }
    }

    #[test]
    fn anthropic_echoed_stop_text_never_classifies() {
        for (status, body) in [
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.0.content: Input should be a valid list, got 'Your credit balance is too low to access the Anthropic API'"}}"#,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: Your credit balance is too low"}}"#,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"system: You have reached your specified API usage limits"}}"#,
            ),
            (
                429,
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"Rate limited. You have reached your API usage limits"}}"#,
            ),
            (
                401,
                r#"{"type":"error","error":{"type":"authentication_error","message":"header echo: invalid x-api-key"}}"#,
            ),
        ] {
            assert_classifies(UpstreamKind::AnthropicApiKey, status, body, None);
        }
    }

    #[test]
    fn anthropic_stop_text_without_typed_envelope_never_classifies() {
        for (status, body) in [
            (
                400,
                r#"{"error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"api_error","message":"Your credit balance is too low to access the Anthropic API."}}"#,
            ),
            (
                402,
                r#"{"error":{"type":"billing_error","message":"There is an issue with your billing information."}}"#,
            ),
            (
                401,
                r#"{"error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
            ),
        ] {
            assert_classifies(UpstreamKind::AnthropicApiKey, status, body, None);
        }
    }

    #[test]
    fn anthropic_cors_and_unspecific_401_do_not_stop() {
        for body in [
            r#"{"type":"error","error":{"type":"authentication_error","message":"CORS requests are not allowed for this Organization because of its settings."}}"#,
            r#"{"type":"error","error":{"type":"authentication_error","message":"CORS requests are not allowed for this Organization because of custom retention settings."}}"#,
            r#"{"type":"error","error":{"type":"authentication_error","message":"There's an issue with your credentials."}}"#,
        ] {
            assert_classifies(UpstreamKind::AnthropicApiKey, 401, body, None);
        }
    }

    #[test]
    fn anthropic_untyped_402_is_not_proof() {
        assert_classifies(
            UpstreamKind::AnthropicApiKey,
            402,
            r#"{"type":"error","error":{"type":"api_error","message":"payment"}}"#,
            None,
        );
    }

    #[test]
    fn openai_invalid_api_key_is_invalid() {
        assert_classifies(
            UpstreamKind::OpenaiApiKey,
            401,
            r#"{"error":{"message":"Incorrect API key provided: sk-proj-****abcd.","type":"invalid_request_error","param":null,"code":"invalid_api_key"}}"#,
            Some(ApiKeyStopReason::Invalid),
        );
    }

    #[test]
    fn openai_generic_401_does_not_stop() {
        for body in [
            r#"{"error":{"message":"IP not authorized","type":"invalid_request_error","param":null,"code":null}}"#,
            r#"{"error":{"message":"You must be a member of an organization to use the API.","type":"invalid_request_error","code":"no_organization"}}"#,
        ] {
            assert_classifies(UpstreamKind::OpenaiApiKey, 401, body, None);
        }
    }

    #[test]
    fn openai_documented_billing_codes_keep_the_exact_reason_even_without_type() {
        for (code, kind) in [
            (
                "insufficient_quota",
                BillingStopKind::OpenaiInsufficientQuota,
            ),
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
            (
                "api_key_spend_limit_exceeded",
                BillingStopKind::OpenaiApiKeySpendLimitExceeded,
            ),
        ] {
            let body = format!(r#"{{"error":{{"code":"{code}"}}}}"#);
            assert_eq!(
                classify(UpstreamKind::OpenaiApiKey, 429, body.as_bytes()),
                Some(ApiKeyStopEvidence::Billing(kind)),
                "{code}",
            );
            assert_classifies(UpstreamKind::OpenaiApiKey, 400, &body, None);
        }
        assert_eq!(
            classify(
                UpstreamKind::OpenaiApiKey,
                429,
                br#"{"error":{"type":"insufficient_quota","code":null}}"#,
            ),
            Some(ApiKeyStopEvidence::Billing(
                BillingStopKind::OpenaiInsufficientQuota
            )),
        );
    }

    #[test]
    fn openai_ordinary_rate_limits_do_not_stop() {
        for body in [
            r#"{"error":{"message":"Rate limit reached for requests","type":"requests","code":"rate_limit_exceeded"}}"#,
            r#"{"error":{"message":"Slow down","type":"rate_limit_error","code":"slow_down"}}"#,
            r#"{"error":{"message":"odd","type":"insufficient_quota","code":"rate_limit_exceeded"}}"#,
        ] {
            assert_classifies(UpstreamKind::OpenaiApiKey, 429, body, None);
        }
    }

    #[test]
    fn google_api_key_invalid_is_invalid_for_gemini_and_vertex_keys() {
        let body = r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_INVALID","domain":"googleapis.com","metadata":{"service":"generativelanguage.googleapis.com"}}]}}"#;
        for kind in [UpstreamKind::GeminiApiKey, UpstreamKind::VertexApiKey] {
            assert_classifies(kind, 400, body, Some(ApiKeyStopReason::Invalid));
        }
    }

    #[test]
    fn vertex_rejection_requires_generation_and_explicit_key_refusal() {
        let mut error = serde_json::json!({"error": {
            "status": "UNAUTHENTICATED",
            "message": "API keys are not supported by this API. Expected OAuth2 access token.",
            "details": [{
                "@type": GOOGLE_ERROR_INFO_TYPE, "domain": "googleapis.com",
                "reason": "CREDENTIALS_MISSING",
                "metadata": {"service": "aiplatform.googleapis.com"}
            }]
        }});
        let kind = UpstreamKind::VertexApiKey;
        for version in ["v1", "v1beta1"] {
            for method in ["GenerateContent", "StreamGenerateContent"] {
                error["error"]["details"][0]["metadata"]["method"] =
                    format!("google.cloud.aiplatform.{version}.PredictionService.{method}").into();
                assert_eq!(
                    classify_value(kind, 401, &error),
                    Some(ApiKeyStopEvidence::Invalid)
                );
            }
        }
        for other in [
            UpstreamKind::GeminiApiKey,
            UpstreamKind::VertexCredential,
            UpstreamKind::GeminiOauth,
        ] {
            assert_eq!(classify_value(other, 401, &error), None);
        }
        assert_eq!(classify_value(kind, 403, &error), None);
        for (path, value) in [
            (
                "/error/message",
                "Request is missing required authentication credential.",
            ),
            ("/error/status", "PERMISSION_DENIED"),
            (
                "/error/details/0/@type",
                "type.googleapis.com/google.rpc.Help",
            ),
            ("/error/details/0/domain", "example.test"),
            ("/error/details/0/reason", "ACCESS_TOKEN_EXPIRED"),
            (
                "/error/details/0/metadata/service",
                "generativelanguage.googleapis.com",
            ),
            (
                "/error/details/0/metadata/method",
                "google.cloud.aiplatform.v1.PredictionService.CountTokens",
            ),
        ] {
            let mut unrelated = error.clone();
            *unrelated.pointer_mut(path).unwrap() = value.into();
            assert_eq!(classify_value(kind, 401, &unrelated), None, "{path}");
        }
    }

    #[test]
    fn google_unstructured_or_other_reasons_do_not_stop() {
        for (status, body) in [
            (
                400,
                r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}"#,
            ),
            (
                403,
                r#"{"error":{"code":403,"message":"Requests from referer <empty> are blocked.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"API_KEY_HTTP_REFERRER_BLOCKED","domain":"googleapis.com"}]}}"#,
            ),
            (
                403,
                r#"{"error":{"code":403,"message":"Your project has been denied access.","status":"PERMISSION_DENIED"}}"#,
            ),
            (
                400,
                r#"{"error":{"code":400,"message":"Gemini API free tier is not available in your country. Please enable billing on your project.","status":"FAILED_PRECONDITION"}}"#,
            ),
            (
                429,
                r#"{"error":{"code":429,"message":"Resource has been exhausted","status":"RESOURCE_EXHAUSTED"}}"#,
            ),
            (
                400,
                r#"{"error":{"code":"invalid_request","message":"The value is not supported."}}"#,
            ),
            (
                401,
                r#"{"error":{"code":"authentication","message":"The API key is missing, invalid, or expired."}}"#,
            ),
        ] {
            assert_classifies(UpstreamKind::GeminiApiKey, status, body, None);
        }
    }

    #[test]
    fn gemini_distinguishes_payment_required_from_billing_disabled() {
        for (status, body, kind) in [
            (
                402,
                r#"{"error":{"code":"payment_required","message":"Your Prepay credit balance is depleted."}}"#,
                BillingStopKind::GeminiPaymentRequired,
            ),
            (
                403,
                r#"{"error":{"code":403,"message":"This API method requires billing to be enabled.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"BILLING_DISABLED","domain":"googleapis.com"}]}}"#,
                BillingStopKind::GeminiBillingDisabled,
            ),
        ] {
            assert_eq!(
                classify(UpstreamKind::GeminiApiKey, status, body.as_bytes()),
                Some(ApiKeyStopEvidence::Billing(kind)),
            );
        }
    }

    #[test]
    fn xai_flat_errors_classify_precisely() {
        assert_classifies(
            UpstreamKind::XaiApiKey,
            400,
            r#"{"code":"invalid-argument","error":"Incorrect API key provided: xa***cd. You can obtain an API key from https://console.x.ai."}"#,
            Some(ApiKeyStopReason::Invalid),
        );
        assert_classifies(
            UpstreamKind::XaiApiKey,
            400,
            r#"{"code":"invalid-argument","error":"Model not found"}"#,
            None,
        );
        assert_eq!(
            classify(
                UpstreamKind::XaiApiKey,
                403,
                br#"{"code":"personal-team-blocked:spending-limit"}"#,
            ),
            Some(ApiKeyStopEvidence::Billing(
                BillingStopKind::XaiSpendingLimit
            )),
        );
        assert_classifies(
            UpstreamKind::XaiApiKey,
            429,
            r#"{"code":"rate-limit","error":"Too many requests\nRequests per Minute (actual/limit): 0 / 0"}"#,
            None,
        );
        assert_classifies(
            UpstreamKind::XaiApiKey,
            429,
            r#"{"code":"rate-limit","error":"Too many requests\nRequests per Minute (actual/limit): 61 / 60"}"#,
            None,
        );
    }

    #[test]
    fn muse_stops_only_on_key_or_billing_evidence() {
        for (status, body, expected) in [
            (
                401,
                r#"{"error":{"message":"Unauthorized","type":"authentication_error","param":null,"code":"invalid_api_key"}}"#,
                Some(ApiKeyStopEvidence::Invalid),
            ),
            (
                401,
                r#"{"type":"error","error":{"message":"Unauthorized","type":"authentication_error"}}"#,
                Some(ApiKeyStopEvidence::Invalid),
            ),
            (
                402,
                r#"{"error":{"message":"Billing account issue.","type":"billing_error","param":null,"code":"billing_not_configured"}}"#,
                Some(ApiKeyStopEvidence::Billing(
                    BillingStopKind::MuseBillingError,
                )),
            ),
            (
                402,
                r#"{"type":"error","error":{"message":"Billing account issue.","type":"billing_error"}}"#,
                Some(ApiKeyStopEvidence::Billing(
                    BillingStopKind::MuseBillingError,
                )),
            ),
            (
                403,
                r#"{"error":{"message":"Denied","type":"permission_error","code":"client_attestation_denied"}}"#,
                None,
            ),
            (
                403,
                r#"{"type":"error","error":{"message":"Denied","type":"permission_error","code":"client_attestation_denied"}}"#,
                None,
            ),
            (
                429,
                r#"{"error":{"message":"Slow down","type":"rate_limit_error","code":"rate_limit_exceeded"}}"#,
                None,
            ),
        ] {
            assert_eq!(
                classify(UpstreamKind::MuseApiKey, status, body.as_bytes()),
                expected,
                "{status} {body}"
            );
            assert_eq!(
                classify(UpstreamKind::MuseOauth, status, body.as_bytes()),
                None,
                "subscription upstreams never stop: {status} {body}"
            );
        }
    }

    #[test]
    fn oauth_upstreams_never_classify() {
        assert_classifies(
            UpstreamKind::AnthropicOauth,
            401,
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
            None,
        );
        assert_classifies(
            UpstreamKind::XaiOauth,
            403,
            r#"{"code":"spending-limit"}"#,
            None,
        );
    }

    #[test]
    fn recorded_outcomes_require_native_billing_evidence() {
        let outcome =
            |status, error_type: &str, code: &str, message: &str| UpstreamRequestOutcome {
                status,
                model: None,
                upstream_error_type: Some(error_type.to_owned()),
                upstream_error_code: Some(code.to_owned()),
                upstream_error_message: Some(message.to_owned()),
                observed_at_unix_ms: 1,
                list_event_key: "request-event".to_owned(),
            };
        for (kind, outcome, expected) in [
            (
                UpstreamKind::AnthropicApiKey,
                outcome(
                    400,
                    "invalid_request_error",
                    "",
                    ANTHROPIC_CREDIT_BALANCE_PREFIX,
                ),
                Some(BillingStopKind::CreditsExhausted),
            ),
            (
                UpstreamKind::AnthropicApiKey,
                outcome(
                    400,
                    "invalid_request_error",
                    "",
                    "Validation failed: Your credit balance is too low to access the Anthropic API",
                ),
                None,
            ),
            (
                UpstreamKind::AnthropicApiKey,
                outcome(402, "api_error", "", ""),
                None,
            ),
            (
                UpstreamKind::OpenaiApiKey,
                outcome(429, "", "project_spend_limit_exceeded", ""),
                Some(BillingStopKind::OpenaiProjectSpendLimitExceeded),
            ),
            (
                UpstreamKind::OpenaiApiKey,
                outcome(429, "insufficient_quota", "rate_limit_exceeded", ""),
                None,
            ),
            (
                UpstreamKind::GeminiApiKey,
                outcome(
                    403,
                    "PERMISSION_DENIED",
                    "",
                    "This method requires billing to be enabled",
                ),
                None,
            ),
            (
                UpstreamKind::VertexCredential,
                outcome(400, "FAILED_PRECONDITION", "", "Billing must be enabled"),
                None,
            ),
            (
                UpstreamKind::XaiApiKey,
                outcome(403, "", "personal-team-blocked:spending-limit", ""),
                Some(BillingStopKind::XaiSpendingLimit),
            ),
        ] {
            assert_eq!(
                classify_recorded_billing(kind, &outcome),
                expected,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn non_4xx_and_non_json_bodies_never_classify() {
        let invalid = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
        for status in [200, 302, 500, 503] {
            assert_classifies(UpstreamKind::AnthropicApiKey, status, invalid, None);
        }
        for body in ["", "invalid x-api-key", "<html>401</html>", "[]"] {
            assert_classifies(UpstreamKind::AnthropicApiKey, 401, body, None);
        }
    }
}
