//! Classification of Muse error envelopes.
//!
//! Callers pass the `type` and `code` extracted from the envelope. The Anthropic
//! envelope on Messages routes has the same `type` but no `code`.

use http::StatusCode;

/// Returns whether Muse rejected the API key itself as missing, malformed or revoked.
pub fn is_muse_invalid_api_key(
    status: StatusCode,
    error_type: Option<&str>,
    code: Option<&str>,
) -> bool {
    status == StatusCode::UNAUTHORIZED
        && (error_type == Some("authentication_error") || code == Some("invalid_api_key"))
}

/// Returns whether Muse refused the request because the account cannot be billed.
pub fn is_muse_billing_error(
    status: StatusCode,
    error_type: Option<&str>,
    code: Option<&str>,
) -> bool {
    status == StatusCode::PAYMENT_REQUIRED
        && (error_type == Some("billing_error") || code == Some("billing_not_configured"))
}

/// Returns whether Muse accepted the credential but refused the calling client.
///
/// Subscription credentials only serve the Muse Code client. The rejection says
/// nothing about the health of the credential.
pub fn is_muse_client_attestation_denied(status: StatusCode, code: Option<&str>) -> bool {
    status == StatusCode::FORBIDDEN && code == Some("client_attestation_denied")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_key_matches_both_envelopes_only_on_401() {
        assert!(is_muse_invalid_api_key(
            StatusCode::UNAUTHORIZED,
            Some("authentication_error"),
            Some("invalid_api_key")
        ));
        assert!(is_muse_invalid_api_key(
            StatusCode::UNAUTHORIZED,
            Some("authentication_error"),
            None
        ));
        assert!(!is_muse_invalid_api_key(
            StatusCode::UNAUTHORIZED,
            None,
            None
        ));
        assert!(!is_muse_invalid_api_key(
            StatusCode::FORBIDDEN,
            Some("authentication_error"),
            Some("invalid_api_key")
        ));
    }

    #[test]
    fn billing_error_matches_either_field_only_on_402() {
        assert!(is_muse_billing_error(
            StatusCode::PAYMENT_REQUIRED,
            Some("billing_error"),
            None
        ));
        assert!(is_muse_billing_error(
            StatusCode::PAYMENT_REQUIRED,
            None,
            Some("billing_not_configured")
        ));
        assert!(!is_muse_billing_error(
            StatusCode::PAYMENT_REQUIRED,
            None,
            None
        ));
        assert!(!is_muse_billing_error(
            StatusCode::TOO_MANY_REQUESTS,
            Some("billing_error"),
            None
        ));
    }

    #[test]
    fn attestation_denial_is_not_a_generic_permission_error() {
        assert!(is_muse_client_attestation_denied(
            StatusCode::FORBIDDEN,
            Some("client_attestation_denied")
        ));
        assert!(!is_muse_client_attestation_denied(
            StatusCode::FORBIDDEN,
            Some("permission_error")
        ));
        assert!(!is_muse_client_attestation_denied(
            StatusCode::UNAUTHORIZED,
            Some("client_attestation_denied")
        ));
    }
}
