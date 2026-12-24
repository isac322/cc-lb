//! Shared credential validation for stored [`UpstreamRecord`] entries.
//!
//! Used by both [`cc_lb_server`]'s `DynamicView` builder and [`cc_lb_admin`]'s
//! split-mode DB status fallback so an upstream missing credentials or with
//! undecryptable credentials reports the exact same `error` state across modes.

use cc_lb_aead::AeadService;
use cc_lb_domain::CredentialMode;
use cc_lb_storage_api::{UpstreamKind, UpstreamRecord};
use cc_lb_vertex_auth::{parse_credential, vertex_credential_aad};

use crate::anthropic_api_key::credential::{ApiKeyResolutionError, resolve_api_key};

/// Shortest AEAD envelope: a 12-byte nonce, a 16-byte tag, and one byte of data.
const MIN_OAUTH_CIPHERTEXT_LEN: usize = 29;

/// Whether an OAuth credential is stored and opens with this server's master
/// key. The proxy cannot build a signer for an upstream where this is false.
pub fn has_decryptable_oauth_credential(upstream: &UpstreamRecord, aead: &AeadService) -> bool {
    upstream
        .oauth_credentials
        .as_ref()
        .is_some_and(|credentials| credentials.decrypt(aead, upstream.id.as_bytes()).is_ok())
}

/// Validates that `upstream` has a well-formed, decryptable credential for its kind and mode.
pub fn validate_upstream(upstream: &UpstreamRecord, aead: &AeadService) -> Result<(), String> {
    if upstream.credential_mode == CredentialMode::Wif {
        if !upstream.kind.supports_wif() {
            return Err(format!(
                "upstream kind `{}` does not support WIF mode",
                upstream.kind.as_str()
            ));
        }
        if upstream.api_key_ciphertext.is_some() || upstream.oauth_credentials.is_some() {
            return Err("WIF upstream must not retain stored secret ciphertext".to_owned());
        }
        let wif = upstream
            .wif_config
            .as_ref()
            .ok_or_else(|| "WIF upstream missing wif_config".to_owned())?;
        wif.validate_for_kind(upstream.kind)
            .map_err(|error| error.to_string())?;
        if upstream.kind == UpstreamKind::VertexCredential && upstream.vertex.is_none() {
            return Err("vertex WIF upstream missing vertex configuration".to_owned());
        }
        return Ok(());
    }

    match upstream.kind {
        UpstreamKind::AnthropicApiKey => {
            if let Err(reason) = resolve_api_key(aead, upstream) {
                return Err(match reason {
                    ApiKeyResolutionError::Missing => {
                        "anthropic api-key upstream missing api_key_ciphertext".to_owned()
                    }
                    ApiKeyResolutionError::NotDecryptable => {
                        "anthropic api-key upstream credential is not decryptable".to_owned()
                    }
                    ApiKeyResolutionError::NotUtf8 => {
                        "anthropic api-key upstream credential is not valid utf-8".to_owned()
                    }
                    ApiKeyResolutionError::InvalidHeaderValue => {
                        "anthropic api-key upstream credential is not a valid header value"
                            .to_owned()
                    }
                    ApiKeyResolutionError::LegacyEncoding => {
                        "anthropic api-key upstream credential uses a retired encoding; re-set api_key_value for this upstream"
                            .to_owned()
                    }
                });
            }
        }
        UpstreamKind::OpenaiApiKey
        | UpstreamKind::GeminiApiKey
        | UpstreamKind::XaiApiKey
        | UpstreamKind::MuseApiKey => {
            if let Err(reason) = resolve_api_key(aead, upstream) {
                let provider = match upstream.kind {
                    UpstreamKind::OpenaiApiKey => "openai",
                    UpstreamKind::GeminiApiKey => "gemini",
                    UpstreamKind::XaiApiKey => "xai",
                    UpstreamKind::MuseApiKey => "muse",
                    _ => unreachable!("provider arm restricts upstream kind"),
                };
                return Err(match reason {
                    ApiKeyResolutionError::Missing => {
                        format!("{provider} api-key upstream missing api_key_ciphertext")
                    }
                    ApiKeyResolutionError::NotDecryptable => {
                        format!("{provider} api-key upstream credential is not decryptable")
                    }
                    ApiKeyResolutionError::NotUtf8 => {
                        format!("{provider} api-key upstream credential is not valid utf-8")
                    }
                    ApiKeyResolutionError::InvalidHeaderValue => {
                        format!(
                            "{provider} api-key upstream credential is not a valid header value"
                        )
                    }
                    ApiKeyResolutionError::LegacyEncoding => {
                        format!(
                            "{provider} api-key upstream credential uses a retired encoding; re-set api_key_value for this upstream"
                        )
                    }
                });
            }
        }
        UpstreamKind::AnthropicOauth
        | UpstreamKind::OpenaiOauth
        | UpstreamKind::GeminiOauth
        | UpstreamKind::XaiOauth
        | UpstreamKind::MuseOauth => {
            let provider = match upstream.kind {
                UpstreamKind::AnthropicOauth => "anthropic",
                UpstreamKind::OpenaiOauth => "openai",
                UpstreamKind::GeminiOauth => "gemini",
                UpstreamKind::XaiOauth => "xai",
                UpstreamKind::MuseOauth => "muse",
                _ => unreachable!("oauth arm restricts upstream kind"),
            };
            let ciphertext = upstream
                .oauth_credentials
                .as_ref()
                .ok_or_else(|| format!("{provider} oauth upstream missing oauth credentials"))?
                .ciphertext();
            if ciphertext.len() < MIN_OAUTH_CIPHERTEXT_LEN {
                return Err(format!(
                    "{provider} oauth credentials ciphertext is corrupt"
                ));
            }
        }
        UpstreamKind::VertexApiKey => {
            resolve_api_key(aead, upstream).map_err(|reason| {
                format!(
                    "vertex api-key upstream credential invalid: {}",
                    match reason {
                        ApiKeyResolutionError::Missing => "missing",
                        ApiKeyResolutionError::NotDecryptable => "not_decryptable",
                        ApiKeyResolutionError::NotUtf8 => "not_utf8",
                        ApiKeyResolutionError::InvalidHeaderValue => "invalid_header",
                        ApiKeyResolutionError::LegacyEncoding => "legacy_encoding",
                    }
                )
            })?;
        }
        UpstreamKind::VertexCredential => {
            let ciphertext = upstream.api_key_ciphertext.as_deref().ok_or_else(|| {
                "vertex credential upstream missing credential ciphertext".to_owned()
            })?;
            let plaintext = aead
                .decrypt(ciphertext, &vertex_credential_aad(&upstream.id.to_string()))
                .map_err(|_| {
                    "vertex credential upstream credential is not decryptable".to_owned()
                })?;
            parse_credential(&plaintext).map(|_| ()).map_err(|error| {
                format!("vertex credential upstream credential invalid: {error}")
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn rejects_unconfigured_api_key_and_oauth_upstreams() {
        let aead = AeadService::from_master_key([3; 32]);
        let api_key = UpstreamRecord {
            id: Uuid::new_v4(),
            name: "missing-key".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            ..UpstreamRecord::default()
        };
        assert_eq!(
            validate_upstream(&api_key, &aead).unwrap_err(),
            "anthropic api-key upstream missing api_key_ciphertext"
        );

        let oauth = UpstreamRecord {
            id: Uuid::new_v4(),
            name: "missing-oauth".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            ..UpstreamRecord::default()
        };
        assert_eq!(
            validate_upstream(&oauth, &aead).unwrap_err(),
            "anthropic oauth upstream missing oauth credentials"
        );
    }

    #[test]
    fn accepts_encrypted_api_key_upstream() {
        let aead = AeadService::from_master_key([3; 32]);
        let id = Uuid::new_v4();
        let ciphertext = aead.encrypt(b"sk-ant-valid", id.as_bytes()).unwrap();
        let upstream = UpstreamRecord {
            id,
            name: "valid-key".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            api_key_ciphertext: Some(ciphertext),
            ..UpstreamRecord::default()
        };
        assert!(validate_upstream(&upstream, &aead).is_ok());
    }

    #[test]
    fn validates_wif_upstream_without_api_key_ciphertext() {
        let aead = AeadService::from_master_key([3; 32]);
        let wif = cc_lb_domain::WifConfig::inline(
            cc_lb_domain::WifSubjectSource::File {
                path: "/var/run/secrets/token".to_owned(),
            },
            cc_lb_domain::WifExchangeConfig::AnthropicRfc7523 {
                federation_rule_id: "fdrl_1".to_owned(),
                organization_id: "org_1".to_owned(),
                service_account_id: "svac_1".to_owned(),
                workspace_id: None,
                expected_audience: "https://api.anthropic.com".to_owned(),
            },
        );
        let upstream = UpstreamRecord {
            id: Uuid::new_v4(),
            name: "wif-anthropic".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            credential_mode: CredentialMode::Wif,
            wif_config: Some(wif),
            wif_config_hash: Some("hash".to_owned()),
            ..UpstreamRecord::default()
        };
        assert!(validate_upstream(&upstream, &aead).is_ok());
    }
}
